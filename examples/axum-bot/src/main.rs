use std::env;
use std::sync::Arc;
use std::time::Duration;

use discord_http_axum::{
    AxumConfig, DEFAULT_AUTO_DEFER_MS, ReqwestHttpClient, TokioSleeper,
    auto_defer_with_retrying_followup, interactions_router_with_config,
    webhook_events_route_with_config,
};
use discord_http_core::builders::{
    ActionRowBuilder, AllowedMentions, ButtonBuilder, EmbedBuilder, Permissions,
};
use discord_http_core::followup::{FollowupClient, RetryConfig};
use discord_http_core::model::{
    AutocompleteChoice, CommandDefinition, CommandOptionDefinition, InteractionResponse,
    TextInputStyle,
};
use discord_http_core::multipart::FileAttachment;
use discord_http_core::router::{CustomIdPattern, Router, guard};
use discord_http_core::verify::Verifier;
use discord_http_core::webhook_events::WebhookEventOutcome;

type RetryingFollowup = FollowupClient<ReqwestHttpClient, TokioSleeper>;

fn build_router(followup: Arc<RetryingFollowup>) -> Arc<Router<String>> {
    let ping_def = CommandDefinition::chat_input("ping", "Responds immediately with a rich embed");
    let echo_def = CommandDefinition::chat_input("echo", "Echoes back your text")
        .option(CommandOptionDefinition::string("text", "Text to echo").required(true));
    let report_def =
        CommandDefinition::chat_input("report", "Sends a multipart file attachment immediately");
    let slow_def = CommandDefinition::chat_input(
        "slow",
        "Auto-defers at 1.8s and edits @original with rate-limit retry support",
    );
    let admin_def = CommandDefinition::chat_input("admin", "Admin moderation commands")
        .default_member_permissions(Permissions::BAN_MEMBERS.to_discord_string())
        .option(
            CommandOptionDefinition::subcommand_group("user", "User moderation").option(
                CommandOptionDefinition::subcommand("ban", "Ban a user")
                    .option(CommandOptionDefinition::user("target", "User to ban").required(true))
                    .option(CommandOptionDefinition::string("reason", "Reason for ban")),
            ),
        );
    let search_def = CommandDefinition::chat_input("search", "Search with autocomplete").option(
        CommandOptionDefinition::string("query", "Search query")
            .required(true)
            .autocomplete(true),
    );
    let inspect_user_def = CommandDefinition::user("Inspect User");

    let vote_pattern =
        CustomIdPattern::template("poll:vote:{poll_id}:{choice}").expect("valid template");
    let feedback_pattern =
        CustomIdPattern::template("feedback:{ticket_id}").expect("valid template");

    Router::new()
        .guard(guard::guild_only("This bot only operates inside servers."))
        .command_with_def(ping_def, |_ctx| async {
            let embed = EmbedBuilder::new()
                .title("Pong!")
                .description("Ultralight HTTP Interactions SDK (Axum)")
                .color(0x57F287)
                .build();
            let row = ActionRowBuilder::new()
                .button(ButtonBuilder::primary("poll:vote:1:yes", "Yes").emoji_unicode("✅"))
                .button(ButtonBuilder::danger("poll:vote:1:no", "No"))
                .build();
            Ok(InteractionResponse::message_builder()
                .embed(embed)
                .component(row)
                .allowed_mentions_builder(AllowedMentions::none())
                .build())
        })
        .command_with_def(echo_def, |ctx| async move {
            let text = ctx.data.get_str("text").unwrap_or("(empty)");
            Ok(InteractionResponse::ephemeral_message(format!(
                "Echo: {text}"
            )))
        })
        .command_with_def(report_def, |_ctx| async {
            let file = FileAttachment::text("diagnostics.txt", "ok=true\ntransport=http\n")
                .with_description("Bot health diagnostics");
            Ok(InteractionResponse::channel_message("Here is the report:").with_file(file))
        })
        .register_command_definition(admin_def)
        .command("admin user ban", |ctx| async move {
            let target = ctx
                .data
                .resolved_user("target")
                .map(|u| u.username.as_str())
                .unwrap_or("unknown");
            let reason = ctx.data.get_str("reason").unwrap_or("no reason given");
            Ok(InteractionResponse::ephemeral_message(format!(
                "Simulated ban for @{target} (reason: {reason})"
            )))
        })
        .register_command_definition(slow_def)
        .command_deferred("slow", move |ctx| {
            let followup = Arc::clone(&followup);
            async move {
                auto_defer_with_retrying_followup(
                    Duration::from_millis(DEFAULT_AUTO_DEFER_MS),
                    InteractionResponse::deferred_ephemeral(),
                    ctx.interaction.application_id,
                    ctx.interaction.token,
                    followup,
                    async move {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        Ok::<_, String>(InteractionResponse::ephemeral_message(
                            "Auto-deferred background task finished!",
                        ))
                    },
                )
                .await
            }
        })
        .register_command_definition(search_def)
        .command("search", |ctx| async move {
            let query = ctx.data.get_str("query").unwrap_or("");
            Ok(InteractionResponse::channel_message(format!(
                "Search result for: {query}"
            )))
        })
        .autocomplete("search", |ctx| async move {
            let partial = ctx
                .data
                .focused_option()
                .and_then(|o| o.as_str())
                .unwrap_or("");
            let candidates = [
                "rust",
                "discord",
                "axum",
                "cloudflare-workers",
                "aws-lambda",
            ];
            let choices: Vec<AutocompleteChoice> = candidates
                .into_iter()
                .filter(|item| item.contains(partial))
                .map(|item| AutocompleteChoice::string(item, item))
                .collect();
            Ok(InteractionResponse::autocomplete_choices(choices))
        })
        .command_with_def(inspect_user_def, |ctx| async move {
            let target = ctx
                .data
                .target_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "unknown".to_owned());
            Ok(InteractionResponse::ephemeral_message(format!(
                "Inspected user ID: {target}"
            )))
        })
        .command("feedback", |_ctx| async {
            Ok(
                InteractionResponse::modal_builder("feedback:42", "Send Feedback")
                    .text_input("comment", "Your feedback", TextInputStyle::Paragraph, true)
                    .build(),
            )
        })
        .component(vote_pattern, |ctx| async move {
            let poll_id = ctx.params.get("poll_id").unwrap_or("?");
            let choice = ctx.params.get("choice").unwrap_or("?");
            Ok(InteractionResponse::update_message(format!(
                "Vote recorded for poll #{poll_id}: {choice}"
            )))
        })
        .modal(feedback_pattern, |ctx| async move {
            let ticket_id = ctx.params.get("ticket_id").unwrap_or("?");
            let comment = ctx.data.field_value("comment").unwrap_or("(empty)");
            Ok(InteractionResponse::ephemeral_message(format!(
                "Received feedback for ticket #{ticket_id}: {comment}"
            )))
        })
        .into_shared()
}

