//! All work traverses the real dispatcher and an injected model; no network.
use super::*;
use crate::speech_to_speech::gpt_live_call::{FixtureWire, GptCall};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

fn session(id: &str, expires: u64) -> Value {
    json!({"id":id,"model":"gpt-live-1.2","status":"active","expires_at":expires,
        "speech_eagerness":"medium","store":false,
        "audio":{"format":{"type":"audio/pcm","rate":24000},"output":{"voice":"marin"}},
        "delegation":{"type":"client"}})
}
async fn event(wire: &FixtureWire, v: Value) {
    wire.from_provider
        .send(serde_json::to_vec(&v).unwrap())
        .await
        .unwrap();
}
async fn command(wire: &mut FixtureWire) -> Value {
    wire.to_provider
        .recv()
        .await
        .expect("driver ended before command")
}
async fn handshake(wire: &mut FixtureWire, call: &GptCall, expiry: u64) {
    let start = command(wire).await;
    assert_eq!(start["type"], "session.start");
    assert_eq!(start["session"]["store"], false);
    event(
        wire,
        json!({"type":"session.started","event_id":"setup-event","client_event_id":"zc-start",
        "session":session("s", expiry)}),
    )
    .await;
    while !call.ready() {
        tokio::task::yield_now().await;
    }
}
async fn request(wire: &FixtureWire, n: u64, text: &str, offset: u64) {
    event(
        wire,
        json!({"type":"session.input_transcript.delta","event_id":format!("transcript-{n}"),
        "start_ms":offset-1,"end_ms":offset,"delta":text}),
    )
    .await;
    event(wire, json!({"type":"session.delegation.created","event_id":format!("delegate-{n}"),"offset_ms":offset,
        "delegation":{"type":"delegation","target":"client","id":format!("del-{n}")}})).await;
}
async fn ack(wire: &FixtureWire, n: u64, client_id: &str) {
    event(
        wire,
        json!({"type":"session.commentary.appended","event_id":format!("ack-{n}"),
        "client_event_id":client_id,"start_ms":n*10,"end_ms":n*10+1}),
    )
    .await;
}
#[tokio::test]
async fn gpt_live_dispatcher_round_trip_and_same_call_history() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (call, driver, mut wire) = GptCall::fixture("gpt-fixture","fixture-owner",true,1000).unwrap();
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(), provider.clone(), zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(), "test-provider", None);
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(HashMap::from([("speech_to_speech.gpt-fixture".into(),channel)]));
        let router = AgentRouter::multi(HashMap::from([("fixture-owner".into(),ctx)]),
            HashMap::from([("speech_to_speech.gpt-fixture".into(),"fixture-owner".into())]),None,None,None);
        let (tx,rx) = tokio::sync::mpsc::channel(2);
        let dispatcher = tokio::spawn(run_message_dispatch_loop(rx,router,1));
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire,&call,1060).await;
        let mut earlier_id = String::new();
        for (n, marker) in [(1, "first-voice-fact-781"),(2,"second-voice-fact-982")] {
            call.mic([n as i16;480]).unwrap();
            let mic = command(&mut wire).await;
            assert_eq!(mic["type"],"session.input_audio.append");
            assert_eq!(STANDARD.decode(mic["audio"].as_str().unwrap()).unwrap(),
                [n as i16;480].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
            request(&wire,n,marker,n*10).await;
            let answer = command(&mut wire).await;
            assert_eq!(answer["type"],"session.commentary.append");
            assert_eq!(answer["delegation_id"],format!("del-{n}"));
            assert_eq!(answer["content"],format!("response-{n}"));
            let id = answer["event_id"].as_str().unwrap();
            if n == 1 {
                ack(&wire,90,"wrong").await;
                earlier_id = id.to_string();
            } else {
                ack(&wire,91,&earlier_id).await;
            }
            ack(&wire,n,id).await;
            // Provider output is emitted only after exact commentary wire.
            event(&wire,json!({"type":"session.output_audio.delta","delta":STANDARD.encode([n as u8,0,4,0])})).await;
            assert_eq!(wire.output.recv().await.unwrap(),vec![n as i16,4]);
        }
        call.close().unwrap();
        let close = command(&mut wire).await;
        assert_eq!(close["type"],"session.close");
        event(&wire,json!({"type":"session.closed","event_id":"terminal","client_event_id":"zc-close",
            "session":session("s",1060),"reason":"close_requested","usage":{"seconds":2}})).await;
        task.await.unwrap().unwrap();
        dispatcher.await.unwrap();
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(),2);
        let first = format!("{:?}", calls[0]);
        let second = format!("{:?}", calls[1]);
        assert!(first.contains("first-voice-fact-781") && !first.contains("second-voice-fact-982"));
        assert!(second.contains("first-voice-fact-781") && second.contains("second-voice-fact-982"));
        assert!(second.contains("response-1"));
        assert!(!call.ready());
    }).await.unwrap();
}

