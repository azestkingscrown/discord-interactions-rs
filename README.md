# rust-discord — Ultralight Runtime-Independent Discord HTTP Interactions SDK

Gateway WebSocket 없이 Discord HTTP Interactions 및 HTTP Webhook Events만 처리하는 런타임 독립형·WASM 지원 Rust SDK 워크스페이스입니다.

상세 설계 배경은 [Rust Discord Http Interactions Design.md](./Rust%20Discord%20Http%20Interactions%20Design.md)를 참고하세요.

## 워크스페이스 구성

| 크레이트 / 예제 | 설명 |
| :--- | :--- |
| `crates/sdk` (`discord-http`) | 최상위 파사드 크레이트 (`axum`, `reqwest`, `worker`, `lambda`, `twilight-model`, `fast` 피처 플래그로 필요한 어댑터만 선택 + `prelude`) |
| `crates/core` (`discord-http-core`) | `tokio`·`reqwest`·`getrandom`·`SystemTime::now()` 무의존 순수 코어 (`verify`, `model`, `builders`, `multipart`, `router`, `followup`, `webhook_events`, 옵션 `twilight_compat`). `wasm32-unknown-unknown` 직접 컴파일 |
| `crates/axum` (`discord-http-axum`) | Axum `MethodRouter` 어댑터 (바디 읽기 전 헤더 선검증, 1 MiB 제한, `multipart/form-data` 응답, `tokio::spawn` Deferred, 2.5초 `auto_defer`, `/webhooks` 204 라우트, `TokioSleeper`, 옵션 `ReqwestHttpClient`) |
| `crates/worker` (`discord-http-worker`) | Cloudflare Workers WASM 어댑터 (`ctx.wait_until` Deferred, `worker::Date` 리플레이 체크, `multipart/form-data` 응답, `/webhooks` 204 엔드포인트, `!Send` `WorkerHttpClient` & `WorkerSleeper`) |
| `crates/lambda` (`discord-http-lambda`) | AWS Lambda (`lambda_http`) 어댑터 (API Gateway/ALB/Function URLs, `DeferredOffloader` + `LambdaDeferredMode`, `multipart/form-data` `Body::Binary`, Webhook Events 204) |
| `examples/axum-bot` | 슬래시/서브커맨드 그룹/유저 컨텍스트 메뉴, `guild_only` 가드, Embed/Button 빌더, Multipart 파일 첨부, Autocomplete, Modal, 2.5초 `auto_defer` + 429 재시도, `/webhooks`, `--export-commands` CLI 예제 |
| `examples/cf-worker-bot` | Cloudflare Workers(`#[event(fetch)]`) + `LocalRouter` + `ctx.wait_until` + `WorkerSleeper` + `/webhooks` 예제 |
| `examples/lambda-bot` | AWS Lambda(`lambda_http`) + Embed/Button + Multipart 파일 첨부 예제 |

## 핵심 기능 요약

- **보안·프로토콜 무결성**
  - `X-Signature-Ed25519`(128자 hex)·`X-Signature-Timestamp` 헤더를 **바디 버퍼링 전에** 선검증(`401 Unauthorized`), 기본 1 MiB 초과 시 `413 Payload Too Large`
  - JSON 파싱 전 원본 바이트 `{timestamp}{raw_body}`에 `ed25519-dalek` `verify_strict` 적용
  - 외부 시각 주입(`now_unix`) 방식의 WASM 안전 리플레이 검증 및 15분 interaction 토큰 만료 검사
  - `#![forbid(unsafe_code)]` 전 라이브러리 크레이트 적용
- **라우터 & 미들웨어**
  - `Send + Sync` [`Router`](crates/core/src/router.rs)와 `!Send` [`LocalRouter`](crates/core/src/router.rs)가 동일한 `RouteTable` 공유
  - 슬래시 커맨드, 서브커맨드/서브커맨드 그룹, User/Message 컨텍스트 메뉴(충돌 없음), Autocomplete, `custom_id` Exact/Template/Prefix 우선순위 매칭
  - `guard::guild_only`, `guard::require_member_permissions`, `guard::require_app_permissions` 미들웨어 가드 (`PING`은 항상 우회)
