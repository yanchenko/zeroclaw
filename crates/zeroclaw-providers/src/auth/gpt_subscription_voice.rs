//! One-shot voice exchange for an explicitly selected, already locally
//! authorized managed Codex profile. The previously validated subscription
//! call protocol uses the fixed endpoint below with honest ZeroClaw identity.
//! A server refusal is terminal. No login, credential import or refresh,
//! redirects, retries, alternate provider, API key or paid route.
use super::{
    AuthService, OPENAI_CODEX_PROVIDER,
    profiles::{AccessSecretPolicy, OAuthAccessSnapshot, TokenSet},
};
use anyhow::{Result, ensure};
use chrono::Utc;
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderValue, LOCATION},
};
use serde_json::{Value, json};
use std::time::Duration;
use zeroclaw_config::providers::GptLiveSpeechProviderConfig;

const ENDPOINT: &str =
    "https://chatgpt.com/backend-api/codex/realtime/calls?intent=quicksilver&architecture=avas";
const MAX_SDP: usize = 64 * 1024;
const LIMIT: Duration = Duration::from_secs(15);

/// No configured proxy may be bypassed by the direct-only subscription path.
pub fn direct_subscription_available() -> bool {
    let proxy = zeroclaw_config::schema::runtime_proxy_config();
    !(proxy.enabled && proxy.has_any_proxy_url())
        && zeroclaw_config::schema::environment_proxy_for_url(ENDPOINT).is_none()
}

fn valid_profile_name(profile: &str) -> bool {
    let config = GptLiveSpeechProviderConfig {
        model: Some(GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL.into()),
        auth_profile: Some(profile.into()),
        ..Default::default()
    };
    config.subscription_profile() == Some(profile)
}

fn valid_sdp(s: &str) -> bool {
    s.len() <= MAX_SDP && (s.starts_with("v=0\r\n") || s.starts_with("v=0\n")) && !s.contains('\0')
}

fn client() -> Result<Client> {
    crate::bounded::client(
        Client::builder()
            .timeout(LIMIT)
            .connect_timeout(Duration::from_secs(10))
            .no_proxy(),
        None,
    )
    .map_err(|_| anyhow::Error::msg("GPT subscription transport unavailable"))
}

/// A move-only account-bound exchange. Only an explicit trusted host can
/// provide the confirmed account digest. Construction performs no I/O; the
/// native provider starts the single exchange after its accepted Ready event.
pub struct GptSubscriptionExchange {
    auth: AuthService,
    profile: String,
    expected_account: [u8; 32],
}
impl GptSubscriptionExchange {
    pub fn new_for_account(
        auth: AuthService,
        profile: String,
        account_binding: [u8; 32],
    ) -> Result<Self> {
        ensure!(
            valid_profile_name(&profile),
            "Exact managed Codex profile required"
        );
        Ok(Self {
            auth,
            profile,
            expected_account: account_binding,
        })
    }

    /// Nonsecret binding for protected enrollment. Same account identity can
    /// persist across normal local token refresh; actual exchange additionally
    /// checks both access-expiry sources. Not proof of remote entitlement.
    pub async fn account_binding(auth: &AuthService, profile: &str) -> Result<[u8; 32]> {
        let (_, account, _tokens) = verified_access(auth, Some(profile), false).await?;
        Ok(account_digest(&account))
    }

    async fn verified_exchange_access(&self) -> Result<(String, Box<TokenSet>)> {
        let (_, account, tokens) = verified_access(&self.auth, Some(&self.profile), true).await?;
        ensure!(
            account_digest(&account) == self.expected_account,
            "Selected GPT subscription account changed"
        );
        Ok((account, tokens))
    }

    pub async fn exchange(
        self,
        offer: String,
        instructions: String,
        model: String,
        voice: Option<String>,
    ) -> Result<String> {
        ensure!(
            direct_subscription_available(),
            "GPT subscription does not support the required proxy"
        );
        let body = session(&offer, &instructions, &model, voice.as_deref())?;
        let (account, tokens) = self.verified_exchange_access().await?;
        // Recheck current policy after the awaited local access snapshot.
        // Neither a refresh nor a second credential lookup can occur here.
        ensure!(
            direct_subscription_available(),
            "GPT subscription does not support the required proxy"
        );
        exchange_at(
            client()?,
            Url::parse(ENDPOINT)
                .map_err(|_| anyhow::Error::msg("Invalid GPT subscription endpoint"))?,
            &tokens.access_token,
            &account,
            body,
        )
        .await
    }
}

