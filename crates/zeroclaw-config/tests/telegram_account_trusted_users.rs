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

#[test]
fn trusted_group_scopes_are_explicit_exact_and_respect_sender_denies() {
    fn configured(input: &str) -> Config {
        let mut config = Config::default();
        config.channels.telegram_account.insert(
            "private".into(),
            toml::from_str::<TelegramAccountConfig>(input).unwrap(),
        );
        config
    }

    let mut config = configured(
        r#"self_id = 11
trusted_groups = ["-100123", "-100456:42"]"#,
    );
    config.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&config.channels.telegram_account["private"]).unwrap()["trusted_groups"],
        serde_json::json!(["-100123", "-100456:42"])
    );
    let allows = |config: &Config, chat, topic, sender| {
        config
            .telegram_account_trusted_group_allows("private", chat, topic, sender)
            .unwrap()
    };
    assert!(allows(&config, -100123, None, 43));
    assert!(allows(&config, -100123, Some(42), 44));
    assert!(allows(&config, -100456, Some(42), 43));
    assert!(!allows(&config, -100456, Some(43), 43));
    assert!(!allows(&config, -100456, None, 43));
    assert!(!allows(&config, -100789, Some(42), 43));
    assert!(!allows(&config, -100123, None, 11));
    assert!(!allows(&config, -100123, None, 0));
    config.peer_groups.insert(
        "ignore".into(),
        zeroclaw_config::multi_agent::PeerGroupConfig {
            channel: "telegram_account.private".into(),
            ignore: vec!["@43".into()],
            ..Default::default()
        },
    );
    assert!(!allows(&config, -100123, None, 43));
    assert!(allows(&config, -100123, None, 44));
    config.peer_groups.get_mut("ignore").unwrap().ignore = vec!["unknown_username".into()];
    assert!(config.validate().is_err());

    for invalid in [
        "*",
        "42",
        "-0",
        "-042",
        " -42",
        "-42:0",
        "-42:01",
        "-42:+1",
        "-9007199254740992",
        "-42:9007199254740992",
        "-42:1:2",
    ] {
        assert!(
            configured(&format!("trusted_groups = [{invalid:?}]"))
                .validate()
                .is_err(),
            "invalid group scope: {invalid}"
        );
    }
}
