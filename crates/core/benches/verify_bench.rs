use std::hint::black_box;
use std::time::Instant;

use discord_http_core::verify::Verifier;
use ed25519_dalek::{Signer, SigningKey};

fn main() {
    let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
    let verifier = Verifier::from_verifying_key(signing_key.verifying_key());

    let timestamp = "1730000000";
    let body = br#"{"id":"123456789012345678","application_id":"987654321098765432","type":2,"token":"bench-token","version":1,"data":{"id":"1","name":"ping","type":1}}"#;

    let mut message = Vec::with_capacity(timestamp.len() + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.extend_from_slice(body);

    let sig = signing_key.sign(&message);
    let sig_bytes = sig.to_bytes();

    // Warmup
    for _ in 0..200 {
        verifier
            .verify_parsed(black_box(&sig_bytes), black_box(timestamp), black_box(body))
            .unwrap();
    }

    let iterations = 5_000u32;
    let start = Instant::now();
    for _ in 0..iterations {
        verifier
            .verify_parsed(black_box(&sig_bytes), black_box(timestamp), black_box(body))
            .unwrap();
    }
    let elapsed = start.elapsed();
    let per_op_us = elapsed.as_secs_f64() * 1_000_000.0 / f64::from(iterations);
    let feature_label = if cfg!(feature = "fast") {
        "fast (precomputed tables)"
    } else {
        "default (compact / no precomputed tables)"
    };

    println!(
        "verify_parsed [{feature_label}]: {iterations} ops in {:.2?} ({per_op_us:.2} us/op, {:.0} ops/sec)",
        elapsed,
        1_000_000.0 / per_op_us
    );
}
