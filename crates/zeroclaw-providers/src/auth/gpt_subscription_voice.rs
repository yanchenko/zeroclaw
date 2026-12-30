//! Experimental one-shot voice call for an already locally authorized Codex
//! profile. The public Codex client and Hermes inform the wire shape. There
//! is no API key, implicit login, credential import, provider selection,
//! redirect/retry or paid fallback. Provider refusal ends the attempt.
use super::{
    AuthService, OPENAI_CODEX_PROVIDER,
    profiles::{AccessSecretPolicy, OAuthAccessSnapshot},
};
use anyhow::{Result, ensure};
use chrono::Utc;
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderValue, LOCATION},
};
use serde_json::{Value, json};
use std::time::Duration;

const ENDPOINT: &str =
    "https://chatgpt.com/backend-api/codex/realtime/calls?intent=quicksilver&architecture=avas";
const MAX_SDP: usize = 64 * 1024;
const LIMIT: Duration = Duration::from_secs(15);

// Only fixed stage labels and locally derived booleans/status classes.
// Never pass a credential, profile/account/call ID, SDP, URL or response body.
fn stage(name: &'static str, attrs: Value) {
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(json!({"stage": name, "result": attrs})),
        "GPT subscription SDP stage"
    );
}

fn request_error_class(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_builder() {
        "builder"
    } else if error.is_body() {
        "body"
    } else if error.is_request() {
        "request"
    } else {
        "other"
    }
}

