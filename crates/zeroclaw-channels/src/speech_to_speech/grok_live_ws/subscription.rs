//! Explicit xAI OAuth sign-in mode. Vendor eligibility is conditional;
//! neither a local OAuth profile nor a minted grant proves billing terms.
use super::*;
use serde_json::json;
use zeroclaw_config::{
    providers::{
        GrokLiveModel, GrokLiveVoice, SpeechToSpeechProviderEntry, SpeechToSpeechProviderRef,
    },
    schema::{Config, ProxyScope},
};
use zeroclaw_providers::auth::{
    AuthService,
    grok_voice_subscription::{GrokVoiceConsentBinding, bound_bearer},
};

const MINT: &str = "https://api.grok.com/v1/realtime/client_secrets";
const MAX_GRANT: usize = 8192;

struct EphemeralGrant {
    credential: HeaderValue,
    expires_at: u64,
}

fn unix_now() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| GrokFault::GrantRejected)
}

fn grant_payload(bytes: &[u8], now: u64) -> Result<EphemeralGrant> {
    if bytes.len() > MAX_GRANT {
        return Err(GrokFault::Limit);
    }
    let value = crate::speech_to_speech::voice_wire_json::parse_unique(bytes)
        .map_err(|_| GrokFault::GrantRejected)?;
    if value.get("client_secret").is_some()
        && (value.get("value").is_some() || value.get("expires_at").is_some())
    {
        return Err(GrokFault::GrantRejected);
    }
    let nested = value.get("client_secret").unwrap_or(&value);
    let token = nested
        .get("value")
        .and_then(Value::as_str)
        .ok_or(GrokFault::GrantRejected)?;
    let expires_at = nested
        .get("expires_at")
        .and_then(Value::as_u64)
        .ok_or(GrokFault::GrantRejected)?;
    if expires_at <= now || expires_at > now.saturating_add(300) {
        return Err(GrokFault::GrantRejected);
    }
    Ok(EphemeralGrant {
        credential: bearer(token).map_err(|_| GrokFault::GrantRejected)?,
        expires_at,
    })
}

pub(in crate::speech_to_speech) fn direct_subscription_available(model: &str) -> bool {
    direct_voice_available(model)
        && zeroclaw_config::schema::environment_proxy_for_url(MINT).is_none()
}

fn mint_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| GrokFault::Transport)
}

// Production always passes the fixed public endpoint; a loopback fixture
// exercises the same request and refusal handling without vendor credentials.
async fn mint_at(url: &str, credential: HeaderValue, deadline: Instant) -> Result<EphemeralGrant> {
    let client = mint_client()?;
    let response = timeout_at(
        deadline,
        client
            .post(url)
            .header(AUTHORIZATION, credential)
            .json(&json!({"expires_after":{"seconds":300}}))
            .send(),
    )
    .await
    .map_err(|_| GrokFault::Timeout)?
    .map_err(|_| GrokFault::Transport)?;
    if matches!(response.status().as_u16(), 401 | 403 | 429) {
        return Err(GrokFault::SubscriptionRefused);
    }
    if !response.status().is_success() {
        return Err(GrokFault::GrantRejected);
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_GRANT as u64)
    {
        return Err(GrokFault::Limit);
    }
    let (body, truncated) = timeout_at(
        deadline,
        crate::util::read_response_body_capped(response, MAX_GRANT as u64),
    )
    .await
    .map_err(|_| GrokFault::Timeout)?
    .map_err(|_| GrokFault::Transport)?;
    if truncated {
        return Err(GrokFault::Limit);
    }
    grant_payload(&body, unix_now()?)
}

