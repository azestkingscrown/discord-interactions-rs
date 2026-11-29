use discord_http_core::model::{InteractionResponse, ResponsePayload};
use discord_http_core::multipart::{FileAttachment, encode_multipart};
use serde_json::{Value, json};

#[test]
fn interaction_response_without_files_encodes_as_plain_json() {
    let resp = InteractionResponse::channel_message("hello");
    assert!(!resp.has_files());
    let encoded = resp.to_http_body().unwrap();
    assert_eq!(encoded.content_type, "application/json");
    let decoded: Value = serde_json::from_slice(&encoded.body).unwrap();
    assert_eq!(
        decoded,
        json!({ "type": 4, "data": { "content": "hello" } })
    );
}

#[test]
fn interaction_response_with_files_encodes_rfc7578_multipart_with_metadata() {
    let resp = InteractionResponse::message_builder()
        .content("See attached logs")
        .ephemeral()
        .file(FileAttachment::text("log.txt", "line1\nline2\n").with_description("Server log"))
        .file(FileAttachment::new(
            "data.bin",
            vec![0x00, 0xFF, 0x42, 0x10],
        ))
        .build();

    assert!(resp.has_files());
    let encoded = resp.to_http_body().unwrap();
    assert!(
        encoded
            .content_type
            .starts_with("multipart/form-data; boundary=")
    );
    let boundary = encoded
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();

    // Verify framing markers and headers in raw bytes
    let closing = format!("--{boundary}--\r\n");
    assert!(encoded.body.ends_with(closing.as_bytes()));

    let text = String::from_utf8_lossy(&encoded.body);
    assert!(text.contains("name=\"payload_json\""));
    assert!(text.contains("name=\"files[0]\"; filename=\"log.txt\""));
    assert!(text.contains("Content-Type: text/plain; charset=utf-8"));
    assert!(text.contains("line1\nline2\n"));
    assert!(text.contains("name=\"files[1]\"; filename=\"data.bin\""));
    assert!(text.contains("Content-Type: application/octet-stream"));

    // Verify exact binary bytes preserved for files[1]
    assert!(
        encoded
            .body
            .windows(4)
            .any(|w| w == [0x00, 0xFF, 0x42, 0x10])
    );

    // Extract payload_json part and confirm attachments metadata was injected
    let marker = "name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n";
    let start = text.find(marker).unwrap() + marker.len();
    let end = text[start..].find(&format!("\r\n--{boundary}")).unwrap() + start;
    let payload: Value = serde_json::from_str(&text[start..end]).unwrap();
    assert_eq!(payload["type"], 4);
    assert_eq!(payload["data"]["attachments"][0]["id"], 0);
    assert_eq!(payload["data"]["attachments"][0]["filename"], "log.txt");
    assert_eq!(
        payload["data"]["attachments"][0]["description"],
        "Server log"
    );
    assert_eq!(payload["data"]["attachments"][1]["id"], 1);
    assert_eq!(payload["data"]["attachments"][1]["filename"], "data.bin");
}

#[test]
fn boundary_avoids_collision_and_sanitizes_malicious_headers() {
    // Deliberately embed the first two candidate boundaries inside file bytes & JSON!
    let evil_json = br#"{"note":"----DiscordHttpBoundary0"}"#;
    let evil_file = FileAttachment::new(
        "bad\"\r\nX-Injected: evil/name.txt",
        b"contains ----DiscordHttpBoundary1 inside data".to_vec(),
    )
    .with_content_type("text/plain\r\nX-Evil: 1");

    let encoded = encode_multipart(evil_json, &[evil_file]);
    let boundary = encoded
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    // Must skip 0 and 1 and pick boundary 2!
    assert_eq!(boundary, "----DiscordHttpBoundary2");

    let body_str = String::from_utf8(encoded.body).unwrap();
    assert!(!body_str.contains("\r\nX-Injected:"));
    assert!(!body_str.contains("\r\nX-Evil:"));
    assert!(body_str.contains("filename=\"bad_X-Injected: evil_name.txt\""));
}

#[test]
fn response_payload_from_and_encode_handle_json_and_multipart() {
    let json_payload = ResponsePayload::from(InteractionResponse::channel_message("plain"));
    assert!(matches!(json_payload, ResponsePayload::Json(_)));
    assert_eq!(
        json_payload.encode().unwrap().content_type,
        "application/json"
    );

    let file = FileAttachment::json("meta.json", &json!({ "ok": true })).unwrap();
    let mp_payload =
        ResponsePayload::from(InteractionResponse::channel_message("with file").with_file(file));
    assert!(matches!(mp_payload, ResponsePayload::Multipart { .. }));
    assert!(
        mp_payload
            .encode()
            .unwrap()
            .content_type
            .starts_with("multipart/form-data; boundary=")
    );
}