pub fn valid_profile_name(profile: &str) -> bool {
    profile.strip_prefix("openai-codex:").is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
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

/// A move-only, locally selected managed account capability. Constructing
/// this object does not open a call or resolve any credential. Only the
/// explicit native host consumes it after the exact accepted Ready event.
pub struct GptSubscriptionExchange {
    auth: AuthService,
    profile: String,
    expected_account: Option<[u8; 32]>,
}
impl GptSubscriptionExchange {
    pub fn new(auth: AuthService, profile: String) -> Result<Self> {
        ensure!(
            valid_profile_name(&profile),
            "Exact managed Codex profile required"
        );
        Ok(Self {
            auth,
            profile,
            expected_account: None,
        })
    }

    /// Select the same enrolled account even if its local token is refreshed.
    pub fn new_for_account(
        auth: AuthService,
        profile: String,
        account_binding: [u8; 32],
    ) -> Result<Self> {
        let mut exchange = Self::new(auth, profile)?;
        exchange.expected_account = Some(account_binding);
        Ok(exchange)
    }
    /// Validate the existing local OAuth grant without connecting or exposing its ID/token.
    pub async fn account_binding(auth: &AuthService, profile: &str) -> Result<[u8; 32]> {
        let exchange = Self::new(auth.clone(), profile.to_owned())?;
        let (account, _tokens) = exchange.verified_access(false).await?;
        Ok(account_digest(&account))
    }

    pub async fn exchange(
        self,
        offer: String,
        instructions: String,
        voice: Option<String>,
    ) -> Result<String> {
        stage("exchange_entered", json!(true));
        let config = session(&offer, &instructions, voice.as_deref());
        stage("setup_valid", json!(config.is_ok()));
        let config = config?;
        let (account, tokens) = self.verified_access(true).await?;
        ensure!(
            self.expected_account
                .is_none_or(|expected| account_digest(&account) == expected),
            "Selected GPT subscription account changed"
        );
        // The server decides authentication and entitlement. No raw error
        // or bearer leaves this provider module.
        let transport = client();
        stage("transport_created", json!(transport.is_ok()));
        exchange_at(
            transport?,
            Url::parse(ENDPOINT)?,
            &tokens.access_token,
            &account,
            config,
        )
        .await
    }

    async fn verified_access(
        &self,
        require_fresh: bool,
    ) -> Result<(String, Box<super::profiles::TokenSet>)> {
        // One explicitly named existing locally stored OAuth access token.
        // No refresh, external credential reference, CLI credential-file access
        // or fallback. The caller has locally confirmed the selected account.
        let snapshot = self
            .auth
            .get_oauth_profile_access_only(
                OPENAI_CODEX_PROVIDER,
                Some(&self.profile),
                AccessSecretPolicy::LocalOnly,
            )
            .await;
        stage(
            "profile_lookup",
            json!(match &snapshot {
                Err(_) => "unavailable",
                Ok(None) => "not_found",
                Ok(Some(OAuthAccessSnapshot::NotOAuth)) => "not_oauth",
                Ok(Some(OAuthAccessSnapshot::MissingAccessToken)) => "missing_access",
                Ok(Some(OAuthAccessSnapshot::ExternalReference)) => "external_reference",
                Ok(Some(OAuthAccessSnapshot::Access {
                    account_id: None, ..
                })) => "missing_account",
                Ok(Some(OAuthAccessSnapshot::Access {
                    account_id: Some(_),
                    ..
                })) => "found",
            }),
        );
        let Some(OAuthAccessSnapshot::Access {
            account_id: Some(account),
            tokens,
        }) = snapshot.map_err(|_| anyhow::Error::msg("GPT subscription profile unavailable"))?
        else {
            anyhow::bail!("GPT subscription profile unavailable");
        };
        let identity_matches =
            super::openai_oauth::extract_chatgpt_account_id_from_jwt(&tokens.access_token)
                .as_deref()
                == Some(account.as_str());
        let stored_fresh = tokens
            .expires_at
            .is_some_and(|expiry| expiry > Utc::now() + chrono::Duration::seconds(30));
        let jwt_fresh = super::openai_oauth::extract_expiry_from_jwt(&tokens.access_token)
            .is_some_and(|expiry| expiry > Utc::now() + chrono::Duration::seconds(30));
        stage(
            "account_expiry",
            json!({
                "identity_matches": identity_matches,
                "stored_expiry_present": tokens.expires_at.is_some(),
                "stored_fresh": stored_fresh,
                "jwt_fresh": jwt_fresh
            }),
        );
        ensure!(
            identity_matches && (!require_fresh || (stored_fresh && jwt_fresh)),
            "GPT subscription account identity or expiry unverified"
        );
        let bearer_type = tokens
            .token_type
            .as_deref()
            .is_none_or(|v| v.eq_ignore_ascii_case("bearer"));
        let scope_allowed = !tokens.scope.as_deref().is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|scope| scope == "chatgpt.tokens.use.direct" || scope == "resource.invoke")
        });
        stage(
            "grant_check",
            json!({"bearer_type": bearer_type, "scope_allowed": scope_allowed}),
        );
        ensure!(
            bearer_type && scope_allowed,
            "Selected profile has an incompatible authorization grant"
        );
        Ok((account, tokens))
    }
}

fn account_digest(account: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"zeroclaw:gpt-voice-account/v1\0");
    digest.update(account.as_bytes());
    digest.finalize().into()
}

