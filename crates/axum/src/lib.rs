//! Axum HTTP endpoint adapter for [`discord_http_core`].
//!
//! Features:
//! - Validates `X-Signature-Ed25519` and `X-Signature-Timestamp` headers **before** reading the
//!   request body (`401 Unauthorized`).
//! - Enforces a configurable maximum body size (default 1 MiB -> `413 Payload Too Large`).
//! - Encodes responses transparently as `application/json` or `multipart/form-data` (when files
//!   are attached via [`InteractionResponse::with_file`]).
//! - Schedules deferred background tasks with `tokio::spawn` and provides [`auto_defer_with_timeout`] to race
//!   against Discord's 3-second deadline without losing in-flight work.
//! - Provides [`webhook_events_route`] for Discord HTTP Webhook Events (`204 No Content`).

#![forbid(unsafe_code)]

#[cfg(feature = "reqwest")]
pub mod client;

#[cfg(feature = "reqwest")]
pub use client::{ReqwestClientError, ReqwestHttpClient};

use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
#[cfg(feature = "reqwest")]
use discord_http_core::followup::FollowupClient;
use discord_http_core::followup::{EditMessagePayload, Sleeper};
#[cfg(feature = "reqwest")]
use discord_http_core::model::Snowflake;
use discord_http_core::model::{
    FLAG_IS_COMPONENTS_V2, FLAG_SUPPRESS_EMBEDS, Interaction, InteractionResponse,
};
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
use http_body_util::LengthLimitError;

/// Default auto-defer threshold (1,800 ms), leaving 1,200 ms of real-world internet/proxy RTT
/// headroom before Discord's strict 3-second initial response timeout.
pub const DEFAULT_AUTO_DEFER_MS: u64 = 1_800;

type ErrorFormatter = Arc<dyn Fn(&str) -> InteractionResponse + Send + Sync>;

