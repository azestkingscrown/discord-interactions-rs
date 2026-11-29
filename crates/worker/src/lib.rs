//! Cloudflare Workers WASM adapter for [`discord_http_core`].
//!
//! Features:
//! - Validates signature headers **before** reading the request body (`401`).
//! - Enforces maximum body size (default 1 MiB -> `413`).
//! - Uses `worker::Date::now()` for optional WASM-safe replay checks.
//! - Transparently encodes `application/json` and `multipart/form-data` (file attachment) responses.
//! - Registers deferred tasks on `worker::Context::wait_until` so background follow-ups survive
//!   after the initial HTTP response is returned.
//! - Provides [`worker_webhook_events_endpoint`] (`204 No Content`) and [`WorkerSleeper`]
//!   (`worker::Delay`) for `429` rate-limit retries.

#![forbid(unsafe_code)]

pub mod client;

pub use client::WorkerHttpClient;

use std::fmt::Display;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use discord_http_core::followup::Sleeper;
use discord_http_core::model::{Interaction, InteractionResponse};
use discord_http_core::router::LocalRouter;
use discord_http_core::verify::{
    DEFAULT_MAX_BODY_BYTES, HEADER_SIGNATURE, HEADER_TIMESTAMP, Verifier,
};
use discord_http_core::webhook_events::{
    WebhookEventBody, WebhookEventEnvelope, WebhookEventError, WebhookEventOutcome,
    handle_webhook_event_parsed, handle_webhook_event_with_max_age,
};
use discord_http_core::{
    DispatchError, DispatchOutcome, handle_dispatch_parsed, handle_dispatch_with_max_age,
};
use worker::{Context, Date, Delay, Headers, Request, Response, Result};

type ErrorFormatter = Rc<dyn Fn(&str) -> InteractionResponse>;

/// Cloudflare Workers `!Send` [`Sleeper`] backed by [`worker::Delay`] for
/// [`discord_http_core::followup::FollowupClient::with_retry`].
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerSleeper;

impl Sleeper for WorkerSleeper {
    async fn sleep_ms(&self, millis: u64) {
        Delay::from(Duration::from_millis(millis)).await;
    }
}

/// Configuration options for Cloudflare Workers Discord Interactions and Webhook Events endpoints.
#[derive(Clone)]
pub struct WorkerConfig {
    /// Maximum allowed HTTP request body size in bytes (default: 1 MiB).
    pub max_body_bytes: usize,
    /// Optional replay protection window (`±max_age_secs` using `worker::Date::now()`).
    pub max_age_secs: Option<u64>,
    error_formatter: ErrorFormatter,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_age_secs: None,
            error_formatter: Rc::new(|err| {
                InteractionResponse::ephemeral_message(format!(
                    "An error occurred while processing your request: {err}"
                ))
            }),
        }
    }
}

impl WorkerConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }

    pub fn with_max_age_secs(mut self, max_age_secs: u64) -> Self {
        self.max_age_secs = Some(max_age_secs);
        self
    }

    pub fn with_error_formatter<F>(mut self, formatter: F) -> Self
    where
        F: Fn(&str) -> InteractionResponse + 'static,
    {
        self.error_formatter = Rc::new(formatter);
        self
    }
}

/// Encodes an [`InteractionResponse`] as a Workers `200 OK` [`Response`] (`application/json` or
/// `multipart/form-data` when files are attached).
pub fn into_worker_response(res: &InteractionResponse) -> Result<Response> {
    let encoded = res
        .to_http_body()
        .map_err(|err| worker::Error::RustError(format!("failed to encode response: {err}")))?;
    let headers = Headers::new();
    headers.set("content-type", &encoded.content_type)?;
    Ok(Response::from_bytes(encoded.body)?.with_headers(headers))
}

/// Handles an incoming Cloudflare Workers [`Request`] as a Discord HTTP Interaction endpoint.
pub async fn worker_endpoint<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    handler: F,
) -> Result<Response>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()> + 'static,
    E: Display,
{
    worker_endpoint_with_config(verifier, ctx, req, &WorkerConfig::default(), handler).await
}

/// Handles an incoming Cloudflare Workers [`Request`] with custom [`WorkerConfig`].
pub async fn worker_endpoint_with_config<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    config: &WorkerConfig,
    handler: F,
) -> Result<Response>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()> + 'static,
    E: Display,
{
    let (sig_bytes, ts, raw_body) =
        match extract_and_read_signed_body(req, config.max_body_bytes).await? {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };

    let dispatch_result = match config.max_age_secs {
        Some(max_age) => {
            let now_unix = (Date::now().as_millis() / 1000) as i64;
            handle_dispatch_with_max_age(
                verifier, &sig_bytes, &ts, &raw_body, now_unix, max_age, handler,
            )
            .await
        }
        None => handle_dispatch_parsed(verifier, &sig_bytes, &ts, &raw_body, handler).await,
    };

    match dispatch_result {
        Ok(DispatchOutcome::Immediate(res)) => into_worker_response(&res),
        Ok(DispatchOutcome::Deferred { ack, task }) => {
            // Workers freezes/terminates the isolate as soon as Response is returned, so
            // background follow-up work MUST be registered with ctx.wait_until.
            ctx.wait_until(task);
            into_worker_response(&ack)
        }
        Err(DispatchError::Verify(_)) => Response::error("invalid signature", 401),
        Err(DispatchError::Json(_)) => Response::error("invalid json", 400),
        Err(DispatchError::Handler(err)) => {
            let msg = (config.error_formatter)(&err.to_string());
            into_worker_response(&msg)
        }
    }
}