async fn connect_subscription_with<S, M, MF, D, A, AF>(
    auth: &AuthService,
    profile: &str,
    consent: &GrokVoiceConsentBinding,
    instructions: &str,
    generation: u64,
    stop: CancellationToken,
    deadline: Instant,
    authorize: A,
    mint: M,
    dial: D,
) -> Result<GrokSession<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    M: FnOnce(HeaderValue) -> MF,
    MF: std::future::Future<Output = Result<EphemeralGrant>>,
    D: std::future::Future<Output = Result<S>>,
    A: Fn() -> AF,
    AF: std::future::Future<Output = anyhow::Result<()>>,
{
    // Keep exactly the historical subscription transport's model and voice.
    let model = GrokLiveModel::Voice30.as_str();
    let voice = GrokLiveVoice::Eve.as_str();
    if generation == 0 || stop.is_cancelled() || Instant::now() >= deadline {
        return Err(GrokFault::Closed);
    }
    if !direct_subscription_available(model) {
        return Err(GrokFault::ProxyRequired);
    }

    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(GrokFault::Closed),
        completed = timeout_at(deadline, async {
            authorize().await.map_err(|_| GrokFault::Closed)?;
            let credential = bound_bearer(auth, profile, consent).await
                .map_err(|_| GrokFault::SubscriptionRefused)?
                .ok_or(GrokFault::SubscriptionRefused)?;
            if !direct_subscription_available(model) {
                return Err(GrokFault::ProxyRequired);
            }
            if stop.is_cancelled() || Instant::now() >= deadline {
                return Err(GrokFault::Closed);
            }
            let grant = mint(credential).await?;
            if stop.is_cancelled() || Instant::now() >= deadline {
                return Err(GrokFault::Closed);
            }
            if grant.expires_at <= unix_now()? {
                return Err(GrokFault::GrantRejected);
            }
            // Minting may outlive consent, policy or the selected credential.
            // Revalidate before opening a direct connection.
            authorize().await.map_err(|_| GrokFault::Closed)?;
            if bound_bearer(auth, profile, consent).await
                .map_err(|_| GrokFault::SubscriptionRefused)?.is_none()
            {
                return Err(GrokFault::SubscriptionRefused);
            }
            if !direct_subscription_available(model) {
                return Err(GrokFault::ProxyRequired);
            }
            if stop.is_cancelled() || Instant::now() >= deadline {
                return Err(GrokFault::Closed);
            }
            if grant.expires_at <= unix_now()? {
                return Err(GrokFault::GrantRejected);
            }
            let io = dial.await?;
            // Dial can also outlive consent or credential rotation.
            // Never remint or upgrade with the invalidated secret.
            authorize().await.map_err(|_| GrokFault::Closed)?;
            if bound_bearer(auth, profile, consent).await
                .map_err(|_| GrokFault::SubscriptionRefused)?.is_none()
            {
                return Err(GrokFault::SubscriptionRefused);
            }
            if !direct_subscription_available(model) {
                return Err(GrokFault::ProxyRequired);
            }
            if stop.is_cancelled() || Instant::now() >= deadline {
                return Err(GrokFault::Closed);
            }
            // Never offer an expired ephemeral secret to the WS upgrade.
            let remaining = grant.expires_at.checked_sub(unix_now()?).filter(|seconds| *seconds > 0).ok_or(GrokFault::GrantRejected)?;
            let upgrade_deadline = deadline.min(Instant::now() + Duration::from_secs(remaining));
            GrokSession::handshake(
                io, grant.credential, model, voice, generation, instructions, stop.clone(), upgrade_deadline,
            ).await
        }) => completed.map_err(|_| GrokFault::Timeout)?,
    }
}