#[tokio::main]
async fn main() {
    let followup = Arc::new(
        FollowupClient::with_default_user_agent(ReqwestHttpClient::new())
            .with_retry(TokioSleeper, RetryConfig::default()),
    );
    let router = build_router(followup);

    if env::args().any(|arg| arg == "--export-commands") {
        let json = router
            .export_commands_json()
            .expect("serialize command definitions");
        println!("{json}");
        return;
    }

    let public_key = env::var("DISCORD_PUBLIC_KEY")
        .expect("set DISCORD_PUBLIC_KEY (64-char hex from Discord Developer Portal)");
    let verifier = Verifier::from_hex(&public_key).expect("valid DISCORD_PUBLIC_KEY hex");
    let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".to_owned());

    let config = AxumConfig::default().with_max_age_secs(60);
    let app = axum::Router::new()
        .route(
            "/interactions",
            interactions_router_with_config(verifier.clone(), config.clone(), router),
        )
        .route(
            "/webhooks",
            webhook_events_route_with_config(verifier, config, |_env, event| async move {
                println!("Received Discord Webhook Event: {:?}", event.kind);
                Ok::<WebhookEventOutcome<std::future::Ready<()>>, std::convert::Infallible>(
                    WebhookEventOutcome::Handled,
                )
            }),
        );

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("bind TCP listener");
    println!("Listening for Interactions on http://{bind_addr}/interactions");
    println!("Listening for Webhook Events on http://{bind_addr}/webhooks");
    axum::serve(listener, app).await.expect("serve axum");
}
