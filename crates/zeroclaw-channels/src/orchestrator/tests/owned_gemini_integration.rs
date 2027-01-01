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
    fn inbound_authority_cancellation(
        &self,
        message: &ChannelMessage,
    ) -> Option<CancellationToken> {
        self.0.inbound_authority_cancellation(message)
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
        AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::new(),
            None,
            None,
            None,
        )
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
async fn ordinary_hook_cannot_redirect_to_registered_owned_speech_composite_key() {
    let ordinary = mock_channel("webhook");
    let speech: Arc<dyn Channel> =
        Arc::new(SpeechToSpeechChannel::new_owned("gemini", "voice-owner").unwrap());
    let registry = Arc::new(HashMap::from([
        ("webhook".into(), ordinary.clone()),
        ("speech_to_speech.gemini".into(), speech.clone()),
    ]));
    let ordinary_provider = Arc::new(HistoryCaptureModelProvider::default());
    let speech_provider = Arc::new(HistoryCaptureModelProvider::default());
    let hook_calls = Arc::new(AtomicUsize::new(0));
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(VoiceIngressHook {
        calls: hook_calls.clone(),
        rewrite_id: false,
        // A modifying hook can supply the exact registry key as an inbound
        // channel name, but the owned adapter requires the canonical envelope.
        target: Some(("speech_to_speech.gemini", None)),
    }));
    let mut ordinary_ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        ordinary,
        ordinary_provider.clone(),
        Default::default(),
        Default::default(),
        "ordinary-provider",
        Some(Arc::new(hooks)),
    );
    let inner = Arc::get_mut(&mut ordinary_ctx).unwrap();
    inner.agent_alias = Arc::new("ordinary-owner".into());
    inner.channels_by_name = registry.clone();
    let mut speech_ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        speech,
        speech_provider.clone(),
        Default::default(),
        Default::default(),
        "voice-provider",
        None,
    );
    let inner = Arc::get_mut(&mut speech_ctx).unwrap();
    inner.agent_alias = Arc::new("voice-owner".into());
    inner.channels_by_name = registry;
    let router = AgentRouter::multi(
        HashMap::from([
            ("ordinary-owner".into(), ordinary_ctx),
            ("voice-owner".into(), speech_ctx),
        ]),
        HashMap::from([
            ("webhook".into(), "ordinary-owner".into()),
            ("speech_to_speech.gemini".into(), "voice-owner".into()),
        ]),
        None,
        None,
        None,
    );
    let mut original = ChannelMessage::new(
        "ordinary-message",
        "owner",
        "owner",
        "ordinary input",
        "webhook",
        1,
    );
    original.explicitly_addressed = true;
    let (tx, rx) = mpsc::channel(1);
    tx.send(original).await.unwrap();
    drop(tx);
    tokio::time::timeout(
        Duration::from_secs(5),
        run_message_dispatch_loop(rx, router, 1),
    )
    .await
    .unwrap();
    assert_eq!(hook_calls.load(Ordering::SeqCst), 1);
    assert!(ordinary_provider.calls.lock().unwrap().is_empty());
    assert!(speech_provider.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn owned_gemini_media_dispatcher_relays_exact_agent_result() {
    use zeroclaw_config::providers::SpeechToSpeechProviderRef;
    use zeroclaw_gemini_live::session::Session;
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;
    let scenario = async {
        let call =
            Arc::new(SpeechToSpeechChannel::new_owned("gemini-media", "fixture-owner").unwrap());
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(),
            provider.clone(),
            zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(),
            "test-provider",
            None,
        );
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(HashMap::from([(
            "speech_to_speech.gemini-media".into(),
            channel,
        )]));
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([(
                "speech_to_speech.gemini-media".into(),
                "fixture-owner".into(),
            )]),
            None,
            None,
            None,
        );
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"fixture-call","args":{"prompt":"owner-media-fact-841"}}]}}"#.to_vec());
        let sent = fake.sent.clone();
        let config: zeroclaw_config::schema::Config = toml::from_str(
            r#"
[providers.speech_to_speech.gemini_live.other]
api_key = "wrong-fixture-key"
model = "other-model"

[providers.speech_to_speech.gemini_live.selected]
api_key = "selected-fixture-key"
model_kind = "half_cascade"
model = "gemini-3.1-flash-live-preview"
voice = "Kore"
language = "en-US"
temperature = 0.4

[providers.speech_to_speech.gemini_live.no_key]

[providers.speech_to_speech.gemini_live.blank_key]
api_key = "  "

[providers.speech_to_speech.gemini_live.Bad]
api_key = "invalid-alias-key"
"#,
        )
        .unwrap();
        let selected = SpeechToSpeechProviderRef::new("gemini_live.selected");
        let owner = tokio_util::sync::CancellationToken::new();
        let (endpoint, media) = admitted_call_media("gemini-media", &owner).unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
        let listener = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() {
            tokio::task::yield_now().await;
        }
        for invalid in [
            "gemini_live.unknown",
            "gpt_live.selected",
            "gemini_live.no_key",
            "gemini_live.blank_key",
            "gemini_live.Bad",
        ] {
            let invalid_owner = CancellationToken::new();
            let (invalid_endpoint, invalid_media) =
                admitted_call_media("gemini-media", &invalid_owner).unwrap();
            assert!(
                call.run_registered_named_gemini_with_connector(
                    invalid_media,
                    &config,
                    &SpeechToSpeechProviderRef::new(invalid),
                    "test broker",
                    |_| async { panic!("invalid named profile reached connector") },
                )
                .await
                .is_err()
            );
            assert!(invalid_endpoint.is_closed());
        }

        for scope in [
            zeroclaw_config::schema::ProxyScope::Zeroclaw,
            zeroclaw_config::schema::ProxyScope::Environment,
        ] {
            let mut proxied = config.clone();
            proxied.proxy.enabled = true;
            proxied.proxy.scope = scope;
            proxied.proxy.https_proxy = Some("http://localhost:12345".into());
            let proxy_owner = CancellationToken::new();
            let (proxy_endpoint, proxy_media) =
                admitted_call_media("gemini-media", &proxy_owner).unwrap();
            assert!(
                call.run_registered_named_gemini_with_connector(
                    proxy_media,
                    &proxied,
                    &selected,
                    "test broker",
                    |_| async { panic!("unsupported proxy reached connector") },
                )
                .await
                .is_err()
            );
            assert!(proxy_endpoint.is_closed());
        }

        let driver = ::zeroclaw_spawn::spawn!(async move {
            call.run_registered_named_gemini_with_connector(
                media,
                &config,
                &selected,
                "test broker",
                |client| {
                    assert_eq!(client.api_key, "selected-fixture-key");
                    assert!(matches!(client.model, Model::HalfCascade));
                    assert_eq!(
                        client.setup.model_id_override.as_deref(),
                        Some("gemini-3.1-flash-live-preview")
                    );
                    assert_eq!(client.setup.voice, "Kore");
                    assert_eq!(client.setup.language.as_deref(), Some("en-US"));
                    assert_eq!(client.setup.temperature, 0.4);
                    assert_eq!(
                        client
                            .setup
                            .functions
                            .iter()
                            .map(|f| f.name.as_str())
                            .collect::<Vec<_>>(),
                        ["consult_agent", "end_session"]
                    );
                    Session::connect_once_with_transport(client, fake)
                },
            )
            .await
        });
        loop {
            if sent
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("response-1"))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(endpoint.capture([19; 320]));
        let expected = zeroclaw_gemini_live::wire::build_realtime_input(&[19; 320]);
        loop {
            if sent.lock().unwrap().iter().any(|frame| frame == &expected) {
                break;
            }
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
    };
    tokio::time::timeout(Duration::from_secs(10), scenario)
        .await
        .unwrap();
}