pub(in crate::speech_to_speech) async fn run_named_subscription<A, AF>(
    broker: &super::super::SpeechToSpeechChannel,
    media: super::super::media::AdmittedCallMedia,
    config: &Config,
    selected: &SpeechToSpeechProviderRef,
    auth: &AuthService,
    consent: &GrokVoiceConsentBinding,
    persona: &str,
    generation: u64,
    deadline: std::time::Instant,
    authorize: A,
) -> anyhow::Result<()>
where
    A: Fn() -> AF,
    AF: std::future::Future<Output = anyhow::Result<()>>,
{
    let Some(SpeechToSpeechProviderEntry::GrokLiveSubscription(profile)) =
        config.providers.speech_to_speech.find(selected)
    else {
        anyhow::bail!("exact Grok subscription profile required");
    };
    let auth_profile = profile
        .auth_profile
        .as_deref()
        .filter(|name| {
            zeroclaw_providers::auth::grok_voice_subscription::qualified_xai_profile(name)
        })
        .ok_or_else(|| anyhow::Error::msg("exact xAI OAuth profile required"))?;
    anyhow::ensure!(
        !(config.proxy.enabled
            && config.proxy.has_any_proxy_url()
            && (config.proxy.scope == ProxyScope::Environment
                || config.proxy.should_apply_to_service(GROK_PROXY_SERVICE)))
            && direct_subscription_available(GrokLiveModel::Voice30.as_str()),
        "Grok subscription does not support the required proxy"
    );
    validate_admitted_media(&media, generation, deadline)?;
    broker
        .run_registered_observed_provider(media, move |stop, observer| async move {
            let session = connect_subscription_with(
                auth,
                auth_profile,
                consent,
                persona,
                generation,
                stop,
                deadline.into(),
                authorize,
                |credential| mint_at(MINT, credential, deadline.into()),
                dial_tls(),
            )
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok subscription unavailable: {e:?}")))?;
            session.into_owned(deadline, observer).map_err(|e| {
                anyhow::Error::msg(format!("Grok subscription attachment unavailable: {e:?}"))
            })
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zeroclaw_providers::auth::{
        grok_voice_subscription::capture_consent_binding, profiles::TokenSet,
    };

    fn token(value: &str) -> TokenSet {
        TokenSet {
            access_token: value.into(),
            refresh_token: None,
            id_token: None,
            expires_at: Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
            token_type: Some("Bearer".into()),
            scope: Some("api:access".into()),
            dpop_private_key_pkcs8: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        }
    }

    #[test]
    fn grok_subscription_grant_rejects_expiry_ambiguity_and_bad_headers() {
        let valid = grant_payload(br#"{"value":"fixture","expires_at":110}"#, 100).unwrap();
        assert!(valid.credential.is_sensitive());
        assert_eq!(valid.expires_at, 110);
        for invalid in [
            br#"{"value":"fixture","expires_at":100}"#.as_slice(),
            br#"{"value":"fixture","expires_at":401}"#,
            br#"{"value":"fixture","value":"other","expires_at":110}"#,
            br#"{"value":"fixture\r\n","expires_at":110}"#,
            br#"{"client_secret":{"value":"nested","expires_at":110},"value":"other"}"#,
        ] {
            assert!(grant_payload(invalid, 100).is_err());
        }
        assert!(grant_payload(&vec![0; MAX_GRANT + 1], 100).is_err());
    }

    #[tokio::test]
    async fn grok_subscription_mint_uses_only_bound_bearer_and_does_not_retry_refusal() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let peer = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
                assert!(request.len() < 8192);
            }
            let header = String::from_utf8(request).unwrap();
            assert!(header.starts_with("POST /v1/realtime/client_secrets HTTP/1.1\r\n"));
            assert!(
                header
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-bound")
            );
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap();
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"expires_after":{"seconds":300}})
            );
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(25), listener.accept())
                    .await
                    .is_err()
            );
        };
        let endpoint = format!("http://{address}/v1/realtime/client_secrets");
        let minted = mint_at(&endpoint, bearer("fixture-bound").unwrap(), deadline);
        let (outcome, ()) =
            tokio::time::timeout(Duration::from_secs(4), async { tokio::join!(minted, peer) })
                .await
                .unwrap();
        assert!(matches!(outcome, Err(GrokFault::SubscriptionRefused)));
    }

    #[tokio::test]
    async fn grok_subscription_uses_minted_bearer_on_shared_websocket() {
        use tokio_websockets::ServerBuilder;
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(tmp.path(), false);
        auth.store_xai_tokens("voice", token("fixture-first"), None, false)
            .await
            .unwrap();
        let binding = capture_consent_binding(&auth, "xai:voice")
            .await
            .unwrap()
            .unwrap();
        let (client, server) = tokio::io::duplex(32 * 1024);
        let stop = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        let accepted = async {
            let (request, mut ws) = ServerBuilder::new().accept(server).await.unwrap();
            assert_eq!(request.uri().query(), Some("model=grok-voice-3.0"));
            assert_eq!(
                request.headers().get("authorization").unwrap(),
                "Bearer fixture-ephemeral"
            );
            let wire = |v: Value| Message::text(v.to_string());
            ws.send(wire(
                json!({"type":"session.created","event_id":"s","session":{"id":"s"}}),
            ))
            .await
            .unwrap();
            ws.send(wire(
                json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}),
            ))
            .await
            .unwrap();
            let update: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(update["session"]["voice"], "eve");
            let mut session = update["session"].clone();
            session["id"] = json!("s");
            ws.send(wire(
                json!({"type":"session.updated","event_id":"ready","session":session}),
            ))
            .await
            .unwrap();
        };
        let connector = connect_subscription_with(
            &auth,
            "xai:voice",
            &binding,
            "fixture",
            1,
            stop.clone(),
            deadline,
            || async { Ok(()) },
            |credential| async move {
                assert_eq!(credential, "Bearer fixture-first");
                grant_payload(
                    &serde_json::to_vec(
                        &json!({"value":"fixture-ephemeral","expires_at":unix_now().unwrap()+60}),
                    )
                    .unwrap(),
                    unix_now().unwrap(),
                )
            },
            async { Ok(client) },
        );
        let (connected, ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(connector, accepted)
        })
        .await
        .unwrap();
        assert!(connected.is_ok());
    }

    #[tokio::test]
    async fn grok_subscription_wrong_profile_never_mints_or_dials() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(tmp.path(), false);
        auth.store_xai_tokens("voice", token("fixture-first"), None, false)
            .await
            .unwrap();
        let binding = capture_consent_binding(&auth, "xai:voice")
            .await
            .unwrap()
            .unwrap();
        let result: Result<GrokSession<tokio::io::DuplexStream>> = connect_subscription_with(
            &auth,
            "xai:missing",
            &binding,
            "fixture",
            1,
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(3),
            || async { Ok(()) },
            |_| async { panic!("unbound profile reached mint") },
            async { panic!("unbound profile reached dial") },
        )
        .await;
        assert!(matches!(result, Err(GrokFault::SubscriptionRefused)));
    }

    #[tokio::test]
    async fn grok_subscription_rejects_changed_binding_after_mint_before_dial() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(tmp.path(), false);
        auth.store_xai_tokens("voice", token("fixture-first"), None, false)
            .await
            .unwrap();
        let binding = capture_consent_binding(&auth, "xai:voice")
            .await
            .unwrap()
            .unwrap();
        let result: Result<GrokSession<tokio::io::DuplexStream>> = connect_subscription_with(
            &auth,
            "xai:voice",
            &binding,
            "fixture",
            1,
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(3),
            || async { Ok(()) },
            |credential| {
                let auth = &auth;
                async move {
                    assert_eq!(credential, "Bearer fixture-first");
                    let grant = grant_payload(
                        &serde_json::to_vec(
                            &json!({"value":"fixture-ephemeral","expires_at":unix_now().unwrap()+60}),
                        )
                        .unwrap(),
                        unix_now().unwrap(),
                    ).unwrap();
                    auth.store_xai_tokens("voice", token("fixture-rotated"), None, false)
                        .await
                        .unwrap();
                    Ok(grant)
                }
            },
            async { panic!("invalidated grant reached dial") },
        )
        .await;
        assert!(matches!(result, Err(GrokFault::SubscriptionRefused)));
    }

    #[tokio::test]
    async fn grok_subscription_rejects_changed_binding_after_mint_before_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(tmp.path(), false);
        auth.store_xai_tokens(
            "voice",
            token("fixture-first"),
            Some("account".into()),
            false,
        )
        .await
        .unwrap();
        let binding = capture_consent_binding(&auth, "xai:voice")
            .await
            .unwrap()
            .unwrap();
        let (client, mut peer) = tokio::io::duplex(4096);
        let result = connect_subscription_with(
            &auth,
            "xai:voice",
            &binding,
            "fixture",
            1,
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(3),
            || async { Ok(()) },
            |credential| async move {
                assert_eq!(credential, "Bearer fixture-first");
                Ok(EphemeralGrant {
                    credential: bearer("fixture-ephemeral").unwrap(),
                    expires_at: unix_now().unwrap() + 60,
                })
            },
            async {
                auth.store_xai_tokens(
                    "voice",
                    token("fixture-rotated"),
                    Some("account".into()),
                    false,
                )
                .await
                .unwrap();
                Ok(client)
            },
        )
        .await;
        assert!(matches!(result, Err(GrokFault::SubscriptionRefused)));
        assert!(peer.read_u8().await.is_err());
    }
}
