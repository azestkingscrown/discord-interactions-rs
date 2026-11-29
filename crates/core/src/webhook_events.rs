//! Discord HTTP Webhook Events support (`APPLICATION_AUTHORIZED`, `ENTITLEMENT_CREATE`, etc.).
//!
//! Webhook Events share the exact same Ed25519 signature verification headers and rules as
//! HTTP Interactions (`X-Signature-Ed25519` + `X-Signature-Timestamp`), but differ in protocol:
//! - `type: 0` (`PING`) must be acknowledged with **HTTP 204 No Content** (not `{"type": 1}`).
//! - `type: 1` (`EVENT`) delivers an event object and is acknowledged with **HTTP 204 No Content**.

use std::future::Future;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::model::Snowflake;
use crate::verify::{Verifier, VerifyError};

/// Top-level Discord Webhook Event envelope type (`0 = PING`, `1 = EVENT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WebhookEventKind {
    Ping,
    Event,
    Unknown(u8),
}

impl From<u8> for WebhookEventKind {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Ping,
            1 => Self::Event,
            other => Self::Unknown(other),
        }
    }
}

impl From<WebhookEventKind> for u8 {
    fn from(value: WebhookEventKind) -> Self {
        match value {
            WebhookEventKind::Ping => 0,
            WebhookEventKind::Event => 1,
            WebhookEventKind::Unknown(other) => other,
        }
    }
}

impl Serialize for WebhookEventKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for WebhookEventKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

/// Known Discord HTTP Webhook Event names with forward-compatible `Unknown(String)` fallback.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WebhookEventType {
    ApplicationAuthorized,
    ApplicationDeauthorized,
    EntitlementCreate,
    QuestUserEnrollment,
    Unknown(String),
}

impl WebhookEventType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::ApplicationAuthorized => "APPLICATION_AUTHORIZED",
            Self::ApplicationDeauthorized => "APPLICATION_DEAUTHORIZED",
            Self::EntitlementCreate => "ENTITLEMENT_CREATE",
            Self::QuestUserEnrollment => "QUEST_USER_ENROLLMENT",
            Self::Unknown(other) => other.as_str(),
        }
    }
}

impl From<String> for WebhookEventType {
    fn from(value: String) -> Self {
        match value.as_str() {
            "APPLICATION_AUTHORIZED" => Self::ApplicationAuthorized,
            "APPLICATION_DEAUTHORIZED" => Self::ApplicationDeauthorized,
            "ENTITLEMENT_CREATE" => Self::EntitlementCreate,
            "QUEST_USER_ENROLLMENT" => Self::QuestUserEnrollment,
            _ => Self::Unknown(value),
        }
    }
}

impl Serialize for WebhookEventType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WebhookEventType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

/// Inner event payload contained within a `type: 1` (`EVENT`) webhook delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookEventBody {
    #[serde(rename = "type")]
    pub kind: WebhookEventType,
    pub timestamp: String,
    pub data: Option<Value>,
}

/// Top-level Discord Webhook Event HTTP POST payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookEventEnvelope {
    pub version: u8,
    pub application_id: Snowflake,
    #[serde(rename = "type")]
    pub kind: WebhookEventKind,
    pub event: Option<WebhookEventBody>,
}

/// Result of dispatching a verified Discord HTTP Webhook Event.
pub enum WebhookEventOutcome<TaskFut> {
    /// Envelope was `type: 0` (`PING`) — adapter must respond `204 No Content`.
    Pong,
    /// Event was handled synchronously — adapter must respond `204 No Content`.
    Handled,
    /// Event scheduled asynchronous background work — adapter schedules `task` and responds `204 No Content`.
    Deferred(TaskFut),
}

/// Errors produced while verifying, parsing, or handling a Discord Webhook Event.
#[derive(Debug, thiserror::Error)]
pub enum WebhookEventError<E> {
    #[error(transparent)]
    Verify(#[from] VerifyError),
    #[error("failed to parse webhook event payload: {0}")]
    Json(#[from] serde_json::Error),
    #[error("webhook event envelope with type=1 is missing 'event' body")]
    MissingEventBody,
    #[error("webhook event handler failed: {0}")]
    Handler(E),
}

/// Verifies Ed25519 signature over raw bytes, auto-handles `type: 0` PING, and dispatches
/// `type: 1` events to `handler`.
pub async fn handle_webhook_event_parsed<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<WebhookEventOutcome<TaskFut>, WebhookEventError<E>>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
{
    verifier.verify_parsed(sig_bytes, timestamp, raw_body)?;
    dispatch_verified_webhook_event(raw_body, handler).await
}

/// Same as [`handle_webhook_event_parsed`], additionally enforcing a replay window of
/// `±max_age_secs` against the caller-supplied `now_unix` timestamp.
pub async fn handle_webhook_event_with_max_age<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    now_unix: i64,
    max_age_secs: u64,
    handler: F,
) -> Result<WebhookEventOutcome<TaskFut>, WebhookEventError<E>>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
{
    verifier.verify_with_max_age(sig_bytes, timestamp, raw_body, now_unix, max_age_secs)?;
    dispatch_verified_webhook_event(raw_body, handler).await
}

async fn dispatch_verified_webhook_event<F, Fut, TaskFut, E>(
    raw_body: &[u8],
    handler: F,
) -> Result<WebhookEventOutcome<TaskFut>, WebhookEventError<E>>
where
    F: FnOnce(WebhookEventEnvelope, WebhookEventBody) -> Fut,
    Fut: Future<Output = Result<WebhookEventOutcome<TaskFut>, E>>,
{
    let mut envelope: WebhookEventEnvelope = serde_json::from_slice(raw_body)?;
    if envelope.kind == WebhookEventKind::Ping {
        return Ok(WebhookEventOutcome::Pong);
    }

    let event = envelope
        .event
        .take()
        .ok_or(WebhookEventError::MissingEventBody)?;
    handler(envelope, event)
        .await
        .map_err(WebhookEventError::Handler)
}
