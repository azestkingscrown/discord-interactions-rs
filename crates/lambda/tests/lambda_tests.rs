use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use discord_http_core::DispatchOutcome;
use discord_http_core::model::{FLAG_EPHEMERAL, InteractionResponse};
use discord_http_core::multipart::FileAttachment;
use discord_http_core::router::Router as InteractionRouter;
use discord_http_core::verify::{HEADER_SIGNATURE, HEADER_TIMESTAMP, Verifier};
use discord_http_core::webhook_events::{WebhookEventOutcome, WebhookEventType};
use discord_http_lambda::{
    DeferredJob, DeferredOffloader, LambdaConfig, LambdaDeferredMode, handle_lambda_interaction,
    handle_lambda_interaction_with_config, handle_lambda_router, handle_lambda_webhook_event,
};
use ed25519_dalek::{Signer, SigningKey};
use http::Request;
use lambda_http::Body;
use serde_json::{Value, json};

fn test_keys() -> (SigningKey, Verifier) {
    let sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let verifier = Verifier::from_verifying_key(sk.verifying_key());
    (sk, verifier)
}

fn sign(sk: &SigningKey, ts: &str, body: &[u8]) -> String {
    let mut msg = Vec::with_capacity(ts.len() + body.len());
    msg.extend_from_slice(ts.as_bytes());
    msg.extend_from_slice(body);
    hex::encode(sk.sign(&msg).to_bytes())
}

fn now_unix_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string()
}

fn signed_request(sk: &SigningKey, ts: &str, body: &[u8]) -> Request<Body> {
    let sig = sign(sk, ts, body);
    Request::builder()
        .method("POST")
        .uri("/interactions")
        .header(HEADER_SIGNATURE, sig)
        .header(HEADER_TIMESTAMP, ts)
        .body(Body::Binary(body.to_vec()))
        .unwrap()
}

#[derive(Debug)]
struct MockOffloader {
    jobs: Arc<tokio::sync::Mutex<Vec<DeferredJob>>>,
}

impl DeferredOffloader for MockOffloader {
    type Error = std::io::Error;

    async fn offload(&self, job: DeferredJob) -> Result<(), Self::Error> {
        self.jobs.lock().await.push(job);
        Ok(())
    }
}

