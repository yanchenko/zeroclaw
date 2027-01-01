//! Actual local WebRTC data channel, owned listener/dispatcher, and exact
//! provider-local reply identity. No auth, endpoint or credential.
use super::*;
use crate::speech_to_speech::{
    SpeechToSpeechChannel,
    gpt_live_rtc::{answer_peer, driver::run_registered_named_gpt_subscription_loopback},
    media::admitted_call_media,
    voice_transcript::TranscriptRole,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use zeroclaw_config::{providers::SpeechToSpeechProviderRef, schema::Config};
use zeroclaw_providers::auth::{
    AuthService,
    gpt_subscription_voice::{GptSubscriptionExchange, SubscriptionAnswer},
    profiles::TokenSet,
};

async fn fixture() -> (tempfile::TempDir, Config, [u8; 32]) {
    let tmp = tempfile::tempdir().unwrap();
    let mut config: Config = toml::from_str(
        r#"
[providers.speech_to_speech.gpt_live.default]
api_key = "fixture-not-an-allowed-fallback"
[providers.speech_to_speech.gpt_live_subscription.default]
auth_profile = "openai-codex:wrong"
[providers.speech_to_speech.gpt_live_subscription.office]
auth_profile = "openai-codex:owner"
voice = "sol"
"#,
    )
    .unwrap();
    config.config_path = tmp.path().join("config.toml");
    config.data_dir = tmp.path().join("data");
    let auth = AuthService::from_config(&config);
    for (profile, account, active) in [
        ("wrong", "wrong-account", true),
        ("owner", "fixture-account", false),
    ] {
        let expiry = chrono::Utc::now() + chrono::Duration::minutes(5);
        let claims = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(
                &serde_json::json!({"chatgpt_account_id":account,"exp":expiry.timestamp()}),
            )
            .unwrap(),
        );
        auth.store_openai_tokens(
            profile,
            TokenSet {
                access_token: format!("fixture.{claims}.fixture"),
                expires_at: Some(expiry),
                token_type: Some("Bearer".into()),
                refresh_token: None,
                id_token: None,
                scope: None,
                dpop_private_key_pkcs8: None,
                oauth_client_id: None,
                oauth_client_secret: None,
            },
            Some(account.into()),
            active,
        )
        .await
        .unwrap();
    }
    let binding = GptSubscriptionExchange::account_binding(&auth, "openai-codex:owner")
        .await
        .unwrap();
    (tmp, config, binding)
}

