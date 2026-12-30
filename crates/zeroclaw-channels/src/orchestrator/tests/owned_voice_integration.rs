//! All work traverses the real dispatcher and an injected model; no network.
use super::*;
use crate::speech_to_speech::{
    SpeechToSpeechChannel,
    media::admitted_call_media,
    owned_provider::{OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession},
};
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

enum Written {
    Audio([i16; 320]),
    Reply(String, String),
}
struct Control {
    stop: CancellationToken,
    written: mpsc::Sender<Written>,
}
#[async_trait::async_trait]
impl OwnedVoiceControl for Control {
    async fn send_pcm(&self, frame: [i16; 320], deadline: Instant) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.stop.is_cancelled() && Instant::now() < deadline,
            "fixture revoked"
        );
        self.written.try_send(Written::Audio(frame))?;
        Ok(())
    }
    async fn send_reply(
        &self,
        id: &str,
        reply: &str,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.stop.is_cancelled()
                && Instant::now() < deadline
                && !cancellation.is_some_and(|c| c.is_cancelled()),
            "fixture revoked"
        );
        self.written
            .try_send(Written::Reply(id.into(), reply.into()))?;
        Ok(())
    }
}

struct VoiceIngressHook {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    rewrite_id: bool,
    target: Option<(&'static str, Option<&'static str>)>,
}

#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for VoiceIngressHook {
    fn name(&self) -> &str {
        "synthetic-voice-ingress-hook"
    }

    async fn on_message_received(
        &self,
        mut message: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.rewrite_id {
            // This changes reply correlation without changing history.
            message.id = "synthetic-replaced-delegation".into();
        }
        if let Some((kind, alias)) = self.target {
            message.channel = kind.into();
            message.channel_alias = alias.map(str::to_owned);
        }
        zeroclaw_runtime::hooks::HookResult::Continue(message)
    }
}

#[derive(Clone, Copy)]
enum RefusedVoiceRoute {
    Unowned,
    RewriteId,
    SwitchAlias,
    Revoked,
}

// Exercise the actual call gate, with revocation precisely after admission
// but before the dispatch loop can invoke its next hook.
struct RevokingVoiceAdmission(Arc<SpeechToSpeechChannel>, CancellationToken);

impl zeroclaw_api::attribution::Attributable for RevokingVoiceAdmission {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        zeroclaw_api::attribution::Attributable::role(self.0.as_ref())
    }
    fn alias(&self) -> &str {
        zeroclaw_api::attribution::Attributable::alias(self.0.as_ref())
    }
}

#[async_trait::async_trait]
impl Channel for RevokingVoiceAdmission {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn requires_individual_ingress(&self) -> bool {
        true
    }
    async fn admit_inbound(&self, message: &ChannelMessage) -> anyhow::Result<bool> {
        let admitted = self.0.admit_inbound(message).await?;
        if admitted {
            self.1.cancel();
        }
        Ok(admitted)
    }
    async fn inbound_authority_current(&self, message: &ChannelMessage) -> anyhow::Result<bool> {
        self.0.inbound_authority_current(message).await
    }
    async fn inbound_runtime_bound(
        &self,
        message: &ChannelMessage,
        agent: &str,
        history: &str,
    ) -> anyhow::Result<()> {
        self.0.inbound_runtime_bound(message, agent, history).await
    }
    async fn inbound_control_returned(
        &self,
        message: &ChannelMessage,
        control: &str,
    ) -> anyhow::Result<()> {
        self.0.inbound_control_returned(message, control).await
    }
    async fn send(&self, message: &SendMessage) -> anyhow::Result<()> {
        self.0.send(message).await
    }
    async fn listen(&self, tx: tokio::sync::mpsc::Sender<ChannelMessage>) -> anyhow::Result<()> {
        self.0.listen(tx).await
    }
}

