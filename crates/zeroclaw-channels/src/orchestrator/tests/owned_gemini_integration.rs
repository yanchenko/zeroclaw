//! Real dispatcher and Gemini fake wire transport; no network.
use super::*;
use crate::speech_to_speech::{SpeechToSpeechChannel, media::admitted_call_media};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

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
    let call = Arc::new(
        SpeechToSpeechChannel::new_owned("gemini-owned-fixture", "fixture-owner").unwrap(),
    );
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
    let mut channels = HashMap::from([("speech_to_speech.gemini-owned-fixture".into(), channel)]);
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
                "speech_to_speech.gemini-owned-fixture".into(),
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
        ::zeroclaw_spawn::spawn!(async move { call.listen(from_call).await })
    };
    while !call.registered_media_ready() {
        tokio::task::yield_now().await;
    }
    let (endpoint, media) = admitted_call_media("gemini-owned-fixture", &owner).unwrap();
    use crate::speech_to_speech::build_broker_setup;
    use zeroclaw_gemini_live::session::{ClientConfig, Session};
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;
    let mut fake = FakeTransport::new(true);
    fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
    fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"strict-route","args":{"prompt":"strict-owner-route"}}]}}"#.to_vec());
    let sent = fake.sent.clone();
    let cfg = zeroclaw_config::schema::SpeechToSpeechConfig::default();
    let config = ClientConfig {
        model: Model::NativeAudio,
        api_key: String::new(),
        proxy: None,
        setup: build_broker_setup(&cfg, "test broker"),
        max_reconnect_attempts: Some(0),
    };
    let task = {
        let call = call.clone();
        ::zeroclaw_spawn::spawn!(async move {
            call.run_registered_media_session(media, || {
                Session::connect_once_with_transport(config, fake)
            })
            .await
        })
    };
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
    // The broker may acknowledge that its consult reached the dispatcher;
    // denied ingress must not emit any agent-result client text.
    assert!(
        !sent
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("response-1"))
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
    use crate::speech_to_speech::build_broker_setup;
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
        let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
        let listener = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() { tokio::task::yield_now().await; }
        let driver = ::zeroclaw_spawn::spawn!(async move {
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

// Exercise the neutral driver contract with the actual owned listener,
// registry, shared dispatcher and settled Channel::send_final path. The
// transport fixture proves local write ordering; it is not a provider or
// a production registration.
#[derive(Default)]
struct NeutralProviderWrites {
    replies: std::sync::Mutex<Vec<(String, String)>>,
    capture: std::sync::Mutex<Vec<[i16; 320]>>,
    reply_started: tokio::sync::Notify,
}
struct NeutralProviderControl {
    generation: CancellationToken,
    writes: Arc<NeutralProviderWrites>,
    hold_reply: bool,
}
#[async_trait::async_trait]
impl crate::speech_to_speech::owned_provider::OwnedVoiceControl for NeutralProviderControl {
    async fn send_pcm(
        &self,
        frame: [i16; 320],
        deadline: std::time::Instant,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.generation.is_cancelled() && std::time::Instant::now() < deadline,
            "fixture capture expired"
        );
        self.writes.capture.lock().unwrap().push(frame);
        Ok(())
    }
    async fn send_reply(
        &self,
        delegation_id: &str,
        reply: &str,
        deadline: std::time::Instant,
        cancellation: Option<CancellationToken>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.generation.is_cancelled()
                && !cancellation
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
                && std::time::Instant::now() < deadline,
            "fixture reply expired"
        );
        self.writes.reply_started.notify_one();
        if self.hold_reply {
            self.generation.cancelled().await;
            anyhow::bail!("fixture reply revoked");
        }
        self.writes
            .replies
            .lock()
            .unwrap()
            .push((delegation_id.to_owned(), reply.to_owned()));
        Ok(())
    }
}

