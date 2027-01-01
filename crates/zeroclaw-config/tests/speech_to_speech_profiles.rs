use zeroclaw_config::{
    providers::{
        GptLiveModel, GptLiveVoice, SpeechToSpeechProviderEntry, SpeechToSpeechProviderRef,
    },
    schema::{Config, ModelKind},
    traits::{AliasSource, CredentialSurfaceClass, HasPropKind, PropKind},
};

const PROFILE_TOML: &str = r#"
[providers.speech_to_speech.gemini_live.personal]
model = "gemini-3.1-flash-live-preview"
model_kind = "half_cascade"
voice = "Kore"
language = "en-US"
temperature = 0.4
api_key = "fixture-gemini-key"

[providers.speech_to_speech.gemini_live.work]
api_key = "fixture-work-key"

[providers.speech_to_speech.gpt_live.default]
api_key = "fixture-gpt-key"
[providers.speech_to_speech.gpt_live.work]
model = "gpt-live-1.1"
voice = "cedar"
api_key = "fixture-gpt-work-key"
"#;

#[test]
fn named_speech_profiles_round_trip_with_exact_family_alias_and_defaults() {
    let config: Config = toml::from_str(PROFILE_TOML).unwrap();
    assert!(Config::unknown_provider_families(PROFILE_TOML).is_empty());
    let serialized = toml::to_string(&config).unwrap();
    let reloaded: Config = toml::from_str(&serialized).unwrap();
    let providers = &reloaded.providers.speech_to_speech;
    let Some(SpeechToSpeechProviderEntry::GeminiLive(profile)) =
        providers.find(&SpeechToSpeechProviderRef::new("gemini_live.personal"))
    else {
        panic!("expected exact Gemini profile");
    };
    assert_eq!(
        profile.model.as_deref(),
        Some("gemini-3.1-flash-live-preview")
    );
    assert_eq!(profile.model_kind, ModelKind::HalfCascade);
    assert_eq!(profile.voice.as_deref(), Some("Kore"));
    assert_eq!(profile.language.as_deref(), Some("en-US"));
    assert_eq!(profile.temperature, Some(0.4));
    let Some(SpeechToSpeechProviderEntry::GeminiLive(work)) =
        providers.find(&SpeechToSpeechProviderRef::new("gemini_live.work"))
    else {
        panic!("expected work profile");
    };
    assert_eq!(work.model_kind, ModelKind::NativeAudio);
    assert!(work.model.is_none() && work.voice.is_none() && work.temperature.is_none());
    let Some(SpeechToSpeechProviderEntry::GptLive(gpt_default)) =
        providers.find(&SpeechToSpeechProviderRef::new("gpt_live.default"))
    else {
        panic!("expected exact GPT profile");
    };
    assert_eq!(gpt_default.model, GptLiveModel::GptLive12);
    assert_eq!(gpt_default.voice, GptLiveVoice::Marin);
    let Some(SpeechToSpeechProviderEntry::GptLive(gpt_work)) =
        providers.find(&SpeechToSpeechProviderRef::new("gpt_live.work"))
    else {
        panic!("expected GPT work profile");
    };
    assert_eq!(gpt_work.model, GptLiveModel::GptLive11);
    assert_eq!(gpt_work.voice, GptLiveVoice::Cedar);
    assert_eq!(gpt_work.api_key.as_deref(), Some("fixture-gpt-work-key"));
    for invalid in [
        "personal",
        "",
        "gemini_live.missing",
        "gpt_live.personal",
        "work",
    ] {
        assert!(
            providers
                .find(&SpeechToSpeechProviderRef::new(invalid))
                .is_none()
        );
    }
    assert_eq!(
        reloaded.resolve_alias_source(AliasSource::SpeechToSpeechProviders),
        [
            "gemini_live.personal",
            "gemini_live.work",
            "gpt_live.default",
            "gpt_live.work"
        ]
    );
    assert_eq!(SpeechToSpeechProviderRef::PROP_KIND, PropKind::AliasRef);
    assert_eq!(
        SpeechToSpeechProviderRef::ALIAS_SOURCE,
        Some(AliasSource::SpeechToSpeechProviders)
    );
}

