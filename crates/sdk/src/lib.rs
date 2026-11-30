//! Unified facade crate for the `discord-interactions-rs` ultralight Discord HTTP Interactions SDK.
//!
//! By default, only the runtime-independent, WASM-ready [`discord_http_core`] crate is enabled.
//! Enable runtime adapters via Cargo features:
//! - `axum`: Axum `MethodRouter` endpoint, auto-defer helper, and Webhook Events route
//! - `reqwest`: Enables standalone `ReqwestHttpClient` for Discord REST v10 follow-ups (works with `axum`, `lambda`, or standalone)
//! - `worker`: Cloudflare Workers WASM adapter + `WorkerHttpClient` + `WorkerSleeper`
//! - `lambda`: AWS Lambda (`lambda_http`) adapter + `DeferredOffloader`
//! - `twilight-model`: Optional compatibility bridge with `twilight-model`
//! - `fast`: Enables `ed25519-dalek/fast` precomputed tables

#![forbid(unsafe_code)]

pub use discord_http_core::*;

#[cfg(feature = "reqwest")]
pub use discord_http_core::reqwest_client::{ReqwestClientError, ReqwestHttpClient};

#[cfg(feature = "axum")]
pub use discord_http_axum as axum;

#[cfg(feature = "worker")]
pub use discord_http_worker as worker;

#[cfg(feature = "lambda")]
pub use discord_http_lambda as lambda;

/// Commonly used types re-exported for quick onboarding.
pub mod prelude {
    pub use crate::builders::{
        ActionRowBuilder, AllowedMentions, ButtonBuilder, ButtonStyle, ContainerBuilder,
        EmbedBuilder, Permissions, SectionBuilder, SelectDefaultValue, SelectDefaultValueKind,
        SelectMenuBuilder, SelectOption, SeparatorBuilder, TextDisplayBuilder,
    };
    pub use crate::followup::{
        AuthToken, EditMessagePayload, FollowupClient, FollowupMessagePayload, HttpClient,
        RetryConfig, Sleeper, UserAgent,
    };
    pub use crate::model::{
        AutocompleteChoice, CommandDefinition, CommandOptionDefinition, FLAG_EPHEMERAL,
        Interaction, InteractionContextType, InteractionResponse, InteractionType, Snowflake,
        TextInputBuilder, TextInputStyle,
    };
    pub use crate::multipart::FileAttachment;
    pub use crate::router::{
        CommandContext, ComponentContext, CustomIdPattern, GuardFlow, LocalRouter, ModalContext,
        Router, guard,
    };
    pub use crate::verify::Verifier;
    pub use crate::webhook_events::{
        WebhookEventBody, WebhookEventEnvelope, WebhookEventOutcome, WebhookEventType,
    };
    pub use crate::{DispatchError, DispatchOutcome};
}