async fn assert_strict_voice_route_refused(case: RefusedVoiceRoute) {
    let explicit_owner = !matches!(case, RefusedVoiceRoute::Unowned);
    let rewrite_id = matches!(case, RefusedVoiceRoute::RewriteId);
    let switch_alias = matches!(case, RefusedVoiceRoute::SwitchAlias);
    let revoked = matches!(case, RefusedVoiceRoute::Revoked);
    let call = Arc::new(SpeechToSpeechChannel::new_owned("gpt-fixture", "fixture-owner").unwrap());
    let owner = CancellationToken::new();
    let provider = Arc::new(HistoryCaptureModelProvider::default());
    let channel: Arc<dyn Channel> = if revoked {
        Arc::new(RevokingVoiceAdmission(call.clone(), owner.clone()))
    } else {
        call.clone()
    };
    let hook_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(VoiceIngressHook {
        calls: hook_calls.clone(),
        rewrite_id,
        target: switch_alias.then_some(("speech_to_speech", Some("other"))),
    }));
    let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        channel.clone(),
        provider.clone(),
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        Some(Arc::new(hooks)),
    );
    let inner = Arc::get_mut(&mut ctx).unwrap();
    inner.agent_alias = Arc::new("fixture-owner".into());
    let mut channels = HashMap::from([("speech_to_speech.gpt-fixture".into(), channel)]);
    if switch_alias {
        channels.insert(
            "speech_to_speech.other".into(),
            Arc::new(crate::speech_to_speech::SpeechToSpeechChannel::new("other")),
        );
    }
    inner.channels_by_name = Arc::new(channels);
    let router = if explicit_owner {
        AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([(
                "speech_to_speech.gpt-fixture".into(),
                "fixture-owner".into(),
            )]),
            None,
            None,
            None,
        )
    } else {
        // A registered adapter is not an explicit owner route.
        AgentRouter::single(ctx)
    };

    let (from_call, mut pending) = mpsc::channel(1);
    let listener = {
        let call = call.clone();
        tokio::spawn(async move { call.listen(from_call).await })
    };
    while !call.registered_media_ready() {
        tokio::task::yield_now().await;
    }
    let (endpoint, media) = admitted_call_media("gpt-fixture", &owner).unwrap();
    let (events, incoming) = mpsc::channel(4);
    let (written, mut outgoing) = mpsc::channel(2);
    let task = {
        let call = call.clone();
        tokio::spawn(async move {
            call.run_registered_owned_provider(media, |stop| async move {
                Ok(OwnedVoiceSession::new(
                    incoming,
                    Arc::new(Control {
                        stop: stop.clone(),
                        written,
                    }),
                    stop,
                ))
            })
            .await
        })
    };
    events.send(OwnedVoiceEvent::Ready).await.unwrap();
    events
        .send(OwnedVoiceEvent::Consult {
            id: "strict-route".into(),
            prompt: "strict-owner-route".into(),
        })
        .await
        .unwrap();
    let original = pending.recv().await.unwrap();
    let (tx, rx) = mpsc::channel(1);
    tx.send(original).await.unwrap();
    drop(tx);
    run_message_dispatch_loop(rx, router, 1).await;
    owner.cancel();
    task.await.unwrap().unwrap();
    listener.abort();
    assert!(listener.await.unwrap_err().is_cancelled());
    assert!(endpoint.is_closed());
    assert!(
        outgoing.recv().await.is_none(),
        "denied ingress emitted a provider command"
    );
    assert!(
        provider.calls.lock().unwrap().is_empty(),
        "denied ingress reached the agent"
    );
    assert_eq!(
        hook_calls.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(explicit_owner && !revoked),
        "unowned or revoked ingress must not enter a modifying hook"
    );
}

