//! Runtime-agnostic Discord HTTP Follow-up, Webhook Edit, File Upload, Rate-Limit Retry, and
//! Command Registration client.
//!
//! The [`HttpClient`] and [`Sleeper`] traits intentionally omit `+ Send` so both native clients
//! (e.g. `reqwest` + `tokio::time::sleep`) and `!Send` WASM clients (e.g. `worker::Fetch` +
//! `worker::Delay` on Cloudflare Workers) can implement them seamlessly.

use std::fmt;
use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::{CommandDefinition, FLAG_EPHEMERAL, Interaction, Snowflake};
use crate::multipart::{FileAttachment, encode_multipart, inject_attachment_metadata};

/// Pinned Discord REST API v10 base URL.
pub const DISCORD_API_BASE_URL: &str = "https://discord.com/api/v10";

/// HTTP methods used by Discord REST calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Patch => "PATCH",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

/// Outgoing HTTP request produced by [`FollowupClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// HTTP response returned by an [`HttpClient`] implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Looks up the first response header matching `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Runtime-independent HTTP transport abstraction.
///
/// Implementations on native targets (such as `reqwest::Client`) automatically yield `Send`
/// futures, while implementations on `wasm32-unknown-unknown` (such as `worker::Fetch`) can be
/// `!Send`.
pub trait HttpClient {
    type Error: std::error::Error + 'static;

    fn execute(
        &self,
        request: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, Self::Error>>;
}

/// Runtime-independent async timer abstraction used by [`FollowupClient`] for `429` rate-limit
/// backoff retries.
pub trait Sleeper {
    fn sleep_ms(&self, millis: u64) -> impl Future<Output = ()>;
}

/// Default no-op sleeper used when rate-limit retries are disabled (`max_retries = 0`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopSleeper;

impl Sleeper for NoopSleeper {
    async fn sleep_ms(&self, _millis: u64) {}
}

/// Configuration for automatic Discord `429 Too Many Requests` retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryConfig {
    /// Maximum number of retries after an initial `429` response (default: `3`).
    pub max_retries: u8,
    /// Upper bound in milliseconds we are willing to wait for a single `retry_after` window
    /// (default: `10_000` ms). Longer windows fail immediately with [`FollowupError::Api`].
    pub max_retry_after_ms: u64,
    /// Fallback backoff if Discord returns `429` without a parseable `retry_after` value.
    pub default_retry_after_ms: u64,
}

impl RetryConfig {
    pub const fn disabled() -> Self {
        Self {
            max_retries: 0,
            max_retry_after_ms: 0,
            default_retry_after_ms: 0,
        }
    }
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            max_retry_after_ms: 10_000,
            default_retry_after_ms: 1_000,
        }
    }
}

/// Validated `User-Agent: DiscordBot (<url>, <version>)` header value required by Discord REST API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAgent(String);

impl UserAgent {
    /// Builds a Discord-compliant `DiscordBot (<url>, <version>)` User-Agent header.
    pub fn new(url: &str, version: &str) -> Result<Self, FollowupError<std::convert::Infallible>> {
        let url = url.trim();
        let version = version.trim();
        if url.is_empty()
            || version.is_empty()
            || url.contains(['\r', '\n'])
            || version.contains(['\r', '\n'])
        {
            return Err(FollowupError::InvalidUserAgent);
        }
        Ok(Self(format!("DiscordBot ({url}, {version})")))
    }

    /// Default User-Agent identifying this SDK and package version.
    pub fn default_sdk() -> Self {
        Self(format!(
            "DiscordBot (https://github.com/azestkingscrown/discord-interactions-rs, {})",
            env!("CARGO_PKG_VERSION")
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Authorization token used for Discord Application Command registration APIs.
///
/// Interaction webhook follow-up / edit calls do **not** require an `AuthToken`.
#[derive(Clone, PartialEq, Eq)]
pub enum AuthToken {
    Bot(String),
    Bearer(String),
}

impl AuthToken {
    pub fn header_value(&self) -> String {
        match self {
            Self::Bot(token) => format!("Bot {token}"),
            Self::Bearer(token) => format!("Bearer {token}"),
        }
    }
}

impl fmt::Debug for AuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bot(_) => f.write_str("AuthToken::Bot(<redacted>)"),
            Self::Bearer(_) => f.write_str("AuthToken::Bearer(<redacted>)"),
        }
    }
}

/// Errors produced by [`FollowupClient`].
#[derive(Debug, thiserror::Error)]
pub enum FollowupError<E> {
    #[error("invalid DiscordBot User-Agent url or version")]
    InvalidUserAgent,
    #[error("invalid interaction token")]
    InvalidInteractionToken,
    #[error("interaction token expired (expired at {expires_at_unix}, now {now_unix})")]
    TokenExpired { expires_at_unix: i64, now_unix: i64 },
    #[error("failed to serialize request payload: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("failed to deserialize response payload: {0}")]
    Deserialize(#[source] serde_json::Error),
    #[error("http transport failed: {0}")]
    Transport(#[source] E),
    #[error("discord api returned HTTP {status}: {body}")]
    Api {
        status: u16,
        body: String,
        retry_after_ms: Option<u64>,
    },
}

/// JSON payload for editing the original interaction response or a follow-up message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EditMessagePayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embeds: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_mentions: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<Value>,
}

impl EditMessagePayload {
    pub fn content(content: impl Into<String>) -> Self {
        Self {
            content: Some(content.into()),
            ..Self::default()
        }
    }

    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn with_embeds(mut self, embeds: Vec<Value>) -> Self {
        self.embeds = Some(embeds);
        self
    }

