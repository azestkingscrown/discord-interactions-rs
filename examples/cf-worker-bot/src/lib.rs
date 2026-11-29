use std::rc::Rc;

use discord_http_core::DispatchOutcome;
use discord_http_core::followup::{EditMessagePayload, FollowupClient, RetryConfig};
use discord_http_core::model::InteractionResponse;
use discord_http_core::multipart::FileAttachment;
use discord_http_core::router::{CustomIdPattern, LocalRouter};
use discord_http_core::verify::Verifier;
use discord_http_core::webhook_events::WebhookEventOutcome;
use discord_http_worker::{
    WorkerConfig, WorkerHttpClient, WorkerSleeper, worker_router_endpoint_with_config,
    worker_webhook_events_endpoint_with_config,
};
use worker::{Context, Env, Request, Response, Result, event};

fn build_router() -> LocalRouter<String> {
    let followup = Rc::new(
        FollowupClient::with_default_user_agent(WorkerHttpClient::new())
            .with_retry(WorkerSleeper, RetryConfig::default()),
    );
    let vote_pattern =
        CustomIdPattern::template("poll:vote:{poll_id}:{choice}").expect("valid template");

    LocalRouter::new()
        .command("ping", |_ctx| async {
            Ok(InteractionResponse::channel_message(
                "Pong from Cloudflare Workers!",
            ))
        })
        .command("report", |_ctx| async {
            Ok(
                InteractionResponse::channel_message("Worker report attached:")
                    .with_file(FileAttachment::text("worker.txt", "edge=cloudflare\n")),
            )
        })
        .command_deferred("slow", move |ctx| {
            let followup = Rc::clone(&followup);
            async move {
                let app_id = ctx.interaction.application_id;
                let token = ctx.interaction.token;
                // `!Send` future using worker::Fetch + worker::Delay — scheduled via ctx.wait_until.
                let task = async move {
                    let _ = followup
                        .edit_original_response(
                            app_id,
                            &token,
                            &EditMessagePayload::content("Deferred Workers follow-up completed!"),
                        )
                        .await;
                };
                Ok(DispatchOutcome::deferred(
                    InteractionResponse::deferred_ephemeral(),
                    task,
                ))
            }
        })
        .component(vote_pattern, |ctx| async move {
            let poll_id = ctx.params.get("poll_id").unwrap_or("?");
            let choice = ctx.params.get("choice").unwrap_or("?");
            Ok(InteractionResponse::update_message(format!(
                "Worker recorded vote on poll #{poll_id}: {choice}"
            )))
        })
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let public_key = env.secret("DISCORD_PUBLIC_KEY")?.to_string();
    let Ok(verifier) = Verifier::from_hex(&public_key) else {
        return Response::error("misconfigured DISCORD_PUBLIC_KEY", 500);
    };

    let config = WorkerConfig::default().with_max_age_secs(60);
    if req.path() == "/webhooks" {
        return worker_webhook_events_endpoint_with_config(
            &verifier,
            &ctx,
            req,
            &config,
            |_envelope, _event| async {
                Ok::<WebhookEventOutcome<std::future::Ready<()>>, std::convert::Infallible>(
                    WebhookEventOutcome::Handled,
                )
            },
        )
        .await;
    }

    let router = build_router();
    worker_router_endpoint_with_config(&verifier, &ctx, req, &config, &router).await
}