#[tokio::test]
async fn owned_voice_registered_alias_without_explicit_owner_is_denied_before_hooks() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::Unowned),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_voice_rewritten_delegation_id_is_denied_before_agent_execution() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::RewriteId),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_voice_hook_cannot_switch_to_another_registered_voice_adapter() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::SwitchAlias),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_voice_revoked_admission_never_enters_a_modifying_hook() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::Revoked),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn ordinary_hook_cannot_invent_an_unregistered_speech_envelope() {
    for target in [
        ("speech_to_speech", None),
        ("speech_to_speech", Some("not-registered")),
        ("speech_to_speech.not-registered", None),
    ] {
        let channel = mock_channel("webhook");
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let hook_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
        hooks.register(Box::new(VoiceIngressHook {
            calls: hook_calls.clone(),
            rewrite_id: false,
            target: Some(target),
        }));
        let ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel,
            provider.clone(),
            zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(),
            "test-provider",
            Some(Arc::new(hooks)),
        );
        let mut original = ChannelMessage::new(
            "synthetic-ordinary",
            "owner",
            "owner",
            "ordinary input",
            "webhook",
            1,
        );
        original.explicitly_addressed = true;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(original).await.unwrap();
        drop(tx);
        tokio::time::timeout(
            Duration::from_secs(5),
            run_message_dispatch_loop(rx, AgentRouter::single(ctx), 1),
        )
        .await
        .unwrap();
        assert_eq!(hook_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            provider.calls.lock().unwrap().is_empty(),
            "hook-created invalid speech route reached the agent: {target:?}"
        );
    }
}
#[tokio::test]
async fn owned_gemini_media_dispatcher_relays_exact_agent_result() {
    use crate::speech_to_speech::{
        SpeechToSpeechChannel, build_broker_setup, media::admitted_call_media,
    };
    use zeroclaw_gemini_live::session::{ClientConfig, Session};
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;
    tokio::time::timeout(Duration::from_secs(10), async {
        let call = Arc::new(SpeechToSpeechChannel::new_owned("gemini-media", "fixture-owner").unwrap());
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(), provider.clone(), zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(), "test-provider", None,
        );
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(HashMap::from([("speech_to_speech.gemini-media".into(), channel)]));
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([("speech_to_speech.gemini-media".into(), "fixture-owner".into())]),
            None, None, None,
        );
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"fixture-call","args":{"prompt":"owner-media-fact-841"}}]}}"#.to_vec());
        let sent = fake.sent.clone();
        let config = zeroclaw_config::schema::SpeechToSpeechConfig::default();
        let client_config = ClientConfig {
            model: Model::NativeAudio, api_key: String::new(), proxy: None,
            setup: build_broker_setup(&config, "test broker"), max_reconnect_attempts: Some(0),
        };
        let owner = tokio_util::sync::CancellationToken::new();
        let (endpoint, media) = admitted_call_media("gemini-media", &owner).unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let dispatcher = tokio::spawn(run_message_dispatch_loop(rx, router, 1));
        let listener = {
            let call = call.clone();
            tokio::spawn(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() { tokio::task::yield_now().await; }
        let driver = tokio::spawn(async move {
            call.run_registered_media_session(media, || Session::connect_once_with_transport(client_config, fake)).await
        });
        loop {
            if sent.lock().unwrap().iter().any(|frame| frame.contains("response-1")) { break; }
            tokio::task::yield_now().await;
        }
        assert!(endpoint.capture([19; 320]));
        let expected = zeroclaw_gemini_live::wire::build_realtime_input(&[19; 320]);
        loop {
            if sent.lock().unwrap().iter().any(|frame| frame == &expected) { break; }
            tokio::task::yield_now().await;
        }
        owner.cancel();
        driver.await.unwrap().unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();
        assert!(endpoint.is_closed());
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(format!("{:?}", calls[0]).contains("owner-media-fact-841"));
    }).await.unwrap();
}

#[tokio::test]
async fn owned_native_voice_uses_canonical_dispatcher_and_provider_delegation() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let call = Arc::new(SpeechToSpeechChannel::new_owned("native-media", "fixture-owner").unwrap());
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(), provider.clone(), zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(), "test-provider", None,
        );
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(HashMap::from([("speech_to_speech.native-media".into(), channel)]));
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([("speech_to_speech.native-media".into(), "fixture-owner".into())]),
            None, None, None,
        );
        let owner = CancellationToken::new();
        let (endpoint, media) = admitted_call_media("native-media", &owner).unwrap();
        let (tx, mut pending) = mpsc::channel(2);
        let listener = {
            let call = call.clone();
            tokio::spawn(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() { tokio::task::yield_now().await; }
        let (events, incoming) = mpsc::channel(4);
        let (written, mut outgoing) = mpsc::channel(2);
        let driver = tokio::spawn(async move {
            call.run_registered_owned_provider(media, |stop| async move {
                Ok(OwnedVoiceSession::new(incoming, Arc::new(Control { stop: stop.clone(), written }), stop))
            }).await
        });
        events.send(OwnedVoiceEvent::Ready).await.unwrap();
        for (id, prompt, expected) in [
            ("exact-provider-delegation", "native-owner-fact-712", "response-1"),
            ("second-provider-delegation", "second-owner-fact-913", "response-2"),
        ] {
            events.send(OwnedVoiceEvent::Consult { id: id.into(), prompt: prompt.into() }).await.unwrap();
            // Feed each real broker receipt through the canonical dispatcher,
            // joining it before the next provider turn. This exercises one
            // call's history without racing receipt settlement.
            let (tx, rx) = mpsc::channel(1);
            tx.send(pending.recv().await.unwrap()).await.unwrap();
            drop(tx);
            run_message_dispatch_loop(rx, router.clone(), 1).await;
            assert!(matches!(outgoing.recv().await, Some(Written::Reply(got_id, reply)) if got_id == id && reply == expected));
        }
        assert!(endpoint.capture([17; 320]));
        assert!(matches!(outgoing.recv().await, Some(Written::Audio(frame)) if frame == [17; 320]));
        events.send(OwnedVoiceEvent::Audio(vec![23;480])).await.unwrap();
        loop {
            if endpoint.playback() == [23;480] {break;}
            tokio::task::yield_now().await;
        }
        // A provider replay after the completed exact reply is not a
        // new agent request, even though the active receipt was cleared.
        events.send(OwnedVoiceEvent::Consult {
            id: "exact-provider-delegation".into(),
            prompt: "must-not-run-duplicate".into(),
        }).await.unwrap();
        let failure = driver.await.unwrap().unwrap_err();
        assert!(failure.to_string().contains("duplicate"));
        owner.cancel();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        assert!(endpoint.is_closed());
        assert!(outgoing.recv().await.is_none());
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let first = format!("{:?}", calls[0]);
        let second = format!("{:?}", calls[1]);
        assert!(first.contains("native-owner-fact-712") && !first.contains("second-owner-fact-913"));
        assert!(second.contains("native-owner-fact-712") && second.contains("second-owner-fact-913"));
        assert!(second.contains("response-1"));
    }).await.unwrap();
}