#[test]
fn unknown_family_invalid_alias_and_legacy_standalone_config() {
    assert_eq!(
        Config::unknown_provider_families(
            "[providers.speech_to_speech.gemni_live.personal]\nmodel = \"fixture\""
        ),
        ["speech_to_speech.gemni_live"]
    );
    let invalid = PROFILE_TOML.replace("gemini_live.personal", "gemini_live.Bad");
    let config: Config = toml::from_str(&invalid).unwrap();
    assert!(config.validate().unwrap_err().to_string().contains("Bad"));
    let legacy: Config = toml::from_str(
        r#"
[channels.speech_to_speech.desk]
enabled = true
backend = "gemini_live"
model = "legacy-model"
voice = "legacy-voice"
"#,
    )
    .unwrap();
    assert!(legacy.providers.speech_to_speech.is_empty());
    let channel = &legacy.channels.speech_to_speech["desk"];
    assert!(channel.enabled);
    assert_eq!(channel.model, "legacy-model");
    assert_eq!(channel.voice.as_deref(), Some("legacy-voice"));
}

#[tokio::test]
async fn named_speech_keys_use_existing_encrypted_save_and_load() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut config: Config = toml::from_str(PROFILE_TOML).unwrap();
    config.config_path = tmp.path().join("config.toml");
    config.data_dir = tmp.path().join("data");
    config.secrets.encrypt = true;
    let key_path = "providers.speech_to_speech.gemini_live.personal.api_key";
    assert!(Config::prop_is_secret(key_path));
    let fields = config.prop_fields();
    let field = fields.iter().find(|info| info.name == key_path).unwrap();
    assert!(field.is_secret);
    assert_eq!(
        field.credential_class,
        Some(CredentialSurfaceClass::EncryptedSecret)
    );
    assert!(!field.display_value.contains("fixture-gemini-key"));

    config.save().await.unwrap();
    let saved = tokio::fs::read_to_string(&config.config_path)
        .await
        .unwrap();
    assert!(!saved.contains("fixture-gemini-key"));
    assert!(!saved.contains("fixture-work-key"));
    assert!(!saved.contains("fixture-gpt-key"));
    assert!(!saved.contains("fixture-gpt-work-key"));
    let raw: Config = toml::from_str(&saved).unwrap();
    assert!(
        raw.providers.speech_to_speech.gemini_live["personal"]
            .api_key
            .as_deref()
            .unwrap()
            .starts_with("enc2:")
    );
    // This production hydration entry applies the same schema and install
    // secret store as startup, without mutating the process-wide HOME.
    let reloaded =
        Config::prepare_from_migrated_toml(&saved, &config.config_path, &config.data_dir)
            .await
            .unwrap();
    assert_eq!(
        reloaded.providers.speech_to_speech.gemini_live["personal"]
            .api_key
            .as_deref(),
        Some("fixture-gemini-key")
    );
    assert_eq!(
        reloaded.providers.speech_to_speech.gpt_live["default"]
            .api_key
            .as_deref(),
        Some("fixture-gpt-key")
    );
    assert!(Config::prop_is_secret(
        "providers.speech_to_speech.gpt_live.default.api_key"
    ));
    assert!(
        !reloaded
            .get_prop(key_path)
            .unwrap()
            .contains("fixture-gemini-key")
    );
}

#[test]
fn gpt_live_profile_rejects_unknown_model_and_voice() {
    for field in ["model", "voice"] {
        let raw =
            format!("[providers.speech_to_speech.gpt_live.default]\n{field} = \"unsupported\"");
        assert!(toml::from_str::<Config>(&raw).is_err());
    }
}

#[test]
fn grok_named_api_requires_exact_supported_credentials() {
    use zeroclaw_config::providers::GrokLiveSpeechProviderConfig;
    let profile = GrokLiveSpeechProviderConfig {
        api_key: Some("fixture-key".into()),
        ..Default::default()
    };
    assert_eq!(
        profile.api_credentials(),
        Some(("fixture-key", "grok-voice-latest", "eve"))
    );
    for field in ["model", "voice"] {
        let raw =
            format!("[providers.speech_to_speech.grok_live.default]\n{field} = \"unsupported\"");
        assert!(toml::from_str::<Config>(&raw).is_err());
    }
    let profile = GrokLiveSpeechProviderConfig {
        api_key: Some(" ".into()),
        ..Default::default()
    };
    assert!(profile.api_credentials().is_none());
}

