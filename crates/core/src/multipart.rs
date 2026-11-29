//! Pure-Rust, zero-dependency RFC 7578 `multipart/form-data` encoder for Discord file attachments.
//!
//! Boundary selection is deterministic and scans all outgoing payload and file bytes to guarantee
//! collision-freedom without requiring randomness (`getrandom` / OS entropy), keeping the core
//! 100% `wasm32-unknown-unknown` compatible.

use serde::Serialize;
use serde_json::{Map, Value, json};

/// A file attachment to upload alongside an interaction response or webhook follow-up message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAttachment {
    pub filename: String,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
    pub description: Option<String>,
}

impl FileAttachment {
    /// Creates a binary file attachment (`application/octet-stream` unless overridden).
    pub fn new(filename: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            filename: filename.into(),
            content_type: None,
            data: data.into(),
            description: None,
        }
    }

    /// Creates a UTF-8 plain text file attachment (`text/plain; charset=utf-8`).
    pub fn text(filename: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            content_type: Some("text/plain; charset=utf-8".to_owned()),
            data: content.into().into_bytes(),
            description: None,
        }
    }

    /// Creates a JSON file attachment (`application/json`).
    pub fn json<T: Serialize + ?Sized>(
        filename: impl Into<String>,
        value: &T,
    ) -> Result<Self, serde_json::Error> {
        let data = serde_json::to_vec_pretty(value)?;
        Ok(Self {
            filename: filename.into(),
            content_type: Some("application/json".to_owned()),
            data,
            description: None,
        })
    }

    /// Sets the MIME `Content-Type` header for this file part.
    pub fn with_content_type(mut self, content_type: impl Into<String>) -> Self {
        self.content_type = Some(content_type.into());
        self
    }

    /// Sets the optional alt-text description included in Discord's `attachments` metadata array.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// Encoded HTTP body ready to be returned by an HTTP adapter or sent via [`crate::followup::HttpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedResponse {
    pub content_type: String,
    pub body: Vec<u8>,
}

impl EncodedResponse {
    pub fn json(body: Vec<u8>) -> Self {
        Self {
            content_type: "application/json".to_owned(),
            body,
        }
    }

    pub fn multipart(boundary: &str, body: Vec<u8>) -> Self {
        Self {
            content_type: format!("multipart/form-data; boundary={boundary}"),
            body,
        }
    }
}

/// Injects Discord's `attachments` metadata entries (`[{ "id": i, "filename": ..., ... }]`) into a
/// JSON object if `attachments` is not already present.
pub(crate) fn inject_attachment_metadata(obj: &mut Map<String, Value>, files: &[FileAttachment]) {
    if files.is_empty() || obj.contains_key("attachments") {
        return;
    }
    let meta: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(idx, file)| {
            let mut entry = Map::new();
            entry.insert("id".to_owned(), json!(idx));
            entry.insert(
                "filename".to_owned(),
                Value::String(sanitize_filename(&file.filename)),
            );
            if let Some(desc) = &file.description {
                entry.insert("description".to_owned(), Value::String(desc.clone()));
            }
            Value::Object(entry)
        })
        .collect();
    obj.insert("attachments".to_owned(), Value::Array(meta));
}

/// Encodes `payload_json` and `files[0..N]` into an RFC 7578 `multipart/form-data` body.
pub fn encode_multipart(payload_json: &[u8], files: &[FileAttachment]) -> EncodedResponse {
    let boundary = choose_collision_free_boundary(payload_json, files);
    let estimated_size =
        payload_json.len() + files.iter().map(|f| f.data.len() + 200).sum::<usize>() + 256;
    let mut body = Vec::with_capacity(estimated_size);

    // Part 0: payload_json
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n",
    );
    body.extend_from_slice(payload_json);
    body.extend_from_slice(b"\r\n");

    // Parts 1..=N: files[i]
    for (idx, file) in files.iter().enumerate() {
        let safe_name = sanitize_filename(&file.filename);
        let safe_ct = file
            .content_type
            .as_deref()
            .map(sanitize_content_type)
            .unwrap_or_else(|| "application/octet-stream".to_owned());

        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(
            format!(
                "\r\nContent-Disposition: form-data; name=\"files[{idx}]\"; filename=\"{safe_name}\"\r\nContent-Type: {safe_ct}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&file.data);
        body.extend_from_slice(b"\r\n");
    }

    // Closing boundary
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    EncodedResponse::multipart(&boundary, body)
}

fn choose_collision_free_boundary(payload_json: &[u8], files: &[FileAttachment]) -> String {
    let mut counter = 0u64;
    loop {
        let candidate = format!("----DiscordHttpBoundary{counter}");
        let needle = candidate.as_bytes();
        let collides = contains_subslice(payload_json, needle)
            || files.iter().any(|f| contains_subslice(&f.data, needle));
        if !collides {
            return candidate;
        }
        counter = counter.wrapping_add(1);
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .map(|c| match c {
            '"' | '\\' | '/' => '_',
            other => other,
        })
        .collect();
    if cleaned.is_empty() {
        "file.bin".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_content_type(ct: &str) -> String {
    let cleaned: String = ct
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        trimmed.to_owned()
    }
}
