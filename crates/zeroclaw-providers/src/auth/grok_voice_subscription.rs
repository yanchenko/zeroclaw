//! Read-only, exact xAI OAuth credential binding for an explicitly consented voice call.
use super::{
    AuthService, XAI_PROVIDER,
    profiles::{AccessSecretPolicy, OAuthAccessSnapshot},
};
use anyhow::Result;
use reqwest::header::HeaderValue;
use sha2::{Digest, Sha256};
use std::time::Duration;

/// Opaque proof of the exact profile and access token selected at consent.
/// Not a durable account identity or proof of subscription entitlement.
#[derive(Clone, PartialEq, Eq)]
pub struct GrokVoiceConsentBinding([u8; 32]);

impl GrokVoiceConsentBinding {
    /// Opaque, nonsecret fingerprint for a protected host consent record.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.0
    }
}

pub fn qualified_xai_profile(profile: &str) -> bool {
    profile.strip_prefix("xai:").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 128
            && !name
                .chars()
                .any(|c| c == ':' || c.is_whitespace() || c.is_control())
    })
}

async fn snapshot(
    auth: &AuthService,
    profile: &str,
) -> Result<Option<(GrokVoiceConsentBinding, HeaderValue)>> {
    if !qualified_xai_profile(profile) {
        return Ok(None);
    }
    let Some(OAuthAccessSnapshot::Access { account_id, tokens, profile_id }) = auth
        .get_oauth_profile_access_only(XAI_PROVIDER, Some(profile), AccessSecretPolicy::LocalOnly)
        .await?
    else {
        return Ok(None);
    };
    if profile_id != profile { return Ok(None); }
    let token = &tokens.access_token;
    if tokens.expires_at.is_none()
        || tokens.is_expiring_within(Duration::from_secs(30))
        || tokens
            .token_type
            .as_deref()
            .is_some_and(|kind| !kind.eq_ignore_ascii_case("Bearer"))
        || !tokens
            .scope
            .as_deref()
            .is_some_and(|scope| scope.split_whitespace().any(|item| item == "api:access"))
        || token.is_empty()
        || token.len() > 4096
        || !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Ok(None);
    }

    let mut digest = Sha256::new();
    digest.update(b"zeroclaw:grok-voice-consent/v1\0");
    digest.update((profile.len() as u64).to_be_bytes());
    digest.update(profile.as_bytes());
    match account_id {
        Some(account) => {
            digest.update([1]);
            digest.update((account.len() as u64).to_be_bytes());
            digest.update(account.as_bytes());
        }
        None => digest.update([0]),
    }
    digest.update(token.as_bytes());
    let binding = GrokVoiceConsentBinding(digest.finalize().into());
    let mut credential = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| anyhow::Error::msg("invalid selected xAI OAuth credential"))?;
    credential.set_sensitive(true);
    Ok(Some((binding, credential)))
}

/// Called by a trusted host when capturing consent for the exact selected
/// profile. The connector must receive an existing binding, not mint its own.
pub async fn capture_consent_binding(
    auth: &AuthService,
    profile: &str,
) -> Result<Option<GrokVoiceConsentBinding>> {
    Ok(snapshot(auth, profile).await?.map(|(binding, _)| binding))
}

/// Return only the credential that still matches the consent snapshot.
/// No refresh, active/default selection, external secret, or API key lookup.
pub async fn bound_bearer(
    auth: &AuthService,
    profile: &str,
    consent: &GrokVoiceConsentBinding,
) -> Result<Option<HeaderValue>> {
    Ok(snapshot(auth, profile)
        .await?
        .and_then(|(current, credential)| (&current == consent).then_some(credential)))
}

#[cfg(test)]
mod tests {
    use super::super::profiles::TokenSet;
    use super::*;

    fn token(value: &str, scope: &str) -> TokenSet {
        TokenSet {
            access_token: value.into(),
            expires_at: Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
            token_type: Some("Bearer".into()),
            scope: Some(scope.into()),
            refresh_token: None,
            id_token: None,
            dpop_private_key_pkcs8: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        }
    }

    #[tokio::test]
    async fn grok_consent_requires_exact_profile_scope_and_unrotated_token() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(tmp.path(), false);
        auth.store_xai_tokens(
            "voice",
            token("fixture-first", "api:access"),
            Some("account".into()),
            false,
        )
        .await
        .unwrap();
        auth.store_xai_tokens(
            "other",
            token("fixture-other", "api:access"),
            Some("other".into()),
            true,
        )
        .await
        .unwrap();
        let binding = capture_consent_binding(&auth, "xai:voice")
            .await
            .unwrap()
            .unwrap();
        let header = bound_bearer(&auth, "xai:voice", &binding)
            .await
            .unwrap()
            .unwrap();
        assert!(header.is_sensitive());
        assert_eq!(header, "Bearer fixture-first");
        for wrong in ["voice", "xai:missing", "xai:other", "openai-codex:voice"] {
            assert!(
                bound_bearer(&auth, wrong, &binding)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        auth.store_xai_tokens(
            "voice",
            token("fixture-rotated", "api:access"),
            Some("account".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            bound_bearer(&auth, "xai:voice", &binding)
                .await
                .unwrap()
                .is_none()
        );
        auth.store_xai_tokens(
            "voice",
            token("fixture-no-scope", "openid"),
            Some("account".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            capture_consent_binding(&auth, "xai:voice")
                .await
                .unwrap()
                .is_none()
        );
    }
}
