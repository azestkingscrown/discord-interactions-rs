use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use discord_http_core::model::{InteractionResponse, InteractionType};
use discord_http_core::verify::{DEFAULT_MAX_BODY_BYTES, Verifier, VerifyError};
use discord_http_core::{
    DispatchError, DispatchOutcome, handle_dispatch_parsed, handle_dispatch_with_max_age,
    handle_raw,
};
use ed25519_dalek::{Signer, SigningKey};

fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = pin!(fut);
    match fut.as_mut().poll(&mut cx) {
        Poll::Ready(val) => val,
        Poll::Pending => panic!("test future returned Pending unexpectedly"),
    }
}

fn test_keypair() -> (SigningKey, Verifier, String) {
    let signing_key = SigningKey::from_bytes(&[0x11u8; 32]);
    let pubkey_hex = hex::encode(signing_key.verifying_key().to_bytes());
    let verifier = Verifier::from_hex(&pubkey_hex).expect("valid deterministic public key");
    (signing_key, verifier, pubkey_hex)
}

fn sign(signing_key: &SigningKey, timestamp: &str, body: &[u8]) -> String {
    let mut msg = Vec::with_capacity(timestamp.len() + body.len());
    msg.extend_from_slice(timestamp.as_bytes());
    msg.extend_from_slice(body);
    hex::encode(signing_key.sign(&msg).to_bytes())
}

#[test]
fn valid_signature_passes_strict_verification() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let sig = sign(&sk, ts, body);

    verifier.verify(&sig, ts, body).expect("valid signature");
    // Uppercase hex must also be accepted.
    verifier
        .verify(&sig.to_uppercase(), ts, body)
        .expect("uppercase hex signature");
}

#[test]
fn tampered_body_is_rejected() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let tampered = br#"{"id":"1","application_id":"2","type":2,"token":"t","version":1}"#;
    let sig = sign(&sk, ts, body);

    assert_eq!(
        verifier.verify(&sig, ts, tampered),
        Err(VerifyError::InvalidSignature)
    );
}

#[test]
fn tampered_timestamp_is_rejected() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let sig = sign(&sk, ts, body);

    assert_eq!(
        verifier.verify(&sig, "1730000001", body),
        Err(VerifyError::InvalidSignature)
    );
}

#[test]
fn raw_bytes_matter_json_whitespace_or_key_reorder_breaks_signature() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    // Deliberately non-canonical whitespace & key order.
    let raw_body =
        br#"{  "version": 1, "type": 1, "token": "t", "application_id": "2", "id": "1" }"#;
    let sig = sign(&sk, ts, raw_body);

    // Exact raw bytes verify cleanly.
    verifier
        .verify(&sig, ts, raw_body)
        .expect("raw body must verify");

    // Re-serializing parsed JSON alters whitespace and key order, which MUST fail verification.
    let parsed: serde_json::Value = serde_json::from_slice(raw_body).unwrap();
    let reserialized = serde_json::to_vec(&parsed).unwrap();
    assert_ne!(raw_body.as_slice(), reserialized.as_slice());
    assert_eq!(
        verifier.verify(&sig, ts, &reserialized),
        Err(VerifyError::InvalidSignature)
    );
}

