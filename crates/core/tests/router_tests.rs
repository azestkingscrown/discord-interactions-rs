use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use discord_http_core::DispatchOutcome;
use discord_http_core::model::{
    AutocompleteChoice, CommandDefinition, CommandOptionDefinition, FLAG_EPHEMERAL, Interaction,
    InteractionResponse,
};
use discord_http_core::router::{
    CommandKey, CustomIdPattern, LocalRouter, PatternError, Router, RouterError,
};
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

fn assert_send_sync<T: Send + Sync>() {}

fn mk_interaction(kind: u8, data: Option<Value>) -> Interaction {
    serde_json::from_value(json!({
        "id": "100",
        "application_id": "200",
        "type": kind,
        "token": "tok",
        "version": 1,
        "data": data,
    }))
    .unwrap()
}

#[test]
fn router_is_send_and_sync() {
    assert_send_sync::<Router<String>>();
    assert_send_sync::<Arc<Router<String>>>();
}

#[test]
fn custom_id_pattern_parsing_matching_and_errors() {
    assert_eq!(
        CustomIdPattern::template(""),
        Err(PatternError::EmptyPattern)
    );
    assert_eq!(
        CustomIdPattern::template("poll:{id"),
        Err(PatternError::UnclosedBrace)
    );
    assert_eq!(
        CustomIdPattern::template("poll:id}"),
        Err(PatternError::UnmatchedClosingBrace)
    );
    assert_eq!(
        CustomIdPattern::template("poll:{}"),
        Err(PatternError::EmptyParamName)
    );
    assert_eq!(
        CustomIdPattern::template("poll:{a}{b}"),
        Err(PatternError::AdjacentParams)
    );
    assert_eq!(
        CustomIdPattern::template("poll:{id}:{id}"),
        Err(PatternError::DuplicateParamName("id".to_owned()))
    );

    let tpl = CustomIdPattern::parse("poll:vote:{poll_id}:{choice}").unwrap();
    let params = tpl.matches("poll:vote:42:yes").unwrap();
    assert_eq!(params.get("poll_id"), Some("42"));
    assert_eq!(params.get_parsed::<u64>("poll_id"), Some(Ok(42)));
    assert_eq!(params.get("choice"), Some("yes"));

    // Empty segments and trailing garbage must NOT match.
    assert!(tpl.matches("poll:vote::yes").is_none());
    assert!(tpl.matches("poll:vote:42:").is_none());
    assert!(tpl.matches("poll:other:42:yes").is_none());

    let bounded = CustomIdPattern::template("item:{id}:delete").unwrap();
    assert_eq!(
        bounded.matches("item:99:delete").unwrap().get("id"),
        Some("99")
    );
    assert!(bounded.matches("item:99:delete:extra").is_none());
    assert!(bounded.matches("item:99:edit").is_none());

    let prefix = CustomIdPattern::parse("nav:page:*").unwrap();
    let p_params = prefix.matches("nav:page:7").unwrap();
    assert_eq!(p_params.remainder(), Some("7"));
    assert!(prefix.matches("nav:other:7").is_none());

    let exact = CustomIdPattern::parse("confirm_reset").unwrap();
    assert!(exact.matches("confirm_reset").is_some());
    assert!(exact.matches("confirm_reset_2").is_none());
}

