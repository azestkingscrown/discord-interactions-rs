use std::env;
use std::sync::Arc;

use discord_http_core::builders::{ActionRowBuilder, ButtonBuilder, EmbedBuilder};
use discord_http_core::model::InteractionResponse;
use discord_http_core::multipart::FileAttachment;
use discord_http_core::router::{CustomIdPattern, Router};
use discord_http_core::verify::Verifier;
use discord_http_lambda::{LambdaConfig, handle_lambda_router_with_config};
use lambda_http::{Error, Request, service_fn};

fn build_router() -> Arc<Router<String>> {
    let vote_pattern =
        CustomIdPattern::template("poll:vote:{poll_id}:{choice}").expect("valid template");

    Router::new()
        .command("ping", |_ctx| async {
            let embed = EmbedBuilder::new()
                .title("Pong from AWS Lambda!")
                .description("Zero-Gateway HTTP Interactions running on Lambda")
                .color(0x5865F2)
                .build();
            let row = ActionRowBuilder::new()
                .button(ButtonBuilder::primary("poll:vote:1:up", "Upvote"))
                .build();
            Ok(InteractionResponse::message_builder()
                .embed(embed)
                .component(row)
                .build())
        })
        .command("report", |_ctx| async {
            Ok(
                InteractionResponse::channel_message("Attached diagnostics report:").with_file(
                    FileAttachment::text("report.txt", "status=OK\nruntime=aws-lambda\n"),
                ),
            )
        })
        .component(vote_pattern, |ctx| async move {
            let poll_id = ctx.params.get("poll_id").unwrap_or("?");
            let choice = ctx.params.get("choice").unwrap_or("?");
            Ok(InteractionResponse::update_message(format!(
                "Lambda recorded vote on poll #{poll_id}: {choice}"
            )))
        })
        .into_shared()
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let public_key = env::var("DISCORD_PUBLIC_KEY")
        .expect("set DISCORD_PUBLIC_KEY (64-char hex from Discord Developer Portal)");
    let verifier = Verifier::from_hex(&public_key).expect("valid DISCORD_PUBLIC_KEY hex");
    let config = LambdaConfig::default().with_max_age_secs(60);
    let router = build_router();

    lambda_http::run(service_fn(move |req: Request| {
        let verifier = verifier.clone();
        let config = config.clone();
        let router = Arc::clone(&router);
        async move {
            Ok::<_, Error>(handle_lambda_router_with_config(&verifier, &config, req, &router).await)
        }
    }))
    .await
}