pub(crate) async fn verified_access(
    auth: &AuthService,
    profile: Option<&str>,
    require_fresh: bool,
) -> Result<(String, String, Box<TokenSet>)> {
    ensure!(
        profile.is_none_or(valid_profile_name),
        "Exact managed Codex profile required"
    );
    // Select and decode one local access credential from one snapshot. An
    // explicit profile never falls back; no secret command or imported file.
    let Some(OAuthAccessSnapshot::Access {
        profile_id,
        account_id: Some(account),
        tokens,
    }) = auth
        .get_oauth_profile_access_only(
            OPENAI_CODEX_PROVIDER,
            profile,
            AccessSecretPolicy::LocalOnly,
        )
        .await
        .map_err(|_| anyhow::Error::msg("GPT subscription profile unavailable"))?
    else {
        anyhow::bail!("GPT subscription profile unavailable");
    };
    ensure!(
        valid_profile_name(&profile_id),
        "Exact managed Codex profile required"
    );
    let identity_matches =
        super::openai_oauth::extract_chatgpt_account_id_from_jwt(&tokens.access_token).as_deref()
            == Some(account.as_str());
    ensure!(
        identity_matches && (!require_fresh || access_fresh(&tokens)),
        "GPT subscription account identity or expiry unverified"
    );
    let bearer_type = tokens
        .token_type
        .as_deref()
        .is_none_or(|v| v.eq_ignore_ascii_case("bearer"));
    // These incompatible grant scopes do not establish this Codex call
    // capability. Never reissue or alter the selected OAuth grant.
    let incompatible_scope = tokens.scope.as_deref().is_some_and(|s| {
        s.split_ascii_whitespace()
            .any(|scope| scope == "chatgpt.tokens.use.direct" || scope == "resource.invoke")
    });
    ensure!(
        bearer_type && !incompatible_scope,
        "Selected profile has an incompatible authorization grant"
    );
    Ok((profile_id, account, tokens))
}

pub(crate) fn access_fresh(tokens: &TokenSet) -> bool {
    let fresh_after = Utc::now() + chrono::Duration::seconds(30);
    tokens.expires_at.is_some_and(|expiry| expiry > fresh_after)
        && super::openai_oauth::extract_expiry_from_jwt(&tokens.access_token)
            .is_some_and(|expiry| expiry > fresh_after)
}

pub(crate) fn account_digest(account: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    // Preserve the existing protected enrollment binding format.
    digest.update(b"zeroclaw:gpt-voice-account/v1\0");
    digest.update(account.as_bytes());
    digest.finalize().into()
}

fn session(offer: &str, instructions: &str, model: &str, voice: Option<&str>) -> Result<Value> {
    ensure!(
        model == GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL
            && valid_sdp(offer)
            && !instructions.trim().is_empty()
            && instructions.len() <= 16384
            && !instructions.contains('\0'),
        "Invalid GPT subscription voice setup"
    );
    let mut session = json!({
        "model": model,
        "instructions": instructions,
        "delegation": {"type": "client"},
    });
    if let Some(voice) = voice {
        ensure!(
            GptLiveSpeechProviderConfig::SUBSCRIPTION_VOICES.contains(&voice),
            "Unsupported GPT subscription voice"
        );
        session["audio"] = json!({"output":{"voice":voice}});
    }
    Ok(json!({"sdp":offer,"session":session}))
}

