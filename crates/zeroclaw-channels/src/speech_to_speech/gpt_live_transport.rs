//! Documented project-API handshake descriptor and offline WebSocket proof.
//! No production socket constructor, environment credential lookup, or
//! subscription auth. Offline guarded transport tests use synthetic credentials
//! and payloads only; their evidence is not live authorization or deployment.
//! https://developers.openai.com/api/reference/resources/live/primary-websocket
use reqwest::header::HeaderValue;
use zeroclaw_config::schema::{GptLiveCapability, SpeechToSpeechConfig};

const MAX_WIRE: usize = 256 * 1024;

#[cfg(all(test, target_pointer_width = "64"))]
mod guarded_handshake;
#[cfg(all(test, target_pointer_width = "64"))]
mod guarded_tls;
#[cfg(any(test, feature = "grok-subscription-ws"))]
pub(super) mod upgrade_guard;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportUnavailable {
    Config(GptLiveCapability),
    InvalidProjectKey,
}

/// An explicit, eligible project API handshake. Secret is marked sensitive
/// and not included in this type's debug output. No OAuth/refresh or hidden
/// endpoint; actual authorization/entitlement and costs remain unverified.
/// It intentionally has no production connect method until dependency
/// handshake/frame logging is audited.
///
/// ```compile_fail
/// use zeroclaw_channels::speech_to_speech::gpt_live_transport::ProjectApiHandshake;
/// fn unavailable(handshake: ProjectApiHandshake) {
///     let _ = handshake.connect(tokio::time::Instant::now());
/// }
/// ```
pub struct ProjectApiHandshake {
    authorization: HeaderValue,
}
impl ProjectApiHandshake {
    pub fn from_config(config: &SpeechToSpeechConfig) -> Result<Self, TransportUnavailable> {
        use TransportUnavailable as E;
        let eligibility = config.gpt_live_capability();
        if eligibility != GptLiveCapability::EligibleProjectApi {
            return Err(E::Config(eligibility));
        }
        let key = config.api_key.as_deref().ok_or(E::InvalidProjectKey)?;
        // Do not normalize, allow substitutions, or accept header injection.
        if key.is_empty() || key.len() > 4096 || key.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
            return Err(E::InvalidProjectKey);
        }
        let mut authorization = HeaderValue::from_bytes(format!("Bearer {key}").as_bytes())
            .map_err(|_| E::InvalidProjectKey)?;
        authorization.set_sensitive(true);
        Ok(Self { authorization })
    }

    /// Fixed public endpoint, no provider-selection or redirect fallback.
    pub fn endpoint(&self) -> &'static str {
        "wss://api.openai.com/v1/live/sessions"
    }

    /// The sensitive header belongs only to the fixed endpoint. It does not
    /// prove key validity or project entitlement.
    pub fn authorization(&self) -> &HeaderValue {
        &self.authorization
    }

    /// Apply these bounds before accepting network frames or assembling
    /// fragmented messages. Equal to G1 contract's total JSON cap.
    pub fn max_message_bytes(&self) -> usize {
        MAX_WIRE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroclaw_config::schema::{GptLiveAuth, SpeechBackend};

    fn config() -> SpeechToSpeechConfig {
        SpeechToSpeechConfig {
            enabled: true,
            backend: SpeechBackend::GptLive,
            gpt_live_auth: GptLiveAuth::ProjectApi,
            gpt_live_allow_paid_project_api: true,
            api_key: Some("synthetic-fixture".into()),
            model: "gpt-live-1.2".into(),
            ..Default::default()
        }
    }

    #[test]
    fn gpt_live_project_handshake_exact_documented_capability_only() {
        let mut cfg = config();
        let handshake = ProjectApiHandshake::from_config(&cfg).unwrap();
        assert_eq!(
            handshake.endpoint(),
            "wss://api.openai.com/v1/live/sessions"
        );
        assert!(handshake.authorization().is_sensitive());
        assert_eq!(handshake.authorization(), "Bearer synthetic-fixture");
        assert_eq!(handshake.max_message_bytes(), 256 * 1024);
        cfg.gpt_live_auth = GptLiveAuth::ChatGptPlan;
        assert!(matches!(
            ProjectApiHandshake::from_config(&cfg),
            Err(TransportUnavailable::Config(
                GptLiveCapability::UnsupportedSubscription
            ))
        ));
        cfg.gpt_live_auth = GptLiveAuth::ProjectApi;
        cfg.gpt_live_allow_paid_project_api = false;
        assert!(matches!(
            ProjectApiHandshake::from_config(&cfg),
            Err(TransportUnavailable::Config(
                GptLiveCapability::BillingNotAuthorized
            ))
        ));
        cfg.gpt_live_allow_paid_project_api = true;
        for key in ["a\r\nb", "token with spaces", " key"] {
            cfg.api_key = Some(key.into());
            assert!(matches!(
                ProjectApiHandshake::from_config(&cfg),
                Err(TransportUnavailable::InvalidProjectKey)
            ));
        }
    }
}
