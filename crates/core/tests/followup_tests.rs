use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use discord_http_core::followup::{
    AuthToken, EditMessagePayload, FollowupClient, FollowupError, FollowupMessagePayload,
    HttpClient, HttpMethod, HttpRequest, HttpResponse, UserAgent,
};
use discord_http_core::model::{CommandDefinition, FLAG_EPHEMERAL, Interaction, Snowflake};
use serde_json::{Value, json};

fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = pin!(fut);
    match fut.as_mut().poll(&mut cx) {
        Poll::Ready(val) => val,
        Poll::Pending => panic!("test future returned Pending unexpectedly"),
    }
}

#[derive(Debug)]
struct MockTransportError(&'static str);

impl fmt::Display for MockTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for MockTransportError {}

/// `!Send` mock HttpClient proving FollowupClient works in single-threaded WASM environments.
#[derive(Clone)]
struct MockHttpClient {
    recorded: Rc<RefCell<Vec<HttpRequest>>>,
    next_response: Rc<RefCell<Option<Result<HttpResponse, MockTransportError>>>>,
}

impl MockHttpClient {
    fn new() -> Self {
        Self {
            recorded: Rc::new(RefCell::new(Vec::new())),
            next_response: Rc::new(RefCell::new(None)),
        }
    }

    fn set_response(&self, resp: Result<HttpResponse, MockTransportError>) {
        *self.next_response.borrow_mut() = Some(resp);
    }

    fn last_request(&self) -> HttpRequest {
        self.recorded.borrow().last().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.recorded.borrow().len()
    }
}

impl HttpClient for MockHttpClient {
    type Error = MockTransportError;

    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, Self::Error> {
        self.recorded.borrow_mut().push(request);
        self.next_response.borrow_mut().take().unwrap_or_else(|| {
            Ok(HttpResponse {
                status: 200,
                headers: vec![],
                body: br#"{"id":"999"}"#.to_vec(),
            })
        })
    }
}

fn find_header<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[test]
fn user_agent_and_auth_token_validation_and_redaction() {
    let ua = UserAgent::new("https://example.com", "1.2.3").unwrap();
    assert_eq!(ua.as_str(), "DiscordBot (https://example.com, 1.2.3)");

    assert!(matches!(
        UserAgent::new("", "1.0"),
        Err(FollowupError::InvalidUserAgent)
    ));
    assert!(matches!(
        UserAgent::new("https://example.com", "  "),
        Err(FollowupError::InvalidUserAgent)
    ));
    assert!(matches!(
        UserAgent::new("https://example.com\r\nX-Injected: 1", "1.0"),
        Err(FollowupError::InvalidUserAgent)
    ));

    let bot_auth = AuthToken::Bot("super-secret-bot-token".to_owned());
    assert_eq!(bot_auth.header_value(), "Bot super-secret-bot-token");
    assert!(!format!("{bot_auth:?}").contains("super-secret"));

    let bearer_auth = AuthToken::Bearer("super-secret-oauth".to_owned());
    assert_eq!(bearer_auth.header_value(), "Bearer super-secret-oauth");
    assert!(!format!("{bearer_auth:?}").contains("super-secret"));
}

#[test]
fn webhook_followup_endpoints_use_v10_user_agent_and_no_bot_auth() {
    let mock = MockHttpClient::new();
    let ua = UserAgent::new("https://mybot.example", "0.2.0").unwrap();
    let client = FollowupClient::new(mock.clone(), ua);
    let app_id = Snowflake(12345);
    let token = "valid_interaction_token_123";

    // 1. Edit original response
    let resp = block_on(client.edit_original_response(
        app_id,
        token,
        &EditMessagePayload::content("done"),
    ))
    .unwrap();
    assert_eq!(resp["id"], "999");
    let req = mock.last_request();
    assert_eq!(req.method, HttpMethod::Patch);
    assert_eq!(
        req.url,
        "https://discord.com/api/v10/webhooks/12345/valid_interaction_token_123/messages/@original"
    );
    assert_eq!(
        find_header(&req, "user-agent"),
        Some("DiscordBot (https://mybot.example, 0.2.0)")
    );
    assert_eq!(find_header(&req, "authorization"), None);
    assert_eq!(find_header(&req, "content-type"), Some("application/json"));
    let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
    assert_eq!(body, json!({ "content": "done" }));

    // 2. Delete original response (204 No Content)
    mock.set_response(Ok(HttpResponse {
        status: 204,
        headers: vec![],
        body: vec![],
    }));
    block_on(client.delete_original_response(app_id, token)).unwrap();
    let req = mock.last_request();
    assert_eq!(req.method, HttpMethod::Delete);
    assert_eq!(
        req.url,
        "https://discord.com/api/v10/webhooks/12345/valid_interaction_token_123/messages/@original"
    );
    assert!(req.body.is_none());

    // 3. Create ephemeral follow-up
    block_on(client.create_followup(
        app_id,
        token,
        &FollowupMessagePayload::ephemeral("only you"),
    ))
    .unwrap();
    let req = mock.last_request();
    assert_eq!(req.method, HttpMethod::Post);
    assert_eq!(
        req.url,
        "https://discord.com/api/v10/webhooks/12345/valid_interaction_token_123"
    );
    let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({ "content": "only you", "flags": FLAG_EPHEMERAL })
    );

    // 4. Edit and delete specific follow-up message
    block_on(client.edit_followup(
        app_id,
        token,
        Snowflake(888),
        &EditMessagePayload::content("edited"),
    ))
    .unwrap();
    assert_eq!(
        mock.last_request().url,
        "https://discord.com/api/v10/webhooks/12345/valid_interaction_token_123/messages/888"
    );

    mock.set_response(Ok(HttpResponse {
        status: 204,
        headers: vec![],
        body: vec![],
    }));
    block_on(client.delete_followup(app_id, token, Snowflake(888))).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Delete);
}