async fn exchange_at(
    client: Client,
    endpoint: Url,
    bearer: &str,
    account: &str,
    session: Value,
) -> Result<String> {
    let mut authorization = HeaderValue::from_str(&format!("Bearer {bearer}"))
        .map_err(|_| anyhow::Error::msg("Invalid GPT subscription credential"))?;
    authorization.set_sensitive(true);
    let mut account_header = HeaderValue::from_str(account)
        .map_err(|_| anyhow::Error::msg("Invalid GPT subscription account identity"))?;
    account_header.set_sensitive(true);
    let request_id = uuid::Uuid::new_v4().to_string();
    let response = client
        .post(endpoint)
        .header(AUTHORIZATION, authorization)
        .header(
            "User-Agent",
            concat!("ZeroClaw/", env!("CARGO_PKG_VERSION")),
        )
        .header("originator", "zeroclaw")
        .header("ChatGPT-Account-ID", account_header)
        .header("OpenAI-Alpha", "quicksilver=v2")
        .header("session-id", &request_id)
        .header("thread-id", &request_id)
        .header("x-session-id", request_id)
        .json(&session)
        .send()
        .await
        .map_err(|_| anyhow::Error::msg("GPT subscription call transport failed"))?;
    // Service acceptance/refusal is not audible delivery. Never log the
    // credential, account/call ID, SDP, URL or response body.
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(json!({"http_status": response.status().as_u16()})),
        "GPT subscription SDP response"
    );
    ensure!(
        response.status().is_success(),
        "GPT subscription call refused (HTTP {})",
        response.status().as_u16()
    );
    ensure!(
        response
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .is_some_and(|v| (v.starts_with("rtc_") || v.starts_with("live_"))
                && v.len() <= 512
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
        "GPT subscription call identity missing"
    );
    let body = crate::compatible::read_body_capped(response, MAX_SDP as u64)
        .await
        .map_err(|_| anyhow::Error::msg("GPT subscription response failed or exceeded limit"))?;
    let answer =
        String::from_utf8(body).map_err(|_| anyhow::Error::msg("Invalid GPT subscription SDP"))?;
    ensure!(valid_sdp(&answer), "Invalid GPT subscription SDP");
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };
    #[tokio::test]
    async fn gpt_subscription_account_binding_allows_refresh_but_denies_replacement_before_request()
    {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let temp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(temp.path(), true);
        let tokens = |account: &str, seconds: i64| {
            let expiry = Utc::now() + chrono::Duration::seconds(seconds);
            let claim = URL_SAFE_NO_PAD.encode(
                serde_json::to_vec(&json!({"chatgpt_account_id":account,"exp":expiry.timestamp()}))
                    .unwrap(),
            );
            super::super::profiles::TokenSet {
                access_token: format!("fixture.{claim}.fixture"),
                refresh_token: None,
                id_token: None,
                expires_at: Some(expiry),
                token_type: Some("Bearer".into()),
                scope: None,
                dpop_private_key_pkcs8: None,
                oauth_client_id: None,
                oauth_client_secret: None,
            }
        };
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", 120),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        let profile = "openai-codex:fixture";
        let binding = GptSubscriptionExchange::account_binding(&auth, profile)
            .await
            .unwrap();
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", -60),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        let expired =
            GptSubscriptionExchange::new_for_account(auth.clone(), profile.into(), binding)
                .unwrap();
        assert_eq!(
            expired
                .verified_exchange_access()
                .await
                .unwrap_err()
                .to_string(),
            "GPT subscription account identity or expiry unverified"
        );
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", 180),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        auth.store_openai_tokens(
            "fixture",
            tokens("account-b", 180),
            Some("account-b".into()),
            false,
        )
        .await
        .unwrap();
        assert_ne!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        auth.store_openai_tokens(
            "mismatch",
            tokens("account-a", 120),
            Some("account-b".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:mismatch")
                .await
                .is_err()
        );
        let mut incompatible = tokens("account-a", 120);
        incompatible.scope = Some("resource.invoke".into());
        auth.store_openai_tokens(
            "incompatible",
            incompatible,
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:incompatible")
                .await
                .is_err()
        );

        let exchange =
            GptSubscriptionExchange::new_for_account(auth, profile.into(), binding).unwrap();
        assert_eq!(
            exchange
                .verified_exchange_access()
                .await
                .unwrap_err()
                .to_string(),
            "Selected GPT subscription account changed"
        );
    }

    #[test]
    fn gpt_subscription_wire_uses_the_configured_voice_catalog() {
        assert!(valid_profile_name("openai-codex:owner"));
        assert!(!valid_profile_name("openai-siwc:owner"));
        use zeroclaw_config::providers::GptLiveSpeechProviderConfig;
        for voice in GptLiveSpeechProviderConfig::SUBSCRIPTION_VOICES {
            let body = session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                Some(voice),
            )
            .unwrap();
            assert_eq!(body["session"]["audio"]["output"]["voice"], *voice);
        }
        assert!(session("v=0\r\n", "fixture", "gpt-live-1.2", None).is_err());
        let default = session(
            "v=0\r\n",
            "fixture",
            GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
            None,
        )
        .unwrap();
        assert!(default["session"].get("audio").is_none());
        for voice in ["", "marin", "unknown"] {
            assert!(
                session(
                    "v=0\r\n",
                    "fixture",
                    GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                    Some(voice)
                )
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn gpt_subscription_exact_local_profile_reaches_only_loopback_exchange() {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let dir = tempfile::tempdir().unwrap();
        let auth = AuthService::new(dir.path(), true);
        let expiry = Utc::now() + chrono::Duration::seconds(180);
        let claim = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "chatgpt_account_id": "fixture-account", "exp": expiry.timestamp()
            }))
            .unwrap(),
        );
        let fake = format!("fixture.{claim}.fixture");
        auth.store_openai_tokens(
            "owner",
            super::super::profiles::TokenSet {
                access_token: fake.clone(),
                refresh_token: None,
                id_token: None,
                expires_at: Some(expiry),
                token_type: Some("Bearer".into()),
                scope: None,
                dpop_private_key_pkcs8: None,
                oauth_client_id: None,
                oauth_client_secret: None,
            },
            Some("fixture-account".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:missing")
                .await
                .is_err()
        );
        let binding = GptSubscriptionExchange::account_binding(&auth, "openai-codex:owner")
            .await
            .unwrap();
        let exchange =
            GptSubscriptionExchange::new_for_account(auth, "openai-codex:owner".into(), binding)
                .unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/call"))
            .and(header("authorization", format!("Bearer {fake}").as_str()))
            .and(header("originator", "zeroclaw"))
            .and(header("ChatGPT-Account-ID", "fixture-account"))
            .respond_with(
                ResponseTemplate::new(201)
                    .insert_header("Location", "/calls/rtc_fixture")
                    .set_body_string("v=0\r\na=fixture\r\n"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let (account, tokens) = exchange.verified_exchange_access().await.unwrap();
        let answer = exchange_at(
            client().unwrap(),
            Url::parse(&format!("{}/call", server.uri())).unwrap(),
            &tokens.access_token,
            &account,
            session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                Some("sol"),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(answer, "v=0\r\na=fixture\r\n");
        server.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_identifies_zeroclaw_and_refuses_without_retry() {
        let server = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        let body = session(
            "v=0\r\n",
            "fixture",
            GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
            Some("juniper"),
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/call"))
            .and(header("originator", "zeroclaw"))
            .and(header("authorization", "Bearer fixture"))
            .and(header("ChatGPT-Account-ID", "fixture-account"))
            .respond_with(
                ResponseTemplate::new(403).set_body_string("synthetic sensitive response"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let error = exchange_at(
            client().unwrap(),
            endpoint,
            "fixture",
            "fixture-account",
            body,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "GPT subscription call refused (HTTP 403)"
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_refuses_redirect_without_following() {
        let server = MockServer::start().await;
        let target = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        Mock::given(method("POST"))
            .and(path("/call"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{}/redirected", target.uri())),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/redirected"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&target)
            .await;
        let error = exchange_at(
            client().unwrap(),
            endpoint,
            "fixture",
            "fixture-account",
            session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "GPT subscription call refused (HTTP 302)"
        );
        server.verify().await;
        target.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_rejects_oversize_or_invalid_call_identity() {
        for (location, body, expected) in [
            (
                Some("/v1/live/rtc_fixture"),
                "v=0\r\n".to_owned() + &"x".repeat(MAX_SDP),
                "GPT subscription response failed or exceeded limit",
            ),
            (
                None,
                "v=0\r\n".to_owned(),
                "GPT subscription call identity missing",
            ),
            (
                Some("/v1/live/not_a_call"),
                "v=0\r\n".to_owned(),
                "GPT subscription call identity missing",
            ),
        ] {
            let server = MockServer::start().await;
            let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
            let mut response = ResponseTemplate::new(200).set_body_string(body);
            if let Some(location) = location {
                response = response.insert_header("Location", location);
            }
            Mock::given(method("POST"))
                .and(path("/call"))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            let error = exchange_at(
                client().unwrap(),
                endpoint,
                "fixture",
                "fixture-account",
                session(
                    "v=0\r\n",
                    "fixture",
                    GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                    None,
                )
                .unwrap(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), expected);
            server.verify().await;
        }
    }
}
