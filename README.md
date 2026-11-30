# discord-interactions-rs

**English** | [한국어](README.ko.md)

[![CI](https://github.com/azestkingscrown/discord-interactions-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/azestkingscrown/discord-interactions-rs/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE-APACHE)
[![Rust Edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)](https://doc.rust-lang.org/edition-guide/rust-2024/)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-forbid-brightgreen.svg)](crates/core/src/lib.rs)

An ultralight, runtime-independent, WASM-ready Rust SDK for **Discord HTTP Interactions** and **HTTP Webhook Events** — with **zero Gateway WebSocket** dependencies.

Write your interaction router and handlers once, then deploy them unmodified to **Axum (Tokio)**, **Cloudflare Workers (`wasm32-unknown-unknown`)**, **AWS Lambda (`lambda_http`)**, or any custom HTTP runtime.

---

## Why `discord-interactions-rs`?

Most Rust Discord libraries are built around long-lived Gateway WebSocket connections and couple tightly to Tokio. When you run a slash-command / component / modal bot over **Discord HTTP Interactions**, you don't need a Gateway shard manager, cache, or even an async runtime in the core crate.

- **Pure, Runtime-Independent Core (`discord-http-core`)**: Default build depends only on `ed25519-dalek` (`default-features = false`), `hex`, `serde`, `serde_json`, and `thiserror`. Zero `tokio`, zero `reqwest`, zero `getrandom`, and zero `SystemTime::now()` — compiles directly to `wasm32-unknown-unknown` (~270 KiB release `.wasm` including `verify`, router, builders, and multipart encoder).
- **Strict Protocol & Security Hardening**:
  - Pre-validates `X-Signature-Ed25519` (128-char hex) and `X-Signature-Timestamp` headers **before** buffering the request body (`401 Unauthorized`).
  - Enforces a configurable body size limit (default `1 MiB` -> `413 Payload Too Large`).
  - Verifies `{timestamp}{raw_body}` with `ed25519-dalek` `verify_strict` **before** JSON parsing.
  - Caller-injected `now_unix` replay-window verification (WASM-safe) and 15-minute interaction token expiry checks.
  - `#![forbid(unsafe_code)]` across every library crate.
- **Unified Routing Across `Send` and `!Send` Runtimes**:
  - [`Router`](crates/core/src/router.rs) (`Send + Sync`, for Axum/Lambda) and [`LocalRouter`](crates/core/src/router.rs) (`!Send`, for Cloudflare Workers WASM) share the same underlying `RouteTable`.
  - Slash commands, subcommands & subcommand groups, User/Message context menus (no name collisions), Autocomplete, and stateless `custom_id` routing (`Exact` > `Template` > `Prefix` specificity sorting with `{param}` capture).
  - Pre-dispatch middleware guards (`guard::guild_only`, `guard::require_member_permissions`, `guard::require_app_permissions`) that always bypass `PING`.
- **Zero-Dependency Builders & RFC 7578 Multipart Uploads**:
  - Pure-Rust `multipart/form-data` encoder with collision-free deterministic boundaries, filename/Content-Type sanitization, and automatic `attachments` metadata injection.
  - Supported for both initial responses (`InteractionResponse::with_file`) and follow-ups/edits (`create_followup_with_files`, `edit_original_response_with_files`, `edit_followup_with_files`).
  - Typed builders: `Permissions`, `EmbedBuilder`, `ButtonBuilder`, `SelectMenuBuilder`, `ActionRowBuilder`, `AllowedMentions`, and `ModalBuilder`.
- **Follow-ups, `429` Retries, 1.8s Auto-Defer & HTTP Webhook Events**:
  - `FollowupClient` locked to Discord REST `/api/v10` with strict `User-Agent: DiscordBot (<url>, <version>)` validation, redacted `AuthToken`, and automatic `429 retry_after` backoff via the `!Send`-compatible `Sleeper` trait.
  - Axum `auto_defer_with_timeout` / `auto_defer_with_retrying_followup`: replies immediately if work finishes within `DEFAULT_AUTO_DEFER_MS` (`1,800 ms`), otherwise sends a Deferred ACK (`type: 5`) and seamlessly continues the **same in-flight future** in `tokio::spawn` to edit `@original` (automatically stripping non-PATCH-editable flags such as `FLAG_EPHEMERAL`).
  - Full Discord **HTTP Webhook Events** support (`type: 0` PING and `type: 1` `APPLICATION_AUTHORIZED` / `ENTITLEMENT_CREATE` / etc. -> `204 No Content`) across all adapters.
  - Optional `twilight-model` feature for lossless conversion and direct dispatch using Twilight types.

---

## Workspace Crates & Examples

| Crate / Example | MSRV | Description |
| :--- | :--- | :--- |
| [`crates/sdk`](crates/sdk) (`discord-http`) | `1.85` | Top-level facade crate with feature flags (`axum`, `reqwest`, `worker`, `lambda`, `twilight-model`, `fast`) and `prelude` |
| [`crates/core`](crates/core) (`discord-http-core`) | `1.85` | Pure runtime-independent, WASM-ready core (`verify`, `model`, `builders`, `multipart`, `router`, `followup`, `webhook_events`, optional `twilight_compat`) |
| [`crates/axum`](crates/axum) (`discord-http-axum`) | `1.88` | Axum `MethodRouter` adapter, header pre-validation, 1 MiB body cap, `multipart/form-data`, `tokio::spawn` deferred tasks, 1.8s `auto_defer`, `/webhooks` (`204`), `TokioSleeper`, optional `ReqwestHttpClient` |
| [`crates/worker`](crates/worker) (`discord-http-worker`) | `1.91` | Cloudflare Workers WASM adapter (`ctx.wait_until` deferred tasks, `worker::Date` replay checks, `multipart/form-data`, `/webhooks` `204`, `!Send` `WorkerHttpClient` & `WorkerSleeper`) |
| [`crates/lambda`](crates/lambda) (`discord-http-lambda`) | `1.88` | AWS Lambda (`lambda_http`) adapter for API Gateway / ALB / Function URLs (`DeferredOffloader` + `LambdaDeferredMode`, `Body::Binary` multipart, Webhook Events `204`) |
| [`examples/axum-bot`](examples/axum-bot) | — | Full Axum bot showcasing slash/subcommand groups, User context menu, `guild_only` guard, Embeds/Buttons, Multipart, Autocomplete, Modals, 1.8s `auto_defer` + `429` retry, `/webhooks`, and `--export-commands` CLI |
| [`examples/cf-worker-bot`](examples/cf-worker-bot) | — | Cloudflare Workers (`#[event(fetch)]`) bot with `LocalRouter`, `ctx.wait_until`, `WorkerSleeper`, and `/webhooks` |
| [`examples/lambda-bot`](examples/lambda-bot) | — | AWS Lambda (`lambda_http`) bot with Embeds/Buttons, `custom_id` templates, and Multipart file attachments |

---

## Quick Start

### 1. Choose Your Feature Set

```toml
# Pure WASM-ready core only (no async runtime or HTTP client)
discord-http = "0.2"

# Axum + reqwest follow-up client
discord-http = { version = "0.2", features = ["axum", "reqwest"] }

# Cloudflare Workers (wasm32-unknown-unknown)
discord-http = { version = "0.2", features = ["worker"] }

# AWS Lambda (lambda_http)
discord-http = { version = "0.2", features = ["lambda"] }

# Add optional twilight-model compatibility bridge
discord-http = { version = "0.2", features = ["axum", "reqwest", "twilight-model"] }
```

### 2. Axum Example

```rust,no_run
use discord_http::axum::{AxumConfig, interactions_router_with_config};
use discord_http::prelude::*;

#[tokio::main]
async fn main() {
    let verifier = Verifier::from_hex(&std::env::var("DISCORD_PUBLIC_KEY").unwrap()).unwrap();
    let vote = CustomIdPattern::template("poll:vote:{poll_id}:{choice}").unwrap();

    let router = Router::<String>::new()
        .guard(guard::guild_only("Commands can only be used in servers."))
        .command("ping", |_ctx| async {
            let embed = EmbedBuilder::new()
                .title("Pong!")
                .description("Zero-Gateway Discord HTTP Interactions")
                .color(0x57F287)
                .build();
            let row = ActionRowBuilder::new()
                .button(ButtonBuilder::primary("poll:vote:1:yes", "Yes"))
                .build();
            Ok(InteractionResponse::message_builder()
                .embed(embed)
                .component(row)
                .allowed_mentions_builder(AllowedMentions::none())
                .build())
        })
        .component(vote, |ctx| async move {
            let poll_id = ctx.params.get("poll_id").unwrap_or("?");
            let choice = ctx.params.get("choice").unwrap_or("?");
            Ok(InteractionResponse::update_message(format!(
                "Recorded vote on poll #{poll_id}: {choice}"
            )))
        })
        .into_shared();

    let config = AxumConfig::default().with_max_age_secs(60);
    let app = axum::Router::new().route(
        "/interactions",
        interactions_router_with_config(verifier, config, router),
    );

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

### 3. Cloudflare Workers (`wasm32-unknown-unknown`) Example

```rust,ignore
use discord_http::prelude::*;
use discord_http::worker::{WorkerConfig, worker_router_endpoint_with_config};
use worker::{Context, Env, Request, Response, Result, event};

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let key = env.secret("DISCORD_PUBLIC_KEY")?.to_string();
    let verifier = Verifier::from_hex(&key).expect("valid DISCORD_PUBLIC_KEY");
    let config = WorkerConfig::default().with_max_age_secs(60);

    let router = LocalRouter::<String>::new().command("ping", |_ctx| async {
        Ok(InteractionResponse::channel_message("Pong from the edge!"))
    });

    worker_router_endpoint_with_config(&verifier, &ctx, req, &config, &router).await
}
```

See [`examples/axum-bot`](examples/axum-bot), [`examples/cf-worker-bot`](examples/cf-worker-bot), and [`examples/lambda-bot`](examples/lambda-bot) for complete end-to-end examples including deferred follow-ups, `auto_defer`, multipart attachments, autocomplete, modals, and HTTP Webhook Events.

---

## Development & Verification Commands

```bash
# Run all workspace unit, integration, and doc tests
cargo test --workspace

# Test feature combinations
cargo test -p discord-http-core --all-features
cargo test -p discord-http-axum --no-default-features
cargo test -p discord-http --features "axum,reqwest,lambda,twilight-model,fast"

# Verify WASM target compilation
cargo check --target wasm32-unknown-unknown -p discord-http-core
cargo check --target wasm32-unknown-unknown -p discord-http-core --all-features
cargo check --target wasm32-unknown-unknown -p discord-http-worker -p cf-worker-bot
cargo check --target wasm32-unknown-unknown -p discord-http --features "worker,twilight-model"
cargo build --target wasm32-unknown-unknown --release -p cf-worker-bot

# Strict lints, rustdoc, and formatting
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p discord-http-core --all-targets --all-features -- -D warnings
cargo clippy -p discord-http --all-targets --features "axum,reqwest,lambda,twilight-model,fast" -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p discord-http-core -p discord-http-worker -p cf-worker-bot -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all -- --check

# Export registered command definitions as JSON for Discord bulk overwrite
cargo run -p axum-bot -- --export-commands
```

---

## Benchmarks: `ed25519-dalek` `default` vs `fast`

| Environment | `default` (`default-features = false`) | `fast` (`ed25519-dalek/fast`) | Notes |
| :--- | :--- | :--- | :--- |
| **WASM (Node.js V8, `opt-level = "s"` + LTO)** | `235.5 KiB` / `368.1 µs/op` (~2,717 ops/s) | `273.7 KiB` (+38.2 KiB) / `368.0 µs/op` (~2,717 ops/s) | `verify_strict` uses Straus variable-time double-scalar multiplication, so the signing basepoint precomputed table in `fast` has virtually no impact on verification speed |
| **Native x86_64 (`cargo bench`)** | `64.26 µs/op` (~15,561 ops/s) | `61.00 µs/op` (~16,393 ops/s) | Keeping `default` is recommended for minimal WASM footprint |

---

## Architecture & Additional Docs

- Korean README: [README.ko.md](README.ko.md)
- Original Architectural Design Specification (Korean): [Rust Discord Http Interactions Design.md](Rust%20Discord%20Http%20Interactions%20Design.md)
- Changelog: [CHANGELOG.md](CHANGELOG.md)
- Contributing Guide: [CONTRIBUTING.md](CONTRIBUTING.md)
- Security Policy: [SECURITY.md](SECURITY.md)

---

## License

Licensed under the **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be licensed under Apache-2.0 without any additional terms or conditions.

---

> **Disclaimer:** This project is an independent, unofficial SDK and is not affiliated with, endorsed by, or sponsored by Discord Inc. "Discord" is a trademark of Discord Inc.
