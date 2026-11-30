//! AWS Lambda (`lambda_http`) adapter for [`discord_http_core`].
//!
//! Because standard AWS Lambda freezes the execution environment immediately after returning an
//! HTTP response, background `tokio::spawn` tasks cannot reliably run after returning a Deferred
//! ACK (`type: 5` / `type: 6`). This adapter addresses that directly via:
//! - [`LambdaDeferredMode::AwaitBeforeResponse`] (default): awaits the deferred task (e.g., an
//!   SQS `SendMessage`, EventBridge `PutEvents`, or async `lambda:InvokeFunction` call taking a
//!   few milliseconds) before returning the `200 OK` Deferred ACK to Discord.
//! - [`DeferredOffloader`] + [`DeferredJob`]: a serializable abstraction for offloading long
//!   interaction tasks to external AWS workers.
//! - Transparent `application/json` and `multipart/form-data` (`Body::Binary`) response encoding,
//!   header pre-validation, body size limits, replay checks, and Webhook Events (`204 No Content`).

#![forbid(unsafe_code)]

use std::fmt::Display;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(feature = "reqwest")]
pub use discord_http_core::reqwest_client::{ReqwestClientError, ReqwestHttpClient};

use discord_http_core::followup::Sleeper;
use discord_http_core::model::{Interaction, InteractionResponse, Snowflake};
use discord_http_core::router::Router as InteractionRouter;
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
use http::header::CONTENT_TYPE;
use lambda_http::{Body, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;

type ErrorFormatter = Arc<dyn Fn(&str) -> InteractionResponse + Send + Sync>;

/// Tokio-backed [`Sleeper`] for [`discord_http_core::followup::FollowupClient::with_retry`] on AWS Lambda.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    async fn sleep_ms(&self, millis: u64) {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

/// How [`handle_lambda_interaction_with_config`] handles [`DispatchOutcome::Deferred`] tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LambdaDeferredMode {
    /// Awaits `task` before returning the HTTP `200 OK` Deferred ACK.
    ///
    /// Recommended when `task` performs a fast enqueue to SQS, EventBridge, or an asynchronous
    /// worker Lambda (ensuring the enqueue completes before Lambda freezes the execution sandbox).
    #[default]
    AwaitBeforeResponse,
    /// Drops `task` and returns `ack` immediately (use when external offloading already completed
    /// inside the handler before returning `DispatchOutcome::Deferred`).
    AckOnly,
}

/// Configuration options for AWS Lambda Discord HTTP Interactions and Webhook Events handlers.
#[derive(Clone)]
pub struct LambdaConfig {
    /// Maximum allowed HTTP request body size in bytes (default: 1 MiB).
    pub max_body_bytes: usize,
    /// Optional replay protection window (`±max_age_secs` against system UNIX time).
    pub max_age_secs: Option<u64>,
    /// Execution policy for [`DispatchOutcome::Deferred`] tasks on AWS Lambda.
    pub deferred_mode: LambdaDeferredMode,
    error_formatter: ErrorFormatter,
}

impl Default for LambdaConfig {
    fn default() -> Self {
        Self {
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_age_secs: None,
            deferred_mode: LambdaDeferredMode::AwaitBeforeResponse,
            error_formatter: Arc::new(|err| {
                InteractionResponse::ephemeral_message(format!(
                    "An error occurred while processing your request: {err}"
                ))
            }),
        }
    }
}

impl LambdaConfig {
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

    pub fn with_deferred_mode(mut self, mode: LambdaDeferredMode) -> Self {
        self.deferred_mode = mode;
        self
    }

    pub fn with_error_formatter<F>(mut self, formatter: F) -> Self
    where
        F: Fn(&str) -> InteractionResponse + Send + Sync + 'static,
    {
        self.error_formatter = Arc::new(formatter);
        self
    }
}

/// Serializable job envelope for offloading long-running deferred Discord interaction work to
/// AWS SQS, EventBridge, SNS, or an async worker Lambda.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredJob {
    pub interaction_id: Snowflake,
    pub application_id: Snowflake,
    pub interaction_token: String,
    pub payload: Value,
}

