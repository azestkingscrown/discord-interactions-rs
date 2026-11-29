use discord_http::prelude::*;

#[test]
fn facade_prelude_reexports_work_cleanly() {
    let pattern = CustomIdPattern::template("shop:buy:{item_id}").unwrap();
    let params = pattern.matches("shop:buy:sword_1").unwrap();
    assert_eq!(params.get("item_id"), Some("sword_1"));

    let embed = EmbedBuilder::new()
        .title("Facade OK")
        .color(0x5865F2)
        .build();
    let resp = InteractionResponse::message_builder()
        .embed(embed)
        .file(FileAttachment::text("receipt.txt", "item=sword_1"))
        .allowed_mentions_builder(AllowedMentions::none())
        .build();
    assert!(resp.has_files());
    assert!(
        resp.to_http_body()
            .unwrap()
            .content_type
            .starts_with("multipart/form-data; boundary=")
    );

    let perms = Permissions::BAN_MEMBERS | Permissions::KICK_MEMBERS;
    assert!(perms.contains(Permissions::BAN_MEMBERS));
}

#[cfg(feature = "axum")]
#[test]
fn facade_exposes_axum_adapter_when_feature_enabled() {
    let cfg = discord_http::axum::AxumConfig::new().with_max_age_secs(30);
    assert_eq!(cfg.max_age_secs, Some(30));
}

#[cfg(feature = "lambda")]
#[test]
fn facade_exposes_lambda_adapter_when_feature_enabled() {
    let cfg = discord_http::lambda::LambdaConfig::new().with_max_age_secs(30);
    assert_eq!(cfg.max_age_secs, Some(30));
}