/// Tokio-backed [`Sleeper`] for [`FollowupClient::with_retry`].
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    async fn sleep_ms(&self, millis: u64) {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

/// Configuration options for Axum Discord HTTP Interactions and Webhook Events endpoints.
#[derive(Clone)]
pub struct AxumConfig {
    /// Maximum allowed HTTP request body size in bytes (default: 1 MiB).
    pub max_body_bytes: usize,
    /// Optional replay protection window (`±max_age_secs` against system UNIX time).
    pub max_age_secs: Option<u64>,
    error_formatter: ErrorFormatter,
}

impl Default for AxumConfig {
    fn default() -> Self {
        Self {
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_age_secs: None,
            error_formatter: Arc::new(|err| {
                InteractionResponse::ephemeral_message(format!(
                    "An error occurred while processing your request: {err}"
                ))
            }),
        }
    }
}

impl AxumConfig {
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
        F: Fn(&str) -> InteractionResponse + Send + Sync + 'static,
    {
        self.error_formatter = Arc::new(formatter);
        self
    }
}

/// Encodes an [`InteractionResponse`] into an Axum HTTP `200 OK` [`Response`] using either
/// `application/json` or `multipart/form-data` (when files are attached).
pub fn into_axum_response(res: &InteractionResponse) -> Response {
    match res.to_http_body() {
        Ok(encoded) => {
            let ct = HeaderValue::from_str(&encoded.content_type)
                .unwrap_or_else(|_| HeaderValue::from_static("application/json"));
            (StatusCode::OK, [(CONTENT_TYPE, ct)], encoded.body).into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to encode interaction response",
        )
            .into_response(),
    }
}

/// Builds a POST [`MethodRouter`] that can be mounted directly on an [`axum::Router`].
///
/// # Example
/// ```no_run
/// use discord_http_axum::interactions_route;
/// use discord_http_core::{DispatchOutcome, model::InteractionResponse, verify::Verifier};
///
/// let verifier = Verifier::from_hex(&"00".repeat(32)).unwrap();
/// let app = axum::Router::new().route(
///     "/interactions",
///     interactions_route(verifier, |_interaction| async {
///         Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
///             InteractionResponse::channel_message("Pong!"),
///         ))
///     }),
/// );
/// # let _ = app;
/// ```
pub fn interactions_route<F, Fut, TaskFut, E>(verifier: Verifier, handler: F) -> MethodRouter
where
    F: Fn(Interaction) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
    TaskFut: Future<Output = ()> + Send + 'static,
    E: Display + Send + 'static,
{
    interactions_route_with_config(verifier, AxumConfig::default(), handler)
}

/// Builds a POST [`MethodRouter`] with custom [`AxumConfig`].
pub fn interactions_route_with_config<F, Fut, TaskFut, E>(
    verifier: Verifier,
    config: AxumConfig,
    handler: F,
) -> MethodRouter
where
    F: Fn(Interaction) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
    TaskFut: Future<Output = ()> + Send + 'static,
    E: Display + Send + 'static,
{
    post(move |headers: HeaderMap, body: Body| {
        let verifier = verifier.clone();
        let config = config.clone();
        let handler = handler.clone();
        async move {
            let SignedBody {
                sig_bytes,
                ts,
                raw_body,
            } = match extract_and_read_signed_body(&headers, body, config.max_body_bytes).await {
                Ok(parsed) => parsed,
                Err(resp) => return *resp,
            };

            let dispatch_result = match config.max_age_secs {
                Some(max_age) => {
                    handle_dispatch_with_max_age(
                        &verifier,
                        &sig_bytes,
                        &ts,
                        &raw_body,
                        current_unix_secs(),
                        max_age,
                        handler,
                    )
                    .await
                }
                None => {
                    handle_dispatch_parsed(&verifier, &sig_bytes, &ts, &raw_body, handler).await
                }
            };

            match dispatch_result {
                Ok(DispatchOutcome::Immediate(res)) => into_axum_response(&res),
                Ok(DispatchOutcome::Deferred { ack, task }) => {
                    tokio::spawn(task);
                    into_axum_response(&ack)
                }
                Err(DispatchError::Verify(_)) => {
                    (StatusCode::UNAUTHORIZED, "invalid signature").into_response()
                }
                Err(DispatchError::Json(_)) => {
                    (StatusCode::BAD_REQUEST, "invalid json").into_response()
                }
                // Return 200 OK + ephemeral message instead of HTTP 500 so Discord renders an
                // informative reply rather than "The application did not respond".
                Err(DispatchError::Handler(err)) => {
                    let msg = (config.error_formatter)(&err.to_string());
                    into_axum_response(&msg)
                }
            }
        }
    })
}

/// Convenience helper mounting a [`discord_http_core::router::Router`] directly as an Axum
/// [`MethodRouter`].
pub fn interactions_router<E>(verifier: Verifier, router: Arc<InteractionRouter<E>>) -> MethodRouter
where
    E: Display + Send + Sync + 'static,
{
    interactions_router_with_config(verifier, AxumConfig::default(), router)
}

/// Convenience helper mounting a [`discord_http_core::router::Router`] with custom [`AxumConfig`].
pub fn interactions_router_with_config<E>(
    verifier: Verifier,
    config: AxumConfig,
    router: Arc<InteractionRouter<E>>,
) -> MethodRouter
where
    E: Display + Send + Sync + 'static,
{
    interactions_route_with_config(verifier, config, move |interaction| {
        let router = Arc::clone(&router);
        async move { router.dispatch(interaction).await }
    })
}

/// Builds a POST [`MethodRouter`] for Discord HTTP Webhook Events (`APPLICATION_AUTHORIZED`,
/// `ENTITLEMENT_CREATE`, etc.).
///
/// Automatically responds with **HTTP 204 No Content** for `type: 0` PING and handled `type: 1`
/// events.
pub fn webhook_events_route<F, Fut, TaskFut, E>(verifier: Verifier, handler: F) -> MethodRouter
where
    F: Fn(WebhookEventEnvelope, WebhookEventBody) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>> + Send + 'static,
    TaskFut: Future<Output = ()> + Send + 'static,
    E: Display + Send + 'static,
{
    webhook_events_route_with_config(verifier, AxumConfig::default(), handler)
}

/// Builds a POST [`MethodRouter`] for Discord HTTP Webhook Events with custom [`AxumConfig`].
pub fn webhook_events_route_with_config<F, Fut, TaskFut, E>(
    verifier: Verifier,
    config: AxumConfig,
    handler: F,
) -> MethodRouter
where
    F: Fn(WebhookEventEnvelope, WebhookEventBody) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>> + Send + 'static,
    TaskFut: Future<Output = ()> + Send + 'static,
    E: Display + Send + 'static,
{
    post(move |headers: HeaderMap, body: Body| {
        let verifier = verifier.clone();
        let config = config.clone();
        let handler = handler.clone();
        async move {
            let SignedBody {
                sig_bytes,
                ts,
                raw_body,
            } = match extract_and_read_signed_body(&headers, body, config.max_body_bytes).await {
                Ok(parsed) => parsed,
                Err(resp) => return *resp,
            };

            let result = match config.max_age_secs {
                Some(max_age) => {
                    handle_webhook_event_with_max_age(
                        &verifier,
                        &sig_bytes,
                        &ts,
                        &raw_body,
                        current_unix_secs(),
                        max_age,
                        handler,
                    )
                    .await
                }
                None => {
                    handle_webhook_event_parsed(&verifier, &sig_bytes, &ts, &raw_body, handler)
                        .await
                }
            };

            match result {
                Ok(WebhookEventOutcome::Pong | WebhookEventOutcome::Handled) => {
                    StatusCode::NO_CONTENT.into_response()
                }
                Ok(WebhookEventOutcome::Deferred(task)) => {
                    tokio::spawn(task);
                    StatusCode::NO_CONTENT.into_response()
                }
                Err(WebhookEventError::Verify(_)) => {
                    (StatusCode::UNAUTHORIZED, "invalid signature").into_response()
                }
                Err(WebhookEventError::Json(_) | WebhookEventError::MissingEventBody) => {
                    (StatusCode::BAD_REQUEST, "invalid webhook event payload").into_response()
                }
                Err(WebhookEventError::Handler(_)) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "webhook event handler failed",
                )
                    .into_response(),
            }
        }
    })
}

