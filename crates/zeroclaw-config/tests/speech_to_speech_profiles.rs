use zeroclaw_config::{schema::Config, traits::Configurable};

const PROFILE_TOML: &str = r#"
[providers.speech_to_speech.gemini_live.personal]
model = "gemini-test-model"
voice = "fixture-voice"

[providers.speech_to_speech.gpt_live.personal]
model = "gpt-test-model"
auth_profile = "fixture-gpt"

[providers.speech_to_speech.grok_live.work]
model = "grok-test-model"
auth_profile = "fixture-grok"
"#;

#[test]
fn named_speech_to_speech_provider_aliases_survive_config_round_trip() {
    let config: Config = toml::from_str(PROFILE_TOML).expect("parse profile config");
    assert!(
        Config::unknown_provider_families(PROFILE_TOML).is_empty(),
        "configured families must not be treated as unknown"
    );
    for (family, alias) in [
        ("gemini_live", "personal"),
        ("gpt_live", "personal"),
        ("grok_live", "work"),
    ] {
        let map_path = format!("providers.speech_to_speech.{family}");
        assert_eq!(
            config.get_map_keys(&map_path).expect("typed profile map"),
            [alias]
        );
        let serialized = toml::to_string(&config).expect("serialize profile config");
        let reloaded: Config = toml::from_str(&serialized).expect("reload profile config");
        assert_eq!(reloaded.get_map_keys(&map_path).unwrap(), [alias]);
    }
}

#[test]
fn speech_to_speech_provider_typo_is_diagnosed() {
    let raw = "[providers.speech_to_speech.gemni_live.personal]\nmodel = \"fixture\"";
    assert_eq!(
        Config::unknown_provider_families(raw),
        ["speech_to_speech.gemni_live"]
    );
}