impl DeferredJob {
    pub fn from_interaction(interaction: &Interaction, payload: Value) -> Self {
        Self {
            interaction_id: interaction.id,
            application_id: interaction.application_id,
            interaction_token: interaction.token.clone(),
            payload,
        }
    }
}

/// Abstraction for offloading [`DeferredJob`] payloads to an external AWS queue/worker.
pub trait DeferredOffloader {
    type Error: std::error::Error + Send + Sync + 'static;

    fn offload(&self, job: DeferredJob) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Encodes an [`InteractionResponse`] into a `lambda_http::Response<Body>` (`application/json`
/// or `multipart/form-data` as `Body::Binary`).
pub fn into_lambda_response(res: &InteractionResponse) -> Response<Body> {
    match res.to_http_body() {
        Ok(encoded) => {
            let body = if encoded.content_type.starts_with("application/json") {
                match String::from_utf8(encoded.body) {
                    Ok(text) => Body::Text(text),
                    Err(e) => Body::Binary(e.into_bytes()),
                }
            } else {
                Body::Binary(encoded.body)
            };
            Response::builder()
                .status(200)
                .header(CONTENT_TYPE, encoded.content_type)
                .body(body)
                .expect("valid HTTP 200 response")
        }
        Err(_) => text_response(500, "failed to encode interaction response"),
    }
}

/// Handles an incoming AWS Lambda HTTP [`Request`] as a Discord HTTP Interaction endpoint.
pub async fn handle_lambda_interaction<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    req: Request,
    handler: F,
) -> Response<Body>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()>,
    E: Display,
{
    handle_lambda_interaction_with_config(verifier, &LambdaConfig::default(), req, handler).await
}

/// Handles an incoming AWS Lambda HTTP [`Request`] with custom [`LambdaConfig`].
pub async fn handle_lambda_interaction_with_config<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    config: &LambdaConfig,
    req: Request,
    handler: F,
) -> Response<Body>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()>,
    E: Display,
{
    let SignedBody {
        sig_bytes,
        ts,
        raw_body,
    } = match extract_signed_body(&req, config.max_body_bytes) {
        Ok(parsed) => parsed,
        Err(resp) => return *resp,
    };

    let dispatch_result = match config.max_age_secs {
        Some(max_age) => {
            handle_dispatch_with_max_age(
                verifier,
                &sig_bytes,
                &ts,
                raw_body,
                current_unix_secs(),
                max_age,
                handler,
            )
            .await
        }
        None => handle_dispatch_parsed(verifier, &sig_bytes, &ts, raw_body, handler).await,
    };

    match dispatch_result {
        Ok(DispatchOutcome::Immediate(res)) => into_lambda_response(&res),
        Ok(DispatchOutcome::Deferred { ack, task }) => {
            match config.deferred_mode {
                LambdaDeferredMode::AwaitBeforeResponse => task.await,
                LambdaDeferredMode::AckOnly => drop(task),
            }
            into_lambda_response(&ack)
        }
        Err(DispatchError::Verify(_)) => text_response(401, "invalid signature"),
        Err(DispatchError::Json(_)) => text_response(400, "invalid json"),
        Err(DispatchError::Handler(err)) => {
            let msg = (config.error_formatter)(&err.to_string());
            into_lambda_response(&msg)
        }
    }
}

/// Convenience helper dispatching an AWS Lambda HTTP [`Request`] through a
/// [`discord_http_core::router::Router`].
pub async fn handle_lambda_router<E>(
    verifier: &Verifier,
    req: Request,
    router: &InteractionRouter<E>,
) -> Response<Body>
where
    E: Display + 'static,
{
    handle_lambda_router_with_config(verifier, &LambdaConfig::default(), req, router).await
}