#[tokio::test]
async fn owned_gpt_subscription_local_rtc_dispatches_consecutive_delegations_and_relays_exact_replies()
 {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_tmp, config, binding) = fixture().await;
        let mut answer = answer_peer().await;
        let remote = answer.peer.clone();
        let (sent, mut received) = mpsc::channel(4);
        remote.on_data_channel(Box::new(move |channel| {
            assert_eq!(channel.label(), "oai-events");
            let opened = channel.clone();
            channel.on_open(Box::new(move || {
                Box::pin(async move {
                    for raw in [
                        r#"{"type":"session.started","session":{"id":"fixture-session"}}"#,
                        r#"{"type":"input_transcript.added","item":{"id":"t1","type":"input_transcript","text":"observed first question"}}"#,
                        r#"{"type":"turn.done","turn":{"id":"turn1","role":"user","transcript":"observed first question?"}}"#,
                        r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client","content":[{"type":"input_text","text":"generated first not authority"}]}}"#,
                    ] {
                        opened.send_text(raw).await.unwrap();
                    }
                })
            }));
            let following = channel.clone();
            let sent = sent.clone();
            channel.on_message(Box::new(move |message| {
                let sent = sent.clone();
                let following = following.clone();
                Box::pin(async move {
                    assert!(message.is_string);
                    let raw = String::from_utf8(message.data.to_vec()).unwrap();
                    let decoded: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    let first_reply = decoded["delegation_item_id"] == "d1"
                        && decoded["type"] == "delegation.context.append";
                    sent.send(decoded).await.unwrap();
                    // A real ordered peer can send the next delegation as
                    // soon as it receives the previous confirmed local write.
                    // Do not wait for a test-only broker clearance signal.
                    if first_reply {
                        for raw in [
                            // Item fragments lack the unique completed turn identity.
                            r#"{"type":"output_transcript.added","item":{"id":"o1","type":"output_transcript","text":"unassociated fragment"}}"#,
                            r#"{"type":"turn.done","turn":{"id":"assistant-turn","role":"assistant","transcript":"observed assistant answer"}}"#,
                            r#"{"type":"turn.done","turn":{"id":"assistant-turn","role":"assistant","transcript":"duplicate optional completion"}}"#,
                            r#"{"type":"turn.done","turn":{"id":"invalid-assistant","role":"assistant"}}"#,
                            r#"{"type":"input_transcript.added","item":{"id":"t2","type":"input_transcript","text":"observed second question"}}"#,
                            r#"{"type":"turn.done","turn":{"id":"turn2","role":"user","transcript":"observed second question"}}"#,
                            r#"{"type":"delegation.created","item":{"id":"d2","type":"delegation","target":"client","content":[{"type":"input_text","text":"generated second not authority"}]}}"#,
                        ] {
                            following.send_text(raw).await.unwrap();
                        }
                    }
                })
            }));
            Box::pin(async {})
        }));

        let broker = Arc::new(SpeechToSpeechChannel::new_owned("gpt_fixture", "fixture-owner").unwrap());
        let model = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = broker.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(),
            model.clone(),
            zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(),
            "test-provider",
            None,
        );
        let key = "speech_to_speech.gpt_fixture".to_owned();
        let registry = configured_channel_map(&[ConfiguredChannel {
            display_name: "GPT subscription fixture",
            alias: Some("gpt_fixture".into()),
            channel: channel.clone(),
        }]);
        assert!(Arc::ptr_eq(registry.get(&key).unwrap(), &channel));
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(registry);
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([(key, "fixture-owner".into())]),
            None,
            None,
            None,
        );

        let owner = CancellationToken::new();
        let (endpoint, mut media) = admitted_call_media("gpt_fixture", &owner).unwrap();
        let mut observation = media.observe_transcript().unwrap();
        let (tx, rx) = mpsc::channel(2);
        let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
        let listener = {
            let broker = broker.clone();
            ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await })
        };
        while !broker.registered_media_ready() {
            tokio::task::yield_now().await;
        }

        let exchanges = Arc::new(AtomicUsize::new(0));
        let driver = {
            let remote = remote.clone();
            let exchanges = exchanges.clone();
            ::zeroclaw_spawn::spawn!(async move {
                run_registered_named_gpt_subscription_loopback(&broker, media, &config,
                    &SpeechToSpeechProviderRef::new("gpt_live_subscription.office"), "Fixture persona", binding,
                    move |_exchange, model, voice, persona, offer| async move {
                    assert_eq!(model, "gpt-live-1.1-codex");
                    assert_eq!(voice.as_deref(), Some("sol"));
                    assert_eq!(persona, "Fixture persona");
                    exchanges.fetch_add(1, Ordering::SeqCst);
                    remote
                        .set_remote_description(RTCSessionDescription::offer(offer)?)
                        .await?;
                    let answer = remote.create_answer(None).await?;
                    let mut gathered = remote.gathering_complete_promise().await;
                    remote.set_local_description(answer).await?;
                    let _ = gathered.recv().await;
                    Ok(SubscriptionAnswer { sdp: remote.local_description().await.unwrap().sdp, call_id:"rtc_fixture".into() })
                })
                .await
            })
        };
        for (id, answer) in [("d1", "response-1"), ("d2", "response-2")] {
            let event = received.recv().await.unwrap();
            assert_eq!(event["type"], "delegation.context.append");
            assert_eq!(event["delegation_item_id"], id);
            assert_eq!(event["channel"], "speakable");
            assert_eq!(event["content"][0]["type"], "input_text");
            assert_eq!(event["content"][0]["text"], answer);
        }
        assert_eq!(exchanges.load(Ordering::SeqCst), 1);

        // The local peer received the two delegation replies; this is not provider acceptance.
        // Send a non-silent capture through the registered broker to the remote RTP peer.
        let capture = std::array::from_fn(|i| if i % 32 < 16 { 5_000 } else { -5_000 });
        assert!(endpoint.capture(capture));
        let (samples, decoded) = tokio::time::timeout(
            Duration::from_secs(3),
            answer.capture.recv(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(samples, 320);
        assert!(decoded.iter().any(|&sample| sample != 0));

        // The reverse RTP path must reach the broker's PCM playback endpoint.
        // Pulling this frame does not prove a native audio device consumed it.
        answer.send_audio().await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if endpoint.playback().iter().any(|&sample| sample != 0) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        assert!(observation.take_snapshot().is_none());
        owner.cancel();
        driver.await.unwrap().unwrap();
        let snapshot = observation.take_snapshot().expect("sealed transcript");
        assert!(snapshot.gap);
        assert!(snapshot.coverage_unknown);
        let turns = snapshot.turns.iter()
            .map(|row| (row.role, row.text.as_str(), row.finalized))
            .collect::<Vec<_>>();
        assert_eq!(turns, [
            (TranscriptRole::Caller, "observed first question?", true),
            (TranscriptRole::Assistant, "observed assistant answer", true),
            (TranscriptRole::Caller, "observed second question", true),
        ]);
        assert!(observation.take_snapshot().is_none());
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();
        remote.close().await.unwrap();
        assert!(endpoint.is_closed());
        assert!(received.try_recv().is_err());

        let calls = model.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let first = format!("{:?}", calls[0]);
        let second = format!("{:?}", calls[1]);
        assert!(first.contains("observed first question"));
        assert!(second.contains("observed second question"));
        assert!(!first.contains("generated first not authority"));
        assert!(!second.contains("generated second not authority"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_gpt_subscription_wrong_missing_revoked_account_and_owner_never_signal() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_tmp, config, binding) = fixture().await;
        for (selected, revoke_profile, revoke_owner) in [
            ("gpt_live.default", false, false),
            ("gpt_live_subscription.missing", false, false),
            ("gpt_live_subscription.default", false, false),
            ("gpt_live_subscription.office", false, true),
            ("gpt_live_subscription.office", true, false),
        ] {
            let broker =
                Arc::new(SpeechToSpeechChannel::new_owned("gpt_fixture", "fixture-owner").unwrap());
            let (tx, _rx) = mpsc::channel(2);
            let listener = {
                let broker = broker.clone();
                ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await })
            };
            while !broker.registered_media_ready() {
                tokio::task::yield_now().await;
            }
            let owner = CancellationToken::new();
            let (_endpoint, media) = admitted_call_media("gpt_fixture", &owner).unwrap();
            if revoke_profile {
                assert!(
                    AuthService::from_config(&config)
                        .remove_profile("openai-codex", "owner")
                        .await
                        .unwrap()
                );
            }
            if revoke_owner {
                owner.cancel();
            }
            let attempts = AtomicUsize::new(0);
            let result = run_registered_named_gpt_subscription_loopback(
                &broker,
                media,
                &config,
                &SpeechToSpeechProviderRef::new(selected),
                "Fixture",
                binding,
                |_, _, _, _, _| async {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    anyhow::bail!("unexpected signaling")
                },
            )
            .await;
            if !revoke_owner {
                assert!(result.is_err(), "{selected}");
            }
            assert_eq!(attempts.load(Ordering::SeqCst), 0, "{selected}");
            owner.cancel();
            listener.abort();
            let _ = listener.await;
        }
    })
    .await
    .unwrap();
}