/// The first delegated text turn is parked before it can offer a tool. A
/// second call must still use the same registered dispatcher after it ends.
#[derive(Default)]
struct RevokedConsultProvider {
    calls: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    dropped: tokio::sync::Notify,
}

struct ParkedConsult<'a>(&'a tokio::sync::Notify);

impl Drop for ParkedConsult<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl ModelProvider for RevokedConsultProvider {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("REPLY".into())
    }

    async fn chat_with_history(
        &self,
        messages: &[ChatMessage],
        model: &str,
        temperature: Option<f64>,
    ) -> anyhow::Result<String> {
        if let Some(verdict) =
            answer_reply_intent_precheck(self, messages, model, temperature).await
        {
            return verdict;
        }
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let _parked = ParkedConsult(&self.dropped);
            self.entered.notify_one();
            self.release.notified().await;
            return Ok(tool_call_payload());
        }
        Ok("replacement-call-result".into())
    }
}

impl zeroclaw_api::attribution::Attributable for RevokedConsultProvider {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        zeroclaw_api::attribution::Role::Provider(zeroclaw_api::attribution::ProviderKind::Model(
            zeroclaw_api::attribution::ModelProviderKind::Custom,
        ))
    }

    fn alias(&self) -> &str {
        "RevokedConsultProvider"
    }
}