/// Convenience helper mounting a [`LocalRouter`] directly on a Cloudflare Workers endpoint.
pub async fn worker_router_endpoint<E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    router: &LocalRouter<E>,
) -> Result<Response>
where
    E: Display + 'static,
{
    worker_router_endpoint_with_config(verifier, ctx, req, &WorkerConfig::default(), router).await
}

/// Convenience helper mounting a [`LocalRouter`] with custom [`WorkerConfig`].
pub async fn worker_router_endpoint_with_config<E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    config: &WorkerConfig,
    router: &LocalRouter<E>,
) -> Result<Response>
where
    E: Display + 'static,
{
    worker_endpoint_with_config(verifier, ctx, req, config, |interaction| {
        router.dispatch(interaction)
    })
    .await
}

/// Handles an incoming Cloudflare Workers [`Request`] as a Discord HTTP Webhook Events endpoint
/// (`type: 0` PING and `type: 1` EVENT both return `204 No Content`).
pub async fn worker_webhook_events_endpoint<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    handler: F,
) -> Result<Response>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()> + 'static,
    E: Display,
{
    worker_webhook_events_endpoint_with_config(
        verifier,
        ctx,
        req,
        &WorkerConfig::default(),
        handler,
    )
    .await
}

/// Handles an incoming Cloudflare Workers [`Request`] as a Discord HTTP Webhook Events endpoint
/// with custom [`WorkerConfig`].
pub async fn worker_webhook_events_endpoint_with_config<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    ctx: &Context,
    req: Request,
    config: &WorkerConfig,
    handler: F,
) -> Result<Response>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()> + 'static,
    E: Display,
{
    let (sig_bytes, ts, raw_body) =
        match extract_and_read_signed_body(req, config.max_body_bytes).await? {
            Ok(parsed) => parsed,
            Err(resp) => return Ok(resp),
        };

    let result = match config.max_age_secs {
        Some(max_age) => {
            let now_unix = (Date::now().as_millis() / 1000) as i64;
            handle_webhook_event_with_max_age(
                verifier, &sig_bytes, &ts, &raw_body, now_unix, max_age, handler,
            )
            .await
        }
        None => handle_webhook_event_parsed(verifier, &sig_bytes, &ts, &raw_body, handler).await,
    };

    match result {
        Ok(WebhookEventOutcome::Pong | WebhookEventOutcome::Handled) => {
            Ok(Response::empty()?.with_status(204))
        }
        Ok(WebhookEventOutcome::Deferred(task)) => {
            ctx.wait_until(task);
            Ok(Response::empty()?.with_status(204))
        }
        Err(WebhookEventError::Verify(_)) => Response::error("invalid signature", 401),
        Err(WebhookEventError::Json(_) | WebhookEventError::MissingEventBody) => {
            Response::error("invalid webhook event payload", 400)
        }
        Err(WebhookEventError::Handler(_)) => Response::error("webhook event handler failed", 500),
    }
}

async fn extract_and_read_signed_body(
    mut req: Request,
    max_body_bytes: usize,
) -> Result<std::result::Result<([u8; 64], String, Vec<u8>), Response>> {
    // 1. Validate headers before reading the request body.
    let sig_opt = req.headers().get(HEADER_SIGNATURE)?;
    let ts_opt = req.headers().get(HEADER_TIMESTAMP)?;
    let Ok((sig_bytes, ts)) = Verifier::parse_headers(sig_opt.as_deref(), ts_opt.as_deref()) else {
        return Ok(Err(Response::error("invalid signature headers", 401)?));
    };
    let ts_owned = ts.to_owned();

    // 2. Fast-reject oversized Content-Length before buffering bytes.
    if let Some(len_str) = req.headers().get("content-length")?
        && let Ok(len) = len_str.parse::<usize>()
        && len > max_body_bytes
    {
        return Ok(Err(Response::error("payload too large", 413)?));
    }

    let raw_body = req.bytes().await?;
    if raw_body.len() > max_body_bytes {
        return Ok(Err(Response::error("payload too large", 413)?));
    }

    Ok(Ok((sig_bytes, ts_owned, raw_body)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use discord_http_core::model::FLAG_EPHEMERAL;

    #[test]
    fn worker_config_defaults_and_builders() {
        let default_cfg = WorkerConfig::default();
        assert_eq!(default_cfg.max_body_bytes, DEFAULT_MAX_BODY_BYTES);
        assert_eq!(default_cfg.max_age_secs, None);
        let default_err = (default_cfg.error_formatter)("oops");
        assert_eq!(default_err.kind, 4);
        assert_eq!(default_err.data.unwrap()["flags"], FLAG_EPHEMERAL);

        let custom_cfg = WorkerConfig::new()
            .with_max_body_bytes(4096)
            .with_max_age_secs(45)
            .with_error_formatter(|msg| {
                InteractionResponse::ephemeral_message(format!("worker-err: {msg}"))
            });
        assert_eq!(custom_cfg.max_body_bytes, 4096);
        assert_eq!(custom_cfg.max_age_secs, Some(45));
        let custom_err = (custom_cfg.error_formatter)("bad input");
        assert_eq!(custom_err.data.unwrap()["content"], "worker-err: bad input");
    }
}