#[test]
fn header_prevalidation_rejects_missing_and_malformed_headers() {
    let valid_sig = "a".repeat(128);

    assert_eq!(
        Verifier::parse_headers(None, Some("1730000000")),
        Err(VerifyError::MissingHeader)
    );
    assert_eq!(
        Verifier::parse_headers(Some(""), Some("1730000000")),
        Err(VerifyError::MissingHeader)
    );
    assert_eq!(
        Verifier::parse_headers(Some(&valid_sig), None),
        Err(VerifyError::MissingHeader)
    );
    assert_eq!(
        Verifier::parse_headers(Some(&valid_sig), Some("")),
        Err(VerifyError::MissingHeader)
    );

    // Invalid timestamp formats
    assert_eq!(
        Verifier::parse_headers(Some(&valid_sig), Some("173000abc")),
        Err(VerifyError::InvalidTimestamp)
    );
    assert_eq!(
        Verifier::parse_headers(Some(&valid_sig), Some("-1730000000")),
        Err(VerifyError::InvalidTimestamp)
    );
    assert_eq!(
        Verifier::parse_headers(Some(&valid_sig), Some("999999999999999999999999")),
        Err(VerifyError::InvalidTimestamp)
    );

    // Invalid signature length
    assert_eq!(
        Verifier::parse_headers(Some(&"a".repeat(126)), Some("1730000000")),
        Err(VerifyError::InvalidLength)
    );
    assert_eq!(
        Verifier::parse_headers(Some(&"a".repeat(130)), Some("1730000000")),
        Err(VerifyError::InvalidLength)
    );

    // Invalid hex characters with exact length 128
    assert_eq!(
        Verifier::parse_headers(Some(&"z".repeat(128)), Some("1730000000")),
        Err(VerifyError::InvalidHex)
    );
}

#[test]
fn invalid_public_keys_are_rejected() {
    assert_eq!(
        Verifier::from_hex(&"0".repeat(62)).unwrap_err(),
        VerifyError::InvalidLength
    );
    assert_eq!(
        Verifier::from_hex(&"0".repeat(66)).unwrap_err(),
        VerifyError::InvalidLength
    );
    assert_eq!(
        Verifier::from_hex(&"g".repeat(64)).unwrap_err(),
        VerifyError::InvalidHex
    );

    // A 32-byte value that does not decompress to a valid Edwards curve point:
    // y = 2 has no square root for x^2 = (y^2 - 1)/(d*y^2 + 1) mod p -> invalid point.
    let mut bad_point = [0u8; 32];
    bad_point[0] = 2;
    assert_eq!(
        Verifier::from_bytes(&bad_point).unwrap_err(),
        VerifyError::InvalidPublicKey
    );

    // Uppercase valid key works.
    let (_, _, pubkey_hex) = test_keypair();
    Verifier::from_hex(&pubkey_hex.to_uppercase()).expect("uppercase public key");
}

#[test]
fn verify_with_max_age_enforces_replay_window() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = b"{}";
    let sig_hex = sign(&sk, ts, body);
    let (sig_bytes, ts_ref) = Verifier::parse_headers(Some(&sig_hex), Some(ts)).unwrap();

    // Exact match and boundary +/- 60 seconds succeed.
    verifier
        .verify_with_max_age(&sig_bytes, ts_ref, body, 1_730_000_000, 60)
        .unwrap();
    verifier
        .verify_with_max_age(&sig_bytes, ts_ref, body, 1_730_000_060, 60)
        .unwrap();
    verifier
        .verify_with_max_age(&sig_bytes, ts_ref, body, 1_729_999_940, 60)
        .unwrap();

    // Past and future outside window fail with TimestampExpired.
    assert_eq!(
        verifier.verify_with_max_age(&sig_bytes, ts_ref, body, 1_730_000_061, 60),
        Err(VerifyError::TimestampExpired)
    );
    assert_eq!(
        verifier.verify_with_max_age(&sig_bytes, ts_ref, body, 1_729_999_939, 60),
        Err(VerifyError::TimestampExpired)
    );

    // Even with a bad signature, expired timestamp fails fast with TimestampExpired.
    assert_eq!(
        verifier.verify_with_max_age(&[0u8; 64], ts_ref, body, 1_730_001_000, 60),
        Err(VerifyError::TimestampExpired)
    );

    // Inside window with bad signature fails with InvalidSignature.
    assert_eq!(
        verifier.verify_with_max_age(&[0u8; 64], ts_ref, body, 1_730_000_010, 60),
        Err(VerifyError::InvalidSignature)
    );
}

