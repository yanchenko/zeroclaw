//! Per-section field visibility helpers.

use crate::{
    schema::{Config, GptLiveAuth, ModelKind, SpeechBackend, SpeechToSpeechConfig},
    traits::{PropFieldInfo, PropKind, UNSET_DISPLAY},
};

pub fn memory_backend_excludes(backend: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if backend != "sqlite" {
        out.push("sqlite-open-timeout-secs");
        out.push("conversation-retention-days");
    }
    if backend != "qdrant" {
        out.push("qdrant.");
    }
    if backend != "postgres" {
        out.push("postgres.");
    }
    if backend != "mariadb" && backend != "mysql" {
        out.push("mariadb.");
    }
    out
}

pub fn excluded_paths(cfg: &Config, prefix: &str) -> Vec<String> {
    let mut excluded = Vec::new();
    if prefix == "memory" || prefix.is_empty() {
        let backend = if cfg.memory.backend.is_empty() {
            "sqlite"
        } else {
            cfg.memory.backend.as_str()
        };
        excluded.extend(
            memory_backend_excludes(backend)
                .into_iter()
                .map(|leaf| format!("memory.{leaf}")),
        );
    }

    for (alias, voice) in &cfg.channels.speech_to_speech {
        let gpt = voice.backend == SpeechBackend::GptLive;
        let grok = voice.backend == SpeechBackend::GrokLive;
        let subscription = gpt && voice.gpt_live_auth == GptLiveAuth::ChatGptPlan;
        let fields = [
            (
                "gpt_live_auth",
                !gpt && voice.gpt_live_auth == GptLiveAuth::Disabled,
            ),
            (
                "gpt_live_allow_paid_project_api",
                (!gpt || subscription) && !voice.gpt_live_allow_paid_project_api,
            ),
            (
                "grok_live_subscription_profile",
                !grok && voice.grok_live_subscription_profile.is_none(),
            ),
            ("api_key", (grok || subscription) && voice.api_key.is_none()),
            (
                "language",
                (voice.backend != SpeechBackend::GeminiLive
                    || voice.model_kind == ModelKind::NativeAudio)
                    && voice.language.is_none(),
            ),
            (
                "temperature",
                voice.backend != SpeechBackend::GeminiLive && voice.temperature.is_none(),
            ),
        ];
        for (leaf, irrelevant_unset) in fields {
            let path = format!("channels.speech_to_speech.{alias}.{leaf}");
            if irrelevant_unset && path_matches_prefix(&path, prefix) {
                excluded.push(path);
            }
        }
    }
    excluded
}

/// Refine existing property metadata for the selected voice backend without
/// changing the property setter or rewriting saved values.
pub fn describe_voice_field(cfg: &Config, mut field: PropFieldInfo) -> PropFieldInfo {
    for (alias, voice) in &cfg.channels.speech_to_speech {
        let Some(leaf) = field
            .name
            .strip_prefix(&format!("channels.speech_to_speech.{alias}."))
        else {
            continue;
        };
        let variants: Option<fn() -> Vec<String>> = match (voice.backend, voice.gpt_live_auth, leaf)
        {
            (SpeechBackend::GptLive, GptLiveAuth::ChatGptPlan, "voice") => Some(|| {
                SpeechToSpeechConfig::GPT_SUBSCRIPTION_VOICES
                    .iter()
                    .map(|v| (*v).into())
                    .collect()
            }),
            (SpeechBackend::GptLive, GptLiveAuth::ProjectApi, "voice") => {
                Some(|| vec!["marin".into()])
            }
            (SpeechBackend::GrokLive, _, "voice") => Some(|| vec!["eve".into()]),
            (SpeechBackend::GptLive, GptLiveAuth::ChatGptPlan, "model") => {
                Some(|| vec!["gpt-live-1.1-codex".into()])
            }
            (SpeechBackend::GptLive, GptLiveAuth::ProjectApi, "model") => {
                Some(|| vec!["gpt-live-1.2".into()])
            }
            (SpeechBackend::GrokLive, _, "model") => Some(|| vec!["grok-voice-3.0".into()]),
            _ => None,
        };
        if let Some(variants) = variants {
            // An existing invalid value must remain visible and editable rather
            // than disappearing behind a dropdown with no matching option.
            if field.display_value == UNSET_DISPLAY
                || field.display_value.is_empty()
                || variants().contains(&field.display_value)
            {
                field.kind = PropKind::Enum;
                field.enum_variants = Some(variants);
            }
        }
        break;
    }
    field
}

