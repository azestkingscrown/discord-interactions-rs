use discord_http_core::model::{
    ApplicationCommandType, AutocompleteChoice, CommandDefinition, CommandOptionDefinition,
    CommandOptionType, ComponentType, DISCORD_EPOCH_MS, FLAG_EPHEMERAL, FLAG_SUPPRESS_EMBEDS,
    INTERACTION_TOKEN_LIFETIME_SECS, Interaction, InteractionResponse, InteractionType, Snowflake,
    TextInputStyle,
};
use serde_json::json;

#[test]
fn snowflake_roundtrip_and_timestamp_math() {
    let sf = Snowflake(175_928_847_299_117_063);
    let encoded = serde_json::to_string(&sf).unwrap();
    assert_eq!(encoded, "\"175928847299117063\"");
    let decoded: Snowflake = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, sf);
    assert_eq!(sf.to_string(), "175928847299117063");
    assert_eq!("175928847299117063".parse::<Snowflake>().unwrap(), sf);

    // Known Discord documentation example snowflake: 175928847299117063 -> 1462015105796 ms
    assert_eq!(sf.created_at_millis(), 1_462_015_105_796);
    assert_eq!(sf.created_at_unix_secs(), 1_462_015_105);

    // Zero snowflake maps to exact Discord epoch.
    assert_eq!(Snowflake(0).created_at_millis(), DISCORD_EPOCH_MS);

    // Rejects non-numeric strings.
    assert!(serde_json::from_str::<Snowflake>("\"not_a_number\"").is_err());
}

#[test]
fn interaction_token_expiry_is_15_minutes_after_snowflake_creation() {
    let created_secs = 1_730_000_000i64;
    let id = Snowflake::from_unix_millis((created_secs as u64) * 1000);
    let interaction: Interaction = serde_json::from_value(json!({
        "id": id.to_string(),
        "application_id": "2",
        "type": 2,
        "token": "live-token",
        "version": 1
    }))
    .unwrap();

    assert_eq!(
        interaction.token_expires_at_unix(),
        created_secs + INTERACTION_TOKEN_LIFETIME_SECS
    );
    assert!(!interaction.is_token_expired(created_secs + 899));
    assert!(interaction.is_token_expired(created_secs + 900));
    assert!(interaction.is_token_expired(created_secs + 1200));
}

#[test]
fn unknown_fields_and_unknown_enum_variants_deserialize_gracefully() {
    let payload = json!({
        "id": "123",
        "application_id": "456",
        "type": 99,
        "token": "abc",
        "version": 1,
        "brand_new_discord_field": { "nested": [1, 2, 3] },
        "another_future_flag": true
    });

    let interaction: Interaction = serde_json::from_value(payload).unwrap();
    assert_eq!(interaction.kind, InteractionType::Unknown(99));

    // All enum round-trips including unknown codes
    assert_eq!(
        serde_json::from_value::<InteractionType>(json!(77)).unwrap(),
        InteractionType::Unknown(77)
    );
    assert_eq!(
        serde_json::to_value(InteractionType::Unknown(77)).unwrap(),
        json!(77)
    );
    assert_eq!(
        serde_json::from_value::<ApplicationCommandType>(json!(42)).unwrap(),
        ApplicationCommandType::Unknown(42)
    );
    assert_eq!(
        serde_json::from_value::<CommandOptionType>(json!(88)).unwrap(),
        CommandOptionType::Unknown(88)
    );
    assert_eq!(
        serde_json::from_value::<ComponentType>(json!(250)).unwrap(),
        ComponentType::Unknown(250)
    );
}

#[test]
fn subcommand_group_options_and_resolved_data_parse_correctly() {
    let payload = json!({
        "id": "100",
        "application_id": "200",
        "type": 2,
        "token": "tok",
        "version": 1,
        "guild_id": "300",
        "member": {
            "user": {
                "id": "999",
                "username": "moderator",
                "global_name": "Mod"
            }
        },
        "data": {
            "id": "500",
            "name": "admin",
            "type": 1,
            "options": [{
                "name": "user",
                "type": 2,
                "options": [{
                    "name": "ban",
                    "type": 1,
                    "options": [
                        { "name": "target", "type": 6, "value": "111" },
                        { "name": "role", "type": 8, "value": "222" },
                        { "name": "channel", "type": 7, "value": "333" },
                        { "name": "evidence", "type": 11, "value": "444" },
                        { "name": "days", "type": 4, "value": 7 },
                        { "name": "score", "type": 10, "value": 9.5 },
                        { "name": "silent", "type": 5, "value": true },
                        { "name": "reason", "type": 3, "value": "spam" }
                    ]
                }]
            }],
            "resolved": {
                "users": {
                    "111": { "id": "111", "username": "spammer", "bot": false }
                },
                "roles": {
                    "222": { "id": "222", "name": "Muted", "color": 16711680 }
                },
                "channels": {
                    "333": { "id": "333", "type": 0, "name": "mod-logs" }
                },
                "attachments": {
                    "444": {
                        "id": "444",
                        "filename": "proof.png",
                        "content_type": "image/png",
                        "size": 1024,
                        "url": "https://cdn.discordapp.com/attachments/proof.png"
                    }
                }
            }
        }
    });

    let interaction: Interaction = serde_json::from_value(payload).unwrap();
    let invoker = interaction.invoking_user().unwrap();
    assert_eq!(invoker.id, Snowflake(999));
    assert_eq!(invoker.username, "moderator");

    let data = interaction.command_data().unwrap().unwrap();
    let path = data.command_path();
    assert_eq!(path.command, "admin");
    assert_eq!(path.group, Some("user"));
    assert_eq!(path.subcommand, Some("ban"));
    assert_eq!(path.full_name(), "admin user ban");

    assert_eq!(data.get_str("reason"), Some("spam"));
    assert_eq!(data.get_i64("days"), Some(7));
    assert_eq!(data.get_f64("score"), Some(9.5));
    assert_eq!(data.get_bool("silent"), Some(true));
    assert_eq!(data.get_snowflake("target"), Some(Snowflake(111)));

    assert_eq!(data.resolved_user("target").unwrap().username, "spammer");
    assert_eq!(data.resolved_role("role").unwrap().name, "Muted");
    assert_eq!(
        data.resolved_channel("channel").unwrap().name.as_deref(),
        Some("mod-logs")
    );
    assert_eq!(
        data.resolved_attachment("evidence").unwrap().filename,
        "proof.png"
    );
}