#[test]
fn body_size_check_enforces_limit() {
    Verifier::check_body_size(DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_BODY_BYTES).unwrap();
    assert_eq!(
        Verifier::check_body_size(DEFAULT_MAX_BODY_BYTES + 1, DEFAULT_MAX_BODY_BYTES),
        Err(VerifyError::BodyTooLarge {
            max: DEFAULT_MAX_BODY_BYTES,
            actual: DEFAULT_MAX_BODY_BYTES + 1,
        })
    );
}

#[test]
fn handle_raw_auto_pongs_ping_without_calling_handler() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = br#"{"id":"1","application_id":"2","type":1,"token":"tok","version":1}"#;
    let sig = sign(&sk, ts, body);

    let handler_called = AtomicBool::new(false);
    let resp = block_on(handle_raw(&verifier, &sig, ts, body, |_interaction| {
        handler_called.store(true, Ordering::SeqCst);
        async { Ok::<_, &str>(InteractionResponse::channel_message("should not run")) }
    }))
    .expect("ping must return pong");

    assert_eq!(resp, InteractionResponse::pong());
    assert!(!handler_called.load(Ordering::SeqCst));
}

#[test]
fn handle_dispatch_parsed_dispatches_immediate_and_deferred_and_errors() {
    let (sk, verifier, _) = test_keypair();
    let ts = "1730000000";
    let body = br#"{"id":"10","application_id":"20","type":2,"token":"tok","version":1,"data":{"id":"1","name":"ping","type":1}}"#;
    let sig = sign(&sk, ts, body);
    let (sig_bytes, ts_ref) = Verifier::parse_headers(Some(&sig), Some(ts)).unwrap();

    // Deferred outcome hands task back to caller without spawning.
    let task_ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let task_ran_clone = std::rc::Rc::clone(&task_ran);
    let outcome = block_on(handle_dispatch_parsed(
        &verifier,
        &sig_bytes,
        ts_ref,
        body,
        move |interaction| async move {
            assert_eq!(interaction.kind, InteractionType::ApplicationCommand);
            Ok::<_, &str>(DispatchOutcome::deferred(
                InteractionResponse::deferred_ephemeral(),
                async move {
                    task_ran_clone.set(true);
                },
            ))
        },
    ))
    .expect("deferred dispatch succeeds");

    match outcome {
        DispatchOutcome::Deferred { ack, task } => {
            assert_eq!(ack, InteractionResponse::deferred_ephemeral());
            assert!(!task_ran.get());
            block_on(task);
            assert!(task_ran.get());
        }
        DispatchOutcome::Immediate(_) => panic!("expected Deferred outcome"),
    }

    // Valid signature over malformed JSON yields DispatchError::Json.
    let bad_json = b"{not valid json";
    let bad_json_sig = sign(&sk, ts, bad_json);
    let (bad_json_sig_bytes, _) = Verifier::parse_headers(Some(&bad_json_sig), Some(ts)).unwrap();
    let json_err = block_on(handle_dispatch_parsed(
        &verifier,
        &bad_json_sig_bytes,
        ts_ref,
        bad_json,
        |_| async {
            Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
                InteractionResponse::pong(),
            ))
        },
    ));
    assert!(matches!(json_err, Err(DispatchError::Json(_))));

    // Handler error propagates as DispatchError::Handler.
    let handler_err = block_on(handle_raw(&verifier, &sig, ts, body, |_| async {
        Err::<InteractionResponse, _>("boom")
    }));
    assert!(matches!(handler_err, Err(DispatchError::Handler("boom"))));

    // Replay check via handle_dispatch_with_max_age rejects stale timestamp.
    let replay_err = block_on(handle_dispatch_with_max_age(
        &verifier,
        &sig_bytes,
        ts_ref,
        body,
        1_730_005_000,
        60,
        |_| async {
            Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
                InteractionResponse::pong(),
            ))
        },
    ));
    assert!(matches!(
        replay_err,
        Err(DispatchError::Verify(VerifyError::TimestampExpired))
    ));
}
