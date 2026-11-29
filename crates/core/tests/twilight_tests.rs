#![cfg(feature = "twilight-model")]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use discord_http_core::DispatchOutcome;
use discord_http_core::model::{Interaction, InteractionResponse};
use discord_http_core::twilight_compat::{
    TwilightDispatchOutcome, handle_twilight_dispatch_parsed,
};
use discord_http_core::verify::Verifier;
use ed25519_dalek::{Signer, SigningKey};
use twilight_model::application::interaction::InteractionType as TwilightInteractionType;
use twilight_model::http::interaction::{
    InteractionResponse as TwilightInteractionResponse,
    InteractionResponseData as TwilightInteractionResponseData,
    InteractionResponseType as TwilightInteractionResponseType,
};

fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = pin!(fut);
    match fut.as_mut().poll(&mut cx) {
        Poll::Ready(val) => val,
        Poll::Pending => panic!("test future returned Pending unexpectedly"),
    }
}

#[test]
fn twilight_model_conversion_and_direct_dispatch_work() {
    let sk = SigningKey::from_bytes(&[0x99u8; 32]);
    let verifier = Verifier::from_verifying_key(sk.verifying_key());
    let ts = "1730000000";

    // Spec-complete Discord API v10 PING payload compatible with twilight-model 0.18
    let ping_body = br#"{"id":"100","application_id":"200","type":1,"token":"tok","version":1,"attachment_size_limit":8388608,"authorizing_integration_owners":{},"entitlements":[]}"#;
    let mut msg = Vec::new();
    msg.extend_from_slice(ts.as_bytes());
    msg.extend_from_slice(ping_body);
    let sig = sk.sign(&msg).to_bytes();

    // 1. Minimal Interaction -> TwilightInteraction lossless conversion (preserving extra fields!)
    let minimal: Interaction = serde_json::from_slice(ping_body).unwrap();
    assert_eq!(minimal.extra["attachment_size_limit"], 8_388_608);
    let tw = minimal.to_twilight().unwrap();
    assert_eq!(tw.kind, TwilightInteractionType::Ping);
    assert_eq!(tw.attachment_size_limit, 8_388_608);

    // 2. TwilightInteractionResponse -> minimal InteractionResponse conversion
    let tw_resp = TwilightInteractionResponse {
        kind: TwilightInteractionResponseType::ChannelMessageWithSource,
        data: Some(TwilightInteractionResponseData {
            content: Some("Hello from Twilight!".to_owned()),
            ..Default::default()
        }),
    };
    let converted = InteractionResponse::from_twilight(&tw_resp).unwrap();
    assert_eq!(converted.kind, 4);
    assert_eq!(
        converted.data.as_ref().unwrap()["content"],
        "Hello from Twilight!"
    );

    // 3. Direct handle_twilight_dispatch_parsed auto-PONGs PING
    let outcome = block_on(handle_twilight_dispatch_parsed(
        &verifier,
        &sig,
        ts,
        ping_body,
        |_tw_inter| async {
            Err::<TwilightDispatchOutcome<std::future::Ready<()>>, _>("should not run on ping")
        },
    ))
    .unwrap();
    match outcome {
        DispatchOutcome::Immediate(resp) => assert_eq!(resp, InteractionResponse::pong()),
        _ => panic!("expected immediate pong"),
    }

    // 4. Direct handle_twilight_dispatch_parsed dispatches ApplicationCommand
    let cmd_body = br#"{"id":"101","application_id":"200","type":2,"token":"tok","version":1,"attachment_size_limit":8388608,"authorizing_integration_owners":{},"entitlements":[],"data":{"id":"300","name":"ping","type":1}}"#;
    let mut cmd_msg = Vec::new();
    cmd_msg.extend_from_slice(ts.as_bytes());
    cmd_msg.extend_from_slice(cmd_body);
    let cmd_sig = sk.sign(&cmd_msg).to_bytes();

    let outcome = block_on(handle_twilight_dispatch_parsed(
        &verifier,
        &cmd_sig,
        ts,
        cmd_body,
        |tw_inter| async move {
            assert_eq!(tw_inter.kind, TwilightInteractionType::ApplicationCommand);
            Ok::<TwilightDispatchOutcome<std::future::Ready<()>>, &str>(
                TwilightDispatchOutcome::Immediate(tw_resp),
            )
        },
    ))
    .unwrap();
    match outcome {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp.kind, 4);
            assert_eq!(resp.data.unwrap()["content"], "Hello from Twilight!");
        }
        _ => panic!("expected immediate response"),
    }
}