/// Test whether `path` is one of the excluded entries returned from
/// `excluded_paths`. Handles both exact matches and sub-table prefix
/// markers (`"memory.qdrant."` matches every `memory.qdrant.*`).
pub fn is_excluded(path: &str, excludes: &[String]) -> bool {
    excludes
        .iter()
        .any(|e| path == e || (e.ends_with('.') && path.starts_with(e)))
}

/// Test whether `path` equals `prefix` or sits beneath it at a `.` segment
/// boundary. A bare `starts_with` is wrong here: prefix `agents.aaa` must
/// not match `agents.aaalore.workspace`.
pub fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    match path.strip_prefix(prefix) {
        Some(rest) => {
            prefix.is_empty() || rest.is_empty() || rest.starts_with('.') || prefix.ends_with('.')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_excludes_hide_inactive_backends() {
        // sqlite active → hide qdrant + postgres subsections, keep sqlite
        // open-timeout
        let ex = memory_backend_excludes("sqlite");
        assert!(ex.contains(&"qdrant."));
        assert!(ex.contains(&"postgres."));
        assert!(!ex.contains(&"sqlite-open-timeout-secs"));
        assert!(!ex.contains(&"conversation-retention-days"));

        // qdrant active → hide sqlite-only knobs + postgres
        let ex = memory_backend_excludes("qdrant");
        assert!(!ex.contains(&"qdrant."));
        assert!(ex.contains(&"postgres."));
        assert!(ex.contains(&"sqlite-open-timeout-secs"));
        assert!(ex.contains(&"conversation-retention-days"));
    }

    #[test]
    fn excluded_paths_for_memory_uses_active_backend() {
        let mut cfg = Config::default();
        cfg.memory.backend = "sqlite".into();
        let paths = excluded_paths(&cfg, "memory");
        assert!(paths.iter().any(|p| p == "memory.qdrant."));
        assert!(paths.iter().any(|p| p == "memory.postgres."));
    }

    #[test]
    fn is_excluded_handles_sub_table_marker() {
        let excludes = vec!["memory.qdrant.".to_string(), "memory.foo".to_string()];
        // Sub-table prefix matches anything under it.
        assert!(is_excluded("memory.qdrant.url", &excludes));
        assert!(is_excluded("memory.qdrant.api-key", &excludes));
        // Exact matches still work.
        assert!(is_excluded("memory.foo", &excludes));
        // Unrelated paths don't match.
        assert!(!is_excluded("memory.postgres.url", &excludes));
        assert!(!is_excluded("memory.foobar", &excludes));
    }

    #[test]
    fn postgres_backend_hides_sqlite_and_qdrant_subsections() {
        // postgres active → hide sqlite-only knobs and qdrant subsection,
        // keep postgres subsection visible
        let ex = memory_backend_excludes("postgres");
        assert!(ex.contains(&"sqlite-open-timeout-secs"));
        assert!(ex.contains(&"conversation-retention-days"));
        assert!(ex.contains(&"qdrant."));
        assert!(!ex.contains(&"postgres."));
    }

    #[test]
    fn voice_metadata_tracks_backend_without_hiding_conflicts() {
        let mut cfg = Config::default();
        let cases = [
            (
                "gemini",
                SpeechBackend::GeminiLive,
                GptLiveAuth::Disabled,
                ModelKind::NativeAudio,
                None,
                None,
            ),
            (
                "half",
                SpeechBackend::GeminiLive,
                GptLiveAuth::Disabled,
                ModelKind::HalfCascade,
                None,
                None,
            ),
            (
                "subscription",
                SpeechBackend::GptLive,
                GptLiveAuth::ChatGptPlan,
                ModelKind::NativeAudio,
                Some("gpt-live-1.1-codex"),
                Some(SpeechToSpeechConfig::GPT_SUBSCRIPTION_VOICES),
            ),
            (
                "project",
                SpeechBackend::GptLive,
                GptLiveAuth::ProjectApi,
                ModelKind::NativeAudio,
                Some("gpt-live-1.2"),
                Some(&["marin"][..]),
            ),
            (
                "grok",
                SpeechBackend::GrokLive,
                GptLiveAuth::Disabled,
                ModelKind::NativeAudio,
                Some("grok-voice-3.0"),
                Some(&["eve"][..]),
            ),
        ];
        for (alias, backend, auth, kind, _, _) in cases {
            cfg.channels.speech_to_speech.insert(
                alias.into(),
                SpeechToSpeechConfig {
                    backend,
                    gpt_live_auth: auth,
                    model_kind: kind,
                    ..Default::default()
                },
            );
        }
        let get = |cfg: &Config, alias: &str, leaf: &str| {
            describe_voice_field(
                cfg,
                cfg.prop_fields()
                    .into_iter()
                    .find(|f| f.name == format!("channels.speech_to_speech.{alias}.{leaf}"))
                    .expect("actual property"),
            )
        };
        for (alias, _, _, _, model, voices) in cases {
            let field = get(&cfg, alias, "voice");
            let model_field = get(&cfg, alias, "model");
            match (model, voices) {
                (Some(model), Some(voices)) => {
                    assert_eq!(field.kind, PropKind::Enum);
                    assert_eq!(
                        field.enum_variants.unwrap()(),
                        voices.iter().map(|v| (*v).to_string()).collect::<Vec<_>>()
                    );
                    assert_eq!(
                        model_field.enum_variants.unwrap()(),
                        vec![model.to_string()]
                    );
                }
                _ => {
                    assert_eq!(field.kind, PropKind::String);
                    assert!(model_field.enum_variants.is_none());
                }
            }
        }
        let excludes = excluded_paths(&cfg, "channels.speech_to_speech");
        let hidden = |alias: &str, leaf: &str| {
            is_excluded(
                &format!("channels.speech_to_speech.{alias}.{leaf}"),
                &excludes,
            )
        };
        assert!(hidden("subscription", "api_key"));
        assert!(hidden("grok", "gpt_live_auth"));
        assert!(hidden("gemini", "language"));
        assert!(!hidden("half", "language"));
        assert!(!hidden("project", "api_key"));
        assert!(!hidden("grok", "grok_live_subscription_profile"));
        assert!(!hidden("subscription", "gpt_live_auth"));
        // The dashboard saves a provider change before refreshing metadata.
        // A previously populated language must remain editable until cleared.
        let language = "channels.speech_to_speech.half.language";
        cfg.set_prop(language, "ru-RU").unwrap();
        cfg.set_prop("channels.speech_to_speech.half.backend", "grok_live")
            .unwrap();
        assert!(!is_excluded(
            language,
            &excluded_paths(&cfg, "channels.speech_to_speech")
        ));
        assert_eq!(get(&cfg, "half", "language").display_value, "ru-RU");
        cfg.set_prop(language, "").unwrap();
        assert!(is_excluded(
            language,
            &excluded_paths(&cfg, "channels.speech_to_speech")
        ));
        let stale = cfg
            .channels
            .speech_to_speech
            .get_mut("subscription")
            .unwrap();
        stale.api_key = Some("synthetic-fixture".into());
        stale.gpt_live_allow_paid_project_api = true;
        stale.temperature = Some(0.5);
        stale.voice = Some("marin".into());
        stale.model = "legacy".into();
        let excludes = excluded_paths(&cfg, "channels.speech_to_speech.subscription");
        for leaf in ["api_key", "gpt_live_allow_paid_project_api", "temperature"] {
            assert!(!is_excluded(
                &format!("channels.speech_to_speech.subscription.{leaf}"),
                &excludes
            ));
        }
        for (leaf, value) in [("voice", "marin"), ("model", "legacy")] {
            let field = get(&cfg, "subscription", leaf);
            assert_eq!(field.kind, PropKind::String);
            assert_eq!(field.display_value, value);
        }
        assert_eq!(
            get(&cfg, "project", "voice").enum_variants.unwrap()(),
            vec!["marin".to_owned()]
        );
    }

    #[test]
    fn path_matches_prefix_requires_segment_boundary() {
        // Exact match and children.
        assert!(path_matches_prefix("agents.aaa", "agents.aaa"));
        assert!(path_matches_prefix("agents.aaa.workspace", "agents.aaa"));
        assert!(path_matches_prefix("agents.aaa.memory.limit", "agents.aaa"));
        assert!(!path_matches_prefix(
            "agents.aaalore.workspace",
            "agents.aaa"
        ));
        assert!(!path_matches_prefix(
            "agents.aaatools.identity",
            "agents.aaa"
        ));
        assert!(!path_matches_prefix("agents.aaalore", "agents.aaa"));
        // Dot-terminated prefixes keep their sub-table semantics.
        assert!(path_matches_prefix("agents.aaa.workspace", "agents.aaa."));
        assert!(!path_matches_prefix("agents.aab.workspace", "agents.aaa."));
        // Top-level sections.
        assert!(path_matches_prefix("memory.backend", "memory"));
        assert!(!path_matches_prefix("memory.backend", "mem"));
        assert!(!path_matches_prefix("unrelated", "agents.aaa"));
        // Empty prefix matches everything (no-filter semantics, parity
        // with the bare starts_with behavior it replaced).
        assert!(path_matches_prefix("anything.at.all", ""));
        assert!(path_matches_prefix("", ""));
    }
}
