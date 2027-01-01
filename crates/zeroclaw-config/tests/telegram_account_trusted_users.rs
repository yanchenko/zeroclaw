use zeroclaw_config::schema::{Config, TelegramAccountConfig};

#[test]
fn trusted_private_users_roundtrip_and_reject_broad_grants() {
    fn config_with_profile(input: &str) -> Config {
        let mut config = Config::default();
        let profile: TelegramAccountConfig = toml::from_str(input).unwrap();
        config
            .channels
            .telegram_account
            .insert("private".into(), profile);
        config
    }

    let configured = config_with_profile(r#"trusted_dm_users = ["42", "43"]"#);
    configured.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&configured.channels.telegram_account["private"]).unwrap()["trusted_dm_users"],
        serde_json::json!(["42", "43"])
    );

    assert!(
        config_with_profile(
            r#"self_id = 11
trusted_dm_users = ["11"]"#
        )
        .validate()
        .is_err()
    );
    let mut denied = configured.clone();
    denied.peer_groups.insert(
        "ignore".into(),
        zeroclaw_config::multi_agent::PeerGroupConfig {
            channel: "telegram_account.private".into(),
            ignore: vec!["@43".into()],
            ..Default::default()
        },
    );
    assert_eq!(
        denied.telegram_account_trusted_dm_ids("private").unwrap(),
        vec![42]
    );
    denied.peer_groups.get_mut("ignore").unwrap().ignore = vec!["unresolved_username".into()];
    assert!(denied.telegram_account_trusted_dm_ids("private").is_err());

    for entry in ["*", "@username", "0", "-42", "042", "9007199254740992"] {
        let invalid = config_with_profile(&format!("trusted_dm_users = [{entry:?}]"));
        assert!(
            invalid.validate().is_err(),
            "invalid private user ID: {entry}"
        );
    }
}