fn session(offer: &str, instructions: &str, voice: Option<&str>) -> Result<Value> {
    ensure!(
        valid_sdp(offer)
            && !instructions.trim().is_empty()
            && instructions.len() <= 16384
            && !instructions.contains('\0'),
        "Invalid GPT subscription voice setup"
    );
    let mut session = json!({
        "model": "gpt-live-1.1-codex",
        "instructions": instructions,
        "delegation": {"type": "client"},
    });
    if let Some(voice) = voice {
        ensure!(
            zeroclaw_config::schema::SpeechToSpeechConfig::valid_gpt_subscription_voice(Some(
                voice
            )),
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
    let authorization = HeaderValue::from_str(&format!("Bearer {bearer}"));
    stage("credential_header_valid", json!(authorization.is_ok()));
    let mut authorization =
        authorization.map_err(|_| anyhow::Error::msg("Invalid GPT subscription credential"))?;
    authorization.set_sensitive(true);
    let mut account_header = HeaderValue::from_str(account)
        .map_err(|_| anyhow::Error::msg("Invalid GPT subscription account identity"))?;
    account_header.set_sensitive(true);
    let request_id = uuid::Uuid::new_v4().to_string();
    stage("request_started", json!(true));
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
        .await;
    let response = response.map_err(|error| {
        stage("request_failed", json!(request_error_class(&error)));
        anyhow::Error::msg("GPT subscription call transport failed")
    })?;
    // This is service acceptance/refusal, not audible delivery. Preserve
    // the status for the operator because the owned broker sanitizes errors.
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
    let location = response
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .filter(|v| {
            (v.starts_with("rtc_") || v.starts_with("live_"))
                && v.len() <= 512
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .ok_or_else(|| anyhow::Error::msg("GPT subscription call identity missing"))?;
    ensure!(
        !location.is_empty(),
        "GPT subscription call identity missing"
    );
    let body = crate::compatible::read_body_capped(response, MAX_SDP as u64)
        .await
        .map_err(|_| anyhow::Error::msg("GPT subscription response failed or exceeded limit"))?;
    let answer =
        String::from_utf8(body).map_err(|_| anyhow::Error::msg("Invalid GPT subscription SDP"))?;
    ensure!(valid_sdp(&answer), "Invalid GPT subscription SDP");
    stage("answer_valid", json!(true));
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };
    #[test]
    fn gpt_subscription_transport_builder_error_class_is_static() {
        let error = client().unwrap().get("not a URL").build().unwrap_err();
        assert_eq!(request_error_class(&error), "builder");
    }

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
                .exchange("v=0\r\n".into(), "fixture".into(), None)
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
        let exchange =
            GptSubscriptionExchange::new_for_account(auth, profile.into(), binding).unwrap();
        assert_eq!(
            exchange
                .exchange("v=0\r\n".into(), "fixture".into(), None)
                .await
                .unwrap_err()
                .to_string(),
            "Selected GPT subscription account changed"
        );
    }

    #[test]
    fn gpt_subscription_wire_uses_the_configured_voice_catalog() {
        use zeroclaw_config::schema::SpeechToSpeechConfig;
        for voice in SpeechToSpeechConfig::GPT_SUBSCRIPTION_VOICES {
            let body = session("v=0\r\n", "fixture", Some(voice)).unwrap();
            assert_eq!(body["session"]["audio"]["output"]["voice"], *voice);
        }
        let default = session("v=0\r\n", "fixture", None).unwrap();
        assert!(default["session"].get("audio").is_none());
        for voice in ["", "marin", "unknown"] {
            assert!(session("v=0\r\n", "fixture", Some(voice)).is_err());
        }
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_identifies_zeroclaw_and_refuses_without_retry() {
        let server = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        let body = session("v=0\r\n", "fixture", Some("juniper")).unwrap();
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
        assert!(valid_profile_name("openai-codex:owner"));
        assert!(!valid_profile_name("openai-siwc:owner"));
        assert!(session("v=0\r\n", "fixture", Some("fake")).is_err());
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
            session("v=0\r\n", "fixture", None).unwrap(),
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
    async fn gpt_subscription_exchange_accepts_only_bounded_answer_and_call_identity() {
        let server = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        Mock::given(method("POST"))
            .and(path("/call"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Location", "/v1/live/rtc_fixture")
                    .set_body_string("v=0\r\na=fixture\r\n"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let response = exchange_at(
            client().unwrap(),
            endpoint,
            "fixture",
            "fixture-account",
            session("v=0\r\n", "fixture", None).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response, "v=0\r\na=fixture\r\n");
        server.verify().await;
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
                session("v=0\r\n", "fixture", None).unwrap(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), expected);
            server.verify().await;
        }
    }
}