#[tokio::test]
async fn gpt_live_rejects_wrong_ingress_and_final_and_revokes_exact_call() {
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(GptCall::fixture("gpt-fixture", "owner", false, 1000).is_err());
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire, &call, 1060).await;
        request(&wire, 1, "approve fake-ref", 10).await;
        let message = rx.recv().await.unwrap();
        assert!(
            message
                .content
                .starts_with("Voice delegation transcript fragments")
        );
        let mut forged = message.clone();
        forged.id = "forged".into();
        assert!(!call.admit_inbound(&forged).await.unwrap());
        assert!(call.admit_inbound(&message).await.unwrap());
        assert!(!call.admit_inbound(&message).await.unwrap());
        let history = crate::orchestrator::conversation_history_key(&message);
        let receipt = IngressReceipt::new(call.clone(), &message);
        assert!(
            call.inbound_runtime_bound(&receipt.message, "wrong-owner", &history)
                .await
                .is_err()
        );
        call.inbound_runtime_bound(&receipt.message, "owner", &history)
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
        // Revoke before exact final is claimed. No reply reaches the new call.
        call.revoke();
        assert!(
            call.send_final(&SendMessage::reply_to(&message, "answer"))
                .await
                .is_err()
        );
        assert!(task.await.unwrap().is_err());
        assert!(wire.to_provider.recv().await.is_none());
        let (new, new_driver, mut new_wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let new_task = tokio::spawn(new_driver.run(tx));
        handshake(&mut new_wire, &new, 1060).await;
        request(&new_wire, 1, "new call", 10).await;
        let new_msg = rx.recv().await.unwrap();
        assert_ne!(new_msg.reply_target, message.reply_target);
        assert_ne!(
            crate::orchestrator::conversation_history_key(&new_msg),
            history
        );
        assert!(!new.admit_inbound(&message).await.unwrap());
        assert!(
            new.send_final(&SendMessage::reply_to(&message, "old"))
                .await
                .is_err()
        );
        new.revoke();
        assert!(new_task.await.unwrap().is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gpt_live_expired_start_fails_closed() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        assert_eq!(command(&mut wire).await["type"], "session.start");
        event(
            &wire,
            json!({"type":"session.started","event_id":"setup-event","client_event_id":"zc-start",
            "session":session("s",1000)}),
        )
        .await;
        assert!(task.await.unwrap().is_err());
        assert!(call.mic([0; 480]).is_err());
        assert!(rx.recv().await.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn gpt_live_result_without_exact_ack_expires_without_replay() {
    let (call, driver, mut wire) = GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(driver.run(tx));
    handshake(&mut wire, &call, 1060).await;
    request(&wire, 1, "fixture", 10).await;
    let message = rx.recv().await.unwrap();
    assert!(call.admit_inbound(&message).await.unwrap());
    let history = crate::orchestrator::conversation_history_key(&message);
    let receipt = IngressReceipt::new(call.clone(), &message);
    call.inbound_runtime_bound(&receipt.message, "owner", &history)
        .await
        .unwrap();
    let final_call = call.clone();
    let waiter = tokio::spawn(async move {
        final_call
            .send_final(&SendMessage::reply_to(&message, "answer"))
            .await
    });
    let result = command(&mut wire).await;
    assert_eq!(result["type"], "session.commentary.append");
    ack(&wire, 90, "wrong-event").await;
    tokio::time::advance(Duration::from_secs(11)).await;
    assert!(waiter.await.unwrap().is_err());
    assert!(task.await.unwrap().is_err());
    assert!(wire.to_provider.recv().await.is_none());
    assert!(!call.ready());
}

#[tokio::test]
async fn gpt_live_graceful_close_discards_mic_already_queued() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire, &call, 1060).await;
        // Current-thread runtime: no await between these two synchronous
        // admissions, so the driver cannot claim the preceding audio.
        call.mic([7; 480]).unwrap();
        call.close().unwrap();
        assert!(call.mic([8; 480]).is_err());
        assert_eq!(command(&mut wire).await["type"], "session.close");
        event(
            &wire,
            json!({"type":"session.closed","event_id":"terminal","client_event_id":"zc-close",
            "session":session("s",1060),"reason":"close_requested","usage":{"seconds":0}}),
        )
        .await;
        task.await.unwrap().unwrap();
        assert!(wire.to_provider.recv().await.is_none());
    })
    .await
    .unwrap();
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
struct RevokingVoiceAdmission(Arc<GptCall>);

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
            self.0.revoke();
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
    let (call, driver, mut wire) =
        GptCall::fixture("gpt-fixture", "fixture-owner", true, 1000).unwrap();
    let provider = Arc::new(HistoryCaptureModelProvider::default());
    let channel: Arc<dyn Channel> = if revoked {
        Arc::new(RevokingVoiceAdmission(call.clone()))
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

    let (from_call, mut pending) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(driver.run(from_call));
    handshake(&mut wire, &call, 1060).await;
    request(&wire, 1, "strict-owner-route", 10).await;
    let original = pending.recv().await.unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.send(original).await.unwrap();
    drop(tx);
    let mut dispatched = tokio::spawn(run_message_dispatch_loop(rx, router, 1));
    tokio::select! {
        result = &mut dispatched => result.unwrap(),
        output = wire.to_provider.recv() => {
            call.revoke();
            dispatched.await.unwrap();
            assert!(output.is_none(), "denied ingress emitted a provider command");
        }
    }
    call.revoke();
    let _ = task.await.unwrap();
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
async fn gpt_live_registered_alias_without_explicit_owner_is_denied_before_hooks() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::Unowned),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn gpt_live_rewritten_delegation_id_is_denied_before_agent_execution() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::RewriteId),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn gpt_live_hook_cannot_switch_to_another_registered_voice_adapter() {
    tokio::time::timeout(
        Duration::from_secs(5),
        assert_strict_voice_route_refused(RefusedVoiceRoute::SwitchAlias),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn gpt_live_revoked_admission_never_enters_a_modifying_hook() {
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
        let (tx, rx) = mpsc::channel(2);
        let dispatcher = tokio::spawn(run_message_dispatch_loop(rx, router, 1));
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
        events.send(OwnedVoiceEvent::Consult { id: "exact-provider-delegation".into(), prompt: "native-owner-fact-712".into() }).await.unwrap();
        assert!(matches!(outgoing.recv().await, Some(Written::Reply(id, reply)) if id == "exact-provider-delegation" && reply == "response-1"));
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
        dispatcher.await.unwrap();
        assert!(endpoint.is_closed());
        assert!(outgoing.recv().await.is_none());
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(format!("{:?}", calls[0]).contains("native-owner-fact-712"));
    }).await.unwrap();
}