    pub fn with_components(mut self, components: Vec<Value>) -> Self {
        self.components = Some(components);
        self
    }

    pub fn with_allowed_mentions(mut self, allowed_mentions: Value) -> Self {
        self.allowed_mentions = Some(allowed_mentions);
        self
    }

    pub fn with_flags(mut self, flags: u64) -> Self {
        self.flags = Some(self.flags.unwrap_or(0) | flags);
        self
    }

    pub fn with_poll(mut self, poll: Value) -> Self {
        self.poll = Some(poll);
        self
    }
}

/// JSON payload for creating a new follow-up message (`POST /webhooks/{id}/{token}`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FollowupMessagePayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embeds: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_mentions: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<Value>,
}

impl FollowupMessagePayload {
    pub fn content(content: impl Into<String>) -> Self {
        Self {
            content: Some(content.into()),
            ..Self::default()
        }
    }

    pub fn ephemeral(content: impl Into<String>) -> Self {
        Self {
            content: Some(content.into()),
            flags: Some(FLAG_EPHEMERAL),
            ..Self::default()
        }
    }

    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn with_tts(mut self, tts: bool) -> Self {
        self.tts = Some(tts);
        self
    }

    pub fn with_embeds(mut self, embeds: Vec<Value>) -> Self {
        self.embeds = Some(embeds);
        self
    }

    pub fn with_components(mut self, components: Vec<Value>) -> Self {
        self.components = Some(components);
        self
    }

    pub fn with_allowed_mentions(mut self, allowed_mentions: Value) -> Self {
        self.allowed_mentions = Some(allowed_mentions);
        self
    }

    pub fn with_flags(mut self, flags: u64) -> Self {
        self.flags = Some(self.flags.unwrap_or(0) | flags);
        self
    }

    pub fn with_poll(mut self, poll: Value) -> Self {
        self.poll = Some(poll);
        self
    }
}

/// High-level Discord REST v10 client for interaction follow-ups, file uploads, and command
/// registration.
#[derive(Debug, Clone)]
pub struct FollowupClient<C, S = NoopSleeper> {
    http: C,
    sleeper: S,
    retry: RetryConfig,
    base_url: String,
    user_agent: UserAgent,
}

impl<C: HttpClient> FollowupClient<C, NoopSleeper> {
    /// Creates a new [`FollowupClient`] pinned to [`DISCORD_API_BASE_URL`] (`/api/v10`).
    pub fn new(http: C, user_agent: UserAgent) -> Self {
        Self {
            http,
            sleeper: NoopSleeper,
            retry: RetryConfig::disabled(),
            base_url: DISCORD_API_BASE_URL.to_owned(),
            user_agent,
        }
    }

    /// Creates a new [`FollowupClient`] using [`UserAgent::default_sdk`].
    pub fn with_default_user_agent(http: C) -> Self {
        Self::new(http, UserAgent::default_sdk())
    }
}

impl<C: HttpClient, S: Sleeper> FollowupClient<C, S> {
    /// Overrides the REST base URL (primarily useful for testing against local mock servers).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        let trimmed = base_url.into();
        self.base_url = trimmed.trim_end_matches('/').to_owned();
        self
    }

    /// Enables automatic HTTP `429 Too Many Requests` backoff retries using `sleeper` and `retry`.
    pub fn with_retry<NewS: Sleeper>(
        self,
        sleeper: NewS,
        retry: RetryConfig,
    ) -> FollowupClient<C, NewS> {
        FollowupClient {
            http: self.http,
            sleeper,
            retry,
            base_url: self.base_url,
            user_agent: self.user_agent,
        }
    }