- **풍부한 응답 & 파일 첨부 (`multipart/form-data`)**
  - 순수 Rust RFC 7578 `multipart/form-data` 인코더 (충돌 방지 결정적 boundary, CRLF/인용부호 파일명 위생 처리, `attachments` 메타데이터 자동 주입)
  - 초기 응답(`InteractionResponse::with_file`) 및 Follow-up(`create_followup_with_files`, `edit_original_response_with_files`, `edit_followup_with_files`) 양쪽 지원
  - 무의존 빌더: `Permissions`, `EmbedBuilder`, `ButtonBuilder`, `SelectMenuBuilder`, `ActionRowBuilder`, `AllowedMentions`, `ModalBuilder`
- **비동기 후속 처리, 429 재시도, 1.8초 Auto-Defer & Webhook Events**
  - `FollowupClient`의 `/api/v10` 고정, `User-Agent: DiscordBot (<url>, <version>)` 강제, `Sleeper` 트레이트 기반 `429 retry_after` 자동 백오프 재시도
  - Axum `auto_defer_with_timeout` / `auto_defer_with_retrying_followup`: 기본 1.8초(`DEFAULT_AUTO_DEFER_MS`) 내 완료 시 즉시 응답, 초과 시 진행 중인 Future를 그대로 `tokio::spawn`으로 넘겨 `@original` 자동 편집 (`FLAG_EPHEMERAL` 등 PATCH 불가 플래그 자동 제거)
  - Discord HTTP Webhook Events (`type: 0` PING 및 `type: 1` `APPLICATION_AUTHORIZED`/`ENTITLEMENT_CREATE` 등 -> `204 No Content`) 전 어댑터 지원
  - `twilight-model` 옵션 피처로 기존 Twilight 모델과 상호 변환 및 직접 디스패치 지원

## 빠른 시작 (`discord-http` 파사드)

```toml
# 순수 WASM 코어만 사용
discord-http = "0.1"

# Axum + reqwest Follow-up
discord-http = { version = "0.1", features = ["axum", "reqwest"] }

# Cloudflare Workers (WASM)
discord-http = { version = "0.1", features = ["worker"] }

# AWS Lambda
discord-http = { version = "0.1", features = ["lambda"] }

# Twilight 모델 브릿지 추가
discord-http = { version = "0.1", features = ["axum", "reqwest", "twilight-model"] }
```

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

# 엄격 린트 & 포맷 확인
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p discord-http-core --all-targets --all-features -- -D warnings
cargo clippy -p discord-http --all-targets --features "axum,reqwest,lambda,twilight-model,fast" -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p discord-http-core -p discord-http-worker -p cf-worker-bot -- -D warnings
cargo fmt --all -- --check

# 커맨드 등록 JSON 출력 예제
cargo run -p axum-bot -- --export-commands
```

## `ed25519-dalek` `default` vs `fast` 피처 벤치마크 결과

| 환경 | `default` (`default-features = false`) | `fast` (`ed25519-dalek/fast`) | 비고 |
| :--- | :--- | :--- | :--- |
| **WASM (Node.js V8, `opt-level = "s"` + LTO)** | `235.5 KiB` / `368.1 µs/op` (~2,717 ops/s) | `273.7 KiB` (+38.2 KiB) / `368.0 µs/op` (~2,717 ops/s) | 검증(`verify_strict`)은 Straus 이중 스칼라 곱셈을 사용하므로 서명용 사전 계산 테이블(`fast`)이 검증 속도에 거의 영향 없음 |
| **Native x86_64 (`cargo bench`)** | `64.26 µs/op` (~15,561 ops/s) | `61.00 µs/op` (~16,393 ops/s) | 기본값(`default`) 유지 권장 |