#[test]
fn autocomplete_component_and_modal_helpers_work() {
    // Autocomplete focused option
    let auto_inter: Interaction = serde_json::from_value(json!({
        "id": "1",
        "application_id": "2",
        "type": 4,
        "token": "t",
        "version": 1,
        "user": { "id": "7", "username": "dm_user" },
        "data": {
            "id": "10",
            "name": "search",
            "type": 1,
            "options": [
                { "name": "category", "type": 3, "value": "sdk", "focused": false },
                { "name": "query", "type": 3, "value": "ru", "focused": true }
            ]
        }
    }))
    .unwrap();
    assert_eq!(auto_inter.invoking_user().unwrap().username, "dm_user");
    let auto_data = auto_inter.command_data().unwrap().unwrap();
    assert_eq!(auto_data.focused_option().unwrap().name, "query");
    assert_eq!(auto_data.focused_option().unwrap().as_str(), Some("ru"));

    // Message component (select menu)
    let comp_inter: Interaction = serde_json::from_value(json!({
        "id": "1",
        "application_id": "2",
        "type": 3,
        "token": "t",
        "version": 1,
        "data": {
            "custom_id": "role:pick:42",
            "component_type": 3,
            "values": ["alpha", "beta"]
        }
    }))
    .unwrap();
    let comp_data = comp_inter.component_data().unwrap().unwrap();
    assert_eq!(comp_data.custom_id, "role:pick:42");
    assert_eq!(comp_data.component_type, ComponentType::StringSelect);
    assert_eq!(comp_data.values, vec!["alpha", "beta"]);

    // Modal submit supporting both ActionRow and Label layouts
    let modal_inter: Interaction = serde_json::from_value(json!({
        "id": "1",
        "application_id": "2",
        "type": 5,
        "token": "t",
        "version": 1,
        "data": {
            "custom_id": "feedback:9",
            "components": [
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "title",
                        "value": "Great SDK"
                    }]
                },
                {
                    "type": 18,
                    "component": {
                        "type": 4,
                        "custom_id": "details",
                        "value": "Compiles to WASM cleanly"
                    }
                }
            ]
        }
    }))
    .unwrap();
    let modal_data = modal_inter.modal_data().unwrap().unwrap();
    assert_eq!(modal_data.field_value("title"), Some("Great SDK"));
    assert_eq!(
        modal_data.field_value("details"),
        Some("Compiles to WASM cleanly")
    );
    assert_eq!(modal_data.field_value("missing"), None);
}

#[test]
fn interaction_response_and_command_definition_builders_serialize_cleanly() {
    assert_eq!(
        serde_json::to_value(InteractionResponse::pong()).unwrap(),
        json!({ "type": 1 })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::channel_message("hi")).unwrap(),
        json!({ "type": 4, "data": { "content": "hi" } })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::ephemeral_message("secret")).unwrap(),
        json!({ "type": 4, "data": { "content": "secret", "flags": FLAG_EPHEMERAL } })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::deferred()).unwrap(),
        json!({ "type": 5 })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::deferred_ephemeral()).unwrap(),
        json!({ "type": 5, "data": { "flags": FLAG_EPHEMERAL } })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::deferred_update()).unwrap(),
        json!({ "type": 6 })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::update_message("updated")).unwrap(),
        json!({ "type": 7, "data": { "content": "updated" } })
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::autocomplete_choices(vec![
            AutocompleteChoice::string("Rust", "rust"),
            AutocompleteChoice::integer("Version", 10),
        ]))
        .unwrap(),
        json!({
            "type": 8,
            "data": {
                "choices": [
                    { "name": "Rust", "value": "rust" },
                    { "name": "Version", "value": 10 }
                ]
            }
        })
    );

    let rich = InteractionResponse::message_builder()
        .content("hello")
        .ephemeral()
        .flags(FLAG_SUPPRESS_EMBEDS)
        .embed(json!({ "title": "Info" }))
        .build();
    assert_eq!(
        serde_json::to_value(rich).unwrap(),
        json!({
            "type": 4,
            "data": {
                "content": "hello",
                "embeds": [{ "title": "Info" }],
                "flags": FLAG_EPHEMERAL | FLAG_SUPPRESS_EMBEDS
            }
        })
    );

    let modal = InteractionResponse::modal_builder("m:1", "Title")
        .text_input("field1", "Label", TextInputStyle::Short, true)
        .build();
    assert_eq!(modal.kind, 9);
    assert_eq!(modal.data.as_ref().unwrap()["custom_id"], "m:1");

    let def = CommandDefinition::chat_input("ping", "Health check")
        .option(CommandOptionDefinition::string("msg", "Optional message").required(false));
    let def_json = serde_json::to_value(def).unwrap();
    assert_eq!(def_json["name"], "ping");
    assert_eq!(def_json["type"], 1);
    assert_eq!(def_json["options"][0]["type"], 3);
}