#[tokio::test]
async fn lambda_interactions_verify_multipart_limits_and_deferred_offloading() {
    let (sk, verifier) = test_keys();
    let ts = now_unix_string();
    let offloader = Arc::new(MockOffloader {
        jobs: Arc::new(tokio::sync::Mutex::new(Vec::new())),
    });
    let offloader_for_cmd = Arc::clone(&offloader);

    let router = InteractionRouter::<String>::new()
        .command("file", |_ctx| async {
            Ok(InteractionResponse::channel_message("attached")
                .with_file(FileAttachment::text("lambda.txt", "hello-lambda")))
        })
        .command_deferred("offload", move |ctx| {
            let offloader = Arc::clone(&offloader_for_cmd);
            async move {
                let job =
                    DeferredJob::from_interaction(&ctx.interaction, json!({ "op": "render" }));
                Ok(DispatchOutcome::deferred(
                    InteractionResponse::deferred_ephemeral(),
                    async move {
                        offloader.offload(job).await.unwrap();
                    },
                ))
            }
        })
        .command("fail", |_ctx| async { Err("lambda failure".to_owned()) })
        .into_shared();

    // 1. PING -> 200 OK {"type": 1}
    let ping_body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let resp = handle_lambda_router(&verifier, signed_request(&sk, &ts, ping_body), &router).await;
    assert_eq!(resp.status(), 200);
    let Body::Text(text) = resp.body() else {
        panic!("expected JSON text body");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({ "type": 1 })
    );

    // 2. Missing headers -> 401
    let no_hdr_req = Request::builder()
        .method("POST")
        .body(Body::from("anything"))
        .unwrap();
    let resp = handle_lambda_router(&verifier, no_hdr_req, &router).await;
    assert_eq!(resp.status(), 401);

    // 3. Multipart file attachment response -> 200 OK + multipart/form-data + Body::Binary
    let file_body = br#"{"id":"2","application_id":"2","type":2,"token":"t","version":1,"data":{"id":"1","name":"file","type":1}}"#;
    let resp = handle_lambda_router(&verifier, signed_request(&sk, &ts, file_body), &router).await;
    assert_eq!(resp.status(), 200);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.starts_with("multipart/form-data; boundary="));
    let Body::Binary(bin) = resp.body() else {
        panic!("expected Body::Binary for multipart response");
    };
    assert!(String::from_utf8_lossy(bin).contains("hello-lambda"));

    // 4. Deferred offload awaits SQS/EventBridge enqueue BEFORE returning 200 OK Deferred ACK
    let offload_body = br#"{"id":"3","application_id":"99","type":2,"token":"defer_tok","version":1,"data":{"id":"1","name":"offload","type":1}}"#;
    let resp =
        handle_lambda_router(&verifier, signed_request(&sk, &ts, offload_body), &router).await;
    assert_eq!(resp.status(), 200);
    let Body::Text(ack_text) = resp.body() else {
        panic!("expected JSON text body");
    };
    assert_eq!(
        serde_json::from_str::<Value>(ack_text).unwrap(),
        json!({ "type": 5, "data": { "flags": FLAG_EPHEMERAL } })
    );
    let jobs = offloader.jobs.lock().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].interaction_token, "defer_tok");
    assert_eq!(jobs[0].payload, json!({ "op": "render" }));
    drop(jobs);

    // 5. AckOnly mode skips awaiting task
    let skipped = Arc::new(AtomicUsize::new(0));
    let skipped_clone = Arc::clone(&skipped);
    let ack_only_cfg = LambdaConfig::default().with_deferred_mode(LambdaDeferredMode::AckOnly);
    let resp = handle_lambda_interaction_with_config(
        &verifier,
        &ack_only_cfg,
        signed_request(&sk, &ts, offload_body),
        |_| async move {
            Ok::<_, &str>(DispatchOutcome::deferred(
                InteractionResponse::deferred(),
                async move {
                    skipped_clone.fetch_add(1, Ordering::SeqCst);
                },
            ))
        },
    )
    .await;
    assert_eq!(resp.status(), 200);
    assert_eq!(skipped.load(Ordering::SeqCst), 0);

    // 6. Oversized body -> 413 Payload Too Large & Replay protection -> 401
    let strict_cfg = LambdaConfig::default()
        .with_max_body_bytes(32)
        .with_max_age_secs(60);
    let resp = handle_lambda_interaction_with_config(
        &verifier,
        &strict_cfg,
        signed_request(&sk, &ts, ping_body),
        |_| async {
            Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
                InteractionResponse::pong(),
            ))
        },
    )
    .await;
    assert_eq!(resp.status(), 413);

    let stale_cfg = LambdaConfig::default().with_max_age_secs(60);
    let resp = handle_lambda_interaction_with_config(
        &verifier,
        &stale_cfg,
        signed_request(&sk, "1000000000", ping_body),
        |_| async {
            Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
                InteractionResponse::pong(),
            ))
        },
    )
    .await;
    assert_eq!(resp.status(), 401);

    // 7. Handler error -> 200 OK + ephemeral message
    let fail_body = br#"{"id":"4","application_id":"2","type":2,"token":"t","version":1,"data":{"id":"1","name":"fail","type":1}}"#;
    let resp = handle_lambda_router(&verifier, signed_request(&sk, &ts, fail_body), &router).await;
    assert_eq!(resp.status(), 200);
    let Body::Text(err_text) = resp.body() else {
        panic!("expected JSON text body");
    };
    let err_json: Value = serde_json::from_str(err_text).unwrap();
    assert_eq!(err_json["data"]["flags"], FLAG_EPHEMERAL);
    assert!(
        err_json["data"]["content"]
            .as_str()
            .unwrap()
            .contains("lambda failure")
    );

    // 8. Invalid JSON -> 400 Bad Request
    let resp =
        handle_lambda_interaction(&verifier, signed_request(&sk, &ts, b"{broken"), |_| async {
            Ok::<DispatchOutcome<std::future::Ready<()>>, &str>(DispatchOutcome::immediate(
                InteractionResponse::pong(),
            ))
        })
        .await;
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn lambda_webhook_events_return_204_and_enforce_signature() {
    let (sk, verifier) = test_keys();
    let ts = now_unix_string();

    // PING -> 204 No Content
    let ping = br#"{"version":1,"application_id":"10","type":0}"#;
    let resp =
        handle_lambda_webhook_event(&verifier, signed_request(&sk, &ts, ping), |_, _| async {
            Err::<WebhookEventOutcome<std::future::Ready<()>>, _>("must not run on ping")
        })
        .await;
    assert_eq!(resp.status(), 204);
    assert!(matches!(resp.body(), Body::Empty));

    // EVENT -> 204 No Content
    let event = br#"{"version":1,"application_id":"10","type":1,"event":{"type":"ENTITLEMENT_CREATE","timestamp":"2026-11-28T00:00:00Z","data":{"sku_id":"42"}}}"#;
    let resp = handle_lambda_webhook_event(
        &verifier,
        signed_request(&sk, &ts, event),
        |_env, ev| async move {
            assert_eq!(ev.kind, WebhookEventType::EntitlementCreate);
            Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(WebhookEventOutcome::Handled)
        },
    )
    .await;
    assert_eq!(resp.status(), 204);

    // Invalid signature -> 401
    let bad_req = Request::builder()
        .method("POST")
        .header(HEADER_SIGNATURE, "0".repeat(128))
        .header(HEADER_TIMESTAMP, &ts)
        .body(Body::Binary(event.to_vec()))
        .unwrap();
    let resp = handle_lambda_webhook_event(&verifier, bad_req, |_, _| async {
        Ok::<WebhookEventOutcome<std::future::Ready<()>>, &str>(WebhookEventOutcome::Handled)
    })
    .await;
    assert_eq!(resp.status(), 401);
}