/// Convenience helper dispatching an AWS Lambda HTTP [`Request`] through a
/// [`discord_http_core::router::Router`] with custom [`LambdaConfig`].
pub async fn handle_lambda_router_with_config<E>(
    verifier: &Verifier,
    config: &LambdaConfig,
    req: Request,
    router: &InteractionRouter<E>,
) -> Response<Body>
where
    E: Display + 'static,
{
    handle_lambda_interaction_with_config(verifier, config, req, |interaction| {
        router.dispatch(interaction)
    })
    .await
}

/// Handles an incoming AWS Lambda HTTP [`Request`] as a Discord HTTP Webhook Events endpoint
/// (`204 No Content`).
pub async fn handle_lambda_webhook_event<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    req: Request,
    handler: F,
) -> Response<Body>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()>,
    E: Display,
{
    handle_lambda_webhook_event_with_config(verifier, &LambdaConfig::default(), req, handler).await
}

/// Handles an incoming AWS Lambda HTTP [`Request`] as a Discord HTTP Webhook Events endpoint
/// with custom [`LambdaConfig`].
pub async fn handle_lambda_webhook_event_with_config<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    config: &LambdaConfig,
    req: Request,
    handler: F,
) -> Response<Body>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()>,
    E: Display,
{
    let SignedBody {
        sig_bytes,
        ts,
        raw_body,
    } = match extract_signed_body(&req, config.max_body_bytes) {
        Ok(parsed) => parsed,
        Err(resp) => return *resp,
    };

    let result = match config.max_age_secs {
        Some(max_age) => {
            handle_webhook_event_with_max_age(
                verifier,
                &sig_bytes,
                &ts,
                raw_body,
                current_unix_secs(),
                max_age,
                handler,
            )
            .await
        }
        None => handle_webhook_event_parsed(verifier, &sig_bytes, &ts, raw_body, handler).await,
    };

    match result {
        Ok(WebhookEventOutcome::Pong | WebhookEventOutcome::Handled) => empty_response(204),
        Ok(WebhookEventOutcome::Deferred(task)) => {
            match config.deferred_mode {
                LambdaDeferredMode::AwaitBeforeResponse => task.await,
                LambdaDeferredMode::AckOnly => drop(task),
            }
            empty_response(204)
        }
        Err(WebhookEventError::Verify(_)) => text_response(401, "invalid signature"),
        Err(WebhookEventError::Json(_) | WebhookEventError::MissingEventBody) => {
            text_response(400, "invalid webhook event payload")
        }
        Err(WebhookEventError::Handler(_)) => text_response(500, "webhook event handler failed"),
    }
}

struct SignedBody<'a> {
    sig_bytes: [u8; 64],
    ts: String,
    raw_body: &'a [u8],
}

fn extract_signed_body(
    req: &Request,
    max_body_bytes: usize,
) -> Result<SignedBody<'_>, Box<Response<Body>>> {
    let headers = req.headers();
    let sig = headers.get(HEADER_SIGNATURE).and_then(|v| v.to_str().ok());
    let ts = headers.get(HEADER_TIMESTAMP).and_then(|v| v.to_str().ok());

    let Ok((sig_bytes, ts)) = Verifier::parse_headers(sig, ts) else {
        return Err(Box::new(text_response(401, "invalid signature headers")));
    };
    let ts_owned = ts.to_owned();

    let raw_body: &[u8] = match req.body() {
        Body::Empty => &[],
        Body::Text(s) => s.as_bytes(),
        Body::Binary(b) => b.as_slice(),
        _ => {
            return Err(Box::new(text_response(
                400,
                "unsupported lambda request body",
            )));
        }
    };

    if raw_body.len() > max_body_bytes {
        return Err(Box::new(text_response(413, "payload too large")));
    }

    Ok(SignedBody {
        sig_bytes,
        ts: ts_owned,
        raw_body,
    })
}

fn text_response(status: u16, msg: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::Text(msg.to_owned()))
        .expect("valid HTTP response")
}

fn empty_response(status: u16) -> Response<Body> {
    Response::builder()
        .status(status)
        .body(Body::Empty)
        .expect("valid HTTP empty response")
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