#[test]
fn gpt_subscription_profiles_are_typed_and_do_not_alias_the_api_mode() {
    use zeroclaw_config::providers::{GptLiveSubscriptionModel, GptLiveSubscriptionVoice};
    let raw = r#"
[providers.speech_to_speech.gpt_live.office]
api_key = "fixture-paid-key"
[providers.speech_to_speech.gpt_live_subscription.office]
model = "gpt-live-1.1-codex"
voice = "sol"
auth_profile = "openai-codex:office"
"#;
    let config: Config = toml::from_str(raw).unwrap();
    assert!(Config::unknown_provider_families(raw).is_empty());
    let reloaded: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    let Some(SpeechToSpeechProviderEntry::GptLiveSubscription(profile)) = reloaded
        .providers
        .speech_to_speech
        .find(&SpeechToSpeechProviderRef::new(
            "gpt_live_subscription.office",
        ))
    else {
        panic!("expected subscription family");
    };
    assert_eq!(profile.model, GptLiveSubscriptionModel::Codex);
    assert_eq!(profile.voice, Some(GptLiveSubscriptionVoice::Sol));
    assert_eq!(profile.subscription_profile(), Some("openai-codex:office"));
    assert!(
        reloaded
            .providers
            .speech_to_speech
            .find(&SpeechToSpeechProviderRef::new(
                "gpt_live_subscription.default"
            ))
            .is_none()
    );
    let auth_field_name = "providers.speech_to_speech.gpt_live_subscription.office.auth_profile";
    assert_eq!(
        reloaded
            .prop_fields()
            .iter()
            .find(|field| field.name == auth_field_name)
            .unwrap()
            .credential_class,
        Some(CredentialSurfaceClass::ExternalAuthStore)
    );
    for invalid in [
        "api_key = \"not-permitted\"",
        "model = \"gpt-live-1.2\"",
        "voice = \"marin\"",
    ] {
        let raw = format!("[providers.speech_to_speech.gpt_live_subscription.office]\n{invalid}");
        assert!(toml::from_str::<Config>(&raw).is_err(), "{invalid}");
    }
    for invalid in [
        "owner",
        "openai-codex:",
        "openai-codex:owner:other",
        "other:owner",
    ] {
        let mut profile = profile.clone();
        profile.auth_profile = Some(invalid.into());
        assert!(profile.subscription_profile().is_none());
    }
}

#[test]
fn grok_subscription_profile_uses_distinct_named_oauth_reference() {
    use zeroclaw_config::providers::{SpeechToSpeechProviderEntry, SpeechToSpeechProviderRef};
    let cfg: Config = toml::from_str(
        r#"[providers.speech_to_speech.grok_live_subscription.default]
auth_profile = "xai:voice"
[providers.speech_to_speech.grok_live.default]
api_key = "fixture-api-key"
"#,
    )
    .unwrap();
    let selected = SpeechToSpeechProviderRef::new("grok_live_subscription.default");
    let Some(SpeechToSpeechProviderEntry::GrokLiveSubscription(profile)) =
        cfg.providers.speech_to_speech.find(&selected)
    else {
        panic!("expected exact subscription family");
    };
    assert_eq!(profile.auth_profile.as_deref(), Some("xai:voice"));
    assert!(!Config::prop_is_secret(
        "providers.speech_to_speech.grok_live_subscription.default.auth_profile"
    ));
    for invalid in [
        "api_key = \"not-permitted\"",
        "model = \"grok-voice-latest\"",
        "voice = \"eve\"",
    ] {
        let raw = format!("[providers.speech_to_speech.grok_live_subscription.default]\n{invalid}");
        assert!(toml::from_str::<Config>(&raw).is_err(), "{invalid}");
    }
}
