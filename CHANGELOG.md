# Changelog

All notable changes to `discord-interactions-rs` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-11-29

### Added
- **`discord-http-core`**:
  - Runtime-independent, WASM-ready (`wasm32-unknown-unknown`) core crate with `#![forbid(unsafe_code)]` and zero `tokio`/`reqwest`/`getrandom`/`SystemTime::now()` dependencies.
  - Strict Ed25519 signature verification (`verify_strict`), header pre-validation, body-size checks, and caller-injected `now_unix` replay protection.
  - Lossless Discord HTTP Interaction models (`Snowflake`, slash commands, subcommands/groups, User/Message context menus, components, modals, autocomplete, `extra` field preservation).
  - Pure-Rust RFC 7578 `multipart/form-data` encoder with deterministic collision-free boundaries, filename/Content-Type sanitization, and automatic `attachments` metadata injection.
  - Zero-dependency builders: `Permissions`, `AllowedMentions`, `EmbedBuilder`, `ButtonBuilder`, `SelectMenuBuilder`, `ActionRowBuilder`, `ModalBuilder`, `MessageResponseBuilder`.
  - Unified `RouteTable` backing both `Send + Sync` `Router` and `!Send` `LocalRouter`, with `Exact > Template > Prefix` `custom_id` matching, pre-dispatch middleware guards (`guild_only`, `require_member_permissions`, `require_app_permissions`), custom error hooks, and `export_commands_json()`.
  - `!Send`-compatible `FollowupClient` targeting Discord REST `/api/v10` with `DiscordBot` `User-Agent` enforcement, redacted `AuthToken`, 15-minute token expiry checks, multipart uploads, command bulk overwrite, and `429 retry_after` backoff via `Sleeper`.
  - Discord HTTP Webhook Events support (`PING` + `EVENT` -> `204 No Content`).
  - Optional `fast` (`ed25519-dalek/fast`) and `twilight-model` (`0.18`) compatibility bridge features.
- **`discord-http-axum`**:
  - Axum `MethodRouter` adapter with header pre-validation before body read, 1 MiB body limit, transparent JSON/multipart responses, `tokio::spawn` deferred task scheduling, `1,800 ms` `auto_defer` helpers (with automatic stripping of non-PATCH-editable flags such as `FLAG_EPHEMERAL`), `/webhooks` (`204`) route, `TokioSleeper`, and optional `ReqwestHttpClient` (`rustls`).
- **`discord-http-worker`**:
  - Cloudflare Workers WASM adapter (`LocalRouter`, `ctx.wait_until`, `worker::Date::now()` replay checks, transparent JSON/multipart responses, Webhook Events `204`, `!Send` `WorkerHttpClient` and `WorkerSleeper`).
- **`discord-http-lambda`**:
  - AWS Lambda (`lambda_http`) adapter with `LambdaDeferredMode`, `DeferredOffloader` + `DeferredJob`, `Body::Binary` multipart encoding, and Webhook Events `204`.
- **`discord-http`**:
  - Unified facade crate with feature flags (`axum`, `reqwest`, `worker`, `lambda`, `twilight-model`, `fast`) and `prelude`.
- **Examples & CI**:
  - End-to-end example bots for Axum (`examples/axum-bot`), Cloudflare Workers (`examples/cf-worker-bot`), and AWS Lambda (`examples/lambda-bot`).
  - GitHub Actions CI covering formatting, native + WASM Clippy (`-D warnings`), feature-matrix tests, WASM release build, rustdoc, and crate packaging.
  - Apache-2.0 licensing (`LICENSE-APACHE`), English primary documentation (`README.md`), and Korean documentation (`README.ko.md`).

[0.1.0]: https://github.com/azestkingscrown/discord-interactions-rs/releases/tag/v0.1.0