    /// Returns a reference to the underlying [`HttpClient`].
    pub fn http(&self) -> &C {
        &self.http
    }

    /// Validates that an interaction's 15-minute token has not expired at `now_unix`.
    pub fn ensure_token_valid(
        interaction: &Interaction,
        now_unix: i64,
    ) -> Result<(), FollowupError<C::Error>> {
        if interaction.is_token_expired(now_unix) {
            return Err(FollowupError::TokenExpired {
                expires_at_unix: interaction.token_expires_at_unix(),
                now_unix,
            });
        }
        Ok(())
    }

    /// Retrieves the original interaction response (`GET /webhooks/{app_id}/{token}/messages/@original`).
    pub async fn get_original_response(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/@original",
            self.base_url
        );
        self.send_get(url, None).await
    }

    /// Edits the original interaction response (`PATCH /webhooks/{app_id}/{token}/messages/@original`).
    pub async fn edit_original_response(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        payload: &EditMessagePayload,
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/@original",
            self.base_url
        );
        self.send_json(HttpMethod::Patch, url, None, payload).await
    }

    /// Edits the original interaction response with file attachments (`multipart/form-data`).
    pub async fn edit_original_response_with_files(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        payload: &EditMessagePayload,
        files: &[FileAttachment],
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/@original",
            self.base_url
        );
        self.send_multipart(HttpMethod::Patch, url, None, payload, files)
            .await
    }

    /// Deletes the original interaction response (`DELETE /webhooks/{app_id}/{token}/messages/@original`).
    pub async fn delete_original_response(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
    ) -> Result<(), FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/@original",
            self.base_url
        );
        self.send_empty(HttpMethod::Delete, url, None).await
    }

    /// Sends a new follow-up message (`POST /webhooks/{app_id}/{token}`).
    pub async fn create_followup(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        payload: &FollowupMessagePayload,
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}",
            self.base_url
        );
        self.send_json(HttpMethod::Post, url, None, payload).await
    }

    /// Sends a new follow-up message with file attachments (`multipart/form-data`).
    pub async fn create_followup_with_files(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        payload: &FollowupMessagePayload,
        files: &[FileAttachment],
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}",
            self.base_url
        );
        self.send_multipart(HttpMethod::Post, url, None, payload, files)
            .await
    }

    /// Retrieves an existing follow-up message (`GET /webhooks/{app_id}/{token}/messages/{message_id}`).
    pub async fn get_followup(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        message_id: Snowflake,
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/{message_id}",
            self.base_url
        );
        self.send_get(url, None).await
    }

    /// Edits an existing follow-up message (`PATCH /webhooks/{app_id}/{token}/messages/{message_id}`).
    pub async fn edit_followup(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        message_id: Snowflake,
        payload: &EditMessagePayload,
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/{message_id}",
            self.base_url
        );
        self.send_json(HttpMethod::Patch, url, None, payload).await
    }

    /// Edits an existing follow-up message with file attachments (`multipart/form-data`).
    pub async fn edit_followup_with_files(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        message_id: Snowflake,
        payload: &EditMessagePayload,
        files: &[FileAttachment],
    ) -> Result<Value, FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/{message_id}",
            self.base_url
        );
        self.send_multipart(HttpMethod::Patch, url, None, payload, files)
            .await
    }

    /// Deletes an existing follow-up message (`DELETE /webhooks/{app_id}/{token}/messages/{message_id}`).
    pub async fn delete_followup(
        &self,
        application_id: Snowflake,
        interaction_token: &str,
        message_id: Snowflake,
    ) -> Result<(), FollowupError<C::Error>> {
        validate_interaction_token(interaction_token)?;
        let url = format!(
            "{}/webhooks/{application_id}/{interaction_token}/messages/{message_id}",
            self.base_url
        );
        self.send_empty(HttpMethod::Delete, url, None).await
    }

    /// Lists global application commands (`GET /applications/{app_id}/commands`).
    pub async fn get_global_commands(
        &self,
        application_id: Snowflake,
        auth: &AuthToken,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!("{}/applications/{application_id}/commands", self.base_url);
        self.send_get(url, Some(auth)).await
    }

    /// Lists guild-scoped application commands (`GET /applications/{app_id}/guilds/{guild_id}/commands`).
    pub async fn get_guild_commands(
        &self,
        application_id: Snowflake,
        guild_id: Snowflake,
        auth: &AuthToken,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/guilds/{guild_id}/commands",
            self.base_url
        );
        self.send_get(url, Some(auth)).await
    }

    /// Bulk-overwrites global application commands (`PUT /applications/{app_id}/commands`).
    pub async fn bulk_overwrite_global_commands(
        &self,
        application_id: Snowflake,
        auth: &AuthToken,
        commands: &[CommandDefinition],
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!("{}/applications/{application_id}/commands", self.base_url);
        self.send_json(HttpMethod::Put, url, Some(auth), commands)
            .await
    }

    /// Bulk-overwrites guild-scoped application commands
    /// (`PUT /applications/{app_id}/guilds/{guild_id}/commands`).
    pub async fn bulk_overwrite_guild_commands(
        &self,
        application_id: Snowflake,
        guild_id: Snowflake,
        auth: &AuthToken,
        commands: &[CommandDefinition],
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/guilds/{guild_id}/commands",
            self.base_url
        );
        self.send_json(HttpMethod::Put, url, Some(auth), commands)
            .await
    }

    /// Creates a single global application command (`POST /applications/{app_id}/commands`).
    pub async fn create_global_command(
        &self,
        application_id: Snowflake,
        auth: &AuthToken,
        command: &CommandDefinition,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!("{}/applications/{application_id}/commands", self.base_url);
        self.send_json(HttpMethod::Post, url, Some(auth), command)
            .await
    }

    /// Edits a single global application command (`PATCH /applications/{app_id}/commands/{command_id}`).
    pub async fn edit_global_command(
        &self,
        application_id: Snowflake,
        command_id: Snowflake,
        auth: &AuthToken,
        command: &CommandDefinition,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/commands/{command_id}",
            self.base_url
        );
        self.send_json(HttpMethod::Patch, url, Some(auth), command)
            .await
    }

    /// Deletes a single global application command (`DELETE /applications/{app_id}/commands/{command_id}`).
    pub async fn delete_global_command(
        &self,
        application_id: Snowflake,
        command_id: Snowflake,
        auth: &AuthToken,
    ) -> Result<(), FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/commands/{command_id}",
            self.base_url
        );
        self.send_empty(HttpMethod::Delete, url, Some(auth)).await
    }

    /// Creates a single guild-scoped application command
    /// (`POST /applications/{app_id}/guilds/{guild_id}/commands`).
    pub async fn create_guild_command(
        &self,
        application_id: Snowflake,
        guild_id: Snowflake,
        auth: &AuthToken,
        command: &CommandDefinition,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/guilds/{guild_id}/commands",
            self.base_url
        );
        self.send_json(HttpMethod::Post, url, Some(auth), command)
            .await
    }

    /// Edits a single guild-scoped application command
    /// (`PATCH /applications/{app_id}/guilds/{guild_id}/commands/{command_id}`).
    pub async fn edit_guild_command(
        &self,
        application_id: Snowflake,
        guild_id: Snowflake,
        command_id: Snowflake,
        auth: &AuthToken,
        command: &CommandDefinition,
    ) -> Result<Value, FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/guilds/{guild_id}/commands/{command_id}",
            self.base_url
        );
        self.send_json(HttpMethod::Patch, url, Some(auth), command)
            .await
    }

    /// Deletes a single guild-scoped application command
    /// (`DELETE /applications/{app_id}/guilds/{guild_id}/commands/{command_id}`).
    pub async fn delete_guild_command(
        &self,
        application_id: Snowflake,
        guild_id: Snowflake,
        command_id: Snowflake,
        auth: &AuthToken,
    ) -> Result<(), FollowupError<C::Error>> {
        let url = format!(
            "{}/applications/{application_id}/guilds/{guild_id}/commands/{command_id}",
            self.base_url
        );
        self.send_empty(HttpMethod::Delete, url, Some(auth)).await
    }

    async fn send_get(
        &self,
        url: String,
        auth: Option<&AuthToken>,
    ) -> Result<Value, FollowupError<C::Error>> {
        let req = HttpRequest {
            method: HttpMethod::Get,
            url,
            headers: self.base_headers(auth),
            body: None,
        };
        let resp = self.execute_with_retry(req).await?;
        if resp.status == 204 || resp.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(FollowupError::Deserialize)
    }

    async fn send_json<B: Serialize + ?Sized>(
        &self,
        method: HttpMethod,
        url: String,
        auth: Option<&AuthToken>,
        body: &B,
    ) -> Result<Value, FollowupError<C::Error>> {
        let bytes = serde_json::to_vec(body).map_err(FollowupError::Serialize)?;
        let mut headers = self.base_headers(auth);
        headers.push(("content-type".to_owned(), "application/json".to_owned()));

        let resp = self
            .execute_with_retry(HttpRequest {
                method,
                url,
                headers,
                body: Some(bytes),
            })
            .await?;

        if resp.status == 204 || resp.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(FollowupError::Deserialize)
    }

    async fn send_multipart<B: Serialize + ?Sized>(
        &self,
        method: HttpMethod,
        url: String,
        auth: Option<&AuthToken>,
        body: &B,
        files: &[FileAttachment],
    ) -> Result<Value, FollowupError<C::Error>> {
        if files.is_empty() {
            return self.send_json(method, url, auth, body).await;
        }

        let mut json_val = serde_json::to_value(body).map_err(FollowupError::Serialize)?;
        if let Some(obj) = json_val.as_object_mut() {
            inject_attachment_metadata(obj, files);
        } else {
            let mut obj = Map::new();
            inject_attachment_metadata(&mut obj, files);
            json_val = Value::Object(obj);
        }
        let payload_json = serde_json::to_vec(&json_val).map_err(FollowupError::Serialize)?;
        let encoded = encode_multipart(&payload_json, files);

        let mut headers = self.base_headers(auth);
        headers.push(("content-type".to_owned(), encoded.content_type));

        let resp = self
            .execute_with_retry(HttpRequest {
                method,
                url,
                headers,
                body: Some(encoded.body),
            })
            .await?;

        if resp.status == 204 || resp.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&resp.body).map_err(FollowupError::Deserialize)
    }

    async fn send_empty(
        &self,
        method: HttpMethod,
        url: String,
        auth: Option<&AuthToken>,
    ) -> Result<(), FollowupError<C::Error>> {
        let req = HttpRequest {
            method,
            url,
            headers: self.base_headers(auth),
            body: None,
        };
        let _ = self.execute_with_retry(req).await?;
        Ok(())
    }

    async fn execute_with_retry(
        &self,
        request: HttpRequest,
    ) -> Result<HttpResponse, FollowupError<C::Error>> {
        let mut attempts = 0u8;
        loop {
            let resp = self
                .http
                .execute(request.clone())
                .await
                .map_err(FollowupError::Transport)?;

            match check_status(&resp) {
                Ok(()) => return Ok(resp),
                Err(FollowupError::Api {
                    status: 429,
                    retry_after_ms,
                    body,
                }) => {
                    let wait_ms = retry_after_ms.unwrap_or(self.retry.default_retry_after_ms);
                    if attempts < self.retry.max_retries && wait_ms <= self.retry.max_retry_after_ms
                    {
                        attempts += 1;
                        self.sleeper.sleep_ms(wait_ms).await;
                        continue;
                    }
                    return Err(FollowupError::Api {
                        status: 429,
                        body,
                        retry_after_ms,
                    });
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn base_headers(&self, auth: Option<&AuthToken>) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(if auth.is_some() { 3 } else { 2 });
        headers.push(("user-agent".to_owned(), self.user_agent.as_str().to_owned()));
        if let Some(auth) = auth {
            headers.push(("authorization".to_owned(), auth.header_value()));
        }
        headers
    }
}

fn validate_interaction_token<E>(token: &str) -> Result<(), FollowupError<E>> {
    if token.is_empty()
        || token
            .bytes()
            .any(|b| matches!(b, b'/' | b'?' | b'#' | b'\\' | b' ' | b'\r' | b'\n'))
        || token.contains("..")
    {
        return Err(FollowupError::InvalidInteractionToken);
    }
    Ok(())
}

fn check_status<E>(resp: &HttpResponse) -> Result<(), FollowupError<E>> {
    if (200..300).contains(&resp.status) {
        return Ok(());
    }
    let body = String::from_utf8_lossy(&resp.body).into_owned();
    let retry_after_ms = parse_retry_after_ms(resp, &body);
    Err(FollowupError::Api {
        status: resp.status,
        body,
        retry_after_ms,
    })
}

fn parse_retry_after_ms(resp: &HttpResponse, body: &str) -> Option<u64> {
    if let Ok(json) = serde_json::from_str::<Value>(body)
        && let Some(secs) = json.get("retry_after").and_then(Value::as_f64)
        && secs.is_finite()
        && secs >= 0.0
    {
        return Some((secs * 1000.0).ceil() as u64);
    }
    resp.header("retry-after")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(|secs| (secs * 1000.0).ceil() as u64)
}
