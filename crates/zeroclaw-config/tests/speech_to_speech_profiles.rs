use zeroclaw_config::{
    providers::{SpeechToSpeechProviderEntry, SpeechToSpeechProviderRef},
    schema::Config,
    traits::{AliasSource, CredentialSurfaceClass, HasPropKind, PropKind},
};

const PROFILE_TOML: &str = r#"
[providers.speech_to_speech.gemini_live.personal]
model = "gemini-test-model"
voice = "fixture-voice"
api_key = "fixture-key"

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
    let serialized = toml::to_string(&config).expect("serialize profile config");
    let reloaded: Config = toml::from_str(&serialized).expect("reload profile config");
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

#[test]
fn provider_reference_resolves_exact_family_alias_and_credential_metadata() {
    let config: Config = toml::from_str(PROFILE_TOML).unwrap();
    let providers = &config.providers.speech_to_speech;
    let alias = SpeechToSpeechProviderRef::new("gemini_live.personal");
    let Some(SpeechToSpeechProviderEntry::GeminiLive(profile)) = providers.find(&alias) else {
        panic!("expected Gemini profile");
    };
    assert_eq!(profile.model.as_deref(), Some("gemini-test-model"));
    assert_eq!(profile.voice.as_deref(), Some("fixture-voice"));
    let Some(SpeechToSpeechProviderEntry::GptLive(profile)) =
        providers.find(&SpeechToSpeechProviderRef::new("gpt_live.personal"))
    else {
        panic!("expected GPT profile, not Gemini with the same alias");
    };
    assert_eq!(profile.auth_profile.as_deref(), Some("fixture-gpt"));
    let Some(SpeechToSpeechProviderEntry::GrokLive(profile)) =
        providers.find(&SpeechToSpeechProviderRef::new("grok_live.work"))
    else {
        panic!("expected Grok profile");
    };
    assert_eq!(profile.auth_profile.as_deref(), Some("fixture-grok"));
    for missing in ["personal", "", "grok_live.personal", "unknown.work"] {
        assert!(
            providers
                .find(&SpeechToSpeechProviderRef::new(missing))
                .is_none()
        );
    }
    assert_eq!(
        config.resolve_alias_source(AliasSource::SpeechToSpeechProviders),
        [
            "gemini_live.personal",
            "gpt_live.personal",
            "grok_live.work"
        ]
    );
    assert_eq!(SpeechToSpeechProviderRef::PROP_KIND, PropKind::AliasRef);
    assert_eq!(
        SpeechToSpeechProviderRef::ALIAS_SOURCE,
        Some(AliasSource::SpeechToSpeechProviders)
    );

    let fields = config.prop_fields();
    let key = fields
        .iter()
        .find(|field| field.name == "providers.speech_to_speech.gemini_live.personal.api_key")
        .expect("generated API key field");
    assert!(key.is_secret);
    assert_eq!(
        key.credential_class,
        Some(CredentialSurfaceClass::EncryptedSecret)
    );
    let profile_ref = fields
        .iter()
        .find(|field| field.name == "providers.speech_to_speech.gpt_live.personal.auth_profile")
        .expect("generated named external profile field");
    assert_eq!(
        profile_ref.credential_class,
        Some(CredentialSurfaceClass::ExternalAuthStore)
    );
}

#[test]
fn invalid_alias_does_not_reach_runtime_and_legacy_channel_is_unchanged() {
    let invalid = PROFILE_TOML.replace("gemini_live.personal", "gemini_live.Bad");
    let config: Config = toml::from_str(&invalid).unwrap();
    let err = config.validate().unwrap_err().to_string();
    assert!(err.contains("Bad"), "{err}");

    let old: Config = toml::from_str(
        r#"
[channels.speech_to_speech.desk]
enabled = true
backend = "gemini_live"
model = "legacy-model"
voice = "legacy-voice"
"#,
    )
    .unwrap();
    assert!(old.providers.speech_to_speech.is_empty());
    let channel = &old.channels.speech_to_speech["desk"];
    assert!(channel.enabled);
    assert_eq!(channel.model, "legacy-model");
    assert_eq!(channel.voice.as_deref(), Some("legacy-voice"));
}
