# Rust Discord HTTP Interactions 초경량 SDK 설계 노트

Gateway WebSocket 연결 없이 Discord HTTP Interactions(Webhook)만 처리하는 런타임 독립형 Rust 라이브러리 설계와 초안 코드 정리입니다.

## 1. 기존 Rust 디스코드 라이브러리 생태계 현황

### 풀스택(Gateway 중심) 라이브러리

| 라이브러리 | 역할 및 특징 | 비고 |
| :--- | :--- | :--- |
| [Serenity](https://github.com/serenity-rs/serenity) | Gateway·REST API 올인원 래퍼 ([Discord 공식 커뮤니티 리소스](https://docs.discord.com/developers/developer-tools/community-resources) 등재) | 입문 및 일반 봇 표준 |
| [Poise](https://github.com/serenity-rs/poise) | Serenity 기반 명령어 프레임워크 (슬래시·텍스트 명령어 통합, Rust 타입 인자 파싱) | Serenity + Poise 조합이 사실상 표준 |
| [Twilight](https://github.com/twilight-rs/twilight) | `gateway`, `http`, `model` 등 기능별 모듈형 크레이트 생태계 ([공식 문서](https://twilight.rs/)) | 대규모 봇·세밀한 아키텍처 제어용 |
| [Songbird](https://github.com/serenity-rs/songbird) | Discord 음성 채널(Voice API) 전용 비동기 라이브러리 (DAVE E2EE 지원, [릴리즈 노트](https://github.com/serenity-rs/songbird/releases)) | Serenity·Twilight 모두 호환 |

### HTTP Interactions 전용 기존 시도 및 틈새

- [`rusty_interaction`](https://crates.io/crates/rusty_interaction): Gateway 없이 HTTP Webhook Interactions만 처리하던 `actix-web` 기반 크레이트이나, 2022년 2월 이후 업데이트가 중단됨.
- [`cordex_interactions`](https://docs.rs/cordex-interactions): 2026년 11월 공개된 신생 크레이트로, 2.5초 자동 defer, 15분 토큰 수명 체크, Ed25519 검증, 단독 `hyper` 엔드포인트 등을 제공하나 아직 초기 단계.
- 기존 생태계 부분 기능: [Serenity](https://docs.rs/serenity)의 `interactions_endpoint` 모듈, Twilight용 매크로인 [`twilight-interactions`](https://docs.rs/twilight-interactions), Cloudflare Workers(WASM)용 템플릿([`rust-discord-bot`](https://github.com/mcdallas/rust-discord-bot)) 등이 존재.
- **차별화 포인트**: 코어를 런타임·웹 프레임워크에서 완전히 분리해 `wasm32-unknown-unknown`까지 바로 컴파일되게 두고, `axum`·Cloudflare `worker`·AWS Lambda 어댑터만 Feature Flag 또는 별도 크레이트로 얇게 얹는 초경량 SDK 자리는 아직 열려 있음.

### 핵심 초기 의사결정: 자체 최소 모델 vs `twilight-model` 채택

Discord의 Embed, Components, Modal, Select Menu, Permissions, Resolved 스키마는 방대하고 자주 확장되므로 초기 데이터 모델 전략을 분명히 정해야 합니다.

| 선택지 | 장점 | 단점 | 적합한 방향 |
| :--- | :--- | :--- | :--- |
| **Option A: 자체 최소 모델** | 무의존성·초소형 WASM 바이너리, 빠른 컴파일, 원하는 빌더 DX 자유롭게 설계 | Discord 신규 필드·컴포넌트 스키마를 직접 추적·유지보수해야 함 | 경량 HTTP Interactions 전용 SDK |
| **Option B: `twilight-model` 기반** | 런타임 독립·WASM 호환·최신 스키마가 이미 검증 및 유지보수됨 | 바이너리 크기·컴파일 시간 증가, Twilight 타입 체계에 종속 | 기능 완성도와 스키마 호환성 우선 시 |

- **v0.1 방향**: 자체 최소 모델(Option A)로 빠르게 시작하되, `crates/core/src/model.rs`의 프로토콜 타입 경계를 깔끔히 분리해 두어 향후 필요 시 `twilight-model` Feature 연계 또는 어댑팅 여지를 남겨 둡니다.

## 2. 요청 처리 흐름 및 Ed25519 서명 검증 규칙

Discord는 모든 HTTP Interaction POST 요청에 `X-Signature-Ed25519`(hex 인코딩 64바이트 서명)와 `X-Signature-Timestamp`(UNIX 초) 헤더를 포함해 전송합니다([Discord Developer Portal](https://docs.discord.com/developers/interactions/overview), [Discord Signature Verification](https://github.com/hookdeck/webhook-skills/blob/main/skills/discord-webhooks/references/verification.md)).

### 처리 순서

1. **헤더 선검증 및 바디 크기 제한**: 본문을 메모리에 읽기 전에 `X-Signature-Ed25519`(정확히 128자 hex)·`X-Signature-Timestamp`(숫자 문자열) 헤더 존재 여부와 포맷을 먼저 확인하고, 요청 바디 최대 크기(`DEFAULT_MAX_BODY_BYTES`, 기본 1 MiB)를 제한해 DoS를 방어합니다.
2. **원본 바이트 서명 검증**: 구분자 없이 `timestamp` 바이트 뒤에 **원본 바이트 본문(`raw_body: &[u8]`)**을 그대로 이어 붙여(`{timestamp}{raw_body}`) `verify_strict`로 Ed25519 서명을 검증합니다.
3. **검증 실패 시 즉시 401 반환**: 헤더 누락·포맷 오류·서명 불일치 시 즉시 **HTTP 401 Unauthorized**를 반환합니다. (Discord는 엔드포인트 등록 시 정상 PING 외에 의도적으로 잘못된 서명 요청을 보내 401 반환 여부를 검사합니다.)
4. **(선택) 타임스탬프 리플레이 검증**: `X-Signature-Timestamp` 허용 오차(예: ±60초)를 검사할 때는 `std::time::SystemTime::now()` 대신 현재 시각(`now_unix: i64`) 또는 `Clock` 트레이트를 외부에서 주입합니다. (**`SystemTime::now()`는 `wasm32-unknown-unknown`에서 컴파일되지만 런타임 패닉**을 일으킵니다.)
5. **유연한 JSON 역직렬화**: 검증 통과 후 `raw_body`를 `Interaction`으로 역직렬화합니다. Discord는 필드를 자주 추가하므로 `#[serde(deny_unknown_fields)]`는 금지하고, 프로토콜 Enum에는 `Unknown(u8)` 변형을 둡니다.
6. **`PING` 자동 응답**: `type == 1` (`PING`)이면 라이브러리 내부에서 자동으로 `{"type": 1}` (`PONG`)을 응답합니다.
7. **핸들러 디스패치 및 3초 응답**: 그 외 인터랙션은 사용자 핸들러로 디스패치하고 **3초 이내** 초기 HTTP 응답(즉시 응답 또는 Deferred ACK)을 반환한 뒤, 필요 시 런타임별 백그라운드 실행기로 후속 작업을 이어 갑니다([Rivet Discord Guide](https://rivet.dev/guides/connect-discord/)).

### 구현 시 주의사항

- **JSON 파싱 전 원본 바이트 검증 필수**: JSON을 역직렬화했다가 다시 직렬화하면 공백이나 키 순서가 달라져 서명 검증이 실패합니다.
- **`verify_strict` 사용 권장**: [`ed25519-dalek`](https://docs.rs/ed25519-dalek/latest/ed25519_dalek/struct.VerifyingKey.html)의 `VerifyingKey::verify_strict`를 사용하면 약한 공개키 위조 및 서명 변형(malleability) 엣지 케이스를 차단할 수 있습니다([ed25519-dalek 문서](https://lib.rs/crates/ed25519-dalek)).
- **`ed25519-dalek` `fast` 피처 트레이드오프**: `default-features = false`로 두면 사전 계산 테이블(`fast`)도 꺼져 WASM 바이너리는 작아지지만 서명 검증 CPU 연산 시간이 늘어납니다. Cloudflare Workers CPU 시간 제한과 바이너리 크기를 벤치마크해 `fast` 포함 여부를 결정해야 합니다.
- **Interaction 5종 및 Response 타입**:
  - Interaction 타입: `PING(1)`, `APPLICATION_COMMAND(2)`, `MESSAGE_COMPONENT(3)`, `APPLICATION_COMMAND_AUTOCOMPLETE(4)`, `MODAL_SUBMIT(5)`
  - 주요 Response 타입:
    - `1` (`PONG`): PING 응답
    - `4` (`CHANNEL_MESSAGE_WITH_SOURCE`): 즉시 메시지 응답
    - `5` (`DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE`): 지연 메시지 ACK ("생각 중..." 표시)
    - `6` (`DEFERRED_UPDATE_MESSAGE`), `7` (`UPDATE_MESSAGE`): 버튼·셀렉트 메뉴 클릭 시 "생각 중..." 없이 기존 메시지 갱신
    - `8` (`APPLICATION_COMMAND_AUTOCOMPLETE_RESULT`): Autocomplete 후보 응답 (**defer 불가**)
    - `9` (`MODAL`): 팝업 모달 표시 (**defer 후 전송 불가, 반드시 초기 응답**)
- **3초 제한, 15분 토큰 수명 및 Deferred + Ephemeral 함정**: 오래 걸리는 작업은 즉시 `type: 5`(Deferred)로 응답한 뒤 15분간 유효한 `interaction_token`으로 Webhook 편집 API를 호출해 결과를 갱신합니다([Rivet Discord Guide](https://rivet.dev/guides/connect-discord/)). 단, **Ephemeral(`flags: 1 << 6`) 여부는 반드시 `type: 5` 응답 시점에 지정**해야 하며, 이후 Follow-up/편집 호출에서는 바꿀 수 없습니다.
- **초기 응답·Follow-up 파일 첨부**: 파일이나 이미지를 첨부하려면 `application/json`이 아니라 `multipart/form-data`(`payload_json` + `files[n]`)가 필요합니다. v0.1은 JSON 우선으로 스코프를 자르되, 응답 인코딩 추상화 여지를 남겨 둡니다.
- **Follow-up REST 규칙**: Follow-up / Webhook 편집 요청 시 `User-Agent: DiscordBot (<url>, <version>)` 헤더를 포함하고 API 버전을 `/api/v10`으로 고정해야 합니다. Interaction Webhook 호출 자체는 Bot Token이 불필요하지만, 슬래시 커맨드 등록 API(`PUT /applications/{id}/commands`)는 Bot/Bearer Token이 필요합니다.
- **Discord Webhook Events 확장 여지**: `APPLICATION_AUTHORIZED`, `ENTITLEMENT_CREATE` 등 HTTP Webhook Events도 동일한 Ed25519 서명 검증 규칙을 사용합니다(단, `type: 0` PING에 `204 No Content` 응답). `verify` 모듈을 Interactions 모델과 분리 유지하면 자연스럽게 확장할 수 있습니다.

## 3. 아키텍처 및 4단 모듈 설계

| 모듈(크레이트/레이어) | 책임 | 설계 포인트 |
| :--- | :--- | :--- |
| `core` (순수 프로토콜) | Ed25519 검증, `Interaction`·`InteractionResponse` 모델, `PING` 처리, `DispatchOutcome` | `tokio`·`reqwest` 의존성 없이 `serde` + `ed25519-dalek`만으로 구성해 WASM/Edge 환경 호환 |
| `router` (디스패처) | 커맨드(서브커맨드 포함)·컴포넌트 `custom_id` 프리픽스/패턴 기반 핸들러 라우팅 | `type == 1` (`PING`) 자동 처리 및 에러 응답 훅으로 사용자 보일러플레이트 제거 |
| `followup` (비동기 후속 응답) | 3초 초과 작업의 Deferred 후속 편집·추가 메시지·커맨드 등록 REST 호출 | `HttpClient` 트레이트 추상화로 네이티브(`reqwest`)와 Workers(`worker::Fetch`) 분리 주입 |
| `adapters` (진입점 어댑터) | `axum`, `worker`(Cloudflare), `lambda_http` 연결 | 크레이트 분리 또는 Feature Flag로 필요한 환경만 선택하고 런타임별 백그라운드 실행기 연결 |

- **워크스페이스 매핑**: v0.1에서는 `crates/core` 내부 모듈(`verify`, `model`, `lib`)로 코어 프로토콜을 시작하고, `router`와 `followup`은 `core`의 feature-gated 모듈 또는 별도 크레이트(`crates/router`, `crates/followup`)로 확장합니다. 어댑터는 `crates/axum`, `crates/worker`(추후 `crates/lambda`)로 분리하며, 필요 시 최상위 파사드 크레이트를 둡니다.

### 런타임별 Deferred 백그라운드 실행 모델 및 `Send` vs `!Send` 비동기 경계

HTTP Interactions의 지연 응답(`type: 5`, `type: 6`)은 **초기 HTTP 응답을 먼저 반환한 뒤에도 비동기 작업이 계속 살아 있어야** 동작합니다. 그러나 서버리스/WASM 환경은 런타임마다 생명주기가 다릅니다.

| 런타임 | 백그라운드 실행 모델 | Future 제약 | 어댑터 구현 방식 |
| :--- | :--- | :--- | :--- |
| **Axum (Tokio)** | 프로세스 상주, `tokio::spawn` 지원 | `+ Send + 'static` | `DispatchOutcome::Deferred` 시 `tokio::spawn(task)` 후 즉시 `200 OK` |
| **Cloudflare Workers** | `Response` 반환 즉시 isolate 동결/종료 | `!Send + 'static` | 반드시 `worker::Context::wait_until(task)`에 등록 후 `Response` 반환 |
| **AWS Lambda (표준)** | 응답 반환 즉시 실행 환경 동결 (백그라운드 실행 불가) | 해당 없음 (외부 위임) | SQS·EventBridge·비동기 Lambda Invoke 등 외부 워커로 오프로딩 필요 |

- **통합 추상화 (`DispatchOutcome`)**: `core`가 백그라운드 태스크를 직접 `spawn`하려고 하면 런타임 의존성이 생기고 Workers에서 깨집니다. 대신 핸들러가 `DispatchOutcome::Immediate(res)` 또는 `DispatchOutcome::Deferred { ack, task }`를 반환하도록 설계해 **각 어댑터가 자기 런타임에 맞는 스케줄링**을 수행합니다.
- **`Send` vs `!Send` 경계 분리**: `axum`은 멀티스레드 Tokio에서 `+ Send`를 요구하지만 Cloudflare `worker`의 `Fetch`/`JsFuture`는 `!Send`입니다. 따라서 `core`의 디스패치 함수·`HttpClient` 트레이트에는 `+ Send` 바운드를 강제하지 않고(RPITIT/연관 `Future` 또는 `#[cfg(target_arch = "wasm32")]` `MaybeSend` 패턴), `+ Send` 제약은 `crates/axum` 같은 네이티브 어댑터 경계에서만 요구합니다.

### Router 및 DX 설계 방향

- **핸들러 에러 처리**: 핸들러는 `Result<DispatchOutcome<TaskFut>, E>`(또는 단건 응답용 `Result<InteractionResponse, E>`)를 반환합니다. HTTP 500을 돌려주면 Discord 클라이언트가 *"애플리케이션이 응답하지 않았습니다"* 로 표시하므로, 어댑터/라우터 수준에서 기본 또는 커스텀 에러 훅을 통해 `200 OK` + Ephemeral 에러 메시지로 변환할 수 있게 합니다.
- **서브커맨드 및 `resolved` 헬퍼**: 슬래시 커맨드 라우터는 최상위 이름뿐 아니라 `data.options`에 중첩된 서브커맨드/서브커맨드 그룹(`/admin user ban`)과 `data.resolved`(User·Role·Channel·Attachment 실객체) 조회 헬퍼를 제공합니다.
- **Stateless `custom_id` 패턴 매칭**: HTTP-only 봇은 인메모리 세션이 없어 `poll:vote:42`처럼 `custom_id`에 상태를 인코딩합니다. 버튼·셀렉트·모달 라우터는 완전 일치 외에 **프리픽스 및 파라미터 패턴 매칭**을 지원합니다.
- **커맨드 등록 JSON export/동기화**: 라우터에 등록한 커맨드 메타데이터에서 Discord 커맨드 등록 API용 JSON을 생성·동기화하는 경량 헬퍼를 연계합니다.

## 4. Cargo 워크스페이스 구조 및 개선된 초안 코드

### 디렉터리 구성

- `Cargo.toml` — 워크스페이스 루트, 공통 패키지 설정 및 의존성 관리
- `crates/core/` — 런타임 독립 순수 코어 (`src/lib.rs`, `src/verify.rs`, `src/model.rs`; 추후 `router`/`followup` 확장)
- `crates/axum/` — `axum`용 `MethodRouter` 빌더 어댑터 (`src/lib.rs`)
- `crates/worker/` — Cloudflare Workers용 WASM 어댑터 (`src/lib.rs`)
- `examples/` — `axum-bot/`, `cf-worker-bot/` 실행 예제

### 루트 `Cargo.toml`

```toml
[workspace]
resolver = "2"
members = [
    "crates/core",
    "crates/axum",
    "crates/worker",
]

[workspace.package]
edition = "2024"
license = "MIT OR Apache-2.0"

[workspace.dependencies]
# WASM 크기 절감을 위해 기본 피처 비활성화 (Workers CPU 한도에 따라 `fast` 피처 추가 검토)
ed25519-dalek = { version = "2", default-features = false }
hex = "0.4"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
thiserror = "2"
```

### `crates/core/src/verify.rs`

```rust
use ed25519_dalek::{Signature, VerifyingKey};

pub const HEADER_SIGNATURE: &str = "x-signature-ed25519";
pub const HEADER_TIMESTAMP: &str = "x-signature-timestamp";
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("missing signature or timestamp header")]
    MissingHeader,
    #[error("invalid hex encoding")]
    InvalidHex,
    #[error("invalid key or signature length")]
    InvalidLength,
    #[error("invalid timestamp header")]
    InvalidTimestamp,
    #[error("invalid ed25519 public key")]
    InvalidPublicKey,
    #[error("ed25519 signature verification failed")]
    InvalidSignature,
    #[error("request body too large: {actual} bytes (max {max} bytes)")]
    BodyTooLarge { max: usize, actual: usize },
    #[error("timestamp outside allowed replay window")]
    TimestampExpired,
}

#[derive(Clone)]
pub struct Verifier {
    key: VerifyingKey,
}

impl Verifier {
    pub fn from_hex(public_key_hex: &str) -> Result<Self, VerifyError> {
        if public_key_hex.len() != 64 {
            return Err(VerifyError::InvalidLength);
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(public_key_hex, &mut bytes).map_err(|_| VerifyError::InvalidHex)?;

        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| VerifyError::InvalidPublicKey)?;
        Ok(Self { key })
    }

    /// 바디를 메모리에 읽기 전에 헤더 존재 여부·길이·포맷을 먼저 검증합니다.
    pub fn parse_headers<'a>(
        signature: Option<&'a str>,
        timestamp: Option<&'a str>,
    ) -> Result<([u8; 64], &'a str), VerifyError> {
        let sig_hex = signature.filter(|s| !s.is_empty()).ok_or(VerifyError::MissingHeader)?;
        let ts = timestamp.filter(|t| !t.is_empty()).ok_or(VerifyError::MissingHeader)?;

        if !ts.bytes().all(|b| b.is_ascii_digit()) {
            return Err(VerifyError::InvalidTimestamp);
        }
        if sig_hex.len() != 128 {
            return Err(VerifyError::InvalidLength);
        }

        let mut sig_bytes = [0u8; 64];
        hex::decode_to_slice(sig_hex, &mut sig_bytes).map_err(|_| VerifyError::InvalidHex)?;
        Ok((sig_bytes, ts))
    }

    pub fn verify_parsed(
        &self,
        sig_bytes: &[u8; 64],
        timestamp: &str,
        raw_body: &[u8],
    ) -> Result<(), VerifyError> {
        let signature = Signature::from_bytes(sig_bytes);

        let mut msg = Vec::with_capacity(timestamp.len() + raw_body.len());
        msg.extend_from_slice(timestamp.as_bytes());
        msg.extend_from_slice(raw_body);

        self.key
            .verify_strict(&msg, &signature)
            .map_err(|_| VerifyError::InvalidSignature)
    }

    pub fn verify(
        &self,
        signature_hex: &str,
        timestamp: &str,
        raw_body: &[u8],
    ) -> Result<(), VerifyError> {
        let (sig_bytes, ts) = Self::parse_headers(Some(signature_hex), Some(timestamp))?;
        self.verify_parsed(&sig_bytes, ts, raw_body)
    }

    /// WASM 환경 안전을 위해 현재 시각(now_unix)을 외부에서 주입받아 리플레이 윈도우를 검사합니다.
    pub fn verify_with_max_age(
        &self,
        sig_bytes: &[u8; 64],
        timestamp: &str,
        raw_body: &[u8],
        now_unix: i64,
        max_age_secs: u64,
    ) -> Result<(), VerifyError> {
        let ts_unix: i64 = timestamp
            .parse()
            .map_err(|_| VerifyError::InvalidTimestamp)?;
        if now_unix.abs_diff(ts_unix) > max_age_secs {
            return Err(VerifyError::TimestampExpired);
        }
        self.verify_parsed(sig_bytes, timestamp, raw_body)
    }
}
```

### `crates/core/src/model.rs`

```rust
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub const FLAG_EPHEMERAL: u64 = 1 << 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Snowflake(pub u64);

impl Serialize for Snowflake {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Snowflake {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse::<u64>().map(Snowflake).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionType {
    Ping,
    ApplicationCommand,
    MessageComponent,
    ApplicationCommandAutocomplete,
    ModalSubmit,
    Unknown(u8),
}

impl From<u8> for InteractionType {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::Ping,
            2 => Self::ApplicationCommand,
            3 => Self::MessageComponent,
            4 => Self::ApplicationCommandAutocomplete,
            5 => Self::ModalSubmit,
            other => Self::Unknown(other),
        }
    }
}

impl From<InteractionType> for u8 {
    fn from(value: InteractionType) -> Self {
        match value {
            InteractionType::Ping => 1,
            InteractionType::ApplicationCommand => 2,
            InteractionType::MessageComponent => 3,
            InteractionType::ApplicationCommandAutocomplete => 4,
            InteractionType::ModalSubmit => 5,
            InteractionType::Unknown(other) => other,
        }
    }
}

impl Serialize for InteractionType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl<'de> Deserialize<'de> for InteractionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u8::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Debug, Deserialize)]
pub struct Interaction {
    pub id: Snowflake,
    pub application_id: Snowflake,
    #[serde(rename = "type")]
    pub kind: InteractionType,
    pub token: String,
    pub version: u8,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub locale: Option<String>,
    pub context: Option<u8>,
    pub member: Option<Value>,
    pub user: Option<Value>,
    pub message: Option<Value>,
    pub data: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct InteractionResponse {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl InteractionResponse {
    pub fn pong() -> Self {
        Self { kind: 1, data: None }
    }

    pub fn channel_message(content: impl Into<String>) -> Self {
        Self {
            kind: 4,
            data: Some(serde_json::json!({ "content": content.into() })),
        }
    }

    pub fn ephemeral_message(content: impl Into<String>) -> Self {
        Self {
            kind: 4,
            data: Some(serde_json::json!({
                "content": content.into(),
                "flags": FLAG_EPHEMERAL,
            })),
        }
    }

    pub fn deferred() -> Self {
        Self { kind: 5, data: None }
    }

    /// Ephemeral 지연 응답은 반드시 `type: 5` 시점에 flags를 설정해야 합니다.
    pub fn deferred_ephemeral() -> Self {
        Self {
            kind: 5,
            data: Some(serde_json::json!({ "flags": FLAG_EPHEMERAL })),
        }
    }

    pub fn deferred_update() -> Self {
        Self { kind: 6, data: None }
    }

    pub fn update_message(content: impl Into<String>) -> Self {
        Self {
            kind: 7,
            data: Some(serde_json::json!({ "content": content.into() })),
        }
    }

    pub fn autocomplete(choices: Value) -> Self {
        Self {
            kind: 8,
            data: Some(serde_json::json!({ "choices": choices })),
        }
    }

    pub fn modal(modal_data: Value) -> Self {
        Self {
            kind: 9,
            data: Some(modal_data),
        }
    }
}
```

### `crates/core/src/lib.rs`

```rust
pub mod model;
pub mod verify;

use std::future::Future;
use model::{Interaction, InteractionResponse, InteractionType};
use verify::{Verifier, VerifyError};

#[derive(Debug, thiserror::Error)]
pub enum DispatchError<E> {
    #[error(transparent)]
    Verify(#[from] VerifyError),
    #[error("failed to parse interaction payload: {0}")]
    Json(#[from] serde_json::Error),
    #[error("interaction handler failed: {0}")]
    Handler(E),
}

/// core는 백그라운드 태스크를 직접 spawn하지 않고, 실행 책임을 어댑터로 넘깁니다.
pub enum DispatchOutcome<TaskFut> {
    Immediate(InteractionResponse),
    Deferred {
        ack: InteractionResponse,
        task: TaskFut,
    },
}

/// `+ Send` 제약을 두지 않아 Tokio(Axum)와 !Send WASM(Cloudflare Workers) 양쪽을 지원합니다.
pub async fn handle_dispatch_parsed<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    sig_bytes: &[u8; 64],
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<DispatchOutcome<TaskFut>, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
{
    verifier.verify_parsed(sig_bytes, timestamp, raw_body)?;

    let interaction: Interaction = serde_json::from_slice(raw_body)?;
    if interaction.kind == InteractionType::Ping {
        return Ok(DispatchOutcome::Immediate(InteractionResponse::pong()));
    }

    handler(interaction).await.map_err(DispatchError::Handler)
}

/// Deferred 백그라운드 태스크가 필요 없는 단순 핸들러용 편의 함수 (TaskFut 타입 추론 부담 제거).
pub async fn handle_raw<F, Fut, E>(
    verifier: &Verifier,
    signature: &str,
    timestamp: &str,
    raw_body: &[u8],
    handler: F,
) -> Result<InteractionResponse, DispatchError<E>>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<InteractionResponse, E>>,
{
    let (sig_bytes, ts) = Verifier::parse_headers(Some(signature), Some(timestamp))?;
    let outcome = handle_dispatch_parsed(verifier, &sig_bytes, ts, raw_body, |interaction| async move {
        let res = handler(interaction).await?;
        Ok::<_, E>(DispatchOutcome::<std::future::Ready<()>>::Immediate(res))
    })
    .await?;

    match outcome {
        DispatchOutcome::Immediate(res) => Ok(res),
        DispatchOutcome::Deferred { ack, .. } => Ok(ack),
    }
}
```

### `crates/axum/src/lib.rs`

```rust
use std::{fmt::Display, future::Future};
use axum::{
    body::Bytes,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{post, MethodRouter},
    Json,
};
use discord_http_core::{
    handle_dispatch_parsed,
    model::{Interaction, InteractionResponse},
    verify::{Verifier, DEFAULT_MAX_BODY_BYTES, HEADER_SIGNATURE, HEADER_TIMESTAMP},
    DispatchError, DispatchOutcome,
};

/// Axum Router에 바로 마운트할 수 있는 POST MethodRouter를 생성합니다.
///
/// 사용 예시:
/// ```ignore
/// let app = axum::Router::new()
///     .route("/interactions", interactions_route(verifier, my_handler));
/// ```
pub fn interactions_route<F, Fut, TaskFut, E>(
    verifier: Verifier,
    handler: F,
) -> MethodRouter
where
    F: Fn(Interaction) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>> + Send + 'static,
    TaskFut: Future<Output = ()> + Send + 'static,
    E: Display + Send + 'static,
{
    post(move |headers: HeaderMap, body: Bytes| {
        let verifier = verifier.clone();
        let handler = handler.clone();
        async move {
            let sig = headers.get(HEADER_SIGNATURE).and_then(|v| v.to_str().ok());
            let ts = headers.get(HEADER_TIMESTAMP).and_then(|v| v.to_str().ok());

            let Ok((sig_bytes, ts)) = Verifier::parse_headers(sig, ts) else {
                return (StatusCode::UNAUTHORIZED, "invalid signature headers").into_response();
            };

            match handle_dispatch_parsed(&verifier, &sig_bytes, ts, &body, handler).await {
                Ok(DispatchOutcome::Immediate(res)) => (StatusCode::OK, Json(res)).into_response(),
                Ok(DispatchOutcome::Deferred { ack, task }) => {
                    tokio::spawn(task);
                    (StatusCode::OK, Json(ack)).into_response()
                }
                Err(DispatchError::Verify(_)) => {
                    (StatusCode::UNAUTHORIZED, "invalid signature").into_response()
                }
                Err(DispatchError::Json(_)) => {
                    (StatusCode::BAD_REQUEST, "invalid json").into_response()
                }
                // HTTP 500 대신 200 + Ephemeral 오류 메시지를 돌려주어야 Discord 클라이언트에서
                // 일반 타임아웃/실패 문구 대신 명확한 안내를 표시할 수 있습니다.
                Err(DispatchError::Handler(err)) => (
                    StatusCode::OK,
                    Json(InteractionResponse::ephemeral_message(format!(
                        "요청 처리 중 오류가 발생했습니다: {err}"
                    ))),
                )
                    .into_response(),
            }
        }
    })
    .layer(DefaultBodyLimit::max(DEFAULT_MAX_BODY_BYTES))
}
```

### `crates/worker/src/lib.rs` (Cloudflare Workers)

```rust
use std::{fmt::Display, future::Future};
use worker::{Context, Request, Response, Result};
use discord_http_core::{
    handle_dispatch_parsed,
    model::{Interaction, InteractionResponse},
    verify::{Verifier, DEFAULT_MAX_BODY_BYTES, HEADER_SIGNATURE, HEADER_TIMESTAMP},
    DispatchError, DispatchOutcome,
};

pub async fn worker_endpoint<F, Fut, TaskFut, E>(
    verifier: &Verifier,
    ctx: &Context,
    mut req: Request,
    handler: F,
) -> Result<Response>
where
    F: FnOnce(Interaction) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome<TaskFut>, E>>,
    TaskFut: Future<Output = ()> + 'static,
    E: Display,
{
    // 바디를 읽기 전에 헤더 존재 여부와 포맷을 먼저 검증합니다.
    let sig_opt = req.headers().get(HEADER_SIGNATURE)?;
    let ts_opt = req.headers().get(HEADER_TIMESTAMP)?;
    let Ok((sig_bytes, ts)) = Verifier::parse_headers(sig_opt.as_deref(), ts_opt.as_deref()) else {
        return Response::error("invalid signature headers", 401);
    };

    let raw_body = req.bytes().await?;
    if raw_body.len() > DEFAULT_MAX_BODY_BYTES {
        return Response::error("payload too large", 413);
    }

    match handle_dispatch_parsed(verifier, &sig_bytes, ts, &raw_body, handler).await {
        Ok(DispatchOutcome::Immediate(res)) => Response::from_json(&res),
        Ok(DispatchOutcome::Deferred { ack, task }) => {
            // Workers는 Response 반환 즉시 isolate가 동결되므로 wait_until 등록이 필수입니다.
            ctx.wait_until(task);
            Response::from_json(&ack)
        }
        Err(DispatchError::Verify(_)) => Response::error("invalid signature", 401),
        Err(DispatchError::Json(_)) => Response::error("invalid json", 400),
        Err(DispatchError::Handler(err)) => Response::from_json(
            &InteractionResponse::ephemeral_message(format!(
                "요청 처리 중 오류가 발생했습니다: {err}"
            )),
        ),
    }
}
```

## 5. 구현 시작 체크리스트

- [ ] 데이터 모델 전략(자체 최소 모델 vs `twilight-model`) 최종 확정
- [ ] 워크스페이스 생성 후 `crates/core`에서 `SigningKey::from_bytes` 기반 결정적 단위 테스트 작성 (정상 서명, 바디/타임스탬프 변조, 누락·길이 오류 헤더, 잘못된 공개키, JSON 공백·키 순서 변형 원본 바이트 검증, `verify_with_max_age` 만료 케이스)
- [ ] `crates/core`가 `cargo check --target wasm32-unknown-unknown`으로 빌드되는지 확인하고, `wasm-pack test` 또는 `wrangler dev`로 WASM 런타임 동작 검증 및 `ed25519-dalek` `fast` 피처 유무 벤치마크 수행
- [ ] `crates/axum` 예제 서버(`interactions_route`)를 띄우고 로컬 터널링(ngrok, cloudflared 등)으로 Discord Developer Portal의 **Interactions Endpoint URL** 등록 및 `PING -> PONG`·`401` 검증 통과 확인
- [ ] `crates/worker` 예제에서 `ctx.wait_until` 기반 Deferred ACK + Follow-up Webhook 편집 동작 확인
- [ ] 커맨드 라우터(서브커맨드·옵션·`resolved`·`custom_id` 프리픽스/패턴 매칭) 및 `HttpClient` 트레이트 기반 Follow-up·커맨드 등록 헬퍼 추가