#[tokio::test]
async fn owned_gemini_hangup_cancels_bound_consult_and_next_call_works() {
    use crate::speech_to_speech::build_broker_setup;
    use zeroclaw_gemini_live::session::{ClientConfig, Session};
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;

    fn connector_config() -> ClientConfig {
        ClientConfig {
            model: Model::NativeAudio,
            api_key: String::new(),
            proxy: None,
            setup: build_broker_setup(&Default::default(), "test broker"),
            max_reconnect_attempts: Some(0),
        }
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        let call =
            Arc::new(SpeechToSpeechChannel::new_owned("gemini-media", "fixture-owner").unwrap());
        let provider = Arc::new(RevokedConsultProvider::default());
        let executions = Arc::new(AtomicUsize::new(0));
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_observer_and_tools(
            channel.clone(),
            provider.clone(),
            Default::default(),
            Default::default(),
            "test-provider",
            None,
            Arc::new(NoopObserver),
            vec![Box::new(RecoveryCountingTool(executions.clone()))],
        );
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name =
            Arc::new(HashMap::from([("speech_to_speech.gemini-media".into(), channel)]));
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([("speech_to_speech.gemini-media".into(), "fixture-owner".into())]),
            None,
            None,
            None,
        );
        let (tx, rx) = mpsc::channel(2);
        let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
        let listener = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move { call.listen(tx).await })
        };
        while !call.registered_media_ready() {
            tokio::task::yield_now().await;
        }

        let owner = CancellationToken::new();
        let (endpoint, media) = admitted_call_media("gemini-media", &owner).unwrap();
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"first-call","args":{"prompt":"perform the operation"}}]}}"#.to_vec());
        let first_sent = fake.sent.clone();
        let driver = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move {
                call.run_registered_media_session(media, || {
                    Session::connect_once_with_transport(connector_config(), fake)
                })
                .await
            })
        };
        // The registered agent has bound the receipt and started the actual
        // provider await. Cancel through the media owner's real hangup token.
        provider.entered.notified().await;
        owner.cancel();
        provider.dropped.notified().await;
        driver.await.unwrap().unwrap();
        assert!(endpoint.is_closed());
        // No late tool response is possible once the original provider
        // future is dropped; releasing its gate cannot resurrect the turn.
        provider.release.notify_one();
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        assert!(!first_sent.lock().unwrap().iter().any(|frame| frame.contains("replacement-call-result")));

        let next_owner = CancellationToken::new();
        let (next_endpoint, next_media) = admitted_call_media("gemini-media", &next_owner).unwrap();
        let mut next_fake = FakeTransport::new(true);
        next_fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        next_fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"next-call","args":{"prompt":"new call"}}]}}"#.to_vec());
        let next_sent = next_fake.sent.clone();
        let next_driver = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move {
                call.run_registered_media_session(next_media, || {
                    Session::connect_once_with_transport(connector_config(), next_fake)
                })
                .await
            })
        };
        while !next_sent.lock().unwrap().iter().any(|frame| frame.contains("replacement-call-result")) {
            tokio::task::yield_now().await;
        }
        next_owner.cancel();
        next_driver.await.unwrap().unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();
        assert!(next_endpoint.is_closed());
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    })
    .await
    .unwrap();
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