#[test]
fn send_router_handles_commands_subcommands_precedence_autocomplete_modals_and_export() {
    let deferred_counter = Arc::new(AtomicUsize::new(0));
    let deferred_counter_clone = Arc::clone(&deferred_counter);

    let router = Router::<String>::new()
        .command_with_def(
            CommandDefinition::chat_input("ping", "Ping pong"),
            |_ctx| async { Ok(InteractionResponse::channel_message("pong")) },
        )
        .register_command_definition(
            CommandDefinition::chat_input("admin", "Admin tools").option(
                CommandOptionDefinition::subcommand_group("user", "Users").option(
                    CommandOptionDefinition::subcommand("ban", "Ban user")
                        .option(CommandOptionDefinition::user("target", "Target").required(true)),
                ),
            ),
        )
        .command("admin", |ctx| async move {
            Ok(InteractionResponse::channel_message(format!(
                "admin-fallback:{}",
                ctx.data.command_path().full_name()
            )))
        })
        .command("admin kick", |_ctx| async {
            Ok(InteractionResponse::channel_message("kicked"))
        })
        .command("admin user ban", |ctx| async move {
            let user = ctx
                .data
                .resolved_user("target")
                .map(|u| u.username.as_str())
                .unwrap_or("none");
            Ok(InteractionResponse::channel_message(format!(
                "banned:{user}"
            )))
        })
        .command_deferred("slow", move |_ctx| {
            let c = Arc::clone(&deferred_counter_clone);
            async move {
                Ok(DispatchOutcome::deferred(
                    InteractionResponse::deferred_ephemeral(),
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                    },
                ))
            }
        })
        .autocomplete("search", |ctx| async move {
            let q = ctx
                .data
                .focused_option()
                .and_then(|o| o.as_str())
                .unwrap_or("");
            Ok(InteractionResponse::autocomplete_choices(vec![
                AutocompleteChoice::string(format!("match:{q}"), q),
            ]))
        })
        // Deliberately register Prefix BEFORE Template BEFORE Exact to prove specificity sorting!
        .component(CustomIdPattern::prefix("poll:"), |ctx| async move {
            Ok(InteractionResponse::update_message(format!(
                "prefix:{}",
                ctx.params.remainder().unwrap_or("")
            )))
        })
        .component(
            CustomIdPattern::template("poll:vote:{id}:{choice}").unwrap(),
            |ctx| async move {
                Ok(InteractionResponse::update_message(format!(
                    "tpl:{}:{}",
                    ctx.params.get("id").unwrap(),
                    ctx.params.get("choice").unwrap()
                )))
            },
        )
        .component(
            CustomIdPattern::exact("poll:vote:42:special"),
            |_ctx| async { Ok(InteractionResponse::update_message("exact-hit")) },
        )
        .modal(
            CustomIdPattern::template("ticket:{id}").unwrap(),
            |ctx| async move {
                Ok(InteractionResponse::ephemeral_message(format!(
                    "ticket#{}:{}",
                    ctx.params.get("id").unwrap(),
                    ctx.data.field_value("notes").unwrap_or("")
                )))
            },
        )
        .into_shared();

    // 1. PING auto-handled
    match block_on(router.dispatch(mk_interaction(1, None))).unwrap() {
        DispatchOutcome::Immediate(resp) => assert_eq!(resp, InteractionResponse::pong()),
        _ => panic!("expected immediate pong"),
    }

    // 2. Top-level command
    let ping_inter = mk_interaction(2, Some(json!({ "id": "1", "name": "ping", "type": 1 })));
    match block_on(router.dispatch(ping_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::channel_message("pong"));
        }
        _ => panic!("expected immediate"),
    }

    // 3. Subcommand
    let kick_inter = mk_interaction(
        2,
        Some(json!({
            "id": "1",
            "name": "admin",
            "type": 1,
            "options": [{ "name": "kick", "type": 1, "options": [] }]
        })),
    );
    match block_on(router.dispatch(kick_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::channel_message("kicked"));
        }
        _ => panic!("expected immediate"),
    }

    // 4. Subcommand group + resolved user
    let ban_inter = mk_interaction(
        2,
        Some(json!({
            "id": "1",
            "name": "admin",
            "type": 1,
            "options": [{
                "name": "user",
                "type": 2,
                "options": [{
                    "name": "ban",
                    "type": 1,
                    "options": [{ "name": "target", "type": 6, "value": "777" }]
                }]
            }],
            "resolved": {
                "users": { "777": { "id": "777", "username": "troll" } }
            }
        })),
    );
    match block_on(router.dispatch(ban_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::channel_message("banned:troll"));
        }
        _ => panic!("expected immediate"),
    }

    // 5. Unregistered subcommand falls back to parent command handler
    let unreg_sub = mk_interaction(
        2,
        Some(json!({
            "id": "1",
            "name": "admin",
            "type": 1,
            "options": [{ "name": "audit", "type": 1, "options": [] }]
        })),
    );
    match block_on(router.dispatch(unreg_sub)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(
                resp,
                InteractionResponse::channel_message("admin-fallback:admin audit")
            );
        }
        _ => panic!("expected immediate"),
    }

    // 6. Deferred command returns ACK + task
    let slow_inter = mk_interaction(2, Some(json!({ "id": "1", "name": "slow", "type": 1 })));
    match block_on(router.dispatch(slow_inter)).unwrap() {
        DispatchOutcome::Deferred { ack, task } => {
            assert_eq!(ack, InteractionResponse::deferred_ephemeral());
            assert_eq!(deferred_counter.load(Ordering::SeqCst), 0);
            block_on(task);
            assert_eq!(deferred_counter.load(Ordering::SeqCst), 1);
        }
        _ => panic!("expected deferred"),
    }

    // 7. Autocomplete
    let auto_inter = mk_interaction(
        4,
        Some(json!({
            "id": "1",
            "name": "search",
            "type": 1,
            "options": [{ "name": "q", "type": 3, "value": "wa", "focused": true }]
        })),
    );
    match block_on(router.dispatch(auto_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp.kind, 8);
            assert_eq!(resp.data.unwrap()["choices"][0]["name"], "match:wa");
        }
        _ => panic!("expected autocomplete"),
    }

    // 8. Component precedence: Exact > Template > Prefix
    let exact_comp = mk_interaction(
        3,
        Some(json!({ "custom_id": "poll:vote:42:special", "component_type": 2 })),
    );
    match block_on(router.dispatch(exact_comp)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::update_message("exact-hit"));
        }
        _ => panic!("expected exact hit"),
    }

    let tpl_comp = mk_interaction(
        3,
        Some(json!({ "custom_id": "poll:vote:99:no", "component_type": 2 })),
    );
    match block_on(router.dispatch(tpl_comp)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::update_message("tpl:99:no"));
        }
        _ => panic!("expected template hit"),
    }

    let prefix_comp = mk_interaction(
        3,
        Some(json!({ "custom_id": "poll:close:99", "component_type": 2 })),
    );
    match block_on(router.dispatch(prefix_comp)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::update_message("prefix:close:99"));
        }
        _ => panic!("expected prefix hit"),
    }

    // 9. Modal submit
    let modal_inter = mk_interaction(
        5,
        Some(json!({
            "custom_id": "ticket:501",
            "components": [{
                "type": 1,
                "components": [{ "type": 4, "custom_id": "notes", "value": "fixed" }]
            }]
        })),
    );
    match block_on(router.dispatch(modal_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(
                resp,
                InteractionResponse::ephemeral_message("ticket#501:fixed")
            );
        }
        _ => panic!("expected modal response"),
    }

    // 10. Command JSON export
    assert_eq!(router.command_definitions().len(), 2);
    let exported: Value = serde_json::from_str(&router.export_commands_json().unwrap()).unwrap();
    assert_eq!(exported.as_array().unwrap().len(), 2);
    assert_eq!(exported[0]["name"], "ping");
    assert_eq!(exported[1]["name"], "admin");
}

