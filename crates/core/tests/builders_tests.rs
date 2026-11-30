use discord_http_core::builders::{
    ActionRowBuilder, AllowedMentions, ButtonBuilder, ContainerBuilder, EmbedBuilder, Permissions,
    SectionBuilder, SelectDefaultValue, SelectMenuBuilder, SelectOption, SeparatorBuilder,
    TextDisplayBuilder,
};
use discord_http_core::model::{Interaction, Snowflake};
use serde_json::json;

#[test]
fn permissions_bitflags_and_interaction_parsing() {
    let mod_perms = Permissions::KICK_MEMBERS | Permissions::BAN_MEMBERS;
    assert!(mod_perms.contains(Permissions::KICK_MEMBERS));
    assert!(mod_perms.contains(Permissions::BAN_MEMBERS));
    assert!(!mod_perms.contains(Permissions::MANAGE_GUILD));
    assert_eq!(mod_perms.to_discord_string(), "6");
    assert_eq!(Permissions::from_discord_str("6").unwrap(), mod_perms);

    // ADMINISTRATOR overrides any required permission under contains_effective
    assert!(Permissions::ADMINISTRATOR.contains_effective(Permissions::MANAGE_GUILD));
    assert!(!Permissions::ADMINISTRATOR.contains(Permissions::MANAGE_GUILD));
    assert_eq!(
        mod_perms.difference(Permissions::KICK_MEMBERS),
        Permissions::BAN_MEMBERS
    );
    assert_eq!(
        mod_perms & Permissions::BAN_MEMBERS,
        Permissions::BAN_MEMBERS
    );

    let interaction: Interaction = serde_json::from_value(json!({
        "id": "1",
        "application_id": "2",
        "type": 2,
        "token": "t",
        "version": 1,
        "app_permissions": Permissions::SEND_MESSAGES.to_discord_string(),
        "member": {
            "permissions": mod_perms.to_discord_string()
        }
    }))
    .unwrap();

    assert_eq!(
        interaction.app_permissions_flags(),
        Some(Permissions::SEND_MESSAGES)
    );
    assert_eq!(interaction.member_permissions_flags(), Some(mod_perms));
}

#[test]
fn embed_button_select_action_row_and_allowed_mentions_builders() {
    let embed = EmbedBuilder::new()
        .title("Status")
        .description("All systems operational")
        .url("https://example.com")
        .color(0x5865F2)
        .timestamp("2026-11-28T18:00:00Z")
        .author("Bot", Some("https://example.com".to_owned()), None)
        .footer("v0.1.0", None)
        .thumbnail("https://example.com/thumb.png")
        .image("https://example.com/img.png")
        .field("Latency", "12ms", true)
        .build();

    assert_eq!(embed["title"], "Status");
    assert_eq!(embed["color"], 0x5865F2);
    assert_eq!(embed["fields"][0]["name"], "Latency");
    assert_eq!(embed["fields"][0]["inline"], true);

    let buttons = ActionRowBuilder::new()
        .button(
            ButtonBuilder::primary("btn:ok", "Confirm")
                .emoji_unicode("✅")
                .disabled(false),
        )
        .button(ButtonBuilder::danger("btn:cancel", "Cancel"))
        .button(ButtonBuilder::link("https://discord.com", "Docs"))
        .build();
    assert_eq!(buttons["type"], 1);
    assert_eq!(buttons["components"].as_array().unwrap().len(), 3);
    assert_eq!(buttons["components"][0]["style"], 1);
    assert_eq!(buttons["components"][1]["style"], 4);
    assert_eq!(buttons["components"][2]["style"], 5);
    assert_eq!(buttons["components"][2]["url"], "https://discord.com");

    let select = ActionRowBuilder::new()
        .select_menu(
            SelectMenuBuilder::string("pick:lang")
                .placeholder("Choose language")
                .min_values(1)
                .max_values(2)
                .option(
                    SelectOption::new("Rust", "rust")
                        .description("Systems language")
                        .default_selected(true),
                )
                .option(SelectOption::new("WASM", "wasm")),
        )
        .build();
    assert_eq!(select["components"][0]["type"], 3);
    assert_eq!(select["components"][0]["options"][0]["value"], "rust");
    assert_eq!(select["components"][0]["options"][0]["default"], true);

    let am_none = AllowedMentions::none().build();
    assert_eq!(am_none, json!({ "parse": [] }));

    let am_targeted = AllowedMentions::none()
        .users([Snowflake(100), Snowflake(200)])
        .replied_user(false)
        .build();
    assert_eq!(
        am_targeted,
        json!({ "parse": [], "users": ["100", "200"], "replied_user": false })
    );
}

#[test]
fn select_menu_premium_button_and_components_v2_builders() {
    let premium = ButtonBuilder::premium(Snowflake(555)).build();
    assert_eq!(premium, json!({ "type": 2, "style": 6, "sku_id": "555" }));

    let channel_select = SelectMenuBuilder::channel("pick:channel")
        .channel_types([0, 5])
        .default_value(SelectDefaultValue::channel(Snowflake(12345)))
        .build();
    assert_eq!(channel_select["channel_types"], json!([0, 5]));
    assert_eq!(
        channel_select["default_values"],
        json!([{ "id": "12345", "type": "channel" }])
    );

    let string_select = SelectMenuBuilder::string("pick:emoji")
        .option(SelectOption::new("Rust", "rust").emoji_custom(Snowflake(98765), "ferris", false))
        .build();
    assert_eq!(
        string_select["options"][0]["emoji"],
        json!({ "id": "98765", "name": "ferris", "animated": false })
    );

    let container = ContainerBuilder::new()
        .accent_color(0x5865F2)
        .spoiler(false)
        .text_display("## Header")
        .separator(SeparatorBuilder::new().divider(true).spacing(1))
        .component(
            SectionBuilder::new()
                .text_display("Row body")
                .accessory(ButtonBuilder::primary("act:1", "Go").build())
                .build(),
        )
        .build();
    assert_eq!(container["type"], 17);
    assert_eq!(container["accent_color"], 0x5865F2);
    assert_eq!(
        container["components"][0],
        TextDisplayBuilder::new("## Header").build()
    );
    assert_eq!(container["components"][1]["type"], 14);
    assert_eq!(container["components"][2]["type"], 9);
}