/// Races `work` against `timeout` (e.g. 2.5 seconds).
///
/// - If `work` finishes before `timeout`, returns [`DispatchOutcome::Immediate`] directly with no
///   extra HTTP round-trip.
/// - If `timeout` elapses first, returns [`DispatchOutcome::Deferred`] with `ack` and moves the
///   **already-in-flight** `work` future into the deferred task so progress is not lost, passing
///   its eventual result to `on_deferred_complete`.
pub async fn auto_defer_with_timeout<WorkFut, FinishFn, FinishFut, E>(
    timeout: Duration,
    ack: InteractionResponse,
    work: WorkFut,
    on_deferred_complete: FinishFn,
) -> Result<DispatchOutcome<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>, E>
where
    WorkFut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    FinishFn: FnOnce(Result<InteractionResponse, E>) -> FinishFut + Send + 'static,
    FinishFut: Future<Output = ()> + Send + 'static,
    E: Send + 'static,
{
    let mut pinned = Box::pin(work);
    tokio::select! {
        biased;
        res = &mut pinned => res.map(DispatchOutcome::Immediate),
        () = tokio::time::sleep(timeout) => {
            let task: Pin<Box<dyn Future<Output = ()> + Send + 'static>> = Box::pin(async move {
                let result = pinned.await;
                on_deferred_complete(result).await;
            });
            Ok(DispatchOutcome::Deferred { ack, task })
        }
    }
}

/// Convenience wrapper around [`auto_defer_with_timeout`] using a [`ReqwestHttpClient`]
/// [`FollowupClient`] that automatically edits `@original` (including attached files) if the
/// deadline is exceeded.
#[cfg(feature = "reqwest")]
pub async fn auto_defer_with_followup<WorkFut, E>(
    timeout: Duration,
    ack: InteractionResponse,
    application_id: Snowflake,
    interaction_token: String,
    followup: Arc<FollowupClient<ReqwestHttpClient>>,
    work: WorkFut,
) -> Result<DispatchOutcome<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>, E>
where
    WorkFut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    E: Display + Send + 'static,
{
    auto_defer_with_timeout(timeout, ack, work, move |result| async move {
        match result {
            Ok(resp) => {
                let payload = response_to_edit_payload(&resp);
                if resp.files.is_empty() {
                    let _ = followup
                        .edit_original_response(application_id, &interaction_token, &payload)
                        .await;
                } else {
                    let _ = followup
                        .edit_original_response_with_files(
                            application_id,
                            &interaction_token,
                            &payload,
                            &resp.files,
                        )
                        .await;
                }
            }
            Err(err) => {
                let payload = EditMessagePayload::content(format!(
                    "An error occurred while processing your request: {err}"
                ));
                let _ = followup
                    .edit_original_response(application_id, &interaction_token, &payload)
                    .await;
            }
        }
    })
    .await
}

