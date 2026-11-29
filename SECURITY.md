# Security Policy

## Security Guarantees in `discord-interactions-rs`

`discord-interactions-rs` handles untrusted public HTTP endpoints receiving Discord Interactions and Webhook Events and enforces the following safeguards by default:

- `#![forbid(unsafe_code)]` across all library crates.
- Header pre-validation (`X-Signature-Ed25519` and `X-Signature-Timestamp`) **before** buffering request bodies (`401 Unauthorized`).
- Configurable maximum request body size (default `1 MiB` -> `413 Payload Too Large`).
- Strict Ed25519 verification (`ed25519-dalek` `verify_strict`) over raw `{timestamp}{raw_body}` bytes **before** JSON deserialization.
- Optional replay-window protection (`with_max_age_secs`) using caller-injected timestamps for WASM safety.
- Redacted `Debug` formatting for `AuthToken` and path-traversal validation for interaction tokens.
- Pure-Rust RFC 7578 multipart encoding with filename/Content-Type sanitization and collision-free boundary selection.

## Reporting a Vulnerability

If you discover a security vulnerability (for example, in signature verification, replay validation, request body capping, multipart header encoding, or token handling):

1. **Please do not open a public GitHub issue.**
2. Report it privately using GitHub's **Security Advisories** feature on this repository ("Security" tab -> "Report a vulnerability").
3. Include a clear description of the issue, affected crate(s) and version(s), reproduction steps or a minimal proof of concept, and any suggested mitigation.

We will acknowledge receipt and work with you on a coordinated fix and disclosure.
