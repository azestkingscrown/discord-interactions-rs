use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use discord_http_axum::{AxumConfig, interactions_route_with_config, interactions_router};
use discord_http_core::DispatchOutcome;
use discord_http_core::model::{FLAG_EPHEMERAL, InteractionResponse};
use discord_http_core::router::Router as InteractionRouter;
use discord_http_core::verify::{HEADER_SIGNATURE, HEADER_TIMESTAMP, Verifier};
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn test_keys() -> (SigningKey, Verifier) {
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let verifier = Verifier::from_verifying_key(sk.verifying_key());
    (sk, verifier)
}

fn sign(sk: &SigningKey, timestamp: &str, body: &[u8]) -> String {
    let mut msg = Vec::with_capacity(timestamp.len() + body.len());
    msg.extend_from_slice(timestamp.as_bytes());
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

async fn response_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ping_and_discord_verification_edge_cases() {
    let (sk, verifier) = test_keys();
    let router = InteractionRouter::<String>::new()
        .command("ping", |_ctx| async {
            Ok(InteractionResponse::channel_message("pong"))
        })
        .command("boom", |_ctx| async { Err("db unavailable".to_owned()) })
        .into_shared();

    let app = axum::Router::new().route("/interactions", interactions_router(verifier, router));

    // 1. Valid PING -> 200 OK {"type": 1}
    let ts = now_unix_string();
    let ping_body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let sig = sign(&sk, &ts, ping_body);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, &sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(ping_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await, json!({ "type": 1 }));

    // 2. Missing headers -> 401 Unauthorized (even with huge body)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .body(Body::from(vec![b'x'; 2 * 1024 * 1024]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 3. Invalid Ed25519 signature (Discord Developer Portal verification probe) -> 401
    let bad_sig = "0".repeat(128);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, bad_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(ping_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 4. Valid signature over invalid JSON -> 400 Bad Request
    let invalid_json = b"{not-json";
    let invalid_json_sig = sign(&sk, &ts, invalid_json);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, invalid_json_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(invalid_json.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 5. Handler error -> 200 OK + ephemeral message (never 500!)
    let boom_body = br#"{"id":"1","application_id":"2","type":2,"token":"t","version":1,"data":{"id":"1","name":"boom","type":1}}"#;
    let boom_sig = sign(&sk, &ts, boom_body);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, boom_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(boom_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = response_json(resp).await;
    assert_eq!(json["type"], 4);
    assert_eq!(json["data"]["flags"], FLAG_EPHEMERAL);
    assert!(
        json["data"]["content"]
            .as_str()
            .unwrap()
            .contains("db unavailable")
    );
}

#[tokio::test]
async fn body_limit_and_replay_window_are_enforced() {
    let (sk, verifier) = test_keys();
    let config = AxumConfig::default()
        .with_max_body_bytes(256)
        .with_max_age_secs(60)
        .with_error_formatter(|msg| {
            InteractionResponse::ephemeral_message(format!("custom: {msg}"))
        });

    let app = axum::Router::new().route(
        "/interactions",
        interactions_route_with_config(verifier, config, |_inter| async {
            Err::<DispatchOutcome<std::future::Ready<()>>, _>("boom")
        }),
    );

    let ts = now_unix_string();

    // 1. Oversized body with Content-Length -> 413 Payload Too Large
    let big_body = vec![b'a'; 300];
    let big_sig = sign(&sk, &ts, &big_body);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, &big_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .header("content-length", big_body.len().to_string())
                .body(Body::from(big_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. Oversized body WITHOUT Content-Length header -> still 413 Payload Too Large
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, &big_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(big_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 3. Stale timestamp (> 60s old) with valid signature -> 401 Unauthorized
    let stale_ts = "1000000000";
    let ping_body = br#"{"id":"1","application_id":"2","type":1,"token":"t","version":1}"#;
    let stale_sig = sign(&sk, stale_ts, ping_body);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, stale_sig)
                .header(HEADER_TIMESTAMP, stale_ts)
                .body(Body::from(ping_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 4. Custom error formatter applies on handler error
    let cmd_body = br#"{"id":"1","application_id":"2","type":2,"token":"t","version":1}"#;
    let cmd_sig = sign(&sk, &ts, cmd_body);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, cmd_sig)
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(cmd_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = response_json(resp).await;
    assert_eq!(json["data"]["content"], "custom: boom");
}

#[cfg(feature = "reqwest")]
#[tokio::test]
async fn live_tcp_deferred_ack_spawns_background_reqwest_followup_and_command_sync() {
    use std::sync::Arc;
    use std::time::Duration;

    use axum::Json;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::{patch, put};
    use discord_http_axum::ReqwestHttpClient;
    use discord_http_core::followup::{AuthToken, EditMessagePayload, FollowupClient};
    use discord_http_core::model::{CommandDefinition, Snowflake};
    use tokio::sync::oneshot;

    type CaptureSlot = Arc<tokio::sync::Mutex<Option<oneshot::Sender<(String, Value)>>>>;

    #[derive(Clone)]
    struct MockDiscordState {
        followup_tx: CaptureSlot,
        commands_tx: CaptureSlot,
    }

    let (followup_tx, followup_rx) = oneshot::channel();
    let (commands_tx, commands_rx) = oneshot::channel();
    let mock_state = MockDiscordState {
        followup_tx: Arc::new(tokio::sync::Mutex::new(Some(followup_tx))),
        commands_tx: Arc::new(tokio::sync::Mutex::new(Some(commands_tx))),
    };

    // Start local mock Discord API v10 server
    let mock_discord_app = axum::Router::new()
        .route(
            "/api/v10/webhooks/{app_id}/{token}/messages/@original",
            patch(
                |State(state): State<MockDiscordState>,
                 headers: HeaderMap,
                 Json(payload): Json<Value>| async move {
                    let ua = headers
                        .get("user-agent")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    assert!(headers.get("authorization").is_none());
                    if let Some(tx) = state.followup_tx.lock().await.take() {
                        let _ = tx.send((ua, payload));
                    }
                    (StatusCode::OK, Json(json!({ "id": "original-msg-1" })))
                },
            ),
        )
        .route(
            "/api/v10/applications/{app_id}/commands",
            put(
                |State(state): State<MockDiscordState>,
                 headers: HeaderMap,
                 Json(payload): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if let Some(tx) = state.commands_tx.lock().await.take() {
                        let _ = tx.send((auth, payload));
                    }
                    (StatusCode::OK, Json(json!([])))
                },
            ),
        )
        .with_state(mock_state);

    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        axum::serve(mock_listener, mock_discord_app).await.unwrap();
    });

    // Build FollowupClient pointing at our local mock Discord API v10 server
    let followup = Arc::new(
        FollowupClient::with_default_user_agent(ReqwestHttpClient::new())
            .with_base_url(format!("http://{mock_addr}/api/v10")),
    );

    // Start our real Axum interactions server on loopback TCP
    let (sk, verifier) = test_keys();
    let followup_for_handler = Arc::clone(&followup);
    let interaction_router = InteractionRouter::<String>::new()
        .command_deferred("slow", move |ctx| {
            let followup = Arc::clone(&followup_for_handler);
            async move {
                let app_id = ctx.interaction.application_id;
                let token = ctx.interaction.token;
                Ok(DispatchOutcome::deferred(
                    InteractionResponse::deferred_ephemeral(),
                    async move {
                        followup
                            .edit_original_response(
                                app_id,
                                &token,
                                &EditMessagePayload::content("finished asynchronously!"),
                            )
                            .await
                            .expect("followup PATCH succeeded");
                    },
                ))
            }
        })
        .into_shared();

    let bot_app = axum::Router::new().route(
        "/interactions",
        interactions_router(verifier, interaction_router),
    );
    let bot_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bot_addr = bot_listener.local_addr().unwrap();
    let bot_server = tokio::spawn(async move {
        axum::serve(bot_listener, bot_app).await.unwrap();
    });

    // Send a real signed HTTP POST over TCP to our Axum server
    let ts = now_unix_string();
    let slow_body = br#"{"id":"55","application_id":"999","type":2,"token":"live_deferred_tok","version":1,"data":{"id":"1","name":"slow","type":1}}"#;
    let sig = sign(&sk, &ts, slow_body);

    let http_client = reqwest::Client::new();
    let resp = http_client
        .post(format!("http://{bot_addr}/interactions"))
        .header(HEADER_SIGNATURE, sig)
        .header(HEADER_TIMESTAMP, ts)
        .header("content-type", "application/json")
        .body(slow_body.as_slice())
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ack: Value = resp.json().await.unwrap();
    assert_eq!(
        ack,
        json!({ "type": 5, "data": { "flags": FLAG_EPHEMERAL } })
    );

    // Confirm background tokio::spawn task delivered PATCH to mock Discord Webhook server!
    let (ua, payload) = tokio::time::timeout(Duration::from_secs(5), followup_rx)
        .await
        .expect("timed out waiting for follow-up PATCH")
        .unwrap();
    assert!(ua.starts_with("DiscordBot ("));
    assert_eq!(payload, json!({ "content": "finished asynchronously!" }));

    // Confirm ReqwestHttpClient bulk command overwrite over real TCP too!
    let cmds = vec![CommandDefinition::chat_input("slow", "Deferred demo")];
    followup
        .bulk_overwrite_global_commands(
            Snowflake(999),
            &AuthToken::Bot("test-bot-token".to_owned()),
            &cmds,
        )
        .await
        .unwrap();
    let (auth, synced_cmds) = tokio::time::timeout(Duration::from_secs(5), commands_rx)
        .await
        .expect("timed out waiting for command sync")
        .unwrap();
    assert_eq!(auth, "Bot test-bot-token");
    assert_eq!(synced_cmds[0]["name"], "slow");

    bot_server.abort();
    mock_server.abort();
}

#[tokio::test]
async fn multipart_response_and_webhook_events_route_work() {
    use discord_http_axum::webhook_events_route;
    use discord_http_core::multipart::FileAttachment;
    use discord_http_core::webhook_events::{WebhookEventOutcome, WebhookEventType};

    let (sk, verifier) = test_keys();
    let ts = now_unix_string();

    // 1. Multipart initial response via Router + Axum
    let router = InteractionRouter::<String>::new()
        .command("export", |_ctx| async {
            Ok(InteractionResponse::channel_message("Attached CSV")
                .with_file(FileAttachment::text("data.csv", "a,b\n1,2\n")))
        })
        .into_shared();
    let app = axum::Router::new()
        .route(
            "/interactions",
            interactions_router(verifier.clone(), router),
        )
        .route(
            "/webhooks",
            webhook_events_route(verifier, |_env, ev| async move {
                if ev.kind == WebhookEventType::EntitlementCreate {
                    return Err("simulated failure");
                }
                Ok::<WebhookEventOutcome<std::future::Ready<()>>, _>(WebhookEventOutcome::Handled)
            }),
        );

    let export_body = br#"{"id":"1","application_id":"2","type":2,"token":"t","version":1,"data":{"id":"1","name":"export","type":1}}"#;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/interactions")
                .header(HEADER_SIGNATURE, sign(&sk, &ts, export_body))
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(export_body.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(ct.starts_with("multipart/form-data; boundary="));
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body_text = String::from_utf8_lossy(&bytes);
    assert!(body_text.contains("data.csv"));
    assert!(body_text.contains("a,b\n1,2\n"));

    // 2. Webhook Event PING -> 204 No Content
    let ping = br#"{"version":1,"application_id":"2","type":0}"#;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks")
                .header(HEADER_SIGNATURE, sign(&sk, &ts, ping))
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(ping.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 3. Webhook Event APPLICATION_AUTHORIZED -> 204 No Content
    let auth_ev = br#"{"version":1,"application_id":"2","type":1,"event":{"type":"APPLICATION_AUTHORIZED","timestamp":"2026-11-28T00:00:00Z","data":{}}}"#;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks")
                .header(HEADER_SIGNATURE, sign(&sk, &ts, auth_ev))
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(auth_ev.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 4. Webhook Event handler error -> 500 so Discord retries delivery
    let fail_ev = br#"{"version":1,"application_id":"2","type":1,"event":{"type":"ENTITLEMENT_CREATE","timestamp":"2026-11-28T00:00:00Z","data":{}}}"#;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks")
                .header(HEADER_SIGNATURE, sign(&sk, &ts, fail_ev))
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(fail_ev.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // 5. Webhook Event invalid signature -> 401
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks")
                .header(HEADER_SIGNATURE, "0".repeat(128))
                .header(HEADER_TIMESTAMP, &ts)
                .body(Body::from(ping.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn response_to_edit_payload_strips_non_editable_ephemeral_flag() {
    use discord_http_axum::response_to_edit_payload;
    use discord_http_core::model::{FLAG_IS_COMPONENTS_V2, FLAG_SUPPRESS_EMBEDS};

    let ephemeral_only = InteractionResponse::ephemeral_message("hidden");
    let edit = response_to_edit_payload(&ephemeral_only);
    assert_eq!(edit.content.as_deref(), Some("hidden"));
    assert_eq!(edit.flags, None);

    let mixed = InteractionResponse::message_builder()
        .content("mixed")
        .ephemeral()
        .flags(FLAG_SUPPRESS_EMBEDS | FLAG_IS_COMPONENTS_V2)
        .build();
    let edit_mixed = response_to_edit_payload(&mixed);
    assert_eq!(
        edit_mixed.flags,
        Some(FLAG_SUPPRESS_EMBEDS | FLAG_IS_COMPONENTS_V2)
    );
}

#[cfg(feature = "reqwest")]
#[tokio::test]
async fn live_tcp_auto_defer_fast_vs_slow_with_429_retry_and_multipart_followup() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::patch;
    use discord_http_axum::{ReqwestHttpClient, TokioSleeper, auto_defer_with_retrying_followup};
    use discord_http_core::followup::{FollowupClient, RetryConfig};
    use discord_http_core::multipart::FileAttachment;
    use tokio::sync::oneshot;

    type MultipartCapture = Arc<tokio::sync::Mutex<Option<oneshot::Sender<(String, String)>>>>;

    #[derive(Clone)]
    struct RetryMockState {
        attempts: Arc<AtomicUsize>,
        done_tx: MultipartCapture,
    }

    let (done_tx, done_rx) = oneshot::channel();
    let state = RetryMockState {
        attempts: Arc::new(AtomicUsize::new(0)),
        done_tx: Arc::new(tokio::sync::Mutex::new(Some(done_tx))),
    };

    // First PATCH returns 429 (retry_after: 0.02s), second PATCH succeeds with 200 OK!
    let mock_app = axum::Router::new()
        .route(
            "/api/v10/webhooks/{app_id}/{token}/messages/@original",
            patch(
                |State(st): State<RetryMockState>, headers: HeaderMap, body: Bytes| async move {
                    let n = st.attempts.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!({ "retry_after": 0.02 })),
                        );
                    }
                    let ct = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    let body_str = String::from_utf8_lossy(&body).into_owned();
                    if let Some(tx) = st.done_tx.lock().await.take() {
                        let _ = tx.send((ct, body_str));
                    }
                    (StatusCode::OK, axum::Json(json!({ "id": "ok-after-429" })))
                },
            ),
        )
        .with_state(state.clone());

    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_server = tokio::spawn(async move {
        axum::serve(mock_listener, mock_app).await.unwrap();
    });

    let followup = Arc::new(
        FollowupClient::with_default_user_agent(ReqwestHttpClient::new())
            .with_base_url(format!("http://{mock_addr}/api/v10"))
            .with_retry(TokioSleeper, RetryConfig::default()),
    );

    let (sk, verifier) = test_keys();
    let f1 = Arc::clone(&followup);
    let f2 = Arc::clone(&followup);
    let router = InteractionRouter::<String>::new()
        .command_deferred("fast", move |ctx| {
            let followup = Arc::clone(&f1);
            async move {
                auto_defer_with_retrying_followup(
                    Duration::from_millis(200),
                    InteractionResponse::deferred_ephemeral(),
                    ctx.interaction.application_id,
                    ctx.interaction.token,
                    followup,
                    async {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        Ok::<_, String>(InteractionResponse::channel_message("instant!"))
                    },
                )
                .await
            }
        })
        .command_deferred("slow", move |ctx| {
            let followup = Arc::clone(&f2);
            async move {
                auto_defer_with_retrying_followup(
                    Duration::from_millis(40),
                    InteractionResponse::deferred_ephemeral(),
                    ctx.interaction.application_id,
                    ctx.interaction.token,
                    followup,
                    async {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        Ok::<_, String>(
                            InteractionResponse::channel_message("completed after auto-defer")
                                .with_file(FileAttachment::text("out.txt", "payload-after-429")),
                        )
                    },
                )
                .await
            }
        })
        .into_shared();

    let bot_app = axum::Router::new().route("/interactions", interactions_router(verifier, router));
    let bot_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bot_addr = bot_listener.local_addr().unwrap();
    let bot_server = tokio::spawn(async move {
        axum::serve(bot_listener, bot_app).await.unwrap();
    });

    let http_client = reqwest::Client::new();
    let ts = now_unix_string();

    // 1. Fast command finishes within threshold -> immediate type 4 response (no follow-up call!)
    let fast_body = br#"{"id":"1","application_id":"999","type":2,"token":"fast_tok","version":1,"data":{"id":"1","name":"fast","type":1}}"#;
    let fast_resp: Value = http_client
        .post(format!("http://{bot_addr}/interactions"))
        .header(HEADER_SIGNATURE, sign(&sk, &ts, fast_body))
        .header(HEADER_TIMESTAMP, &ts)
        .body(fast_body.as_slice())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fast_resp["type"], 4);
    assert_eq!(fast_resp["data"]["content"], "instant!");
    assert_eq!(state.attempts.load(Ordering::SeqCst), 0);

    // 2. Slow command crosses 40ms threshold -> immediate type 5 Deferred ACK, then completes
    //    in-flight future, retries 429 via TokioSleeper, and uploads multipart file to @original!
    let slow_body = br#"{"id":"2","application_id":"999","type":2,"token":"slow_tok","version":1,"data":{"id":"1","name":"slow","type":1}}"#;
    let slow_resp: Value = http_client
        .post(format!("http://{bot_addr}/interactions"))
        .header(HEADER_SIGNATURE, sign(&sk, &ts, slow_body))
        .header(HEADER_TIMESTAMP, &ts)
        .body(slow_body.as_slice())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        slow_resp,
        json!({ "type": 5, "data": { "flags": FLAG_EPHEMERAL } })
    );

    let (ct, body_str) = tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .expect("timed out waiting for auto-deferred multipart PATCH")
        .unwrap();
    assert_eq!(state.attempts.load(Ordering::SeqCst), 2);
    assert!(ct.starts_with("multipart/form-data; boundary="));
    assert!(body_str.contains("completed after auto-defer"));
    assert!(body_str.contains("out.txt"));
    assert!(body_str.contains("payload-after-429"));

    bot_server.abort();
    mock_server.abort();
}