#[tokio::test]
async fn owned_voice_exact_receipt_and_revoked_generation_reject_stale_final() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let call = Arc::new(SpeechToSpeechChannel::new_owned("native-exact", "owner").unwrap());
        let (tx, mut pending) = mpsc::channel(2);
        let listener = {
            let call = call.clone();
            tokio::spawn(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() {
            tokio::task::yield_now().await;
        }
        let mut previous = None;
        for _ in 0..2 {
            let owner = CancellationToken::new();
            let (endpoint, media) = admitted_call_media("native-exact", &owner).unwrap();
            let (events, incoming) = mpsc::channel(2);
            let (written, mut outgoing) = mpsc::channel(2);
            let driver = {
                let call = call.clone();
                tokio::spawn(async move {
                    call.run_registered_owned_provider(media, |stop| async move {
                        Ok(OwnedVoiceSession::new(
                            incoming,
                            Arc::new(Control {
                                stop: stop.clone(),
                                written,
                            }),
                            stop,
                        ))
                    })
                    .await
                })
            };
            events.send(OwnedVoiceEvent::Ready).await.unwrap();
            events
                .send(OwnedVoiceEvent::Consult {
                    id: "same-provider-id".into(),
                    prompt: "current question".into(),
                })
                .await
                .unwrap();
            let message = pending.recv().await.unwrap();
            let history = crate::orchestrator::conversation_history_key(&message);
            if let Some((prior, prior_history)) = &previous {
                let prior: &ChannelMessage = prior;
                assert_ne!(prior.reply_target, message.reply_target);
                assert_ne!(prior_history, &history);
                assert!(!call.admit_inbound(prior).await.unwrap());
                assert!(
                    call.send_final(&SendMessage::reply_to(prior, "stale"))
                        .await
                        .is_err()
                );
            }
            let mut forged = message.clone();
            forged.id = "forged".into();
            assert!(!call.admit_inbound(&forged).await.unwrap());
            assert!(call.admit_inbound(&message).await.unwrap());
            assert!(!call.admit_inbound(&message).await.unwrap());
            assert!(
                call.inbound_runtime_bound(&message, "wrong-owner", &history)
                    .await
                    .is_err()
            );
            call.inbound_runtime_bound(&message, "owner", &history)
                .await
                .unwrap();
            let mut wrong = SendMessage::reply_to(&message, "answer");
            wrong.recipient.clear();
            assert!(call.send_final(&wrong).await.is_err());
            wrong = SendMessage::reply_to(&message, "answer");
            wrong.in_reply_to = Some("old-id".into());
            assert!(call.send_final(&wrong).await.is_err());
            assert!(
                call.send(&SendMessage::reply_to(&message, "progress"))
                    .await
                    .is_err()
            );
            owner.cancel();
            assert!(
                call.send_final(&SendMessage::reply_to(&message, "answer"))
                    .await
                    .is_err()
            );
            driver.await.unwrap().unwrap();
            assert!(endpoint.is_closed());
            assert!(outgoing.recv().await.is_none());
            previous = Some((message, history));
        }
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
    })
    .await
    .unwrap();
}