#[test]
fn command_registration_attaches_bot_or_bearer_authorization() {
    let mock = MockHttpClient::new();
    let client = FollowupClient::with_default_user_agent(mock.clone());
    let commands = vec![CommandDefinition::chat_input("ping", "Health check")];

    block_on(client.bulk_overwrite_global_commands(
        Snowflake(100),
        &AuthToken::Bot("bot-secret".to_owned()),
        &commands,
    ))
    .unwrap();
    let req = mock.last_request();
    assert_eq!(req.method, HttpMethod::Put);
    assert_eq!(
        req.url,
        "https://discord.com/api/v10/applications/100/commands"
    );
    assert_eq!(find_header(&req, "authorization"), Some("Bot bot-secret"));

    block_on(client.bulk_overwrite_guild_commands(
        Snowflake(100),
        Snowflake(200),
        &AuthToken::Bearer("oauth-secret".to_owned()),
        &commands,
    ))
    .unwrap();
    let req = mock.last_request();
    assert_eq!(req.method, HttpMethod::Put);
    assert_eq!(
        req.url,
        "https://discord.com/api/v10/applications/100/guilds/200/commands"
    );
    assert_eq!(
        find_header(&req, "authorization"),
        Some("Bearer oauth-secret")
    );
}

#[test]
fn invalid_tokens_expired_tokens_rate_limits_and_transport_errors_are_handled() {
    let mock = MockHttpClient::new();
    let client = FollowupClient::with_default_user_agent(mock.clone());

    // Malformed / path-traversal tokens rejected before making any HTTP call.
    for bad in ["", "a/b", "../evil", "tok?query=1", "tok#frag", "has space"] {
        let err = block_on(client.edit_original_response(
            Snowflake(1),
            bad,
            &EditMessagePayload::content("x"),
        ))
        .unwrap_err();
        assert!(matches!(err, FollowupError::InvalidInteractionToken));
    }
    assert_eq!(mock.request_count(), 0);

    // 15-minute token lifetime pre-check
    let created = 1_730_000_000i64;
    let interaction: Interaction = serde_json::from_value(json!({
        "id": Snowflake::from_unix_millis((created as u64) * 1000).to_string(),
        "application_id": "1",
        "type": 2,
        "token": "tok",
        "version": 1
    }))
    .unwrap();
    FollowupClient::<MockHttpClient>::ensure_token_valid(&interaction, created + 899).unwrap();
    assert!(matches!(
        FollowupClient::<MockHttpClient>::ensure_token_valid(&interaction, created + 900),
        Err(FollowupError::TokenExpired { .. })
    ));

    // 429 JSON retry_after parsing
    mock.set_response(Ok(HttpResponse {
        status: 429,
        headers: vec![],
        body: br#"{"message":"You are being rate limited.","retry_after":1.25}"#.to_vec(),
    }));
    let err = block_on(client.create_followup(
        Snowflake(1),
        "tok",
        &FollowupMessagePayload::content("hi"),
    ))
    .unwrap_err();
    match err {
        FollowupError::Api {
            status,
            retry_after_ms,
            ..
        } => {
            assert_eq!(status, 429);
            assert_eq!(retry_after_ms, Some(1250));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // 429 header fallback Retry-After parsing
    mock.set_response(Ok(HttpResponse {
        status: 429,
        headers: vec![("Retry-After".to_owned(), "2.5".to_owned())],
        body: b"rate limited".to_vec(),
    }));
    let err = block_on(client.delete_original_response(Snowflake(1), "tok")).unwrap_err();
    match err {
        FollowupError::Api {
            status,
            retry_after_ms,
            ..
        } => {
            assert_eq!(status, 429);
            assert_eq!(retry_after_ms, Some(2500));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // Transport error propagation
    mock.set_response(Err(MockTransportError("network down")));
    let err = block_on(client.delete_original_response(Snowflake(1), "tok")).unwrap_err();
    assert!(matches!(err, FollowupError::Transport(_)));
}

#[test]
fn get_endpoints_multipart_uploads_and_rate_limit_retries_work() {
    use std::collections::VecDeque;

    use discord_http_core::followup::{RetryConfig, Sleeper};
    use discord_http_core::multipart::FileAttachment;

    #[derive(Clone)]
    struct QueueMockClient {
        requests: Rc<RefCell<Vec<HttpRequest>>>,
        responses: Rc<RefCell<VecDeque<Result<HttpResponse, MockTransportError>>>>,
    }

    impl HttpClient for QueueMockClient {
        type Error = MockTransportError;

        async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, Self::Error> {
            self.requests.borrow_mut().push(request);
            self.responses.borrow_mut().pop_front().unwrap_or_else(|| {
                Ok(HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: br#"{"ok":true}"#.to_vec(),
                })
            })
        }
    }

    #[derive(Clone, Default)]
    struct MockSleeper {
        slept_ms: Rc<RefCell<Vec<u64>>>,
    }

    impl Sleeper for MockSleeper {
        async fn sleep_ms(&self, millis: u64) {
            self.slept_ms.borrow_mut().push(millis);
        }
    }

    let queue = QueueMockClient {
        requests: Rc::new(RefCell::new(Vec::new())),
        responses: Rc::new(RefCell::new(VecDeque::from([
            // Attempt 1 -> 429 (retry_after 0.25s = 250ms)
            Ok(HttpResponse {
                status: 429,
                headers: vec![],
                body: br#"{"retry_after":0.25}"#.to_vec(),
            }),
            // Attempt 2 -> 200 OK
            Ok(HttpResponse {
                status: 200,
                headers: vec![],
                body: br#"{"id":"after-retry"}"#.to_vec(),
            }),
            // Next call -> 429 exceeding max_retry_after_ms (60s > 5s) -> fail immediately!
            Ok(HttpResponse {
                status: 429,
                headers: vec![],
                body: br#"{"retry_after":60.0}"#.to_vec(),
            }),
        ]))),
    };
    let sleeper = MockSleeper::default();
    let client = FollowupClient::with_default_user_agent(queue.clone()).with_retry(
        sleeper.clone(),
        RetryConfig {
            max_retries: 2,
            max_retry_after_ms: 5_000,
            default_retry_after_ms: 500,
        },
    );

    // 1. 429 retry succeeds on 2nd attempt after sleeping 250ms
    let res = block_on(client.get_original_response(Snowflake(10), "tok")).unwrap();
    assert_eq!(res["id"], "after-retry");
    assert_eq!(*sleeper.slept_ms.borrow(), vec![250]);
    assert_eq!(queue.requests.borrow().len(), 2);
    assert_eq!(queue.requests.borrow()[0].method, HttpMethod::Get);

    // 2. 429 with retry_after > max_retry_after_ms fails immediately without sleeping
    let err = block_on(client.get_followup(Snowflake(10), "tok", Snowflake(77))).unwrap_err();
    assert!(matches!(
        err,
        FollowupError::Api {
            status: 429,
            retry_after_ms: Some(60_000),
            ..
        }
    ));
    assert_eq!(*sleeper.slept_ms.borrow(), vec![250]);

    // 3. GET global & guild commands attach Authorization
    let auth = AuthToken::Bot("secret".to_owned());
    block_on(client.get_global_commands(Snowflake(10), &auth)).unwrap();
    assert_eq!(
        queue.requests.borrow().last().unwrap().url,
        "https://discord.com/api/v10/applications/10/commands"
    );
    block_on(client.get_guild_commands(Snowflake(10), Snowflake(20), &auth)).unwrap();
    assert_eq!(
        queue.requests.borrow().last().unwrap().url,
        "https://discord.com/api/v10/applications/10/guilds/20/commands"
    );

    // 4. Multipart file uploads on create_followup_with_files & edit_original_response_with_files
    let file = FileAttachment::text("notes.txt", "hello multipart");
    block_on(client.create_followup_with_files(
        Snowflake(10),
        "tok",
        &FollowupMessagePayload::content("with file"),
        std::slice::from_ref(&file),
    ))
    .unwrap();
    let mp_req = queue.requests.borrow().last().unwrap().clone();
    assert_eq!(mp_req.method, HttpMethod::Post);
    assert!(
        find_header(&mp_req, "content-type")
            .unwrap()
            .starts_with("multipart/form-data; boundary=")
    );
    let mp_body = String::from_utf8_lossy(mp_req.body.as_ref().unwrap());
    assert!(mp_body.contains("notes.txt"));
    assert!(mp_body.contains("hello multipart"));

    block_on(client.edit_original_response_with_files(
        Snowflake(10),
        "tok",
        &EditMessagePayload::content("edited with file"),
        &[file],
    ))
    .unwrap();
    assert_eq!(
        queue.requests.borrow().last().unwrap().method,
        HttpMethod::Patch
    );
}

#[test]
fn single_command_crud_endpoints_and_poll_payload() {
    let mock = MockHttpClient::new();
    let client = FollowupClient::with_default_user_agent(mock.clone());
    let app_id = Snowflake(100);
    let guild_id = Snowflake(200);
    let cmd_id = Snowflake(300);
    let auth = AuthToken::Bot("bot-secret".to_owned());
    let def = CommandDefinition::chat_input("ping", "Ping pong");

    block_on(client.create_global_command(app_id, &auth, &def)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Post);
    assert!(
        mock.last_request()
            .url
            .ends_with("/applications/100/commands")
    );

    block_on(client.edit_global_command(app_id, cmd_id, &auth, &def)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Patch);
    assert!(
        mock.last_request()
            .url
            .ends_with("/applications/100/commands/300")
    );

    mock.set_response(Ok(HttpResponse {
        status: 204,
        headers: vec![],
        body: vec![],
    }));
    block_on(client.delete_global_command(app_id, cmd_id, &auth)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Delete);

    block_on(client.create_guild_command(app_id, guild_id, &auth, &def)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Post);
    assert!(
        mock.last_request()
            .url
            .ends_with("/applications/100/guilds/200/commands")
    );

    block_on(client.edit_guild_command(app_id, guild_id, cmd_id, &auth, &def)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Patch);
    assert!(
        mock.last_request()
            .url
            .ends_with("/applications/100/guilds/200/commands/300")
    );

    mock.set_response(Ok(HttpResponse {
        status: 204,
        headers: vec![],
        body: vec![],
    }));
    block_on(client.delete_guild_command(app_id, guild_id, cmd_id, &auth)).unwrap();
    assert_eq!(mock.last_request().method, HttpMethod::Delete);

    let followup = FollowupMessagePayload::content("Vote!")
        .with_poll(json!({ "question": { "text": "A or B?" } }));
    let encoded = serde_json::to_value(&followup).unwrap();
    assert_eq!(encoded["poll"]["question"]["text"], "A or B?");
}