#[test]
fn local_router_supports_non_send_rc_refcell_state_and_error_hooks() {
    // Rc<RefCell<...>> is !Send and !Sync — proves LocalRouter works without Send bounds!
    let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let log_cmd = Rc::clone(&log);
    let log_deferred = Rc::clone(&log);

    let router = LocalRouter::<&'static str>::new()
        .command(CommandKey::new("local"), move |_ctx| {
            let log = Rc::clone(&log_cmd);
            async move {
                log.borrow_mut().push("local-ran".to_owned());
                Ok(InteractionResponse::channel_message("ok"))
            }
        })
        .command_deferred("local_defer", move |_ctx| {
            let log = Rc::clone(&log_deferred);
            async move {
                Ok(DispatchOutcome::deferred(
                    InteractionResponse::deferred(),
                    async move {
                        log.borrow_mut().push("local-deferred-ran".to_owned());
                    },
                ))
            }
        })
        .command("fail", |_ctx| async { Err("something broke") })
        .on_error(|err| InteractionResponse::ephemeral_message(format!("handled: {err}")))
        .into_shared();

    let local_inter = mk_interaction(2, Some(json!({ "id": "1", "name": "local", "type": 1 })));
    block_on(router.dispatch(local_inter)).unwrap();

    let defer_inter = mk_interaction(
        2,
        Some(json!({ "id": "1", "name": "local_defer", "type": 1 })),
    );
    match block_on(router.dispatch(defer_inter)).unwrap() {
        DispatchOutcome::Deferred { ack, task } => {
            assert_eq!(ack, InteractionResponse::deferred());
            block_on(task);
        }
        _ => panic!("expected deferred"),
    }
    assert_eq!(*log.borrow(), vec!["local-ran", "local-deferred-ran"]);

    // Error hook converts handler errors and unmatched routes into ephemeral responses.
    let fail_inter = mk_interaction(2, Some(json!({ "id": "1", "name": "fail", "type": 1 })));
    match block_on(router.dispatch(fail_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            let data = resp.data.unwrap();
            assert_eq!(data["flags"], FLAG_EPHEMERAL);
            assert!(
                data["content"]
                    .as_str()
                    .unwrap()
                    .contains("something broke")
            );
        }
        _ => panic!("expected immediate error response"),
    }

    let missing_inter = mk_interaction(2, Some(json!({ "id": "1", "name": "ghost", "type": 1 })));
    match block_on(router.dispatch(missing_inter)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            let data = resp.data.unwrap();
            assert_eq!(data["flags"], FLAG_EPHEMERAL);
            assert!(data["content"].as_str().unwrap().contains("ghost"));
        }
        _ => panic!("expected immediate not-found error response"),
    }

    // Without an error hook, unmatched route yields Err(RouterError::NotFound).
    let bare_router = LocalRouter::<String>::new();
    let res = block_on(bare_router.dispatch(mk_interaction(99, None)));
    assert!(matches!(res, Err(RouterError::NotFound(_))));
}

