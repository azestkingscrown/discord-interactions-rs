//! Ed25519 request signature verification for Discord HTTP Interactions and Webhook Events.
//!
//! This module is intentionally decoupled from Interaction payload models so it can be reused
//! for Discord HTTP Webhook Events (`APPLICATION_AUTHORIZED`, `ENTITLEMENT_CREATE`, etc.).

use ed25519_dalek::{Signature, VerifyingKey};

/// HTTP header name carrying the hex-encoded 64-byte Ed25519 signature.
pub const HEADER_SIGNATURE: &str = "x-signature-ed25519";

/// HTTP header name carrying the UNIX timestamp (seconds) string.
pub const HEADER_TIMESTAMP: &str = "x-signature-timestamp";

/// Default maximum allowed request body size (1 MiB) to mitigate memory-exhaustion DoS.
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// Errors returned while parsing verification headers or validating Ed25519 signatures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("missing signature or timestamp header")]
    MissingHeader,
    #[error("invalid hex encoding")]
    InvalidHex,
    #[error("invalid key or signature length")]
    InvalidLength,
    #[error("invalid timestamp header")]
    InvalidTimestamp,
    #[error("invalid ed25519 public key")]
    InvalidPublicKey,
    #[error("ed25519 signature verification failed")]
    InvalidSignature,
    #[error("request body too large: {actual} bytes (max {max} bytes)")]
    BodyTooLarge { max: usize, actual: usize },
    #[error("timestamp outside allowed replay window")]
    TimestampExpired,
}

/// Verifier wrapping a Discord application's Ed25519 public key.
#[derive(Debug, Clone)]
pub struct Verifier {
    key: VerifyingKey,
}

impl Verifier {
    /// Creates a [`Verifier`] from a 64-character hex-encoded 32-byte Ed25519 public key
    /// (as shown in the Discord Developer Portal).
    pub fn from_hex(public_key_hex: &str) -> Result<Self, VerifyError> {
        if public_key_hex.len() != 64 {
            return Err(VerifyError::InvalidLength);
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(public_key_hex, &mut bytes).map_err(|_| VerifyError::InvalidHex)?;
        Self::from_bytes(&bytes)
    }

    /// Creates a [`Verifier`] from a raw 32-byte Ed25519 public key.
    pub fn from_bytes(public_key_bytes: &[u8; 32]) -> Result<Self, VerifyError> {
        let key = VerifyingKey::from_bytes(public_key_bytes)
            .map_err(|_| VerifyError::InvalidPublicKey)?;
        Ok(Self { key })
    }

    /// Creates a [`Verifier`] from an existing [`ed25519_dalek::VerifyingKey`].
    pub fn from_verifying_key(key: VerifyingKey) -> Self {
        Self { key }
    }

    /// Returns the underlying Ed25519 [`VerifyingKey`].
    pub fn verifying_key(&self) -> &VerifyingKey {
        &self.key
    }

    /// Validates header presence, length, and format before reading the HTTP request body.
    ///
    /// Returns the decoded 64-byte signature and the untouched timestamp string slice so the
    /// exact timestamp bytes can be fed into [`Self::verify_parsed`].
    pub fn parse_headers<'a>(
        signature: Option<&'a str>,
        timestamp: Option<&'a str>,
    ) -> Result<([u8; 64], &'a str), VerifyError> {
        let sig_hex = signature
            .filter(|s| !s.is_empty())
            .ok_or(VerifyError::MissingHeader)?;
        let ts = timestamp
            .filter(|t| !t.is_empty())
            .ok_or(VerifyError::MissingHeader)?;

        if !ts.bytes().all(|b| b.is_ascii_digit()) || ts.parse::<i64>().is_err() {
            return Err(VerifyError::InvalidTimestamp);
        }
        if sig_hex.len() != 128 {
            return Err(VerifyError::InvalidLength);
        }

        let mut sig_bytes = [0u8; 64];
        hex::decode_to_slice(sig_hex, &mut sig_bytes).map_err(|_| VerifyError::InvalidHex)?;
        Ok((sig_bytes, ts))
    }

    /// Checks whether a request body size is within `max_bytes`.
    pub fn check_body_size(actual: usize, max_bytes: usize) -> Result<(), VerifyError> {
        if actual > max_bytes {
            return Err(VerifyError::BodyTooLarge {
                max: max_bytes,
                actual,
            });
        }
        Ok(())
    }

    /// Verifies `{timestamp}{raw_body}` against `sig_bytes` using [`VerifyingKey::verify_strict`].
    ///
    /// Always pass the exact raw bytes received over HTTP before JSON deserialization.
    pub fn verify_parsed(
        &self,
        sig_bytes: &[u8; 64],
        timestamp: &str,
        raw_body: &[u8],
    ) -> Result<(), VerifyError> {
        let signature = Signature::from_bytes(sig_bytes);

        let mut msg = Vec::with_capacity(timestamp.len().saturating_add(raw_body.len()));
        msg.extend_from_slice(timestamp.as_bytes());
        msg.extend_from_slice(raw_body);

        self.key
            .verify_strict(&msg, &signature)
            .map_err(|_| VerifyError::InvalidSignature)
    }

    /// Convenience helper combining [`Self::parse_headers`] and [`Self::verify_parsed`].
    pub fn verify(
        &self,
        signature_hex: &str,
        timestamp: &str,
        raw_body: &[u8],
    ) -> Result<(), VerifyError> {
        let (sig_bytes, ts) = Self::parse_headers(Some(signature_hex), Some(timestamp))?;
        self.verify_parsed(&sig_bytes, ts, raw_body)
    }

    /// Validates that `timestamp` is within `±max_age_secs` of `now_unix`, then verifies the
    /// Ed25519 signature over `{timestamp}{raw_body}`.
    ///
    /// `now_unix` must be injected by the caller/adapter instead of calling
    /// `std::time::SystemTime::now()` so this core stays safe on `wasm32-unknown-unknown`.
    pub fn verify_with_max_age(
        &self,
        sig_bytes: &[u8; 64],
        timestamp: &str,
        raw_body: &[u8],
        now_unix: i64,
        max_age_secs: u64,
    ) -> Result<(), VerifyError> {
        if timestamp.is_empty() || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
            return Err(VerifyError::InvalidTimestamp);
        }
        let ts_unix: i64 = timestamp
            .parse()
            .map_err(|_| VerifyError::InvalidTimestamp)?;
        if now_unix.abs_diff(ts_unix) > max_age_secs {
            return Err(VerifyError::TimestampExpired);
        }
        self.verify_parsed(sig_bytes, timestamp, raw_body)
    }
}
