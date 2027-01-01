use zeroclaw_config::{
    providers::{SpeechToSpeechProviderEntry, SpeechToSpeechProviderRef},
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
"#;

#[test]
fn named_gemini_profiles_round_trip_with_exact_family_alias_and_defaults() {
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
    for invalid in ["personal", "", "gemini_live.missing", "gpt_live.personal"] {
        assert!(
            providers
                .find(&SpeechToSpeechProviderRef::new(invalid))
                .is_none()
        );
    }
    assert_eq!(
        reloaded.resolve_alias_source(AliasSource::SpeechToSpeechProviders),
        ["gemini_live.personal", "gemini_live.work"]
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
async fn named_gemini_key_uses_existing_encrypted_save_and_load() {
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
    assert!(
        !reloaded
            .get_prop(key_path)
            .unwrap()
            .contains("fixture-gemini-key")
    );
}
