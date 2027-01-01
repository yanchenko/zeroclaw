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
    released_reply: Option<&'static str>,
    park_replacement: bool,
    replacement_entered: tokio::sync::Notify,
    replacement_release: tokio::sync::Notify,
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
            return Ok(self
                .released_reply
                .map_or_else(tool_call_payload, str::to_owned));
        }
        if self.park_replacement {
            self.replacement_entered.notify_one();
            self.replacement_release.notified().await;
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

/// Let the test release successive real wire frames only after the ordinary
/// dispatcher has bound the consult. FakeTransport still handles the wire.
struct GatedGeminiTransport {
    fake: zeroclaw_gemini_live::transport::FakeTransport,
    frames: Arc<tokio::sync::Semaphore>,
}

impl zeroclaw_gemini_live::transport::Transport for GatedGeminiTransport {
    fn send_text(
        &mut self,
        text: String,
    ) -> impl std::future::Future<
        Output = Result<(), zeroclaw_gemini_live::transport::TransportError>,
    > + Send {
        zeroclaw_gemini_live::transport::Transport::send_text(&mut self.fake, text)
    }

    async fn recv(
        &mut self,
    ) -> Option<Result<Vec<u8>, zeroclaw_gemini_live::transport::TransportError>> {
        self.frames.acquire().await.unwrap().forget();
        zeroclaw_gemini_live::transport::Transport::recv(&mut self.fake).await
    }
}

#[tokio::test]
async fn owned_gemini_cancelled_tool_id_revokes_only_its_bound_consult() {
    assert_gemini_tool_cancellation(true).await;
}

#[tokio::test]
async fn owned_gemini_unknown_tool_id_and_interruption_preserve_bound_consult() {
    assert_gemini_tool_cancellation(false).await;
}

async fn assert_gemini_tool_cancellation(exact: bool) {
    use crate::speech_to_speech::build_broker_setup;
    use base64::Engine;
    use zeroclaw_gemini_live::session::{ClientConfig, Session};
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;

    tokio::time::timeout(Duration::from_secs(10), async {
        let call =
            Arc::new(SpeechToSpeechChannel::new_owned("gemini-media", "fixture-owner").unwrap());
        let provider = Arc::new(RevokedConsultProvider {
            released_reply: (!exact).then_some("uncancelled-consult-result"),
            park_replacement: exact,
            ..Default::default()
        });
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
        fake.push_data(br#"{"serverContent":{"interrupted":true}}"#.to_vec());
        fake.push_data(serde_json::to_vec(&serde_json::json!({
            "toolCallCancellation": {"ids": ["unknown-call", if exact { "first-call" } else { "another-unknown-call" }]}
        })).unwrap());
        fake.push_data(br#"{"serverContent":{"turnComplete":true}}"#.to_vec());
        // A playable frame proves the broker has processed the preceding
        // interruption and cancellation, not merely that the wire read them.
        fake.push_data(serde_json::to_vec(&serde_json::json!({
            "serverContent": {"modelTurn": {"parts": [{"inlineData": {
                "data": base64::engine::general_purpose::STANDARD.encode([23_i16.to_le_bytes(); 480].concat())
            }}]}}
        })).unwrap());
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"next-call","args":{"prompt":"new request"}}]}}"#.to_vec());
        fake.push_data(br#"{"toolCallCancellation":{"ids":["first-call"]}}"#.to_vec());
        fake.push_data(serde_json::to_vec(&serde_json::json!({
            "serverContent": {"modelTurn": {"parts": [{"inlineData": {
                "data": base64::engine::general_purpose::STANDARD.encode([24_i16.to_le_bytes(); 480].concat())
            }}]}}
        })).unwrap());

        let sent = fake.sent.clone();
        let frames = Arc::new(tokio::sync::Semaphore::new(2));
        let transport = GatedGeminiTransport { fake, frames: frames.clone() };
        let driver = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move {
                call.run_registered_media_session(media, || Session::connect_once_with_transport(
                    ClientConfig {
                        model: Model::NativeAudio,
                        api_key: String::new(),
                        proxy: None,
                        setup: build_broker_setup(&Default::default(), "test broker"),
                        max_reconnect_attempts: Some(0),
                    },
                    transport,
                )).await
            })
        };
        provider.entered.notified().await;
        frames.add_permits(4);
        while endpoint.playback() != [23; 480] {
            assert!(!endpoint.is_closed());
            tokio::task::yield_now().await;
        }
        if exact {
            provider.dropped.notified().await;
            // Releasing a cancelled turn must not resurrect its tool request.
            provider.release.notify_one();
        } else {
            provider.release.notify_one();
            while !sent.lock().unwrap().iter().any(|f| f.contains("uncancelled-consult-result")) {
                assert!(!endpoint.is_closed());
                tokio::task::yield_now().await;
            }
        }

        if exact {
            // The same media connection accepts a new consult. Deliver a late
            // cancellation of the original ID only after the next consult is bound.
            frames.add_permits(1);
            provider.replacement_entered.notified().await;
            frames.add_permits(2);
            while endpoint.playback() != [24; 480] {
                assert!(!endpoint.is_closed());
                tokio::task::yield_now().await;
            }
            provider.replacement_release.notify_one();
            while !sent.lock().unwrap().iter().any(|f| f.contains("replacement-call-result")) {
                assert!(!endpoint.is_closed());
                tokio::task::yield_now().await;
            }
        }
        assert!(!endpoint.is_closed());
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        assert_eq!(provider.calls.load(Ordering::SeqCst), if exact { 2 } else { 1 });
        owner.cancel();
        driver.await.unwrap().unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();
    })
    .await
    .unwrap();
}

