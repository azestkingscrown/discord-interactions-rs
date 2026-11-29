//! Optional compatibility bridge between `discord-http-core` and [`twilight_model`].
//!
//! Enabled via the `twilight-model` Cargo feature. Allows opting into Twilight's full Discord
//! schema while keeping the runtime-independent Ed25519 verifier and Axum/Workers/Lambda adapters.

use std::future::Future;

use twilight_model::application::interaction::{
    Interaction as TwilightInteraction, InteractionType as TwilightInteractionType,
};
use twilight_model::http::interaction::InteractionResponse as TwilightInteractionResponse;

use crate::model::{Interaction, InteractionResponse};
use crate::verify::Verifier;
use crate::{DispatchError, DispatchOutcome};

/// Converts a minimal [`Interaction`] into a full [`twilight_model::application::interaction::Interaction`].
pub fn to_twilight_interaction(
    interaction: &Interaction,
) -> Result<TwilightInteraction, serde_json::Error> {
    let raw = serde_json::to_vec(interaction)?;
    serde_json::from_slice(&raw)
}

/// Converts a [`twilight_model::http::interaction::InteractionResponse`] into [`InteractionResponse`].
pub fn from_twilight_response(
    response: &TwilightInteractionResponse,
) -> Result<InteractionResponse, serde_json::Error> {
    let raw = serde_json::to_vec(response)?;
    serde_json::from_slice(&raw)
}

/// Result returned by a Twilight-typed interaction handler.
pub enum TwilightDispatchOutcome<TaskFut> {
    Immediate(TwilightInteractionResponse),
    Deferred {
        ack: TwilightInteractionResponse,
        task: TaskFut,
    },
}

/// Verifies the Ed25519 signature over `raw_body`, deserializes directly into
/// [`twilight_model::application::interaction::Interaction`], automatically replies `PONG` to
/// `PING`, and converts the handler's [`twilight_model::http::interaction::InteractionResponse`]
/// into a standard [`DispatchOutcome`] usable by any adapter.
pub async fn handle_twilight_dispatch_parsed<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<DispatchOutcome<TaskFut>, DispatchError<E>>
where
    F: FnOnce(TwilightInteraction) -> Fut,
    Fut: Future<Output = Result<TwilightDispatchOutcome<TaskFut>, E>>,
{
    verifier.verify_parsed(sig_bytes, timestamp, raw_body)?;

    let interaction: TwilightInteraction = serde_json::from_slice(raw_body)?;
    if interaction.kind == TwilightInteractionType::Ping {
        return Ok(DispatchOutcome::Immediate(InteractionResponse::pong()));
    }

    match handler(interaction).await.map_err(DispatchError::Handler)? {
        TwilightDispatchOutcome::Immediate(resp) => {
            Ok(DispatchOutcome::Immediate(from_twilight_response(&resp)?))
        }
        TwilightDispatchOutcome::Deferred { ack, task } => Ok(DispatchOutcome::Deferred {
            ack: from_twilight_response(&ack)?,
            task,
        }),
    }
}