async fn neutral_provider_real_dispatch(cancel_before_write: bool) {
    use crate::speech_to_speech::owned_provider::{OwnedVoiceEvent, OwnedVoiceSession};
    let call =
        Arc::new(SpeechToSpeechChannel::new_owned("neutral_fixture", "fixture-owner").unwrap());
    let model = Arc::new(HistoryCaptureModelProvider::default());
    let channel: Arc<dyn Channel> = call.clone();
    let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        channel.clone(),
        model.clone(),
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        None,
    );
    let registry = configured_channel_map(&[ConfiguredChannel {
        display_name: "Owned speech fixture",
        alias: Some("neutral_fixture".into()),
        channel: channel.clone(),
    }]);
    let key = "speech_to_speech.neutral_fixture".to_owned();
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
    let (endpoint, media) = admitted_call_media("neutral_fixture", &owner).unwrap();
    let (from_call, mut pending) = mpsc::channel(1);
    let listener = {
        let call = call.clone();
        ::zeroclaw_spawn::spawn!(async move { call.listen(from_call).await })
    };
    while !call.registered_media_ready() {
        tokio::task::yield_now().await;
    }
    let writes = Arc::new(NeutralProviderWrites::default());
    let (events, rx) = mpsc::channel(4);
    let driver = {
        let observed = writes.clone();
        ::zeroclaw_spawn::spawn!(async move {
            call.run_registered_owned_provider(media, |generation| async move {
                let control = Arc::new(NeutralProviderControl {
                    generation: generation.clone(),
                    writes: observed,
                    hold_reply: cancel_before_write,
                });
                Ok(OwnedVoiceSession::new(rx, control, generation))
            })
            .await
        })
    };
    events.send(OwnedVoiceEvent::Ready).await.unwrap();
    events
        .send(OwnedVoiceEvent::Consult {
            id: "provider-delegation-7".into(),
            prompt: "neutral-owner-fact-932".into(),
        })
        .await
        .unwrap();
    // An ordinary supervised listener yields the exact original envelope;
    // run the existing dispatcher to completion for that one turn.
    let msg = pending.recv().await.unwrap();
    let (tx, rx) = mpsc::channel(1);
    tx.send(msg).await.unwrap();
    drop(tx);
    let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
    if cancel_before_write {
        writes.reply_started.notified().await;
        owner.cancel();
        driver.await.unwrap().unwrap();
        dispatcher.await.unwrap();
        assert!(writes.replies.lock().unwrap().is_empty());
    } else {
        dispatcher.await.unwrap();
        {
            let replies = writes.replies.lock().unwrap();
            assert_eq!(replies.len(), 1);
            assert_eq!(replies[0].0, "provider-delegation-7");
            assert!(replies[0].1.contains("response-1"));
        }
        assert!(endpoint.capture([19; 320]));
        while writes.capture.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(writes.capture.lock().unwrap().as_slice(), &[[19; 320]]);
        events
            .send(OwnedVoiceEvent::Audio(vec![17; 480]))
            .await
            .unwrap();
        events.send(OwnedVoiceEvent::TurnComplete).await.unwrap();
        loop {
            if endpoint.playback() == [17; 480] {
                break;
            }
            tokio::task::yield_now().await;
        }
        // Replayed provider-local identity after the real final reply has
        // settled must not create another ingress receipt or provider write.
        events
            .send(OwnedVoiceEvent::Consult {
                id: "provider-delegation-7".into(),
                prompt: "replayed".into(),
            })
            .await
            .unwrap();
        let error = driver.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "duplicate or excessive media delegation");
        assert!(pending.try_recv().is_err());
        assert_eq!(writes.replies.lock().unwrap().len(), 1);
    }
    listener.abort();
    assert!(listener.await.unwrap_err().is_cancelled());
    assert!(endpoint.is_closed());
    let calls = model.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(format!("{:?}", calls[0]).contains("neutral-owner-fact-932"));
}

#[tokio::test]
async fn owned_neutral_provider_uses_exact_dispatch_reply_and_rejects_replay() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(false),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_neutral_provider_call_revocation_seals_inflight_reply() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(true),
    )
    .await
    .unwrap();
}