#[test]
fn context_menu_commands_and_middleware_guards_work() {
    use discord_http_core::builders::Permissions;
    use discord_http_core::router::guard;

    // Register same name "Inspect" across Slash, User, and Message commands without collision!
    let router = Router::<String>::new()
        .guard(guard::guild_only("guilds only"))
        .guard(guard::require_member_permissions(
            Permissions::BAN_MEMBERS,
            "missing BAN_MEMBERS",
        ))
        .command("Inspect", |_ctx| async {
            Ok(InteractionResponse::channel_message("slash-inspect"))
        })
        .user_command("Inspect", |_ctx| async {
            Ok(InteractionResponse::channel_message("user-inspect"))
        })
        .message_command("Inspect", |_ctx| async {
            Ok(InteractionResponse::channel_message("message-inspect"))
        });

    // 1. PING MUST bypass guards even with no guild_id or permissions!
    match block_on(router.dispatch(mk_interaction(1, None))).unwrap() {
        DispatchOutcome::Immediate(resp) => assert_eq!(resp, InteractionResponse::pong()),
        _ => panic!("expected pong"),
    }

    // 2. DM interaction blocked by guild_only guard
    let dm_cmd = mk_interaction(2, Some(json!({ "id": "1", "name": "Inspect", "type": 1 })));
    match block_on(router.dispatch(dm_cmd)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(resp, InteractionResponse::ephemeral_message("guilds only"));
        }
        _ => panic!("expected guild_only block"),
    }

    // 3. Guild member without BAN_MEMBERS blocked by permission guard
    let low_perm: Interaction = serde_json::from_value(json!({
        "id": "1",
        "application_id": "2",
        "type": 2,
        "token": "t",
        "version": 1,
        "guild_id": "555",
        "member": { "permissions": Permissions::SEND_MESSAGES.to_discord_string() },
        "data": { "id": "1", "name": "Inspect", "type": 1 }
    }))
    .unwrap();
    match block_on(router.dispatch(low_perm)).unwrap() {
        DispatchOutcome::Immediate(resp) => {
            assert_eq!(
                resp,
                InteractionResponse::ephemeral_message("missing BAN_MEMBERS")
            );
        }
        _ => panic!("expected permission denial"),
    }

    // 4. ADMINISTRATOR passes guard and dispatches Slash(1), User(2), Message(3) distinctly!
    for (cmd_type, expected) in [
        (1, "slash-inspect"),
        (2, "user-inspect"),
        (3, "message-inspect"),
    ] {
        let inter: Interaction = serde_json::from_value(json!({
            "id": "1",
            "application_id": "2",
            "type": 2,
            "token": "t",
            "version": 1,
            "guild_id": "555",
            "member": { "permissions": Permissions::ADMINISTRATOR.to_discord_string() },
            "data": { "id": "1", "name": "Inspect", "type": cmd_type }
        }))
        .unwrap();
        match block_on(router.dispatch(inter)).unwrap() {
            DispatchOutcome::Immediate(resp) => {
                assert_eq!(resp, InteractionResponse::channel_message(expected));
            }
            _ => panic!("expected immediate response for type {cmd_type}"),
        }
    }
}