/// A real matching channel trigger waits on the decision model. The first
/// consult hangs up at that boundary; an authorized replacement still starts
/// exactly one durable run.
#[tokio::test]
async fn owned_gemini_hangup_during_sop_decision_cannot_start_a_run() {
    use crate::speech_to_speech::build_broker_setup;
    use std::collections::BTreeMap;
    use zeroclaw_api::decision::{Answer, Answers, DecisionModel, Question};
    use zeroclaw_gemini_live::session::{ClientConfig, Session};
    use zeroclaw_gemini_live::transport::FakeTransport;
    use zeroclaw_gemini_live::types::Model;
    use zeroclaw_runtime::sop::{
        Sop, SopAuditLogger, SopDecisionSpec, SopEngine, SopExecutionMode, SopPriority,
        SopRunStore, SopStep, SopTrigger, SqliteRunStore, decision::GateOnError,
        types::SopAdmissionPolicy,
    };

    #[derive(Default)]
    struct ParkedDecision {
        calls: AtomicUsize,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl DecisionModel for ParkedDecision {
        fn id(&self) -> &str {
            "channel-decision"
        }

        async fn ask(
            &self,
            _: serde_json::Value,
            questions: BTreeMap<String, Question>,
        ) -> anyhow::Result<Answers> {
            assert!(questions.contains_key("start_sop"));
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.entered.notify_one();
                self.release.notified().await;
            }
            Ok(Answers {
                model: None,
                answers: BTreeMap::from([("start_sop".into(), Answer::Noul { noul: 0.99 })]),
                usage: None,
            })
        }
    }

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
        let temp = tempfile::tempdir().unwrap();
        let store_path = temp.path().join("sop-runs.db");
        let store = Arc::new(SqliteRunStore::open(&store_path).unwrap());
        let decision = Arc::new(ParkedDecision::default());
        let mut engine = SopEngine::new(Default::default())
            .with_store(store)
            .with_decision_models(HashMap::from([(
                "channel-decision".into(),
                decision.clone() as Arc<dyn DecisionModel>,
            )]));
        engine.set_sops_for_test(vec![Sop {
            name: "voice-ingress".into(),
            description: "Starts on the configured voice alias".into(),
            version: "1.0.0".into(),
            priority: SopPriority::Normal,
            execution_mode: SopExecutionMode::Auto,
            triggers: vec![SopTrigger::Channel {
                channel: "speech_to_speech".into(),
                alias: Some("gemini-media".into()),
                condition: None,
            }],
            steps: vec![SopStep {
                number: 1,
                title: "Record the request".into(),
                body: "Record the request".into(),
                ..Default::default()
            }],
            cooldown_secs: 0,
            max_concurrent: 2,
            location: None,
            deterministic: false,
            admission_policy: SopAdmissionPolicy::Parallel,
            max_pending_approvals: 0,
            agent: None,
            decision: Some(SopDecisionSpec {
                model: "channel-decision".into(),
                gate: Some("Should this workflow start?".into()),
                gate_threshold: 0.7,
                gate_on_error: GateOnError::RunStrict,
                modes: vec![],
                mode_instructions: None,
                min_confidence: 0.7,
                part_threshold: 0.5,
            }),
        }]);
        let engine = Arc::new(Mutex::new(engine));
        let audit = Arc::new(SopAuditLogger::new(Arc::new(NoopMemory)));

        let call =
            Arc::new(SpeechToSpeechChannel::new_owned("gemini-media", "fixture-owner").unwrap());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(),
            Arc::new(HistoryCaptureModelProvider::default()),
            Default::default(),
            Default::default(),
            "test-provider",
            None,
        );
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name =
            Arc::new(HashMap::from([("speech_to_speech.gemini-media".into(), channel)]));
        inner.sop_engine = Some(engine.clone());
        inner.sop_audit = Some(audit.clone());
        let router = AgentRouter::multi(
            HashMap::from([("fixture-owner".into(), ctx)]),
            HashMap::from([("speech_to_speech.gemini-media".into(), "fixture-owner".into())]),
            Some(engine),
            Some(audit),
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
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"first-call","args":{"prompt":"first request"}}]}}"#.to_vec());
        let driver = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move {
                call.run_registered_media_session(media, || {
                    Session::connect_once_with_transport(connector_config(), fake)
                })
                .await
            })
        };

        // This notification proves the exact configured SOP matched the
        // registered wire consult and is awaiting its real decision boundary.
        decision.entered.notified().await;
        owner.cancel();
        driver.await.unwrap().unwrap();
        assert!(endpoint.is_closed());
        decision.release.notify_one();

        let next_owner = CancellationToken::new();
        let (next_endpoint, next_media) = admitted_call_media("gemini-media", &next_owner).unwrap();
        let mut next_fake = FakeTransport::new(true);
        next_fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        next_fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"next-call","args":{"prompt":"next request"}}]}}"#.to_vec());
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
        while !next_sent
            .lock()
            .unwrap()
            .iter()
            .any(|f| f.contains("response-"))
        {
            assert!(!next_endpoint.is_closed());
            tokio::task::yield_now().await;
        }
        next_owner.cancel();
        next_driver.await.unwrap().unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        dispatcher.await.unwrap();

        // Read the durable store independently, including terminal runs.
        let stored = SqliteRunStore::open(&store_path).unwrap();
        let mut runs = stored.load_active_runs().unwrap();
        runs.extend(stored.load_terminal_runs(0).unwrap());
        assert_eq!(decision.calls.load(Ordering::SeqCst), 2);
        assert_eq!(runs.len(), 1, "only the authorized replacement may start");
        assert_eq!(
            runs[0].run.trigger_event.topic.as_deref(),
            Some("speech_to_speech/gemini-media")
        );
        assert_eq!(
            runs[0].run.trigger_event.payload.as_deref(),
            Some("next request")
        );
    })
    .await
    .unwrap();
}