/// Same as [`auto_defer_with_followup`], accepting a rate-limit-retrying
/// [`FollowupClient<ReqwestHttpClient, TokioSleeper>`].
#[cfg(feature = "reqwest")]
pub async fn auto_defer_with_retrying_followup<WorkFut, E>(
    timeout: Duration,
    ack: InteractionResponse,
    application_id: Snowflake,
    interaction_token: String,
    followup: Arc<FollowupClient<ReqwestHttpClient, TokioSleeper>>,
    work: WorkFut,
) -> Result<DispatchOutcome<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>, E>
where
    WorkFut: Future<Output = Result<InteractionResponse, E>> + Send + 'static,
    E: Display + Send + 'static,
{
    auto_defer_with_timeout(timeout, ack, work, move |result| async move {
        match result {
            Ok(resp) => {
                let payload = response_to_edit_payload(&resp);
                if resp.files.is_empty() {
                    let _ = followup
                        .edit_original_response(application_id, &interaction_token, &payload)
                        .await;
                } else {
                    let _ = followup
                        .edit_original_response_with_files(
                            application_id,
                            &interaction_token,
                            &payload,
                            &resp.files,
                        )
                        .await;
                }
            }
            Err(err) => {
                let payload = EditMessagePayload::content(format!(
                    "An error occurred while processing your request: {err}"
                ));
                let _ = followup
                    .edit_original_response(application_id, &interaction_token, &payload)
                    .await;
            }
        }
    })
    .await
}

/// Converts an [`InteractionResponse`] into an [`EditMessagePayload`] for webhook follow-up edits.
///
/// Only flags accepted by Discord's `PATCH /webhooks/{id}/{token}/messages/@original` endpoint
/// (`FLAG_SUPPRESS_EMBEDS`, `FLAG_IS_COMPONENTS_V2`) are preserved; immutable flags such as
/// `FLAG_EPHEMERAL` are stripped automatically because Discord fixes ephemeral visibility at the
/// initial `type: 5` ACK step.
pub fn response_to_edit_payload(resp: &InteractionResponse) -> EditMessagePayload {
    const EDITABLE_FLAGS_MASK: u64 = FLAG_SUPPRESS_EMBEDS | FLAG_IS_COMPONENTS_V2;

    let mut payload = EditMessagePayload::default();
    if let Some(obj) = resp.data.as_ref().and_then(|v| v.as_object()) {
        if let Some(content) = obj.get("content").and_then(|v| v.as_str()) {
            payload.content = Some(content.to_owned());
        }
        if let Some(embeds) = obj.get("embeds").and_then(|v| v.as_array()) {
            payload.embeds = Some(embeds.clone());
        }
        if let Some(components) = obj.get("components").and_then(|v| v.as_array()) {
            payload.components = Some(components.clone());
        }
        if let Some(allowed) = obj.get("allowed_mentions") {
            payload.allowed_mentions = Some(allowed.clone());
        }
        if let Some(flags) = obj.get("flags").and_then(|v| v.as_u64()) {
            let editable = flags & EDITABLE_FLAGS_MASK;
            if editable != 0 {
                payload.flags = Some(editable);
            }
        }
    }
    payload
}

struct SignedBody {
    sig_bytes: [u8; 64],
    ts: String,
    raw_body: axum::body::Bytes,
}

async fn extract_and_read_signed_body(
    headers: &HeaderMap,
    body: Body,
    max_body_bytes: usize,
) -> Result<SignedBody, Box<Response>> {
    // 1. Validate headers BEFORE reading any bytes from the request body.
    let sig = headers.get(HEADER_SIGNATURE).and_then(|v| v.to_str().ok());
    let ts = headers.get(HEADER_TIMESTAMP).and_then(|v| v.to_str().ok());

    let Ok((sig_bytes, ts)) = Verifier::parse_headers(sig, ts) else {
        return Err(Box::new(
            (StatusCode::UNAUTHORIZED, "invalid signature headers").into_response(),
        ));
    };
    let ts_owned = ts.to_owned();

    // 2. Fast-reject oversized bodies advertised via Content-Length before allocation.
    if let Some(len) = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        && len > max_body_bytes
    {
        return Err(Box::new(
            (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response(),
        ));
    }

    // 3. Stream body with strict byte cap (enforced even for chunked transfer encoding).
    let raw_body = match to_bytes(body, max_body_bytes).await {
        Ok(bytes) => bytes,
        Err(err) => {
            if std::error::Error::source(&err).is_some_and(|src| src.is::<LengthLimitError>()) {
                return Err(Box::new(
                    (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response(),
                ));
            }
            return Err(Box::new(
                (StatusCode::BAD_REQUEST, "failed to read request body").into_response(),
            ));
        }
    };

    Ok(SignedBody {
        sig_bytes,
        ts: ts_owned,
        raw_body,
    })
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