#[derive(Clone, Copy)]
enum NeutralScenario {
    Replay,
    CallerHangupDuringReply,
    ProviderExpiryDuringConsult,
}

async fn neutral_provider_real_dispatch(scenario: NeutralScenario) {
    let cancel_before_write = matches!(scenario, NeutralScenario::CallerHangupDuringReply);
    let provider_failure = matches!(scenario, NeutralScenario::ProviderExpiryDuringConsult);
    use crate::speech_to_speech::owned_provider::{
        OwnedVoiceEvent, OwnedVoiceSession, OwnedVoiceTerminal,
    };
    let call =
        Arc::new(SpeechToSpeechChannel::new_owned("neutral_fixture", "fixture-owner").unwrap());
    let model = Arc::new(HistoryCaptureModelProvider::default());
    let parked = Arc::new(RevokedConsultProvider::default());
    let agent_provider: Arc<dyn ModelProvider> = if provider_failure {
        parked.clone()
    } else {
        model.clone()
    };
    let channel: Arc<dyn Channel> = call.clone();
    let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        channel.clone(),
        agent_provider,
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
    let (terminal_tx, terminal_rx) = tokio::sync::oneshot::channel();
    let driver = {
        let observed = writes.clone();
        ::zeroclaw_spawn::spawn!(async move {
            call.run_registered_owned_provider(media, |generation| async move {
                let control = Arc::new(NeutralProviderControl {
                    generation: generation.clone(),
                    writes: observed,
                    hold_reply: cancel_before_write,
                });
                let session = OwnedVoiceSession::new(rx, control, generation.clone());
                terminal_tx
                    .send((session.terminal_status(), generation))
                    .unwrap();
                Ok(session)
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
    let (terminal, generation) = terminal_rx.await.unwrap();
    if provider_failure {
        // The actual dispatcher has bound the receipt and is blocked in its
        // main-agent request. The provider expires first, then seals its
        // generation exactly as a real transport must.
        parked.entered.notified().await;
        assert!(!generation.is_cancelled());
        terminal
            .set(OwnedVoiceTerminal::Failed("session_expired"))
            .unwrap();
        generation.cancel();
        let error = driver.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "media provider failed: session_expired");
        parked.dropped.notified().await;
        parked.release.notify_one();
        dispatcher.await.unwrap();
        assert!(writes.replies.lock().unwrap().is_empty());
    } else if cancel_before_write {
        writes.reply_started.notified().await;
        owner.cancel();
        driver.await.unwrap().unwrap();
        assert!(terminal.get().is_none());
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
    if provider_failure {
        assert_eq!(parked.calls.load(Ordering::SeqCst), 1);
    } else {
        let calls = model.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(format!("{:?}", calls[0]).contains("neutral-owner-fact-932"));
    }
}

#[tokio::test]
async fn owned_neutral_provider_uses_exact_dispatch_reply_and_rejects_replay() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::Replay),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_neutral_provider_call_revocation_seals_inflight_reply() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::CallerHangupDuringReply),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_neutral_provider_expiry_revokes_inflight_consult_and_preserves_failure() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::ProviderExpiryDuringConsult),
    )
    .await
    .unwrap();
}
