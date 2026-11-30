# discord-interactions-rs

[English](README.md) | **한국어**

[![CI](https://github.com/azestkingscrown/discord-interactions-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/azestkingscrown/discord-interactions-rs/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE-APACHE)
[![Rust Edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)](https://doc.rust-lang.org/edition-guide/rust-2024/)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-forbid-brightgreen.svg)](crates/core/src/lib.rs)

**Gateway WebSocket 없이** Discord **HTTP Interactions**와 **HTTP Webhook Events**만 처리하는 초경량, 런타임 독립형, WASM 지원 Rust SDK 워크스페이스입니다.

라우터와 핸들러를 한 번만 작성하면 **Axum (Tokio)**, **Cloudflare Workers (`wasm32-unknown-unknown`)**, **AWS Lambda (`lambda_http`)**, 또는 사용자 정의 HTTP 런타임에 그대로 배포할 수 있습니다.

상세 설계 배경은 [Rust Discord Http Interactions Design.md](Rust%20Discord%20Http%20Interactions%20Design.md)를 참고하세요.

---

## 왜 `discord-interactions-rs`인가요?

대부분의 Rust Discord 라이브러리는 상시 연결되는 Gateway WebSocket과 Tokio 런타임에 강하게 결합되어 있습니다. 슬래시 커맨드, 버튼/셀렉트 컴포넌트, 모달을 **Discord HTTP Interactions**로 운영할 때는 샤드 매니저나 캐시, 심지어 코어 크레이트의 비동기 런타임 의존성조차 필요하지 않습니다.

- **순수 런타임 독립 코어 (`discord-http-core`)**: 기본 빌드는 `ed25519-dalek`(`default-features = false`), `hex`, `serde`, `serde_json`, `thiserror`만 의존합니다. `tokio`·`reqwest`·`getrandom`·`SystemTime::now()` 무의존으로 `wasm32-unknown-unknown`에 직접 컴파일됩니다(검증·라우터·빌더·멀티파트 인코더 포함 릴리스 `.wasm` ~270 KiB).
- **엄격한 보안·프로토콜 무결성**:
  - `X-Signature-Ed25519`(128자 hex)·`X-Signature-Timestamp` 헤더를 **요청 바디 버퍼링 전에** 선검증(`401 Unauthorized`).
  - 설정 가능한 최대 바디 크기 제한(기본 `1 MiB` 초과 시 `413 Payload Too Large`).
  - JSON 파싱 전 원본 바이트 `{timestamp}{raw_body}`에 `ed25519-dalek` `verify_strict` 적용.
  - 호출자 시각 주입(`now_unix`) 기반 WASM 안전 리플레이 방어 및 15분 interaction 토큰 만료 검사.
  - 전 라이브러리 크레이트 `#![forbid(unsafe_code)]` 적용.
- **`Send` / `!Send` 통합 라우터 & 미들웨어**:
  - `Send + Sync` [`Router`](crates/core/src/router.rs)(Axum/Lambda용)와 `!Send` [`LocalRouter`](crates/core/src/router.rs)(Cloudflare Workers WASM용)가 동일한 `RouteTable`을 공유.
  - 슬래시 커맨드, 서브커맨드/서브커맨드 그룹, User/Message 컨텍스트 메뉴(이름 충돌 없음), Autocomplete, 무상태 `custom_id` 패턴 매칭(`Exact` > `Template` > `Prefix` 우선순위 정렬 및 `{param}` 파라미터 추출).
  - `guard::guild_only`, `guard::require_member_permissions`, `guard::require_app_permissions` 미들웨어 가드(`PING`은 항상 우회).
- **무의존 빌더 & RFC 7578 멀티파트 파일 첨부**:
  - 순수 Rust `multipart/form-data` 인코더(충돌 방지 결정적 boundary, 파일명·Content-Type 위생 처리, `attachments` 메타데이터 자동 주입).
  - 초기 응답(`InteractionResponse::with_file`) 및 Follow-up/편집(`create_followup_with_files`, `edit_original_response_with_files`, `edit_followup_with_files`) 양쪽 지원.
  - 타입 안전 빌더: `Permissions`, `EmbedBuilder`, `ButtonBuilder`, `SelectMenuBuilder`, `ActionRowBuilder`, `AllowedMentions`, `ModalBuilder`.
- **비동기 후속 처리, `429` 재시도, 1.8초 Auto-Defer & HTTP Webhook Events**:
  - `FollowupClient`: Discord REST `/api/v10` 고정, `User-Agent: DiscordBot (<url>, <version>)` 강제, 로그 마스킹된 `AuthToken`, `!Send` 호환 `Sleeper` 트레이트 기반 `429 retry_after` 자동 백오프 재시도.
  - Axum `auto_defer_with_timeout` / `auto_defer_with_retrying_followup`: 기본 `1,800 ms`(`DEFAULT_AUTO_DEFER_MS`) 내 완료 시 즉시 응답하고, 초과 시 Deferred ACK(`type: 5`)를 반환한 뒤 **진행 중인 동일 Future**를 `tokio::spawn`으로 넘겨 `@original`을 자동 편집(`FLAG_EPHEMERAL` 등 PATCH 불가 플래그 자동 제거).
  - 전 어댑터에서 Discord **HTTP Webhook Events**(`type: 0` PING 및 `type: 1` `APPLICATION_AUTHORIZED` / `ENTITLEMENT_CREATE` 등 -> `204 No Content`) 지원.
  - `twilight-model` 옵션 피처로 기존 Twilight 모델과 무손실 상호 변환 및 직접 디스패치 지원.

---

## 워크스페이스 구성

| 크레이트 / 예제 | MSRV | 설명 |
| :--- | :--- | :--- |
| [`crates/sdk`](crates/sdk) (`discord-http`) | `1.85` | 최상위 파사드 크레이트 (`axum`, `reqwest`, `worker`, `lambda`, `twilight-model`, `fast` 피처 플래그 + `prelude`) |
| [`crates/core`](crates/core) (`discord-http-core`) | `1.85` | `tokio`·`reqwest`·`getrandom`·`SystemTime::now()` 무의존 순수 WASM 코어 (`verify`, `model`, `builders`, `multipart`, `router`, `followup`, `webhook_events`, 옵션 `twilight_compat`) |
| [`crates/axum`](crates/axum) (`discord-http-axum`) | `1.88` | Axum `MethodRouter` 어댑터 (바디 읽기 전 헤더 선검증, 1 MiB 제한, `multipart/form-data` 응답, `tokio::spawn` Deferred, 1.8초 `auto_defer`, `/webhooks` 204 라우트, `TokioSleeper`, 옵션 `ReqwestHttpClient`) |
| [`crates/worker`](crates/worker) (`discord-http-worker`) | `1.91` | Cloudflare Workers WASM 어댑터 (`ctx.wait_until` Deferred, `worker::Date` 리플레이 체크, `multipart/form-data` 응답, `/webhooks` 204 엔드포인트, `!Send` `WorkerHttpClient` & `WorkerSleeper`) |
| [`crates/lambda`](crates/lambda) (`discord-http-lambda`) | `1.88` | AWS Lambda (`lambda_http`) 어댑터 (API Gateway/ALB/Function URLs, `DeferredOffloader` + `LambdaDeferredMode`, `Body::Binary` 멀티파트, Webhook Events 204) |
| [`examples/axum-bot`](examples/axum-bot) | — | 슬래시/서브커맨드 그룹, 유저 컨텍스트 메뉴, `guild_only` 가드, Embed/Button, 멀티파트 파일 첨부, Autocomplete, Modal, 1.8초 `auto_defer` + 429 재시도, `/webhooks`, `--export-commands` CLI 예제 |
| [`examples/cf-worker-bot`](examples/cf-worker-bot) | — | Cloudflare Workers(`#[event(fetch)]`) + `LocalRouter` + `ctx.wait_until` + `WorkerSleeper` + `/webhooks` 예제 |
| [`examples/lambda-bot`](examples/lambda-bot) | — | AWS Lambda(`lambda_http`) + Embed/Button + `custom_id` 템플릿 + 멀티파트 파일 첨부 예제 |

---

## 빠른 시작

### 1. 피처 선택 (`Cargo.toml`)

```toml
# 순수 WASM 코어만 사용 (비동기 런타임·HTTP 클라이언트 무의존)
discord-http = "0.2"

# Axum + reqwest Follow-up 클라이언트
discord-http = { version = "0.2", features = ["axum", "reqwest"] }

# Cloudflare Workers (wasm32-unknown-unknown)
discord-http = { version = "0.2", features = ["worker"] }

# AWS Lambda (lambda_http)
discord-http = { version = "0.2", features = ["lambda"] }

# Twilight 모델 브릿지 추가
discord-http = { version = "0.2", features = ["axum", "reqwest", "twilight-model"] }
```

### 2. Axum 예제

```rust,no_run
use discord_http::axum::{AxumConfig, interactions_router_with_config};
use discord_http::prelude::*;

#[tokio::main]
async fn main() {
    let verifier = Verifier::from_hex(&std::env::var("DISCORD_PUBLIC_KEY").unwrap()).unwrap();
    let vote = CustomIdPattern::template("poll:vote:{poll_id}:{choice}").unwrap();

    let router = Router::<String>::new()
        .guard(guard::guild_only("서버 내에서만 사용할 수 있는 명령어입니다."))
        .command("ping", |_ctx| async {
            let embed = EmbedBuilder::new()
                .title("Pong!")
                .description("Zero-Gateway Discord HTTP Interactions")
                .color(0x57F287)
                .build();
            let row = ActionRowBuilder::new()
                .button(ButtonBuilder::primary("poll:vote:1:yes", "Yes"))
                .build();
            Ok(InteractionResponse::message_builder()
                .embed(embed)
                .component(row)
                .allowed_mentions_builder(AllowedMentions::none())
                .build())
        })
        .component(vote, |ctx| async move {
            let poll_id = ctx.params.get("poll_id").unwrap_or("?");
            let choice = ctx.params.get("choice").unwrap_or("?");
            Ok(InteractionResponse::update_message(format!(
                "투표 기록 완료 (poll #{poll_id}: {choice})"
            )))
        })
        .into_shared();

    let config = AxumConfig::default().with_max_age_secs(60);
    let app = axum::Router::new().route(
        "/interactions",
        interactions_router_with_config(verifier, config, router),
    );

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

### 3. Cloudflare Workers (`wasm32-unknown-unknown`) 예제

```rust,ignore
use discord_http::prelude::*;
use discord_http::worker::{WorkerConfig, worker_router_endpoint_with_config};
use worker::{Context, Env, Request, Response, Result, event};

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let key = env.secret("DISCORD_PUBLIC_KEY")?.to_string();
    let verifier = Verifier::from_hex(&key).expect("valid DISCORD_PUBLIC_KEY");
    let config = WorkerConfig::default().with_max_age_secs(60);

    let router = LocalRouter::<String>::new().command("ping", |_ctx| async {
        Ok(InteractionResponse::channel_message("Pong from the edge!"))
    });

    worker_router_endpoint_with_config(&verifier, &ctx, req, &config, &router).await
}
```

전체 기능(Deferred Follow-up, 1.8초 `auto_defer`, 멀티파트 첨부, Autocomplete, Modal, Webhook Events)은 [`examples/axum-bot`](examples/axum-bot), [`examples/cf-worker-bot`](examples/cf-worker-bot), [`examples/lambda-bot`](examples/lambda-bot)을 참고하세요.

---

## 테스트 및 검증 명령어

```bash
# 전체 워크스페이스 단위·통합·문서 테스트
cargo test --workspace

# 피처 조합 검증
cargo test -p discord-http-core --all-features
cargo test -p discord-http-axum --no-default-features
cargo test -p discord-http --features "axum,reqwest,lambda,twilight-model,fast"

# WASM 타겟 컴파일 확인
cargo check --target wasm32-unknown-unknown -p discord-http-core
cargo check --target wasm32-unknown-unknown -p discord-http-core --all-features
cargo check --target wasm32-unknown-unknown -p discord-http-worker -p cf-worker-bot
cargo check --target wasm32-unknown-unknown -p discord-http --features "worker,twilight-model"
cargo build --target wasm32-unknown-unknown --release -p cf-worker-bot

# 엄격 린트, 문서 빌드 & 포맷 확인
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p discord-http-core --all-targets --all-features -- -D warnings
cargo clippy -p discord-http --all-targets --features "axum,reqwest,lambda,twilight-model,fast" -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p discord-http-core -p discord-http-worker -p cf-worker-bot -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all -- --check

# Discord 일괄 등록용 커맨드 JSON 출력
cargo run -p axum-bot -- --export-commands
```

---

## `ed25519-dalek` `default` vs `fast` 피처 벤치마크 결과

| 환경 | `default` (`default-features = false`) | `fast` (`ed25519-dalek/fast`) | 비고 |
| :--- | :--- | :--- | :--- |
| **WASM (Node.js V8, `opt-level = "s"` + LTO)** | `235.5 KiB` / `368.1 µs/op` (~2,717 ops/s) | `273.7 KiB` (+38.2 KiB) / `368.0 µs/op` (~2,717 ops/s) | 검증(`verify_strict`)은 Straus 이중 스칼라 곱셈을 사용하므로 서명용 사전 계산 테이블(`fast`)이 검증 속도에 거의 영향 없음 |
| **Native x86_64 (`cargo bench`)** | `64.26 µs/op` (~15,561 ops/s) | `61.00 µs/op` (~16,393 ops/s) | WASM 크기 최적화를 위해 기본값(`default`) 유지 권장 |

---

## 관련 문서

- 영문 기본 README: [README.md](README.md)
- 설계 원문 (한국어): [Rust Discord Http Interactions Design.md](Rust%20Discord%20Http%20Interactions%20Design.md)
- 변경 이력 (영문): [CHANGELOG.md](CHANGELOG.md)
- 기여 가이드 (영문): [CONTRIBUTING.md](CONTRIBUTING.md)
- 보안 정책 (영문): [SECURITY.md](SECURITY.md)

---

## 라이선스

본 프로젝트는 **Apache License, Version 2.0** 하에 배포됩니다 ([LICENSE-APACHE](LICENSE-APACHE) 또는 <http://www.apache.org/licenses/LICENSE-2.0>).

별도로 명시하지 않는 한, 본 저장소에 의도적으로 제출된 모든 기여(Contribution)는 Apache-2.0 라이선스 제5조에 따라 추가 조건 없이 Apache-2.0으로 라이선스됩니다.

---

> **면책 조항:** 본 프로젝트는 독립적으로 개발된 비공식 SDK이며 Discord Inc.와 제휴, 보증 또는 후원 관계가 없습니다. "Discord"는 Discord Inc.의 상표입니다.
