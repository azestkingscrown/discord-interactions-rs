# Contributing to `discord-interactions-rs`

Thank you for your interest in contributing to `discord-interactions-rs`!

## Architectural Invariants

Before submitting a pull request, please make sure your changes preserve these core project guarantees:

1. **Zero runtime/OS coupling in `discord-http-core`**: Default features of [`crates/core`](crates/core) must not depend on `tokio`, `reqwest`, `getrandom`, or `std::time::SystemTime::now()`. Everything in `discord-http-core` must compile cleanly to `wasm32-unknown-unknown`.
2. **Memory safety**: All library crates enforce `#![forbid(unsafe_code)]`.
3. **Verify before parse**: Incoming HTTP interaction and webhook payloads must pre-validate signature headers before buffering the request body and verify the Ed25519 signature (`verify_strict`) over `{timestamp}{raw_body}` before parsing JSON.
4. **English-first docs & user-facing defaults**: Code comments, docstrings, default messages, and primary documentation (`README.md`, `CHANGELOG.md`) are written in English; Korean documentation lives in [`README.ko.md`](README.ko.md).

## Prerequisites

- Rust toolchain (`1.91+` for the full workspace including `discord-http-worker`; `1.85+` for `discord-http-core`)
- `rustfmt` and `clippy` components
- WebAssembly target:
  ```bash
  rustup target add wasm32-unknown-unknown
  ```

## Local Verification Checklist

Please run the following checks before opening a PR:

```bash
# Formatting
cargo fmt --all -- --check

# Unit, integration, and doc tests across feature combinations
cargo test --workspace
cargo test -p discord-http-core --all-features
cargo test -p discord-http-axum --no-default-features
cargo test -p discord-http --features "axum,reqwest,lambda,twilight-model,fast"

# Strict Clippy (native + WASM)
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p discord-http-core --all-targets --all-features -- -D warnings
cargo clippy -p discord-http --all-targets --features "axum,reqwest,lambda,twilight-model,fast" -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p discord-http-core -p discord-http-worker -p cf-worker-bot -- -D warnings

# WASM build check
cargo check --target wasm32-unknown-unknown -p discord-http-core --all-features
cargo check --target wasm32-unknown-unknown -p discord-http --features "worker,twilight-model"
cargo build --target wasm32-unknown-unknown --release -p cf-worker-bot

# Rustdoc check
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

## License

By contributing to `discord-interactions-rs`, you agree that your contributions will be licensed under the **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE)), as specified in Section 5 of the license.
