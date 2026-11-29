use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use discord_http_core::verify::{Verifier, VerifyError};
use discord_http_core::webhook_events::{
    WebhookEventError, WebhookEventKind, WebhookEventOutcome, WebhookEventType,
    handle_webhook_event_parsed, handle_webhook_event_with_max_age,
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

fn sign(sk: &SigningKey, ts: &str, body: &[u8]) -> [u8; 64] {
    let mut msg = Vec::with_capacity(ts.len() + body.len());
    msg.extend_from_slice(ts.as_bytes());
    msg.extend_from_slice(body);
    sk.sign(&msg).to_bytes()
}

#[test]
fn webhook_event_ping_returns_pong_without_invoking_handler() {
    let sk = SigningKey::from_bytes(&[0x77u8; 32]);
    let verifier = Verifier::from_verifying_key(sk.verifying_key());
    let ts = "1730000000";
    let body = br#"{"version":1,"application_id":"12345","type":0}"#;
    let sig = sign(&sk, ts, body);

    let called = AtomicBool::new(false);
    let outcome = block_on(handle_webhook_event_parsed(
        &verifier,
        &sig,
        ts,
        body,
        |_env, _ev| {
            called.store(true, Ordering::SeqCst);
            async {
                Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(
                    WebhookEventOutcome::Handled,
                )
            }
        },
    ))
    .unwrap();

    assert!(matches!(outcome, WebhookEventOutcome::Pong));
    assert!(!called.load(Ordering::SeqCst));
}

#[test]
fn webhook_event_dispatches_known_unknown_deferred_and_rejects_invalid() {
    let sk = SigningKey::from_bytes(&[0x77u8; 32]);
    let verifier = Verifier::from_verifying_key(sk.verifying_key());
    let ts = "1730000000";

    // 1. APPLICATION_AUTHORIZED event
    let auth_body = br#"{"version":1,"application_id":"12345","type":1,"event":{"type":"APPLICATION_AUTHORIZED","timestamp":"2026-11-28T00:00:00Z","data":{"integration_type":1}}}"#;
    let sig = sign(&sk, ts, auth_body);
    let outcome = block_on(handle_webhook_event_parsed(
        &verifier,
        &sig,
        ts,
        auth_body,
        |env, ev| async move {
            assert_eq!(env.kind, WebhookEventKind::Event);
            assert_eq!(ev.kind, WebhookEventType::ApplicationAuthorized);
            assert_eq!(ev.data.unwrap()["integration_type"], 1);
            Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(WebhookEventOutcome::Handled)
        },
    ))
    .unwrap();
    assert!(matches!(outcome, WebhookEventOutcome::Handled));

    // 2. Forward-compatible unknown event type with deferred task
    let unknown_body = br#"{"version":1,"application_id":"12345","type":1,"event":{"type":"FUTURE_DISCORD_EVENT","timestamp":"2026-11-28T00:00:00Z","data":null}}"#;
    let sig2 = sign(&sk, ts, unknown_body);
    let deferred_ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let deferred_ran_clone = std::rc::Rc::clone(&deferred_ran);
    let outcome = block_on(handle_webhook_event_parsed(
        &verifier,
        &sig2,
        ts,
        unknown_body,
        move |_env, ev| async move {
            assert_eq!(
                ev.kind,
                WebhookEventType::Unknown("FUTURE_DISCORD_EVENT".to_owned())
            );
            Ok::<_, &str>(WebhookEventOutcome::Deferred(async move {
                deferred_ran_clone.set(true);
            }))
        },
    ))
    .unwrap();
    match outcome {
        WebhookEventOutcome::Deferred(task) => {
            block_on(task);
            assert!(deferred_ran.get());
        }
        _ => panic!("expected deferred webhook event"),
    }

    // 3. Missing event body on type=1 -> MissingEventBody
    let missing_body = br#"{"version":1,"application_id":"12345","type":1}"#;
    let sig3 = sign(&sk, ts, missing_body);
    let err = block_on(handle_webhook_event_parsed(
        &verifier,
        &sig3,
        ts,
        missing_body,
        |_env, _ev| async {
            Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(WebhookEventOutcome::Handled)
        },
    ));
    assert!(matches!(err, Err(WebhookEventError::MissingEventBody)));

    // 4. Expired replay window -> Verify(TimestampExpired)
    let replay_err = block_on(handle_webhook_event_with_max_age(
        &verifier,
        &sig,
        ts,
        auth_body,
        1_730_000_500,
        60,
        |_env, _ev| async {
            Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(WebhookEventOutcome::Handled)
        },
    ));
    assert!(matches!(
        replay_err,
        Err(WebhookEventError::Verify(VerifyError::TimestampExpired))
    ));
}
