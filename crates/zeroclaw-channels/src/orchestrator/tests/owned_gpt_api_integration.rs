//! Actual local WebRTC data channel, owned listener/dispatcher, and exact
//! provider-local reply identity using official API wire events. No external API call.
use super::*;
use crate::speech_to_speech::{
    SpeechToSpeechChannel,
    gpt_live_rtc::{answer_peer, driver::run_registered_named_gpt_loopback},
    media::admitted_call_media,
    voice_transcript::TranscriptRole,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use zeroclaw_config::providers::{GptLiveModel, GptLiveVoice, SpeechToSpeechProviderRef};
use zeroclaw_providers::auth::gpt_api_voice::ApiSessionAnswer;

#[tokio::test]
async fn owned_gpt_api_selected_profile_dispatches_consecutive_delegations_and_media() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut answer = answer_peer().await;
        let remote = answer.peer.clone();
        let (sent, mut received) = mpsc::channel(4);
        remote.on_data_channel(Box::new(move |channel| {
            assert_eq!(channel.label(), "oai-events");
            let opened = channel.clone();
            channel.on_open(Box::new(move || {
                Box::pin(async move {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
                    for event in [
                        serde_json::json!({"type":"session.started","event_id":"started","session":{
                            "id":"fixture-session","model":"gpt-live-1.2","expires_at":now+300,"delegation":{"type":"client"}}}),
                        serde_json::json!({"type":"session.input_transcript.delta","event_id":"t1","start_ms":1,"end_ms":100,"delta":"observed first question"}),
                        serde_json::json!({"type":"session.output_transcript.delta","event_id":"a1","start_ms":101,"end_ms":103,"delta":"Which day?"}),
                        serde_json::json!({"type":"session.input_transcript.delta","event_id":"t1b","start_ms":104,"end_ms":108,"delta":"Thursday"}),
                        serde_json::json!({"type":"session.delegation.created","event_id":"e1","offset_ms":110,
                            "delegation":{"id":"d1","type":"delegation","target":"client"},"task":"generated first not authority"}),
                    ] {
                        opened.send_text(event.to_string()).await.unwrap();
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
                    let first_reply = decoded["delegation_id"] == "d1"
                        && decoded["type"] == "session.commentary.append";
                    if decoded["type"] == "session.commentary.append" {
                        following.send_text(serde_json::json!({
                            "type":"session.commentary.appended",
                            "event_id":format!("ack-{}", decoded["event_id"].as_str().unwrap()),
                            "client_event_id":decoded["event_id"],"start_ms":111,"end_ms":120
                        }).to_string()).await.unwrap();
                    } else if decoded["type"] == "session.close" {
                        following.send_text(serde_json::json!({"type":"session.closed","event_id":"closed",
                            "reason":"close_requested","session":{"id":"fixture-session"},"usage":{"seconds":10}
                        }).to_string()).await.unwrap();
                    }
                    sent.send(decoded).await.unwrap();
                    if first_reply {
                        for event in [
                            // Valid but too late for the current delegation watermark:
                            // the observation must expose the omission, not invent a turn.
                            serde_json::json!({"type":"session.output_transcript.delta","event_id":"late-a","start_ms":105,"end_ms":109,"delta":"late output"}),
                            serde_json::json!({"type":"session.input_transcript.delta","event_id":"t2","start_ms":130,"end_ms":200,"delta":"observed second question"}),
                            serde_json::json!({"type":"session.delegation.created","event_id":"e2","offset_ms":210,
                                "delegation":{"id":"d2","type":"delegation","target":"client"},"task":"generated second not authority"}),
                        ] {
                            following.send_text(event.to_string()).await.unwrap();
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
            display_name: "GPT Live fixture",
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
                let config: zeroclaw_config::schema::Config = toml::from_str(r#"
[providers.speech_to_speech.gpt_live.default]
api_key = "fixture-wrong-key"
[providers.speech_to_speech.gpt_live.office]
api_key = "fixture-selected-key"
model = "gpt-live-1.2"
voice = "cedar"
"#).unwrap();
                run_registered_named_gpt_loopback(&broker, media, &config,
                    &SpeechToSpeechProviderRef::new("gpt_live.office"), "Fixture persona",
                    move |key, model, voice, instructions, offer| async move {
                    exchanges.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(key, "fixture-selected-key");
                    assert_eq!(model, GptLiveModel::GptLive12);
                    assert_eq!(voice, GptLiveVoice::Cedar);
                    assert_eq!(instructions, "Fixture persona");
                    remote
                        .set_remote_description(RTCSessionDescription::offer(offer)?)
                        .await?;
                    let answer = remote.create_answer(None).await?;
                    let mut gathered = remote.gathering_complete_promise().await;
                    remote.set_local_description(answer).await?;
                    let _ = gathered.recv().await;
                    Ok(ApiSessionAnswer { session_id:"fixture-session".into(),
                        sdp:remote.local_description().await.unwrap().sdp })
                })
                .await
            })
        };
        for (id, answer) in [("d1", "response-1"), ("d2", "response-2")] {
            let event = received.recv().await.unwrap();
            assert_eq!(event["type"], "session.commentary.append");
            assert_eq!(event["delegation_id"], id);
            assert_eq!(event["content"], answer);
        }
        assert_eq!(exchanges.load(Ordering::SeqCst), 1);

        // The provider has acknowledged the session and both real delegations.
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
            (TranscriptRole::Caller, "observed first question", false),
            (TranscriptRole::Assistant, "Which day?", false),
            (TranscriptRole::Caller, "Thursday", false),
            (TranscriptRole::Caller, "observed second question", false),
        ]);
        assert!(observation.take_snapshot().is_none());
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();
        let close = tokio::time::timeout(Duration::from_secs(3), received.recv()).await.unwrap().unwrap();
        assert_eq!(close["type"], "session.close");
        remote.close().await.unwrap();
        assert!(endpoint.is_closed());
        assert!(received.try_recv().is_err());

        let calls = model.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let first = format!("{:?}", calls[0]);
        let second = format!("{:?}", calls[1]);
        assert!(first.contains("observed first question"));
        assert!(first.contains("Which day?"));
        assert!(first.contains("Thursday"));
        assert!(first.contains("voice_assistant"));
        assert!(second.contains("observed second question"));
        assert!(!first.contains("generated first not authority"));
        assert!(!second.contains("generated second not authority"));
        let second_request = calls[1].iter().rev().find(|(role, _)| role == "user").unwrap();
        assert!(!second_request.1.contains("Which day?"));
    })
    .await
    .unwrap();
}
