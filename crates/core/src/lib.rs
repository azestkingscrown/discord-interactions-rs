//! Runtime-independent, WASM-ready core SDK for Discord HTTP Interactions.
//!
//! This crate intentionally avoids async runtime and HTTP client dependencies (`tokio`, `reqwest`,
//! `SystemTime::now()`), compiling directly to both native targets and `wasm32-unknown-unknown`.
//!
//! # Example
//! ```
//! use discord_http_core::model::InteractionResponse;
//! use discord_http_core::router::CustomIdPattern;
//!
//! let pattern = CustomIdPattern::template("poll:vote:{poll_id}:{choice}").unwrap();
//! let params = pattern.matches("poll:vote:42:yes").unwrap();
//! assert_eq!(params.get("poll_id"), Some("42"));
//! assert_eq!(params.get("choice"), Some("yes"));
//!
//! let ack = InteractionResponse::deferred_ephemeral();
//! assert_eq!(ack.kind, 5);
//! ```

#![forbid(unsafe_code)]

pub mod builders;
pub mod followup;
pub mod model;
pub mod multipart;
#[cfg(feature = "reqwest")]
pub mod reqwest_client;
pub mod router;
#[cfg(feature = "twilight-model")]
pub mod twilight_compat;
pub mod verify;
pub mod webhook_events;

use std::future::Future;

use model::{Interaction, InteractionResponse, InteractionType};
use verify::{Verifier, VerifyError};

/// Errors produced while verifying, decoding, or dispatching an incoming HTTP interaction.
#[derive(Debug, thiserror::Error)]
pub enum DispatchError<E> {
    #[error(transparent)]
    Verify(#[from] VerifyError),
    #[error("failed to parse interaction payload: {0}")]
    Json(#[from] serde_json::Error),
    #[error("interaction handler failed: {0}")]
    Handler(E),
}

/// Result of dispatching an interaction.
///
/// The core crate does not spawn background tasks directly; instead it returns
/// [`DispatchOutcome::Deferred`] so each runtime adapter can schedule `task` appropriately
/// (`tokio::spawn` in Axum, `ctx.wait_until` in Cloudflare Workers, etc.).
pub enum DispatchOutcome<TaskFut> {
    Immediate(InteractionResponse),
    Deferred {
        ack: InteractionResponse,
        task: TaskFut,
    },
}

impl<TaskFut> DispatchOutcome<TaskFut> {
    /// Creates an immediate interaction response outcome.
    pub fn immediate(response: InteractionResponse) -> Self {
        Self::Immediate(response)
    }

    /// Creates a deferred interaction outcome pairing the immediate ACK response with the
    /// background task to schedule in the runtime adapter.
    pub fn deferred(ack: InteractionResponse, task: TaskFut) -> Self {
        Self::Deferred { ack, task }
    }

    /// Transforms the deferred task future while leaving immediate responses unchanged.
    pub fn map_task<U>(self, f: impl FnOnce(TaskFut) -> U) -> DispatchOutcome<U> {
        match self {
            Self::Immediate(resp) => DispatchOutcome::Immediate(resp),
            Self::Deferred { ack, task } => DispatchOutcome::Deferred { ack, task: f(task) },
        }
    }
}

/// Verifies an already-parsed signature header, deserializes `raw_body`, automatically replies
/// `PONG` to `PING` interactions, and dispatches all other interactions to `handler`.
///
/// Intentionally omits `+ Send` bounds so both Tokio (Axum) and `!Send` WASM (Cloudflare Workers)
/// callers can invoke it directly.
pub async fn handle_dispatch_parsed<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<DispatchOutcome<TaskFut>, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
{
    verifier.verify_parsed(sig_bytes, timestamp, raw_body)?;
    dispatch_verified(raw_body, handler).await
}

/// Same as [`handle_dispatch_parsed`], additionally enforcing a replay window of `±max_age_secs`
/// against the caller-supplied `now_unix` timestamp.
pub async fn handle_dispatch_with_max_age<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    now_unix: i64,
    max_age_secs: u64,
    handler: F,
) -> Result<DispatchOutcome<TaskFut>, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
{
    verifier.verify_with_max_age(sig_bytes, timestamp, raw_body, now_unix, max_age_secs)?;
    dispatch_verified(raw_body, handler).await
}

async fn dispatch_verified<F, Fut, TaskFut, E>(
    raw_body: &[u8],
    handler: F,
) -> Result<DispatchOutcome<TaskFut>, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
{
    let interaction: Interaction = serde_json::from_slice(raw_body)?;
    if interaction.kind == InteractionType::Ping {
        return Ok(DispatchOutcome::Immediate(InteractionResponse::pong()));
    }

    handler(interaction).await.map_err(DispatchError::Handler)
}

/// Convenience helper for simple handlers that always return an immediate [`InteractionResponse`]
/// without needing a deferred background task type parameter.
pub async fn handle_raw<F, Fut, E>(
    verifier: &Verifier,
    signature: &str,
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<InteractionResponse, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<InteractionResponse, E>>,
{
    let (sig_bytes, ts) = Verifier::parse_headers(Some(signature), Some(timestamp))?;
    let outcome = handle_dispatch_parsed(
        verifier,
        &sig_bytes,
        ts,
        raw_body,
        |interaction| async move {
            let res = handler(interaction).await?;
            Ok::<_, E>(DispatchOutcome::<std::future::Ready<()>>::Immediate(res))
        },
    )
    .await?;

    match outcome {
        DispatchOutcome::Immediate(res) => Ok(res),
        DispatchOutcome::Deferred { ack, .. } => Ok(ack),
    }
}
