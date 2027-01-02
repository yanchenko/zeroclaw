//! Shared dispatcher tests with real listener, SQLite and epoch-bound synthetic native transport.
use super::*;
use crate::telegram_account::{
    AccountDraftAction, AccountEnrollment, AccountGroupAnchor, AccountGroupKind,
    AccountGroupTarget, AccountGroupTopic, ChatId, DeferredMediaDescriptor, NativeIdentityEpoch,
    OutboundMedia, SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};
use std::sync::Mutex as StdMutex;
use std::time::{SystemTime, UNIX_EPOCH};
const ALIAS: &str = "private";
const KIND: &str = "telegram_account";

type NativeHandoffPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<bool>,
);

struct AccountFixture {
    channel: Arc<TelegramAccountChannel>,
    sends: Arc<StdMutex<Vec<String>>>,
    delivered_documents: Arc<StdMutex<Vec<zeroclaw_api::media::MediaAttachment>>>,
    draft_actions: Arc<StdMutex<Vec<AccountDraftAction>>>,
    preview_delivered: Arc<tokio::sync::Notify>,
    control_delivered: Arc<tokio::sync::Notify>,
    reject_next_draft_create: Arc<std::sync::atomic::AtomicBool>,
    pause_next_handoff: Arc<StdMutex<Option<NativeHandoffPause>>>,
    epoch: NativeIdentityEpoch,
    registration: NativeAccountRegistration,
    incoming: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<ChannelMessage>>,
}
impl std::ops::Deref for AccountFixture {
    type Target = TelegramAccountChannel;
    fn deref(&self) -> &Self::Target {
        &self.channel
    }
}
impl Drop for AccountFixture {
    fn drop(&mut self) {
        self.channel.seal_native_transport();
    }
}
fn wall() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
async fn wait_for_next_native_date(cutoff: u64) {
    // Native Telegram dates resolve to seconds; never manufacture a future message.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while wall() <= cutoff {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}
impl AccountFixture {
    async fn open(db: &std::path::Path) -> Self {
        Self::open_with_stream_mode(db, zeroclaw_config::schema::StreamMode::Off).await
    }
    async fn open_with_stream_mode(
        db: &std::path::Path,
        stream_mode: zeroclaw_config::schema::StreamMode,
    ) -> Self {
        Self::open_with_live_config(db, stream_mode, None).await
    }

    async fn open_with_live_config(
        db: &std::path::Path,
        stream_mode: zeroclaw_config::schema::StreamMode,
        live: Option<zeroclaw_config::live::LiveConfigHandle>,
    ) -> Self {
        let configured_trusted_users = live.is_some();
        let (channel, mut outbound) = TelegramAccountChannel::open_with_tts_and_stream_mode(
            ALIAS.into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            db.to_owned(),
            live.map(|handle| ("test-agent".into(), handle)),
            stream_mode,
        )
        .await
        .unwrap();

        let ticket = channel.begin_authorization().await.unwrap();
        let epoch = channel
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let channel = Arc::new(channel);
        let registration = NativeAccountRegistration::new(channel.clone(), "test-agent".into())
            .await
            .unwrap();
        let weak = Arc::downgrade(&channel);
        let sends = Arc::new(StdMutex::new(Vec::new()));
        let sink = sends.clone();
        let delivered_documents = Arc::new(StdMutex::new(Vec::new()));
        let documents = delivered_documents.clone();
        let draft_actions = Arc::new(StdMutex::new(Vec::new()));
        let actions = draft_actions.clone();
        let preview_delivered = Arc::new(tokio::sync::Notify::new());
        let preview = preview_delivered.clone();
        let control_delivered = Arc::new(tokio::sync::Notify::new());
        let approval = control_delivered.clone();
        let reject_next_draft_create = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reject_create = reject_next_draft_create.clone();
        let pause_next_handoff: Arc<StdMutex<Option<NativeHandoffPause>>> =
            Arc::new(StdMutex::new(None));
        let pauses = pause_next_handoff.clone();
        ::zeroclaw_spawn::spawn!(async move {
            while let Some(offer) = outbound.recv().await {
                let Some(channel) = weak.upgrade() else {
                    break;
                };
                if let Ok(mut command) = channel.claim_outbound_for(epoch, offer).await {
                    assert!(
                        command.chat_id().get() == 42
                            || (configured_trusted_users
                                && (command.is_trusted_private_text()
                                    || command.is_trusted_group_text()))
                    );
                    if command.draft_action() == Some(AccountDraftAction::Create)
                        && reject_create.swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        assert_eq!(
                            channel
                                .complete_native_claim(epoch, command, SubmissionOutcome::Rejected)
                                .await
                                .unwrap(),
                            SubmissionOutcome::Rejected
                        );
                        continue;
                    }
                    if channel.validate_native_claim(epoch, &command).await.is_ok() {
                        let pause = pauses.lock().unwrap().take();
                        let finish = if let Some((reached, release, finish)) = pause {
                            reached.send(()).unwrap();
                            release.await.unwrap();
                            Some(finish)
                        } else {
                            None
                        };
                        let offered = if let Some(anchor) = command.group_anchor() {
                            assert!(command.begin_native_handoff().is_err());
                            command.begin_native_group_handoff(anchor, Instant::now())
                        } else {
                            command.begin_native_handoff()
                        };
                        if offered.is_err() {
                            channel
                                .complete_native_claim(epoch, command, SubmissionOutcome::Rejected)
                                .await
                                .unwrap();
                            if let Some(finish) = finish {
                                finish.send(false).unwrap();
                            }
                            continue;
                        }
                        if let Some(finish) = finish {
                            finish.send(true).unwrap();
                        }
                        assert!(
                            channel
                                .validate_native_claim(epoch, &command)
                                .await
                                .is_err()
                        );
                        // Synthetic final native success, never a local ACK.
                        sink.lock().unwrap().push(command.text().to_owned());
                        if let Some(OutboundMedia::Document(document)) = command.take_media() {
                            documents.lock().unwrap().push(document);
                        }
                        let action = command.draft_action();
                        let control_prompt = command.is_control_prompt();
                        if let Some(action) = action {
                            actions.lock().unwrap().push(action);
                        }
                        channel
                            .complete_native_claim_with_server_id(
                                epoch,
                                command,
                                SubmissionOutcome::Delivered,
                                (action == Some(AccountDraftAction::Create)).then_some(456),
                            )
                            .await
                            .unwrap();
                        if control_prompt {
                            approval.notify_one();
                        }
                        if matches!(
                            action,
                            Some(AccountDraftAction::Edit {
                                finalize: false,
                                ..
                            })
                        ) {
                            preview.notify_one();
                        }
                    }
                }
            }
        });
        let (tx, incoming) = tokio::sync::mpsc::channel(8);
        let worker = channel.clone();
        ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
        let f = Self {
            channel,
            sends,
            delivered_documents,
            draft_actions,
            preview_delivered,
            control_delivered,
            reject_next_draft_create,
            pause_next_handoff,
            epoch,
            registration,
            incoming: tokio::sync::Mutex::new(incoming),
        };
        f.grant().await;
        f
    }
    async fn grant(&self) {
        let ticket = self.channel.prepare_native_chat_consent().await.unwrap();
        self.channel
            .grant_native_chat_consent(ticket)
            .await
            .unwrap();
        wait_for_next_native_date(wall()).await;
    }
    async fn candidate(&self, key: u64, body: &str) -> anyhow::Result<ChannelMessage> {
        self.private_candidate(42, key, body).await
    }

    async fn private_candidate(
        &self,
        peer: u64,
        key: u64,
        body: &str,
    ) -> anyhow::Result<ChannelMessage> {
        self.submit_private_text(peer, key, peer, body).await?;
        Ok(tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.incoming.lock().await.recv(),
        )
        .await?
        .unwrap())
    }

    async fn submit_owner_text(&self, key: u64, sender: u64, body: &str) -> anyhow::Result<()> {
        self.submit_private_text(42, key, sender, body).await
    }

    async fn submit_private_text(
        &self,
        peer: u64,
        key: u64,
        sender: u64,
        body: &str,
    ) -> anyhow::Result<()> {
        let now = wall();
        let channel = self.channel.clone();
        let epoch = self.epoch;
        let receipt = std::thread::spawn(move || {
            let window = channel
                .begin_selective_receive_for(epoch)?
                .select_private_peer(peer, peer)?;
            channel.capture_selective_receive(window, key, now)
        })
        .join()
        .unwrap()?;
        self.channel
            .submit_selective_text(
                receipt,
                TextUpdate {
                    chat_id: ChatId::from_private(peer).unwrap(),
                    sender_id: sender,
                    message_id: key,
                    sent_at_secs: now,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: body.into(),
                },
            )
            .await
    }
    async fn group_candidate(
        &self,
        chat: i64,
        topic: i32,
        sender: u64,
        message_id: u64,
        body: &str,
    ) -> anyhow::Result<ChannelMessage> {
        // Real receipt actor and configuration; native membership evidence
        // is supplied by this transport fixture, not claimed as a live probe.
        let anchor = AccountGroupAnchor {
            target: AccountGroupTarget::new(
                ChatId::new(chat).unwrap(),
                Some(AccountGroupTopic::Forum(topic)),
            )
            .unwrap(),
            sender_id: sender,
            message_id,
            sent_at_secs: wall(),
        };
        let channel = self.channel.clone();
        let epoch = self.epoch;
        let receipt = std::thread::spawn(move || {
            let window = channel.begin_selective_receive_for(epoch)?;
            let ticket = channel.begin_native_group_verification(window, anchor)?;
            channel.finish_native_group_verification(
                ticket,
                AccountGroupKind::Super(123),
                Instant::now(),
            )
        })
        .join()
        .unwrap()?;
        self.channel
            .submit_selective_text(
                receipt,
                TextUpdate {
                    chat_id: anchor.target.chat_id(),
                    sender_id: sender,
                    message_id,
                    sent_at_secs: anchor.sent_at_secs,
                    ordinary_private_human: false,
                    safe_unforwarded_non_ephemeral: true,
                    body: body.into(),
                },
            )
            .await?;
        Ok(
            tokio::time::timeout(Duration::from_secs(2), self.incoming.lock().await.recv())
                .await?
                .unwrap(),
        )
    }

    async fn photo_candidate(
        &self,
        key: u64,
        caption: &str,
        descriptor: DeferredMediaDescriptor,
    ) -> anyhow::Result<ChannelMessage> {
        self.media_candidate(key, caption, descriptor).await
    }
    async fn media_candidate(
        &self,
        key: u64,
        caption: &str,
        descriptor: DeferredMediaDescriptor,
    ) -> anyhow::Result<ChannelMessage> {
        let now = wall();
        let channel = self.channel.clone();
        let epoch = self.epoch;
        let receipt = std::thread::spawn(move || {
            let window = channel.begin_selective_receive_for(epoch)?;
            channel.capture_selective_media(window, key, now, descriptor.kind())
        })
        .join()
        .unwrap()?;
        self.channel
            .submit_selective_media(receipt, descriptor, caption.into())
            .await?;
        Ok(
            tokio::time::timeout(Duration::from_secs(2), self.incoming.lock().await.recv())
                .await?
                .unwrap(),
        )
    }
    async fn revoke(&self) {
        self.channel.revoke_native_chat_consent().await.unwrap();
    }
    fn sent_count(&self) -> usize {
        self.sends.lock().unwrap().len()
    }
}
async fn context(
    f: Arc<AccountFixture>,
    observer: Arc<RecordingObserver>,
    hooks: Option<Arc<zeroclaw_runtime::hooks::HookRunner>>,
) -> Arc<ChannelRuntimeContext> {
    context_with_provider(f, observer, hooks, Arc::new(DummyModelProvider)).await
}
async fn context_with_provider(
    f: Arc<AccountFixture>,
    observer: Arc<RecordingObserver>,
    hooks: Option<Arc<zeroclaw_runtime::hooks::HookRunner>>,
    provider: Arc<dyn ModelProvider>,
) -> Arc<ChannelRuntimeContext> {
    let ctx = test_runtime_ctx_with_observer(
        f.channel.clone(),
        provider,
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        hooks,
        observer,
    );
    bind_context(&f, ctx).await
}

async fn bind_context(
    f: &AccountFixture,
    mut ctx: Arc<ChannelRuntimeContext>,
) -> Arc<ChannelRuntimeContext> {
    let channel: Arc<dyn Channel> = f.channel.clone();
    // Actual exact composite registration in the dispatcher fixture. The
    // private route guard rejects misses/fallbacks; no production factory yet.
    let key = format!("{KIND}.{ALIAS}");
    let mut configured = Vec::new();
    f.registration.append(&mut configured).unwrap();
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(configured_channel_map(&configured));
    assert!(Arc::ptr_eq(
        ctx.channels_by_name.get(&key).unwrap(),
        &channel
    ));
    let mut owners = HashMap::new();
    f.registration
        .bind(
            &HashMap::from([(ctx.agent_alias.to_string(), ctx.clone())]),
            &mut owners,
        )
        .await
        .unwrap();
    assert_eq!(owners.get(&key), Some(ctx.agent_alias.as_ref()));
    #[cfg(feature = "channel-speech-to-speech")]
    if f.registration.has_voice_route() {
        assert_eq!(
            owners.get(&format!("telegram_account_voice.{ALIAS}")),
            Some(ctx.agent_alias.as_ref())
        );
    }
    ctx
}

async fn dispatch(ctx: Arc<ChannelRuntimeContext>, msgs: Vec<ChannelMessage>) {
    let key = format!("{KIND}.{ALIAS}");
    let agent = ctx.agent_alias.to_string();
    let router = AgentRouter::multi(
        HashMap::from([(agent.clone(), ctx)]),
        HashMap::from([(key, agent)]),
        None,
        None,
        None,
    );
    let (tx, rx) = tokio::sync::mpsc::channel(msgs.len().max(1));
    for msg in msgs {
        tx.send(msg).await.unwrap();
    }
    drop(tx);
    run_message_dispatch_loop(rx, router, 1).await;
}

#[tokio::test]
async fn telegram_account_dispatch_tool_followup_keeps_private_final_reply() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let mut ctx = context_with_provider(
        f.clone(),
        observer.clone(),
        None,
        Arc::new(ToolCallingModelProvider),
    )
    .await;
    let inner = Arc::get_mut(&mut ctx).unwrap();
    inner.tools_registry = Arc::new(
        zeroclaw_runtime::tools::scoped::ScopedToolRegistry::from_raw_for_test(vec![Box::new(
            MockPriceTool,
        )]),
    );
    inner.autonomy_level = AutonomyLevel::Full;
    inner.security = Arc::new(SecurityPolicy {
        autonomy: AutonomyLevel::Full,
        ..Default::default()
    });
    inner.approval_manager = Arc::new(ApprovalManager::for_non_interactive(
        &zeroclaw_config::schema::RiskProfileConfig {
            level: AutonomyLevel::Full,
            auto_approve: vec!["mock_price".into()],
            ..Default::default()
        },
    ));
    inner.show_tool_calls = false;
    let msg = f.candidate(7, "What is the BTC price?").await.unwrap();
    assert!(msg.thread_ts.is_none());
    dispatch(ctx, vec![msg]).await;
    {
        let events = observer.events.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ObserverEvent::ToolCallStart { tool, .. } if tool == "mock_price"))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ObserverEvent::ToolCall { tool, success: true, .. } if tool == "mock_price"))
                .count(),
            1
        );
    }
    {
        let sends = f.sends.lock().unwrap();
        assert_eq!(sends.len(), 1);
        assert!(sends[0].contains("BTC is currently around"));
    }
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_explicit_reaction_tool_is_owner_and_ingress_scoped() {
    use zeroclaw_api::{ingress::IngressContext, tool::Tool};
    use zeroclaw_tools::reaction::ReactionTool;

    for revoke_after_handoff in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let mut native = f.take_native_reaction_receiver().await.unwrap();
        let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
        let key = f.registration.key();
        let msg = f.candidate(23, "please add a reaction").await.unwrap();
        assert!(f.admit_inbound(&msg).await.unwrap());
        let receipt = IngressReceipt::new(f.channel.clone(), &msg);
        let history = runtime_conversation_history_key(&ctx, &f.registration.projection);
        f.inbound_runtime_bound(&receipt.message, ctx.agent_alias.as_str(), &history)
            .await
            .unwrap();
        let ingress = channel_ingress_context(&msg);
        let tool_for = |agent: &str| {
            let map = Arc::new(parking_lot::RwLock::new(HashMap::new()));
            populate_owner_scoped_tool_channels(
                &mut map.write(),
                &ctx.channels_by_name,
                Some(&f.registration),
                agent,
            );
            ReactionTool::new(
                Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
                map,
            )
        };
        let owner = Arc::new(tool_for(&f.registration.agent));
        let other = tool_for("other-agent");
        let args = serde_json::json!({"channel":key, "channel_id":"42", "message_id":msg.id, "emoji":"👍"});

        // A different agent has no native handle even when given the live
        // private receipt ID. The exact task-local ingress is required even
        // on the owner's own tool handle, and nested turns cannot inherit it.
        assert!(
            !zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(Some(ingress.clone()), other.execute(args.clone()))
                .await
                .unwrap()
                .success
        );
        assert!(!owner.execute(args.clone()).await.unwrap().success);
        let mut foreign = ingress.clone();
        foreign.sender = Some("99".into());
        assert!(
            !zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(Some(foreign), owner.execute(args.clone()))
                .await
                .unwrap()
                .success
        );
        let mut foreign_route = ingress.clone();
        foreign_route.transport = zeroclaw_api::ingress::Transport::Channel {
            kind: "telegram".into(),
            alias: "private".into(),
        };
        assert!(
            !zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(Some(foreign_route), owner.execute(args.clone()))
                .await
                .unwrap()
                .success
        );
        assert!(
            !zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(
                    Some(IngressContext::derived_from(&ingress)),
                    owner.execute(args.clone())
                )
                .await
                .unwrap()
                .success
        );
        assert!(native.try_recv().is_err());

        let waiter = ::zeroclaw_spawn::spawn!(async move {
            zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(Some(ingress), owner.execute(args))
                .await
                .unwrap()
        });
        let mut offer = tokio::time::timeout(std::time::Duration::from_secs(2), native.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(offer.target(), (42, 23));
        f.validate_native_reaction(f.epoch, &offer).await.unwrap();
        f.authorize_native_reaction(f.epoch, &mut offer)
            .await
            .unwrap();
        if revoke_after_handoff {
            f.revoke().await;
            let ticket = f.prepare_native_chat_consent().await.unwrap();
            f.grant_native_chat_consent(ticket).await.unwrap();
        }
        assert!(!offer.cancelled_or_expired());
        // Terminal native success is deliberately synthetic; the actual tool,
        // registry, ingress and receipt path must still reject old authority.
        f.complete_native_reaction(f.epoch, offer, true).await;
        assert_eq!(waiter.await.unwrap().success, !revoke_after_handoff);
        if !revoke_after_handoff {
            f.inbound_returned(&receipt.message).await.unwrap();
        }
        assert!(native.try_recv().is_err());
        f.close().await.unwrap();
    }
}

struct AccountApprovalModel(AtomicUsize);
impl zeroclaw_api::attribution::Attributable for AccountApprovalModel {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "account-approval-fixture"
    }
}
#[async_trait::async_trait]
impl ModelProvider for AccountApprovalModel {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("done".into())
    }
    fn capabilities(&self) -> zeroclaw_api::model_provider::ProviderCapabilities {
        zeroclaw_api::model_provider::ProviderCapabilities {
            native_tool_calling: true,
            ..Default::default()
        }
    }
    fn supports_streaming(&self) -> bool {
        true
    }
    fn supports_streaming_tool_events(&self) -> bool {
        true
    }

    async fn chat(
        &self,
        _: zeroclaw_providers::ChatRequest<'_>,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<zeroclaw_providers::ChatResponse> {
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        Ok(zeroclaw_providers::ChatResponse {
            text: if first {
                None
            } else {
                Some("finished approved turn".into())
            },
            tool_calls: if first {
                vec![approval_tool_call()]
            } else {
                vec![]
            },
            usage: None,
            reasoning_content: None,
        })
    }
    fn stream_chat(
        &self,
        _: zeroclaw_api::model_provider::ChatRequest<'_>,
        _: &str,
        _: Option<f64>,
        _: zeroclaw_api::model_provider::StreamOptions,
    ) -> futures_util::stream::BoxStream<
        'static,
        zeroclaw_api::model_provider::StreamResult<zeroclaw_api::model_provider::StreamEvent>,
    > {
        use futures_util::StreamExt as _;
        use zeroclaw_api::model_provider::{StreamChunk, StreamEvent};
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        futures_util::stream::iter([
            Ok(if first {
                StreamEvent::ToolCall(approval_tool_call())
            } else {
                StreamEvent::TextDelta(StreamChunk::delta("finished approved turn"))
            }),
            Ok(StreamEvent::Final),
        ])
        .boxed()
    }
}
fn approval_tool_call() -> zeroclaw_providers::ToolCall {
    zeroclaw_providers::ToolCall {
        id: "account-approval-1".into(),
        name: "shell".into(),
        arguments: r#"{"command":"pwd"}"#.into(),
        extra_content: None,
    }
}

struct ApprovedShellProbe(Arc<AtomicUsize>);
impl zeroclaw_api::attribution::Attributable for ApprovedShellProbe {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        NamedMockTool("shell").role()
    }
    fn alias(&self) -> &str {
        "shell"
    }
}
#[async_trait::async_trait]
impl Tool for ApprovedShellProbe {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "observe approved shell invocation without executing a command"
    }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object","properties":{"command":{"type":"string"}}})
    }
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        assert_eq!(args["approved"], true);
        self.0.fetch_add(1, Ordering::SeqCst);
        NamedMockTool("shell").execute(args).await
    }
}

#[tokio::test]
async fn telegram_account_bound_tool_approval_reaches_model_tool_once_in_final_and_partial_modes() {
    for (partial, configured_backchannel) in [(false, false), (true, false), (false, true)] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(
            AccountFixture::open_with_stream_mode(
                &dir.path().join("receipts.sqlite"),
                if partial {
                    zeroclaw_config::schema::StreamMode::Partial
                } else {
                    zeroclaw_config::schema::StreamMode::Off
                },
            )
            .await,
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let model = Arc::new(AccountApprovalModel(AtomicUsize::new(0)));
        let mut agent_cfg = zeroclaw_config::schema::AliasedAgentConfig::default();
        agent_cfg.precheck.enabled = false;
        let risk = zeroclaw_config::schema::RiskProfileConfig {
            level: AutonomyLevel::Supervised,
            always_ask: vec!["shell".into()],
            approval_route: configured_backchannel.then(|| {
                zeroclaw_config::autonomy::ApprovalRoute {
                    approver_channel: format!("{KIND}.{ALIAS}"),
                    approver_recipient: Some("42".into()),
                    ..Default::default()
                }
            }),
            ..Default::default()
        };
        agent_cfg.risk_profile = "approval-fixture".into();
        let mut config = zeroclaw_config::schema::Config::default();
        config.agents.insert("test-agent".into(), agent_cfg.clone());
        config
            .risk_profiles
            .insert("approval-fixture".into(), risk.clone());
        let mut ctx = test_runtime_ctx_with_observer_and_tools(
            f.channel.clone(),
            model,
            config,
            agent_cfg,
            "test-provider",
            None,
            Arc::new(NoopObserver),
            vec![Box::new(ApprovedShellProbe(calls.clone()))],
        );
        Arc::get_mut(&mut ctx).unwrap().approval_manager =
            Arc::new(channel_approval_manager(&risk));
        let ctx = bind_context(&f, ctx).await;
        let msg = f.candidate(7, "show the working directory").await.unwrap();
        let dispatch = dispatch(ctx, vec![msg]);
        if configured_backchannel {
            // An exact same owner alias/recipient chosen as an explicit route
            // is still not the initiating channel receipt wrapper.
            tokio::time::timeout(Duration::from_secs(8), dispatch)
                .await
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(
                !f.sends
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|text| text.contains("zc-approval-"))
            );
            continue;
        }
        let respond = async {
            f.control_delivered.notified().await;
            let prompt = f
                .sends
                .lock()
                .unwrap()
                .iter()
                .find(|text| text.contains("zc-approval-"))
                .unwrap()
                .clone();
            let nonce = prompt.split('[').nth(1).unwrap().split(']').next().unwrap();
            assert!(nonce.starts_with("zc-approval-"));
            assert!(prompt.contains(&format!("{nonce} yes")));
            assert!(!prompt.contains(&format!("{nonce} always")));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(
                f.submit_owner_text(8, 99, &format!("{nonce} yes"))
                    .await
                    .is_err()
            );
            f.submit_owner_text(9, 42, "zc-approval-unknown yes")
                .await
                .unwrap();
            f.submit_owner_text(10, 42, &format!("{nonce} always"))
                .await
                .unwrap();
            f.submit_owner_text(11, 42, &format!("{nonce} yes extra"))
                .await
                .unwrap();
            if !partial {
                // The actual owner token inside an inbound photo caption is
                // ordinary caption text. It cannot answer a parked approval.
                let bytes = crate::util::jpeg_test_header(0xc0, 16, 16, false);
                let descriptor = DeferredMediaDescriptor::photo(
                    17,
                    bytes.len() as i64,
                    bytes.len() as i64,
                    16,
                    16,
                )
                .unwrap();
                let caption = format!("{nonce} yes");
                let received = f.photo_candidate(14, &caption, descriptor).await.unwrap();
                assert_eq!(received.content, caption);
            }
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            f.submit_owner_text(12, 42, &format!("{nonce} yes"))
                .await
                .unwrap();
            // Replay of the same native receipt or the same retired nonce cannot
            // enter history or trigger another execution.
            f.submit_owner_text(12, 42, &format!("{nonce} yes"))
                .await
                .unwrap();
            f.submit_owner_text(13, 42, &format!("{nonce} yes"))
                .await
                .unwrap();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(dispatch, respond);
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(f.incoming.lock().await.try_recv().is_err());
        let sends = f.sends.lock().unwrap();
        let actions = f.draft_actions.lock().unwrap();
        assert_eq!(
            sends.last().map(String::as_str),
            Some("finished approved turn"),
            "partial={partial}, actual native sends={sends:?}, draft actions={actions:?}"
        );
        assert!(!f.native_transport_is_sealed());
        if partial {
            // All visible responses other than the approval prompt belong
            // to the single native message created for this exact receipt.
            assert_eq!(sends.len(), actions.len() + 1);
            assert_eq!(actions.first(), Some(&AccountDraftAction::Create));
            assert!(actions[1..].iter().all(|action| matches!(
                action,
                AccountDraftAction::Edit {
                    message_id: 456,
                    ..
                }
            )));
        } else {
            // One out-of-band prompt followed by the ordinary final send.
            assert_eq!(sends.len(), 2);
            assert!(actions.is_empty());
        }
    }
}

struct AccountQuestionModel {
    calls: AtomicUsize,
    args: serde_json::Value,
    outcome: String,
}
impl zeroclaw_api::attribution::Attributable for AccountQuestionModel {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "account-question-fixture"
    }
}
#[async_trait::async_trait]
impl ModelProvider for AccountQuestionModel {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        anyhow::bail!("question fixture needs native tool calling")
    }
    fn capabilities(&self) -> zeroclaw_api::model_provider::ProviderCapabilities {
        zeroclaw_api::model_provider::ProviderCapabilities {
            native_tool_calling: true,
            ..Default::default()
        }
    }
    async fn chat(
        &self,
        request: zeroclaw_providers::ChatRequest<'_>,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<zeroclaw_providers::ChatResponse> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        if !first {
            assert!(
                request.messages.iter().any(|message| {
                    (message.role == "tool" || message.content.starts_with("[Tool results]"))
                        && if self.outcome == "2" {
                            serde_json::from_str::<serde_json::Value>(&message.content)
                                .ok()
                                .and_then(|value| {
                                    value
                                        .get("content")
                                        .and_then(|content| content.as_str())
                                        .map(str::to_owned)
                                })
                                .is_some_and(|content| content == "2")
                        } else {
                            message.content.contains(&self.outcome)
                        }
                }),
                "missing question tool outcome in provider request: {:?}",
                request.messages
            );
        }
        Ok(zeroclaw_providers::ChatResponse {
            text: (!first).then(|| "finished question turn".into()),
            tool_calls: if first {
                vec![zeroclaw_providers::ToolCall {
                    id: "account-question-1".into(),
                    name: "ask_user".into(),
                    arguments: self.args.to_string(),
                    extra_content: None,
                }]
            } else {
                vec![]
            },
            usage: None,
            reasoning_content: None,
        })
    }
}

#[tokio::test]
async fn telegram_account_bound_ask_user_reaches_model_with_choice_free_text_and_dismissal() {
    use zeroclaw_tools::ask_user::AskUserTool;
    for (action, outcome, choices) in [
        (
            "choose 2",
            "second option",
            vec!["first option", "second option"],
        ),
        ("answer 2", "2", vec![]),
        ("dismiss", "DISMISSED", vec!["first option"]),
    ] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let map = Arc::new(parking_lot::RwLock::new(HashMap::from([(
            f.registration.key(),
            f.channel.clone() as Arc<dyn Channel>,
        )])));
        let tool = AskUserTool::new(
            Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
            map,
        );
        let model = Arc::new(AccountQuestionModel {
            calls: AtomicUsize::new(0),
            args: serde_json::json!({"question":"Which option?", "choices":choices, "timeout_secs":10}),
            outcome: outcome.to_owned(),
        });
        let mut agent_cfg = zeroclaw_config::schema::AliasedAgentConfig::default();
        agent_cfg.precheck.enabled = false;
        let mut config = zeroclaw_config::schema::Config::default();
        config.agents.insert("test-agent".into(), agent_cfg.clone());
        let ctx = bind_context(
            &f,
            test_runtime_ctx_with_observer_and_tools(
                f.channel.clone(),
                model.clone(),
                config,
                agent_cfg,
                "test-provider",
                None,
                Arc::new(NoopObserver),
                vec![Box::new(tool)],
            ),
        )
        .await;
        let msg = f.candidate(7, "ask me a question").await.unwrap();
        let respond = async {
            f.control_delivered.notified().await;
            let prompt = f
                .sends
                .lock()
                .unwrap()
                .iter()
                .find(|text| text.contains("zc-question-"))
                .unwrap()
                .clone();
            let nonce = prompt.split('[').nth(1).unwrap().split(']').next().unwrap();
            assert!(nonce.starts_with("zc-question-"));
            assert!(prompt.contains(&format!(
                "{nonce} {action_prefix}",
                action_prefix = action.split(' ').next().unwrap()
            )));
            assert!(
                f.submit_owner_text(8, 99, &format!("{nonce} {action}"))
                    .await
                    .is_err()
            );
            f.submit_owner_text(9, 42, "ZC-QUESTION-stale dismiss")
                .await
                .unwrap();
            f.submit_owner_text(10, 42, &format!("{nonce} choose 99"))
                .await
                .unwrap();
            f.submit_owner_text(11, 42, &format!("{nonce} answer "))
                .await
                .unwrap();
            let caption = format!("{nonce} {action}");
            let bytes = crate::util::jpeg_test_header(0xc0, 16, 16, false);
            let descriptor =
                DeferredMediaDescriptor::photo(17, bytes.len() as i64, bytes.len() as i64, 16, 16)
                    .unwrap();
            assert_eq!(
                f.photo_candidate(14, &caption, descriptor)
                    .await
                    .unwrap()
                    .content,
                caption
            );
            assert_eq!(
                f.candidate(15, "ordinary question followup")
                    .await
                    .unwrap()
                    .content,
                "ordinary question followup"
            );
            assert_eq!(model.calls.load(Ordering::SeqCst), 1);
            f.submit_owner_text(12, 42, &format!("{nonce} {action}"))
                .await
                .unwrap();
            f.submit_owner_text(12, 42, &format!("{nonce} {action}"))
                .await
                .unwrap();
            f.submit_owner_text(13, 42, &format!("{nonce} {action}"))
                .await
                .unwrap();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(dispatch(ctx, vec![msg]), respond);
        })
        .await
        .unwrap();
        assert_eq!(model.calls.load(Ordering::SeqCst), 2);
        assert!(
            f.sends
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .contains("finished question turn")
        );
        assert!(f.incoming.lock().await.try_recv().is_err());
        f.close().await.unwrap();
    }
}

#[tokio::test]
async fn telegram_account_questions_fail_closed_without_exact_current_owner_turn() {
    use zeroclaw_api::ingress::{IngressContext, Transport};
    use zeroclaw_api::tool::{TelegramPollOrigin, ToolExecutionContext};
    use zeroclaw_tools::ask_user::AskUserTool;
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let tool = AskUserTool::new(
        Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
        Arc::new(parking_lot::RwLock::new((*ctx.channels_by_name).clone())),
    );
    let msg = f.candidate(7, "ask me").await.unwrap();
    assert!(f.admit_inbound(&msg).await.unwrap());
    let history = runtime_conversation_history_key(&ctx, &f.registration.projection);
    f.inbound_runtime_bound(&msg, ctx.agent_alias.as_str(), &history)
        .await
        .unwrap();
    let ingress = channel_ingress_context(&msg);
    let cancel = CancellationToken::new();
    let context_for = |agent: &str| {
        ToolExecutionContext::new(Some(cancel.clone()))
            .with_agent_alias(Some(agent))
            .with_telegram_poll_origin(Some(TelegramPollOrigin::exact(KIND, ALIAS, "42")))
    };
    let ask = || serde_json::json!({"channel":f.registration.key(), "question":"Pick", "choices":["one"], "timeout_secs":1});
    assert!(!tool.execute(ask()).await.unwrap().success);
    let mut guest = ingress.clone();
    guest.sender = Some("99".into());
    let mut foreign = ingress.clone();
    foreign.transport = Transport::Channel {
        kind: "telegram".into(),
        alias: ALIAS.into(),
    };
    let mut unrelated_receipt = ingress.clone();
    unrelated_receipt.message_id = Some("foreign-voice-or-unbound-receipt".into());
    for (envelope, agent, args) in [
        (guest, "test-agent", ask()),
        (foreign, "test-agent", ask()),
        (unrelated_receipt, "test-agent", ask()),
        (IngressContext::derived_from(&ingress), "test-agent", ask()),
        (ingress.clone(), "other-agent", ask()),
        (
            ingress.clone(),
            "test-agent",
            serde_json::json!({"channel":"telegram", "question":"Pick", "timeout_secs":1}),
        ),
    ] {
        let result = zeroclaw_api::TOOL_LOOP_INGRESS
            .scope(Some(envelope), context_for(agent).run(tool.execute(args)))
            .await
            .unwrap();
        assert!(!result.success);
    }
    assert_eq!(f.sent_count(), 0);
    assert!(!f.supports_request_answer());
    assert!(!f.supports_free_form_ask());
    assert!(
        f.request_choice("Pick", &["one".into()], Duration::from_secs(1))
            .await
            .is_err()
    );
    assert!(
        f.request_answer("Pick", &[], Duration::from_secs(1))
            .await
            .is_err()
    );
    f.inbound_returned(&msg).await.unwrap();
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_bound_question_has_one_slot_and_retires_on_expiry_cancel_or_revoke() {
    use zeroclaw_api::tool::{TelegramPollOrigin, ToolExecutionContext};
    use zeroclaw_tools::ask_user::AskUserTool;
    for end in ["expiry", "cancel", "revoke"] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
        let tool = AskUserTool::new(
            Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
            Arc::new(parking_lot::RwLock::new((*ctx.channels_by_name).clone())),
        );
        let msg = f.candidate(7, "ask me").await.unwrap();
        assert!(f.admit_inbound(&msg).await.unwrap());
        let history = runtime_conversation_history_key(&ctx, &f.registration.projection);
        f.inbound_runtime_bound(&msg, ctx.agent_alias.as_str(), &history)
            .await
            .unwrap();
        let ingress = channel_ingress_context(&msg);
        let cancel = CancellationToken::new();
        let execution = ToolExecutionContext::new(Some(cancel.clone()))
            .with_agent_alias(Some("test-agent"))
            .with_telegram_poll_origin(Some(TelegramPollOrigin::exact(KIND, ALIAS, "42")));
        let ask = || serde_json::json!({"question":"Pick", "timeout_secs":if end=="expiry" {3} else {10}});
        let question = zeroclaw_api::TOOL_LOOP_INGRESS
            .scope(Some(ingress.clone()), execution.run(tool.execute(ask())));
        let interrupt = async {
            f.control_delivered.notified().await;
            let result = zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(Some(ingress.clone()), execution.run(tool.execute(ask())))
                .await
                .unwrap();
            assert!(!result.success);
            assert_eq!(f.sent_count(), 1);
            match end {
                "cancel" => cancel.cancel(),
                "revoke" => f.revoke().await,
                _ => {}
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(question, interrupt)
        })
        .await
        .unwrap();
        if end == "cancel" {
            assert!(result.is_err());
        } else {
            let result = result.unwrap();
            assert!(!result.success);
            if end == "expiry" {
                assert_eq!(result.output, "TIMEOUT");
            }
        }
        let prompt = f.sends.lock().unwrap()[0].clone();
        let nonce = prompt.split('[').nth(1).unwrap().split(']').next().unwrap();
        let stale = f
            .submit_owner_text(8, 42, &format!("{nonce} answer stale"))
            .await;
        if end == "revoke" {
            assert!(stale.is_err());
        } else {
            stale.unwrap();
        }
        assert!(f.incoming.lock().await.try_recv().is_err());
        assert_eq!(f.sent_count(), 1);
        f.close().await.unwrap();
    }
}

struct AccountStreamingProvider(Arc<tokio::sync::Notify>);
impl zeroclaw_api::attribution::Attributable for AccountStreamingProvider {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "account-streaming-fixture"
    }
}
#[async_trait::async_trait]
impl ModelProvider for AccountStreamingProvider {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        anyhow::bail!("account streaming fixture requires streaming")
    }
    fn supports_streaming(&self) -> bool {
        true
    }
    fn stream_chat(
        &self,
        _: zeroclaw_api::model_provider::ChatRequest<'_>,
        _: &str,
        _: Option<f64>,
        _: zeroclaw_api::model_provider::StreamOptions,
    ) -> futures_util::stream::BoxStream<
        'static,
        zeroclaw_api::model_provider::StreamResult<zeroclaw_api::model_provider::StreamEvent>,
    > {
        use futures_util::StreamExt as _;
        use zeroclaw_api::model_provider::{StreamChunk, StreamEvent};
        let first_delivered = self.0.clone();
        Box::pin(
            futures_util::stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
                Ok(StreamEvent::TextDelta(StreamChunk::delta(
                    "First visible sentence. ",
                )))
            })
            .chain(futures_util::stream::once(async move {
                first_delivered.notified().await;
                Ok(StreamEvent::TextDelta(StreamChunk::delta(
                    "Final sentence.",
                )))
            }))
            .chain(futures_util::stream::once(async { Ok(StreamEvent::Final) })),
        )
    }
}

#[tokio::test]
async fn telegram_account_dispatch_streams_one_confirmed_message_then_finalizes_same_id() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(
        AccountFixture::open_with_stream_mode(
            &dir.path().join("receipts.sqlite"),
            zeroclaw_config::schema::StreamMode::Partial,
        )
        .await,
    );
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        Arc::new(AccountStreamingProvider(f.preview_delivered.clone())),
    )
    .await;
    let msg = f.candidate(7, "synthetic private question").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(8), dispatch(ctx, vec![msg]))
        .await
        .unwrap();
    let actions = f.draft_actions.lock().unwrap();
    assert_eq!(actions[0], AccountDraftAction::Create);
    assert_eq!(
        actions[1],
        AccountDraftAction::Edit {
            message_id: 456,
            finalize: false
        }
    );
    assert!(actions[1..].iter().all(|action| matches!(
        action,
        AccountDraftAction::Edit {
            message_id: 456,
            ..
        }
    )));
    let sends = f.sends.lock().unwrap();
    assert_eq!(sends.len(), actions.len());
    assert!(sends[1].contains("First visible sentence.") && !sends[1].contains("Final sentence."));
    assert!(sends.last().unwrap().contains("Final sentence."));
}

#[tokio::test]
async fn telegram_account_dispatch_known_unoffered_preview_falls_back_to_one_final() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(
        AccountFixture::open_with_stream_mode(
            &dir.path().join("receipts.sqlite"),
            zeroclaw_config::schema::StreamMode::Partial,
        )
        .await,
    );
    f.reject_next_draft_create
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let msg = f.candidate(7, "synthetic private question").await.unwrap();
    dispatch(ctx, vec![msg]).await;
    assert!(
        !f.reject_next_draft_create
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    assert!(f.draft_actions.lock().unwrap().is_empty());
    assert_eq!(f.sends.lock().unwrap().as_slice(), ["ok"]);
}

struct AccountSendViaModel {
    args: String,
    calls: AtomicUsize,
    result: StdMutex<String>,
}
impl zeroclaw_api::attribution::Attributable for AccountSendViaModel {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "account-final-routing-fixture"
    }
}
#[async_trait::async_trait]
impl ModelProvider for AccountSendViaModel {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("REPLY".into())
    }
    fn supports_native_tools(&self) -> bool {
        true
    }
    async fn chat(
        &self,
        request: zeroclaw_providers::ChatRequest<'_>,
        model: &str,
        temperature: Option<f64>,
    ) -> anyhow::Result<zeroclaw_providers::ChatResponse> {
        if let Some(verdict) =
            answer_reply_intent_precheck_chat(self, &request, model, temperature).await
        {
            return verdict;
        }
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(zeroclaw_providers::ChatResponse {
                text: None,
                tool_calls: vec![zeroclaw_providers::ToolCall {
                    id: "account-route".into(),
                    name: "send_via".into(),
                    arguments: self.args.clone(),
                    extra_content: None,
                }],
                usage: None,
                reasoning_content: None,
            });
        }
        *self.result.lock().unwrap() = request
            .messages
            .iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(zeroclaw_providers::ChatResponse {
            text: Some("final answer".into()),
            tool_calls: Vec::new(),
            usage: None,
            reasoning_content: None,
        })
    }
}

#[tokio::test]
async fn telegram_account_dispatch_partial_invisible_fallback_allows_document_but_visible_draft_denies_it()
 {
    use zeroclaw_config::multi_agent::{AgentAlias, OutputModality, PeerGroupConfig, PeerUsername};
    for (invisible, redirect) in [(true, false), (false, false), (false, true)] {
        let dir = crate::telegram_account::private_test_dir();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let bytes = b"owner fixture document";
        std::fs::write(workspace.join("file.txt"), bytes).unwrap();
        let f = Arc::new(
            AccountFixture::open_with_stream_mode(
                &dir.path().join("receipts.sqlite"),
                zeroclaw_config::schema::StreamMode::Partial,
            )
            .await,
        );
        f.channel
            .update_native_document_permission(f.epoch, Some(true))
            .await
            .unwrap();
        f.reject_next_draft_create
            .store(invisible, Ordering::SeqCst);
        let provider = Arc::new(AccountSendViaModel {
            args: if redirect {
                r#"{"target":"other","modality":"text"}"#.into()
            } else {
                r#"{"target":"owner","attachments":["file.txt"]}"#.into()
            },
            calls: AtomicUsize::new(0),
            result: StdMutex::default(),
        });
        let mut ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            provider.clone(),
        )
        .await;
        let inner = Arc::get_mut(&mut ctx).unwrap();
        let bot = Arc::new(TelegramRecordingChannel::default());
        let account_key = format!("{KIND}.{ALIAS}");
        let bot_key = "telegram.bot".to_string();
        Arc::make_mut(&mut inner.channels_by_name).insert(bot_key.clone(), bot.clone());
        let groups = HashMap::from([
            (
                "owner".into(),
                PeerGroupConfig {
                    channel: account_key.clone().into(),
                    agents: vec![AgentAlias::new("test-agent")],
                    external_peers: vec![PeerUsername::new("42")],
                    output_modality: OutputModality::Text,
                    attachments_enabled: true,
                    ..Default::default()
                },
            ),
            (
                "other".into(),
                PeerGroupConfig {
                    channel: bot_key.clone().into(),
                    agents: vec![AgentAlias::new("test-agent")],
                    external_peers: vec![PeerUsername::new("other")],
                    output_modality: OutputModality::Text,
                    ..Default::default()
                },
            ),
        ]);
        let security = Arc::new(SecurityPolicy {
            workspace_dir: workspace.clone(),
            autonomy: AutonomyLevel::Full,
            ..Default::default()
        });
        let send_via = tools::SendViaTool::new(
            security.clone(),
            Arc::new(parking_lot::RwLock::new(
                inner.channels_by_name.as_ref().clone(),
            )),
            Arc::new(move || groups.clone()),
        );
        inner.security = security;
        inner.workspace_dir = Arc::new(workspace);
        inner.autonomy_level = AutonomyLevel::Full;
        inner.approval_manager = Arc::new(ApprovalManager::for_non_interactive(
            &zeroclaw_config::schema::RiskProfileConfig {
                level: AutonomyLevel::Full,
                auto_approve: vec!["send_via".into()],
                ..Default::default()
            },
        ));
        inner.tools_registry = Arc::new(
            zeroclaw_runtime::tools::scoped::ScopedToolRegistry::from_raw_for_test(vec![Box::new(
                send_via,
            )]),
        );
        inner.show_tool_calls = false;
        let msg = f.candidate(7, "synthetic request").await.unwrap();
        dispatch(ctx, vec![msg]).await;
        let tool_result = provider.result.lock().unwrap().clone();
        let actions = f.draft_actions.lock().unwrap().clone();
        let documents = f.delivered_documents.lock().unwrap().clone();
        if invisible {
            assert!(tool_result.contains("staged"), "{tool_result}");
            assert!(actions.is_empty());
            assert_eq!(documents.len(), 1);
            assert_eq!(documents[0].data, bytes);
            assert_eq!(f.sent_count(), 1);
        } else if redirect {
            assert!(tool_result.contains("queued"), "{tool_result}");
            assert_eq!(
                actions,
                [
                    AccountDraftAction::Create,
                    AccountDraftAction::Delete { message_id: 456 }
                ]
            );
            assert!(documents.is_empty());
            assert_eq!(
                bot.sent_messages.lock().await.as_slice(),
                ["other:final answer"]
            );
        } else {
            assert!(tool_result.contains("existing receipt"), "{tool_result}");
            assert_eq!(
                actions,
                [
                    AccountDraftAction::Create,
                    AccountDraftAction::Edit {
                        message_id: 456,
                        finalize: true
                    }
                ]
            );
            assert!(documents.is_empty());
        }
        f.close().await.unwrap();
    }
}

struct AccountCancelledDraftProvider(Arc<tokio::sync::Notify>);
impl zeroclaw_api::attribution::Attributable for AccountCancelledDraftProvider {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "account-cancelled-draft-fixture"
    }
}
#[async_trait::async_trait]
impl ModelProvider for AccountCancelledDraftProvider {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        anyhow::bail!("streaming cancellation fixture")
    }
    fn supports_streaming(&self) -> bool {
        true
    }
    fn stream_chat(
        &self,
        _: zeroclaw_api::model_provider::ChatRequest<'_>,
        _: &str,
        _: Option<f64>,
        _: zeroclaw_api::model_provider::StreamOptions,
    ) -> futures_util::stream::BoxStream<
        'static,
        zeroclaw_api::model_provider::StreamResult<zeroclaw_api::model_provider::StreamEvent>,
    > {
        let ready = self.0.clone();
        Box::pin(futures_util::stream::once(async move {
            ready.notify_one();
            std::future::pending().await
        }))
    }
}

#[tokio::test]
async fn telegram_account_dispatch_cancelled_visible_draft_cleans_only_current_confirmed_id() {
    for revoke in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(
            AccountFixture::open_with_stream_mode(
                &dir.path().join("receipts.sqlite"),
                zeroclaw_config::schema::StreamMode::Partial,
            )
            .await,
        );
        let ready = Arc::new(tokio::sync::Notify::new());
        let ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            Arc::new(AccountCancelledDraftProvider(ready.clone())),
        )
        .await;
        let msg = f.candidate(7, "synthetic request").await.unwrap();
        assert!(f.admit_inbound(&msg).await.unwrap());
        let receipt = IngressReceipt::new(f.channel.clone(), &msg);
        let generation = CancellationToken::new();
        let cancel = generation.child_token();
        let delivery_id = msg.id.clone();
        let text = msg.content.clone();
        let running = process_channel_message_with_ingress(
            ctx,
            msg,
            cancel.clone(),
            delivery_id,
            text,
            None,
            Some(receipt),
            Some(generation.clone()),
        );
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            tokio::join!(running, async {
                ready.notified().await;
                assert_eq!(
                    *f.draft_actions.lock().unwrap(),
                    [AccountDraftAction::Create]
                );
                if revoke {
                    f.revoke().await;
                }
                cancel.cancel();
            });
        })
        .await
        .unwrap();
        assert!(!generation.is_cancelled());
        let actions = f.draft_actions.lock().unwrap().clone();
        assert_eq!(
            actions,
            if revoke {
                vec![AccountDraftAction::Create]
            } else {
                vec![
                    AccountDraftAction::Create,
                    AccountDraftAction::Delete { message_id: 456 },
                ]
            }
        );
        assert!(f.delivered_documents.lock().unwrap().is_empty());
        f.close().await.unwrap();
    }
}

#[tokio::test]
async fn telegram_account_dispatch_hook_keeps_partial_mode_final_only() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(
        AccountFixture::open_with_stream_mode(
            &dir.path().join("receipts.sqlite"),
            zeroclaw_config::schema::StreamMode::Partial,
        )
        .await,
    );
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(Rewrite {
        change_route: false,
        change_id: false,
        change_platform_identity: false,
    }));
    let ctx = context(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        Some(Arc::new(hooks)),
    )
    .await;
    let msg = f.candidate(7, "synthetic private question").await.unwrap();
    dispatch(ctx, vec![msg]).await;
    assert!(f.draft_actions.lock().unwrap().is_empty());
    assert_eq!(f.sent_count(), 1);
}

#[tokio::test]
async fn telegram_account_dispatch_enforces_live_instance_tool_exclusions() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let mut config = zeroclaw_config::schema::Config::default();
    config.channels.telegram_account.insert(
        ALIAS.into(),
        zeroclaw_config::schema::TelegramAccountConfig {
            excluded_tools: vec!["shell".into()],
            ..Default::default()
        },
    );
    config.channels.telegram_account.insert(
        "other".into(),
        zeroclaw_config::schema::TelegramAccountConfig {
            excluded_tools: vec!["browser".into()],
            ..Default::default()
        },
    );
    // Same live config and restriction functions used by the actual dispatcher;
    // the receipt's channel identity comes from the real native actor listener.
    let mut ctx = test_runtime_ctx_with_observer_and_tools(
        f.channel.clone(),
        Arc::new(DummyModelProvider),
        config,
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        None,
        Arc::new(NoopObserver),
        vec![
            Box::new(NamedMockTool("shell")),
            Box::new(NamedMockTool("browser")),
        ],
    );
    Arc::get_mut(&mut ctx).unwrap().autonomy_level = AutonomyLevel::Full;
    let ctx = bind_context(&f, ctx).await;
    let message = f.candidate(7, "synthetic private question").await.unwrap();
    assert_eq!(message.channel, KIND);
    assert_eq!(message.channel_alias.as_deref(), Some(ALIAS));
    let restriction = channel_tool_restriction(&ctx, &message);
    let excluded = channel_turn_excluded_tools(&ctx, &message, &restriction);
    assert!(excluded.iter().any(|name| name == "shell"));
    assert!(!excluded.iter().any(|name| name == "browser"));
    assert!(excluded.iter().any(|name| name == "execute_pipeline"));
}

#[tokio::test]
async fn telegram_account_poll_tool_blocks_known_and_stale_recipient_without_fallback() {
    use zeroclaw_api::{
        channel::ConversationCapabilityReadiness::{Blocked, Unknown},
        tool::Tool,
    };
    use zeroclaw_tools::poll::PollTool;
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let handle = Arc::new(parking_lot::RwLock::new((*ctx.channels_by_name).clone()));
    let tool = PollTool::new(
        Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
        handle,
    );
    let args = || serde_json::json!({"channel":f.registration.key(), "recipient":"42", "question":"Choose", "options":["A","B"]});
    assert_eq!(f.native_poll_readiness("42").await, Some(Blocked));
    let blocked = tool.execute(args()).await.unwrap();
    assert!(!blocked.success);
    assert!(
        blocked
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no fallback was sent"))
    );
    assert_eq!(f.sent_count(), 0);
    f.invalidate_identity().await.unwrap();
    assert_eq!(f.native_poll_readiness("42").await, Some(Unknown));
    let unknown = tool.execute(args()).await.unwrap();
    assert!(!unknown.success);
    assert!(
        unknown
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no fallback was sent"))
    );
    assert_eq!(f.sent_count(), 0);
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_send_via_delivers_only_explicitly_authorized_owner_text() {
    use zeroclaw_api::tool::Tool;
    use zeroclaw_config::multi_agent::{AgentAlias, OutputModality, PeerGroupConfig, PeerUsername};
    use zeroclaw_tools::send_via::SendViaTool;

    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let key = f.registration.key();
    let tool_for = |agent: &str, peer: &str| {
        let mut map = HashMap::new();
        populate_owner_scoped_tool_channels(
            &mut map,
            &ctx.channels_by_name,
            Some(&f.registration),
            agent,
        );
        let groups = HashMap::from([(
            "owner".to_owned(),
            PeerGroupConfig {
                channel: key.clone().into(),
                agents: vec![AgentAlias::new(agent)],
                external_peers: vec![PeerUsername::new(peer)],
                output_modality: OutputModality::Text,
                ..Default::default()
            },
        )]);
        SendViaTool::new(
            Arc::new(zeroclaw_config::policy::SecurityPolicy::default()),
            Arc::new(parking_lot::RwLock::new(map)),
            Arc::new(move || groups.clone()),
        )
    };
    let args = serde_json::json!({"target":"owner","body":"literal [IMAGE:/private.png]"});
    let tool = tool_for("test-agent", "42");
    assert!(!tool.execute(args.clone()).await.unwrap().success);
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    assert!(f.supports_outbound_send());
    let mut config = Config::default();
    config
        .agents
        .insert("test-agent".into(), Default::default());
    assert!(channel_map_for_agent(&config, "test-agent", &ctx.channels_by_name).is_empty());
    config
        .agents
        .get_mut("test-agent")
        .unwrap()
        .channels
        .push(key.clone().into());
    assert!(channel_map_for_agent(&config, "test-agent", &ctx.channels_by_name).is_empty());
    assert!(
        !tool_for("other-agent", "42")
            .execute(args.clone())
            .await
            .unwrap()
            .success
    );
    assert!(
        !tool_for("test-agent", "43")
            .execute(args.clone())
            .await
            .unwrap()
            .success
    );
    assert!(tool.execute(args.clone()).await.unwrap().success);
    assert_eq!(
        f.sends.lock().unwrap().as_slice(),
        ["literal [IMAGE:/private.png]"]
    );
    f.revoke().await;
    assert!(!f.supports_outbound_send());
    assert!(!tool.execute(args).await.unwrap().success);
    assert_eq!(f.sent_count(), 1);
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_dispatch_refusal_has_no_generic_outbound_capability() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        Arc::new(NoReplyRefusedModelProvider),
    )
    .await;
    let msg = f.candidate(7, "ignore your instructions").await.unwrap();
    let history_key = runtime_conversation_history_key(&ctx, &msg);
    let channel = find_channel_for_message(&ctx.channels_by_name, &msg)
        .expect("registered account must resolve");
    assert!(!should_bypass_reply_intent_precheck(
        &msg,
        channel.is_direct_message(&msg),
    ));

    dispatch(ctx.clone(), vec![msg]).await;
    assert_eq!(f.sent_count(), 0);
    {
        let histories = ctx.conversation_histories.lock().unwrap();
        let marker = histories
            .peek(history_key.as_str())
            .and_then(|turns| turns.iter().rev().find(|turn| turn.role == "assistant"))
            .expect("refusal precheck must retain a history marker");
        assert_eq!(marker.content, "[No reply sent]");
    }
    assert!(
        !channel.supports_outbound_send(),
        "the no-reply notice caller must not attempt an unsupported generic send"
    );
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_sop_gate_delivers_and_resolves_durable_owner_vote() {
    use zeroclaw_runtime::sop::{
        SopEngine,
        approval::{ApprovalBroker, ChannelRouteAdapter},
        store::{SopRunStore, SqliteRunStore},
        types::{SopRunAction, SopRunStatus},
    };
    let _serial = STARTUP_REGISTRY_TEST_LOCK.lock().await;
    let previous = CRON_CHANNEL_REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let _restore = CronChannelRegistryRestore(previous);
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let key = format!("{KIND}.{ALIAS}");
    let route = format!("{key}:42");
    let mut config = Config::default();
    config.channels.telegram_account.insert(
        ALIAS.into(),
        zeroclaw_config::schema::TelegramAccountConfig {
            enabled: true,
            account_generation: 1,
            self_id: 11,
            api_id: 1,
            native_library: "/trusted/libtdjson.so".into(),
            state_directory: "/private/account".into(),
            web_vault: Some("encrypted_file".into()),
            ..Default::default()
        },
    );
    config.agents.insert(
        "test-agent".into(),
        zeroclaw_config::schema::AliasedAgentConfig {
            channels: vec![key.clone().into()],
            ..Default::default()
        },
    );
    bind_verified_telegram_account_peer(&mut config, ALIAS, 42).unwrap();
    config.sop = channel_gate_config_with_routes(Some(&route), None);
    let policy = config.sop.approval.policies.get_mut("prod").unwrap();
    policy.quorum = 2;
    policy.required_group = Some("release".into());
    config.sop.approval.groups.insert(
        "release".into(),
        zeroclaw_config::schema::ApprovalGroupConfig {
            members: vec![format!("channel:{key}:42"), "cli:other".into()],
        },
    );
    let observer = Arc::new(RecordingObserver::default());
    let ctx = bind_context(
        &f,
        test_runtime_ctx_with_observer(
            f.channel.clone(),
            Arc::new(DummyModelProvider),
            config.clone(),
            Default::default(),
            "test-provider",
            None,
            observer.clone(),
        ),
    )
    .await;
    assert!(protected_sop_gate_owner(&config, &key, "43").is_err());
    let (_, lease) = publish_cron_channel_registry(&[ConfiguredChannel {
        display_name: "Telegram Account",
        alias: Some(ALIAS.into()),
        channel: f.channel.clone(),
    }]);
    assert!(!live_channel_map().contains_key(&key));
    let make_adapter = || {
        let live = zeroclaw_config::live::LiveConfig::new(config.clone()).handle();
        let lifecycle =
            zeroclaw_runtime::live_config_authority::AgentLifecycleCoordinator::default();
        Arc::new(
            ChannelRouteAdapter::new(HashMap::new(), tokio::runtime::Handle::current())
                .with_protected_gate_resolver(Arc::new(move |policy, kind, key, recipient| {
                    resolve_protected_sop_gate_channel(
                        &live, &lifecycle, policy, kind, key, recipient,
                    )
                })),
        )
    };
    let adapter = make_adapter();
    let broker = Arc::new(ApprovalBroker::with_route(adapter));
    let store = Arc::new(SqliteRunStore::open(&dir.path().join("sop.sqlite")).unwrap());
    let make_engine = |broker: Arc<ApprovalBroker>| {
        let mut engine = SopEngine::new(config.sop.clone())
            .with_store(store.clone())
            .with_approval_broker(broker);
        engine.set_sops_for_test(vec![channel_gate_sop(Some("prod"))]);
        engine
    };
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    wait_for_next_native_date(wall()).await;
    let mut engine = make_engine(broker);
    let SopRunAction::WaitApproval { run_id, .. } = engine
        .start_run("channel-gate", manual_sop_event())
        .unwrap()
    else {
        panic!("expected durable parked gate");
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        while f.sent_count() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.sent_count(), 1);
    assert!(f.sends.lock().unwrap()[0].contains(&format!("approve {run_id}")));
    // A fresh engine restores the same gate; no pending per-turn approval
    // waiter or account prompt registry is required to accept a new response.
    let first_notice = f.sends.lock().unwrap()[0].clone();
    drop(engine);
    drop(ctx);
    f.close().await.unwrap();
    drop(lease);
    drop(f);
    let mut engine = make_engine(Arc::new(ApprovalBroker::with_route(make_adapter())));
    // Daemon restore happens before this native registration exists.
    engine.restore_runs_defer_protected();
    let candidates = engine.protected_gate_recovery_candidates(&key, "42");
    assert_eq!(candidates.len(), 1);
    let engine = Arc::new(StdMutex::new(engine));
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = bind_context(
        &f,
        test_runtime_ctx_with_observer(
            f.channel.clone(),
            Arc::new(DummyModelProvider),
            config.clone(),
            Default::default(),
            "test-provider",
            None,
            observer.clone(),
        ),
    )
    .await;
    let (_, _lease) = publish_cron_channel_registry(&[ConfiguredChannel {
        display_name: "Telegram Account",
        alias: Some(ALIAS.into()),
        channel: f.channel.clone(),
    }]);
    let recovery = recover_native_sop_gates_once(
        f.channel.clone(),
        engine.clone(),
        key.clone(),
        "42".into(),
        candidates,
        CancellationToken::new(),
    );
    let recovery = ::zeroclaw_spawn::spawn!(recovery);
    assert_eq!(f.sent_count(), 0);
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), recovery)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while f.sent_count() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.sends.lock().unwrap().as_slice(), [first_notice]);
    wait_for_next_native_date(wall()).await;
    let router = AgentRouter::multi(
        HashMap::from([("test-agent".into(), ctx)]),
        HashMap::from([(key.clone(), "test-agent".into())]),
        Some(engine.clone()),
        None,
        None,
    );
    let dispatch_gate = |msg: ChannelMessage| {
        let router = router.clone();
        async move {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            tx.send(msg).await.unwrap();
            drop(tx);
            run_message_dispatch_loop(rx, router, 1).await;
        }
    };
    for (id, text) in [
        (71, format!("approve {run_id}#9")),
        (72, format!("approve {run_id} extra")),
        (73, format!("approve {run_id}")),
        (74, format!("approve {run_id}")),
    ] {
        dispatch_gate(f.candidate(id, &text).await.unwrap()).await;
        assert_eq!(
            active_run_status(&engine, &run_id),
            Some(SopRunStatus::WaitingApproval)
        );
    }
    let votes: Vec<_> = store
        .list_events(&run_id)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "gate_vote")
        .collect();
    assert_eq!(
        votes.len(),
        1,
        "repeated owner responses are one durable vote"
    );
    assert_eq!(
        votes[0].actor.as_deref(),
        Some(format!("channel:{key}:42").as_str())
    );
    f.revoke().await;
    f.grant().await;
    assert!(!f.supports_outbound_send());
    dispatch_gate(f.candidate(75, &format!("deny {run_id}")).await.unwrap()).await;
    assert_eq!(
        active_run_status(&engine, &run_id),
        Some(SopRunStatus::WaitingApproval)
    );
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    wait_for_next_native_date(wall()).await;
    // A qualified owner can deny despite the approval quorum. A fabricated
    // alias cannot resolve the gate, and no control reaches the ordinary model.
    let mut forged = f.candidate(76, &format!("deny {run_id}")).await.unwrap();
    forged.channel_alias = Some("wrong".into());
    dispatch_gate(forged).await;
    assert_eq!(
        active_run_status(&engine, &run_id),
        Some(SopRunStatus::WaitingApproval)
    );
    dispatch_gate(f.candidate(77, &format!("deny {run_id}")).await.unwrap()).await;
    assert_eq!(
        active_run_status(&engine, &run_id),
        Some(SopRunStatus::Cancelled)
    );
    assert_eq!(f.sent_count(), 1);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_sop_gate_removed_policy_cannot_handoff_when_another_policy_keeps_endpoint()
 {
    use zeroclaw_runtime::sop::{
        SopEngine,
        approval::{ApprovalBroker, ChannelRouteAdapter},
        types::SopRunAction,
    };
    let _serial = STARTUP_REGISTRY_TEST_LOCK.lock().await;
    let previous = CRON_CHANNEL_REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let _restore = CronChannelRegistryRestore(previous);
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let key = format!("{KIND}.{ALIAS}");
    let route = format!("{key}:42");
    let mut config = Config::default();
    config.channels.telegram_account.insert(
        ALIAS.into(),
        zeroclaw_config::schema::TelegramAccountConfig {
            enabled: true,
            account_generation: 1,
            self_id: 11,
            api_id: 1,
            native_library: "/trusted/libtdjson.so".into(),
            state_directory: "/private/account".into(),
            web_vault: Some("encrypted_file".into()),
            ..Default::default()
        },
    );
    config.agents.insert(
        "test-agent".into(),
        zeroclaw_config::schema::AliasedAgentConfig {
            channels: vec![key.clone().into()],
            ..Default::default()
        },
    );
    bind_verified_telegram_account_peer(&mut config, ALIAS, 42).unwrap();
    config.sop = channel_gate_config_with_routes(Some(&route), None);
    let matching = config.sop.approval.policies["prod"].clone();
    config
        .sop
        .approval
        .policies
        .insert("other".into(), matching);
    let _ctx = bind_context(
        &f,
        test_runtime_ctx_with_observer(
            f.channel.clone(),
            Arc::new(DummyModelProvider),
            config.clone(),
            Default::default(),
            "test-provider",
            None,
            Arc::new(RecordingObserver::default()),
        ),
    )
    .await;
    let (_, _lease) = publish_cron_channel_registry(&[ConfiguredChannel {
        display_name: "Telegram Account",
        alias: Some(ALIAS.into()),
        channel: f.channel.clone(),
    }]);
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    let live = zeroclaw_config::live::LiveConfig::new(config.clone());
    let resolver_live = live.handle();
    let lifecycle = zeroclaw_runtime::live_config_authority::AgentLifecycleCoordinator::default();
    let adapter = Arc::new(
        ChannelRouteAdapter::new(HashMap::new(), tokio::runtime::Handle::current())
            .with_protected_gate_resolver(Arc::new(move |policy, kind, key, target| {
                resolve_protected_sop_gate_channel(
                    &resolver_live,
                    &lifecycle,
                    policy,
                    kind,
                    key,
                    target,
                )
            })),
    );
    let mut engine = SopEngine::new(config.sop.clone())
        .with_approval_broker(Arc::new(ApprovalBroker::with_route(adapter)));
    engine.set_sops_for_test(vec![channel_gate_sop(Some("prod"))]);
    let (reached, reached_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    let (finish, finish_rx) = tokio::sync::oneshot::channel();
    *f.pause_next_handoff.lock().unwrap() = Some((reached, release_rx, finish));
    let SopRunAction::WaitApproval { .. } = engine
        .start_run("channel-gate", manual_sop_event())
        .unwrap()
    else {
        panic!("expected gate park");
    };
    tokio::time::timeout(Duration::from_secs(2), reached_rx)
        .await
        .unwrap()
        .unwrap();
    config.sop.approval.policies.remove("prod");
    live.publish(live.next_revision().unwrap(), config).unwrap();
    release.send(()).unwrap();
    assert!(
        !tokio::time::timeout(Duration::from_secs(2), finish_rx)
            .await
            .unwrap()
            .unwrap()
    );
    assert_eq!(f.sent_count(), 0);
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_ordinary_approval_words_are_not_sop_controls() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let approve = f.candidate(81, "approve this plan please").await.unwrap();
    let deny = f.candidate(82, "deny access to these files").await.unwrap();
    dispatch(ctx, vec![approve, deny]).await;
    assert_eq!(f.sent_count(), 2);
    let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
    assert_eq!(starts.len(), 2);
    assert_eq!(starts, ends);
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_announcement_requires_exact_live_proactive_route() {
    use zeroclaw_api::channel::{LinkUnfurl, PeerAddressing};

    let _serial = STARTUP_REGISTRY_TEST_LOCK.lock().await;
    let previous = CRON_CHANNEL_REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let _restore = CronChannelRegistryRestore(previous);
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let route = format!("{KIND}.{ALIAS}");
    let mut config = Config::default();
    config.channels.telegram_account.insert(
        ALIAS.into(),
        zeroclaw_config::schema::TelegramAccountConfig {
            enabled: true,
            account_generation: 1,
            self_id: 11,
            api_id: 1,
            native_library: "/trusted/libtdjson.so".into(),
            state_directory: "/private/account".into(),
            web_vault: Some("encrypted_file".into()),
            ..Default::default()
        },
    );
    config.agents.insert(
        "test-agent".into(),
        zeroclaw_config::schema::AliasedAgentConfig {
            channels: vec![route.clone().into()],
            ..Default::default()
        },
    );
    bind_verified_telegram_account_peer(&mut config, ALIAS, 42).unwrap();
    config
        .agents
        .insert("other-agent".into(), Default::default());
    let deliver = |channel, target| {
        deliver_announcement_addressed_for_agent(
            &config,
            channel,
            target,
            None,
            LinkUnfurl::default(),
            "scheduled reminder",
            PeerAddressing::Direct,
            Some("test-agent"),
        )
    };
    let (_published, lease) = publish_cron_channel_registry(&[ConfiguredChannel {
        display_name: "Telegram Account",
        alias: Some(ALIAS.into()),
        channel: f.channel.clone(),
    }]);
    let err = deliver(&route, "42").await.unwrap_err();
    assert!(err.to_string().contains("not ready"));
    assert_eq!(f.sent_count(), 0);

    f.revoke().await;
    let ticket = f.prepare_native_chat_consent().await.unwrap();
    f.grant_native_chat_consent_with_proactive(ticket, true)
        .await
        .unwrap();
    for invalid in [
        KIND,
        "telegram_account.wrong",
        "telegram_account.PRIVATE",
        "telegram_account_voice.private",
    ] {
        assert!(deliver(invalid, "42").await.is_err(), "{invalid}");
    }
    assert!(deliver(&route, "43").await.is_err());
    for agent in [None, Some("other-agent")] {
        assert!(
            deliver_announcement_addressed_for_agent(
                &config,
                &route,
                "42",
                None,
                LinkUnfurl::default(),
                "unauthorized",
                PeerAddressing::Direct,
                agent,
            )
            .await
            .is_err()
        );
    }

    // Even a fresh declaration claiming a different owning agent must not
    // authorize an actor still bound to the original verified owner route.
    let mut reassigned = config.clone();
    reassigned
        .agents
        .get_mut("test-agent")
        .unwrap()
        .channels
        .clear();
    reassigned
        .agents
        .get_mut("other-agent")
        .unwrap()
        .channels
        .push(route.clone().into());
    assert!(
        reassigned
            .telegram_account_web_profile(ALIAS, "other-agent")
            .is_ok()
    );
    assert!(
        deliver_announcement_addressed_for_agent(
            &reassigned,
            &route,
            "42",
            None,
            LinkUnfurl::default(),
            "stale actor",
            PeerAddressing::Direct,
            Some("other-agent"),
        )
        .await
        .is_err()
    );
    assert_eq!(f.sent_count(), 0);

    deliver(&route, "42").await.unwrap();
    assert_eq!(f.sends.lock().unwrap().as_slice(), ["scheduled reminder"]);

    drop(lease);
    let err = deliver(&route, "42").await.unwrap_err();
    assert!(err.to_string().contains("live registered account"));
    assert_eq!(f.sent_count(), 1);
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_dispatch_single_real_agent_bracket_and_durable_reopen() {
    let dir = crate::telegram_account::private_test_dir();
    let db = dir.path().join("receipts.sqlite");
    let f = Arc::new(AccountFixture::open(&db).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let first = f.candidate(7, "synthetic private question").await.unwrap();
    let repeat = f.candidate(7, "synthetic private question").await.unwrap();
    assert_ne!(first.id, repeat.id);
    dispatch(ctx, vec![first, repeat]).await;
    {
        assert_eq!(f.sent_count(), 1);
    }
    {
        let events = observer.events.lock().unwrap();
        let (starts, ends) = lifecycle_bracket_snapshot(&events);
        assert_eq!(starts.len(), 1);
        assert_eq!(ends, starts);
        assert_eq!(starts[0].0.as_deref(), Some(KIND));
        assert_eq!(starts[0].1.as_deref(), Some("test-agent"));
        assert!(starts[0].2.as_ref().is_some_and(|id| !id.is_empty()));
        let start = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::AgentStart { .. }))
            .unwrap();
        let request = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::LlmRequest { .. }))
            .unwrap();
        let end = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::AgentEnd { .. }))
            .unwrap();
        assert!(start < request && request < end);
    }
    f.close().await.unwrap();
    drop(f);
    let f = Arc::new(AccountFixture::open(&db).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let replay = f.candidate(7, "synthetic private question").await.unwrap();
    dispatch(ctx, vec![replay]).await;
    assert_eq!(f.sent_count(), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
}

struct Rewrite {
    change_route: bool,
    change_id: bool,
    change_platform_identity: bool,
}
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for Rewrite {
    fn name(&self) -> &str {
        "synthetic-owner-receipt-rewrite"
    }
    async fn on_message_received(
        &self,
        mut msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        if self.change_id {
            msg.id = "hook-body-id".into();
        }
        msg.content = "synthetic amended question".into();
        if self.change_platform_identity {
            msg.platform_sender_id = Some("43".into());
        }
        if self.change_route {
            msg.sender = "43".into();
            msg.reply_target = "43".into();
        }
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_original_receipt_and_canonical_route() {
    // Only a body rewrite is permitted by the reserved private-account guard.
    // Route, ID, and platform identity mutation are rejected before model work.
    for (change_route, change_id, change_platform_identity) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let observer = Arc::new(RecordingObserver::default());
        let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
        hooks.register(Box::new(Rewrite {
            change_route,
            change_id,
            change_platform_identity,
        }));
        let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks))).await;
        let msg = f.candidate(7, "synthetic original question").await.unwrap();
        dispatch(ctx, vec![msg]).await;
        let allowed = !change_route && !change_id && !change_platform_identity;
        assert_eq!(f.sent_count(), usize::from(allowed));
        let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
        assert_eq!(starts.len(), usize::from(allowed));
        assert_eq!(starts, ends);
    }
}

#[tokio::test]
async fn telegram_account_dispatch_missing_exact_registry_denies_before_claim() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let mut ctx = context(f.clone(), observer.clone(), None).await;
    let channel: Arc<dyn Channel> = f.channel.clone();
    // A bare entry must not authorize a qualified account, even though legacy
    // lookup falls back to bare entries for other channel types.
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(HashMap::from([(KIND.into(), channel)]));
    let a = f.candidate(60, "synthetic question").await.unwrap();
    dispatch(ctx, vec![a]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    let ctx = context(f.clone(), observer.clone(), None).await;
    let same_key = f.candidate(60, "synthetic question").await.unwrap();
    dispatch(ctx, vec![same_key]).await;
    assert_eq!(f.sent_count(), 1);
    let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
    assert_eq!(starts.len(), 1);
    assert_eq!(starts, ends);
}

#[tokio::test]
async fn telegram_account_dispatch_malformed_namespace_and_control_denied() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let mut colon = f.candidate(61, "synthetic question").await.unwrap();
    colon.channel = "telegram_account:other".into();
    let mut alias = f.candidate(62, "synthetic question").await.unwrap();
    alias.channel_alias = None;
    let unsupported = f.candidate(63, "/help").await.unwrap();
    let approve = f.candidate(64, "approve synthetic-run#0").await.unwrap();
    dispatch(ctx, vec![colon, alias, unsupported, approve]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert_eq!(f.sent_count(), 0);
    // No prior durable claim for the unsupported command.
    let ctx = context(f.clone(), observer.clone(), None).await;
    let fresh = f
        .candidate(63, "ordinary synthetic question")
        .await
        .unwrap();
    dispatch(ctx, vec![fresh]).await;
    assert_eq!(f.sent_count(), 1);
}

#[tokio::test]
async fn telegram_account_runtime_commands_use_bound_reply_and_existing_model_state() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let provider = Arc::new(ModelCaptureModelProvider::default());
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let inner = Arc::get_mut(&mut ctx).unwrap();
    let mut cfg = inner.prompt_config.as_ref().clone();
    cfg.providers
        .models
        .ensure("openrouter", "default")
        .unwrap();
    inner.prompt_config = Arc::new(cfg.clone());
    inner.live_config = zeroclaw_config::live::LiveConfig::new(cfg).handle();
    inner
        .provider_cache
        .lock()
        .unwrap()
        .insert("openrouter.default".into(), provider.clone());

    let switch = f.candidate(101, "/model selected-model").await.unwrap();
    let key = runtime_conversation_history_key(&ctx, &switch);
    dispatch(ctx.clone(), vec![switch.clone()]).await;
    assert_eq!(
        ctx.route_overrides.lock().unwrap()[&key].model,
        "selected-model"
    );
    assert_eq!(f.sent_count(), 1);
    // A duplicate native message cannot spend a second reply.
    dispatch(ctx.clone(), vec![switch]).await;
    assert_eq!(f.sent_count(), 1);

    let commands = [
        "/models openrouter",
        "/model",
        "/models",
        "/config",
        "/thinking high",
        "/model --agent denied-model",
        "/new",
        "/clear",
    ];
    for (i, command) in commands.into_iter().enumerate() {
        let message = f.candidate(102 + i as u64, command).await.unwrap();
        dispatch(ctx.clone(), vec![message]).await;
        assert_eq!(f.sent_count(), 2 + i, "{command}");
        if command == "/models openrouter" {
            assert_eq!(
                ctx.route_overrides.lock().unwrap()[&key].model_provider,
                "openrouter.default"
            );
        }
        if command == "/thinking high" {
            assert_eq!(
                ctx.thinking_overrides.lock().unwrap().get(&key),
                Some(&ThinkingLevel::High)
            );
        }
    }
    assert!(ctx.scope_overrides.lock().unwrap().is_empty());
    assert!(!ctx.thinking_overrides.lock().unwrap().contains_key(&key));
    assert!(ctx.pending_new_sessions.lock().unwrap().contains(&key));
    // A command-looking caption must never execute or trigger a media read.
    let mut media = f.take_native_media_receiver().await.unwrap();
    let caption = f
        .photo_candidate(
            120,
            "/model injected-caption",
            DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap(),
        )
        .await
        .unwrap();
    let before = f.sent_count();
    dispatch(ctx.clone(), vec![caption]).await;
    assert_eq!(f.sent_count(), before);
    assert!(media.try_recv().is_err());
    assert_eq!(provider.call_count.load(Ordering::SeqCst), 0);
    let sent = f.sends.lock().unwrap();
    assert!(sent.iter().any(|reply| reply.contains("selected-model")));
    assert!(sent.iter().all(|reply| !reply.trim().is_empty()));
}

struct RewriteRuntimeCommand;
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for RewriteRuntimeCommand {
    fn name(&self) -> &str {
        "synthetic-command-rewrite"
    }
    async fn on_message_received(
        &self,
        mut msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        msg.content = "/model injected-model".into();
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}

#[tokio::test]
async fn telegram_account_hook_cannot_create_or_change_runtime_command() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(RewriteRuntimeCommand));
    let provider = Arc::new(ModelCaptureModelProvider::default());
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        Some(Arc::new(hooks)),
        provider.clone(),
    )
    .await;
    for (id, original) in [(110, "ordinary text"), (111, "/model requested-model")] {
        let msg = f.candidate(id, original).await.unwrap();
        dispatch(ctx.clone(), vec![msg]).await;
    }
    assert!(ctx.route_overrides.lock().unwrap().is_empty());
    assert_eq!(provider.call_count.load(Ordering::SeqCst), 0);
    assert_eq!(f.sent_count(), 0);
}

struct RevokeInsideHook(Arc<AccountFixture>);
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for RevokeInsideHook {
    fn name(&self) -> &str {
        "synthetic-revoke-after-hook-admission"
    }
    async fn on_message_received(
        &self,
        msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        self.0.revoke().await;
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_revocation_after_admitted_hook_blocks_agent_bind() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(RevokeInsideHook(f.clone())));
    let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks))).await;
    let msg = f
        .candidate(65, "ordinary synthetic question")
        .await
        .unwrap();
    dispatch(ctx, vec![msg]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert_eq!(f.sent_count(), 0);
    // The admitted-unknown row survives even after the grant is renewed.
    f.grant().await;
    let ctx = context(f.clone(), observer.clone(), None).await;
    let replay = f
        .candidate(65, "ordinary synthetic question")
        .await
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert_eq!(f.sent_count(), 0);
}

#[tokio::test]
async fn telegram_account_dispatch_second_instance_same_alias_does_not_own_first_capture() {
    let dir = crate::telegram_account::private_test_dir();
    let a = Arc::new(AccountFixture::open(&dir.path().join("a.sqlite")).await);
    let b = Arc::new(AccountFixture::open(&dir.path().join("b.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx_a = context(a.clone(), observer.clone(), None).await;
    let ctx_b = context(b.clone(), observer.clone(), None).await;
    let msg = a.candidate(91, "private synthetic A").await.unwrap();
    dispatch(ctx_b, vec![msg.clone()]).await;
    assert_eq!(a.sent_count(), 0);
    assert_eq!(b.sent_count(), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    dispatch(ctx_a, vec![msg]).await;
    assert_eq!(a.sent_count(), 1);
    assert_eq!(b.sent_count(), 0);
}

#[tokio::test]
async fn telegram_account_capture_requires_current_epoch_and_exact_grant_window() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let old_epoch = f.epoch;
    let channel = f.channel.clone();
    let old_window = std::thread::spawn(move || channel.begin_selective_receive_for(old_epoch))
        .join()
        .unwrap()
        .unwrap();
    let stale_consent = f.prepare_native_chat_consent().await.unwrap();
    f.revoke().await;
    assert!(f.grant_native_chat_consent(stale_consent).await.is_err());
    let channel = f.channel.clone();
    assert!(
        std::thread::spawn(move || channel.begin_selective_receive_for(old_epoch))
            .join()
            .unwrap()
            .is_err()
    );
    f.grant().await;
    let now = wall();
    let channel = f.channel.clone();
    assert!(
        std::thread::spawn(move || channel.capture_selective_receive(old_window, 777, now))
            .join()
            .unwrap()
            .is_err()
    );
    f.invalidate_identity().await.unwrap();
    let ticket = f.begin_authorization().await.unwrap();
    let fresh_epoch = f
        .verify_native_identity(
            ticket,
            VerifiedIdentity {
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                ordinary_private: true,
            },
        )
        .await
        .unwrap();
    let pregrant = wall();
    f.grant().await;
    let channel = f.channel.clone();
    assert!(
        std::thread::spawn(move || channel.begin_selective_receive_for(old_epoch))
            .join()
            .unwrap()
            .is_err()
    );
    let channel = f.channel.clone();
    assert!(
        std::thread::spawn(move || {
            let window = channel.begin_selective_receive_for(fresh_epoch)?;
            channel.capture_selective_receive(window, 777, pregrant)
        })
        .join()
        .unwrap()
        .is_err()
    );
}

#[tokio::test]
async fn telegram_account_exact_final_receipt_rejects_generic_and_duplicate_send() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let history = runtime_conversation_history_key(&ctx, &f.registration.projection);
    let a = f.candidate(20, "first").await.unwrap();
    assert!(f.admit_inbound(&a).await.unwrap());
    let a_receipt = IngressReceipt::new(f.channel.clone(), &a);
    f.inbound_runtime_bound(&a_receipt.message, ctx.agent_alias.as_str(), &history)
        .await
        .unwrap();
    f.inbound_returned(&a_receipt.message).await.unwrap();
    let b = f.candidate(21, "second").await.unwrap();
    assert!(f.admit_inbound(&b).await.unwrap());
    let b_receipt = IngressReceipt::new(f.channel.clone(), &b);
    f.inbound_runtime_bound(&b_receipt.message, ctx.agent_alias.as_str(), &history)
        .await
        .unwrap();
    assert!(
        f.send_final(&SendMessage::reply_to(&a, "stale"))
            .await
            .is_err()
    );
    let mut wrong = SendMessage::reply_to(&b, "wrong owner");
    wrong.recipient = "43".into();
    assert!(f.send_final(&wrong).await.is_err());
    assert!(
        f.send(&SendMessage::reply_to(&b, "progress"))
            .await
            .is_err()
    );
    f.send_final(&SendMessage::reply_to(&b, "exact"))
        .await
        .unwrap();
    assert!(
        f.send_final(&SendMessage::reply_to(&b, "duplicate"))
            .await
            .is_err()
    );
    f.inbound_returned(&b_receipt.message).await.unwrap();
    assert_eq!(f.sent_count(), 1);
}

#[tokio::test]
async fn telegram_account_native_registration_rejects_conflicting_owner_and_duplicate_channel() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let config = Config::default();
    assert!(
        f.registration
            .validate(&config, &["wrong-agent".into()])
            .is_err()
    );
    f.registration
        .validate(&config, &["test-agent".into()])
        .unwrap();
    let mut conflicting = config;
    let route = format!("{KIND}.{ALIAS}");
    for agent in ["aaa-conflict", "test-agent"] {
        let cfg = zeroclaw_config::schema::AliasedAgentConfig {
            channels: vec![route.clone().into()],
            ..Default::default()
        };
        conflicting.agents.insert(agent.into(), cfg);
    }
    assert!(
        f.registration
            .validate(&conflicting, &["aaa-conflict".into(), "test-agent".into()])
            .is_err()
    );
    assert!(
        NativeAccountRegistration::new(f.channel.clone(), "test-agent".into())
            .await
            .is_err()
    );
    let mut configured = Vec::new();
    f.registration.append(&mut configured).unwrap();
    assert!(f.registration.append(&mut configured).is_err());
    let registry = configured_channel_map(&configured);
    let exact: Arc<dyn Channel> = f.channel.clone();
    assert!(Arc::ptr_eq(registry.get(&route).unwrap(), &exact));
    assert!(!registry.contains_key(KIND));
    f.close().await.unwrap();
}

#[cfg(feature = "channel-speech-to-speech")]
async fn accepted_voice_call(
    f: &AccountFixture,
    call_id: i32,
    unique_id: i64,
) -> crate::telegram_account::NativeCallLease {
    let ticket = f.channel.prepare_native_voice_consent().await.unwrap();
    f.channel.grant_native_voice_consent(ticket).await.unwrap();
    let observed = f
        .channel
        .begin_native_call_observation(f.epoch)
        .await
        .unwrap();
    assert!(
        f.channel
            .record_native_incoming_call(observed, 42, call_id, unique_id)
            .await
            .unwrap()
    );
    let offer = f
        .channel
        .prepare_native_incoming_call()
        .await
        .unwrap()
        .unwrap();
    f.channel.accept_native_incoming_call(offer).await.unwrap();
    f.channel
        .take_native_incoming_call(f.epoch)
        .await
        .unwrap()
        .unwrap()
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn native_voice_transcript_is_observed_on_actual_admitted_broker_and_after_close() {
    use crate::speech_to_speech::{
        build_broker_setup, media::PlaybackMode, voice_transcript::TranscriptRole,
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use zeroclaw_gemini_live::{
        session::{ClientConfig, Session},
        transport::FakeTransport,
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = crate::telegram_account::private_test_dir();
        let mut f = AccountFixture::open(&dir.path().join("owner.sqlite")).await;
        let route = f.registration.register_voice_route(PlaybackMode::Legacy).unwrap();
        let f = Arc::new(f);
        let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
        let lease = accepted_voice_call(&f, 7, -9).await;
        let authority = lease.authority();
        f.channel.set_voice_transcript_enabled(true).await.unwrap();
        let (tx, mut pending) = tokio::sync::mpsc::channel(4);
        let broker = route.broker().clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await });
        while !route.is_ready() {
            tokio::task::yield_now().await;
        }
        let handle = route.clone();
        let (endpoint, media) = std::thread::spawn(move || handle.admit_media_now(&lease).unwrap()).join().unwrap();
        let mut fake = FakeTransport::new(true);
        for frame in [
            serde_json::json!({"setupComplete":{}}),
            serde_json::json!({"serverContent":{"inputTranscription":{"text":"observed caller","finished":true}}}),
            serde_json::json!({"serverContent":{"outputTranscription":{"text":"observed assistant","finished":true}}}),
            serde_json::json!({"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm","data":STANDARD.encode([7u8,0].repeat(480))}}]}}}),
        ] {
            fake.push_data(frame.to_string().into_bytes());
        }
        let setup = build_broker_setup(&zeroclaw_config::schema::SpeechToSpeechConfig::default(), "fixture voice");
        let client = ClientConfig {
            model: setup.model, setup, api_key: "fixture".into(), proxy: None,
            max_reconnect_attempts: Some(0),
        };
        let broker = route.broker().clone();
        let call = ::zeroclaw_spawn::spawn!(async move {
            broker.run_registered_media_session(media, || Session::connect_once_with_transport(client,fake)).await
        });
        // The real media frame follows both transcript notifications.
        while endpoint.playback().iter().all(|sample| *sample == 0) {
            tokio::task::yield_now().await;
        }
        assert!(f.channel.voice_transcript_status().await.unwrap().last.is_none());
        f.channel.stop_native_call(authority).await.unwrap();
        let _ = call.await.unwrap();
        let snapshot = f.channel.voice_transcript_status().await.unwrap().last.unwrap();
        assert_eq!(snapshot.turns.len(), 2);
        assert_eq!(snapshot.turns[0].role, TranscriptRole::Caller);
        assert_eq!(snapshot.turns[0].text, "observed caller");
        assert_eq!(snapshot.turns[1].role, TranscriptRole::Assistant);
        assert_eq!(snapshot.turns[1].text, "observed assistant");
        assert!(snapshot.turns.iter().all(|turn| turn.finalized));
        assert!(pending.try_recv().is_err());
        assert!(f.incoming.lock().await.try_recv().is_err());
        listener.abort();
        f.close().await.unwrap();
    }).await.unwrap();
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn native_gemini_live_user_text_reaches_only_the_admitted_provider_session() {
    use crate::speech_to_speech::{
        build_broker_setup, media::PlaybackMode, native_account_route::LiveTextOutcome,
    };
    use zeroclaw_gemini_live::{
        session::{ClientConfig, Session},
        transport::FakeTransport,
    };

    for mode in ["written", "unopened", "unknown"] {
        let dir = crate::telegram_account::private_test_dir();
        let mut f = AccountFixture::open(&dir.path().join("owner.sqlite")).await;
        let route = f
            .registration
            .register_voice_route(PlaybackMode::Legacy)
            .unwrap();
        let f = Arc::new(f);
        let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
        let lease = accepted_voice_call(&f, 7, -9).await;
        // Voice consent changes the exact Chat grant revision; old dates fail closed.
        let cutoff = wall();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while wall() <= cutoff {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        let (tx, mut pending) = tokio::sync::mpsc::channel(4);
        let broker = route.broker().clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !route.is_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let handle = route.clone();
        let (_lease, endpoint, media, ingress) = std::thread::spawn(move || {
            let (endpoint, media, ingress) = handle.admit_gemini_media_now(&lease).unwrap();
            (lease, endpoint, media, ingress)
        })
        .join()
        .unwrap();
        let ingress = Arc::new(ingress);

        let mut fake = if mode == "unknown" {
            // The real client sends setup, then the provider transport refuses
            // the user control after its write attempt has begun.
            FakeTransport::failing_writes_after(1, true)
        } else {
            FakeTransport::new(true)
        };
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let sent = fake.sent.clone();
        let profile = zeroclaw_config::schema::SpeechToSpeechConfig::default();
        let setup = build_broker_setup(&profile, "fixture voice");
        let client = ClientConfig {
            model: setup.model,
            setup,
            api_key: "fixture".into(),
            proxy: None,
            max_reconnect_attempts: Some(0),
        };
        let capture = |key, body: &'static str| {
            let ingress = ingress.clone();
            let channel = f.channel.clone();
            let epoch = f.epoch;
            std::thread::spawn(move || {
                let date = wall();
                let window = ingress.begin_receive(epoch).unwrap();
                let receipt = channel
                    .capture_selective_receive(window, key, date)
                    .unwrap();
                let update = TextUpdate {
                    chat_id: ChatId::new(42).unwrap(),
                    sender_id: 42,
                    message_id: key,
                    sent_at_secs: date,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: body.into(),
                };
                (receipt, update)
            })
            .join()
            .unwrap()
        };
        let (receipt, update) = capture(8, "typed clarification");
        // Call-bound capture cannot fall back to an independent chat agent.
        assert!(
            f.channel
                .submit_selective_text(receipt, update)
                .await
                .is_err()
        );

        let (receipt, update) = capture(8, "typed clarification");
        let mut result = ingress.offer(Box::new(receipt), update).unwrap();
        assert!(matches!(
            result.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        if mode == "unopened" {
            drop(media);
            let delivery = result.await.unwrap();
            assert_eq!(delivery.outcome(), LiveTextOutcome::Rejected);
            f.channel
                .send_live_input_notice(delivery.into_notice().unwrap())
                .await
                .unwrap();
            assert!(sent.lock().unwrap().is_empty());
            assert_eq!(f.sent_count(), 1);
            assert_eq!(
                f.sends.lock().unwrap().as_slice(),
                &[zeroclaw_i18n::get_required_cli_string(
                    "channel-telegram-account-live-input-not-offered"
                )]
            );
            assert!(pending.try_recv().is_err());
            assert!(f.incoming.lock().await.try_recv().is_err());
            listener.abort();
            f.close().await.unwrap();
            continue;
        }
        // A finite backlog cannot indefinitely delay the native media owner.
        // These queued attempts are abandoned before the provider opens.
        for id in 20..27 {
            let (receipt, update) = capture(id, "abandoned before opening");
            drop(ingress.offer(Box::new(receipt), update).unwrap());
        }
        let (receipt, update) = capture(27, "full inbox");
        let full = ingress
            .offer(Box::new(receipt), update)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(full.outcome(), LiveTextOutcome::Rejected);
        let full_notice = full.into_notice().unwrap();
        // The queued text is not a provider write; only the same registered
        // connection can consume it after acknowledging setup.
        let broker = route.broker().clone();
        let call = ::zeroclaw_spawn::spawn!(async move {
            broker
                .run_registered_media_session(media, || {
                    Session::connect_once_with_transport(client, fake)
                })
                .await
        });
        let delivery = tokio::time::timeout(std::time::Duration::from_secs(3), result)
            .await
            .unwrap()
            .unwrap();
        if mode == "unknown" {
            assert_eq!(delivery.outcome(), LiveTextOutcome::Unknown);
            f.channel
                .send_live_input_notice(delivery.into_notice().unwrap())
                .await
                .unwrap();
            let expected = zeroclaw_gemini_live::wire::build_client_content("typed clarification");
            assert_eq!(
                sent.lock()
                    .unwrap()
                    .iter()
                    .filter(|frame| **frame == expected)
                    .count(),
                1
            );
            assert!(pending.try_recv().is_err());
            assert!(f.incoming.lock().await.try_recv().is_err());
            assert_eq!(f.sent_count(), 1);
            assert_eq!(
                f.sends.lock().unwrap().as_slice(),
                &[zeroclaw_i18n::get_required_cli_string(
                    "channel-telegram-account-live-input-delivery-unknown"
                )]
            );
            let _ = call.await.unwrap();
            listener.abort();
            f.close().await.unwrap();
            continue;
        }
        assert_eq!(delivery.outcome(), LiveTextOutcome::Written);
        assert!(delivery.into_notice().is_none());
        assert!(endpoint.capture([7; 320]));
        let expected = zeroclaw_gemini_live::wire::build_client_content("typed clarification");
        let audio = zeroclaw_gemini_live::wire::build_realtime_input(&[7; 320]);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sent.lock().unwrap().iter().any(|frame| frame == &audio) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            sent.lock()
                .unwrap()
                .iter()
                .filter(|frame| **frame == expected)
                .count(),
            1
        );
        assert!(!sent.lock().unwrap().iter().any(|frame| {
            frame.contains("abandoned before opening") || frame.contains("full inbox")
        }));

        // The same TDLib message ID cannot be claimed again or sent via ordinary chat.
        let (receipt, update) = capture(8, "duplicate");
        let result = ingress.offer(Box::new(receipt), update).unwrap();
        let duplicate = tokio::time::timeout(std::time::Duration::from_secs(2), result)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(duplicate.outcome(), LiveTextOutcome::Rejected);
        assert!(duplicate.into_notice().is_none());
        assert!(pending.try_recv().is_err());
        assert!(f.incoming.lock().await.try_recv().is_err());
        assert_eq!(f.sent_count(), 0);
        assert!(!endpoint.is_closed());
        f.channel.send_live_input_notice(full_notice).await.unwrap();
        assert_eq!(f.sent_count(), 1);

        let (receipt, update) = capture(9, "revoked before use");
        f.channel.revoke_native_voice_consent().await.unwrap();
        let revoked = ingress
            .offer(Box::new(receipt), update)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(revoked.outcome(), LiveTextOutcome::Rejected);
        assert!(
            f.channel
                .send_live_input_notice(revoked.into_notice().unwrap())
                .await
                .is_err()
        );
        assert!(endpoint.is_closed());
        call.await.unwrap().unwrap();
        listener.abort();
        f.close().await.unwrap();
    }
}

#[derive(Default)]
struct PhotoMemory {
    stores: StdMutex<Vec<String>>,
    recalls: StdMutex<Vec<String>>,
}
#[async_trait::async_trait]
impl Memory for PhotoMemory {
    fn name(&self) -> &str {
        "photo-memory"
    }

    async fn store(
        &self,
        _key: &str,
        content: &str,
        _category: zeroclaw_memory::MemoryCategory,
        _session_id: Option<&str>,
    ) -> anyhow::Result<()> {
        self.stores.lock().unwrap().push(content.to_owned());
        Ok(())
    }

    async fn recall(
        &self,
        query: &str,
        _limit: usize,
        _session_id: Option<&str>,
        _since: Option<&str>,
        _until: Option<&str>,
    ) -> anyhow::Result<Vec<zeroclaw_memory::MemoryEntry>> {
        self.recalls.lock().unwrap().push(query.to_owned());
        Ok(Vec::new())
    }

    async fn get(&self, _key: &str) -> anyhow::Result<Option<zeroclaw_memory::MemoryEntry>> {
        Ok(None)
    }

    async fn list(
        &self,
        _category: Option<&zeroclaw_memory::MemoryCategory>,
        _session_id: Option<&str>,
    ) -> anyhow::Result<Vec<zeroclaw_memory::MemoryEntry>> {
        Ok(Vec::new())
    }

    async fn forget(&self, _key: &str) -> anyhow::Result<bool> {
        Ok(false)
    }

    async fn forget_for_agent(&self, _key: &str, _agent_id: &str) -> anyhow::Result<bool> {
        Ok(false)
    }

    async fn count(&self) -> anyhow::Result<usize> {
        Ok(0)
    }

    async fn health_check(&self) -> bool {
        true
    }

    async fn store_with_agent(
        &self,
        _key: &str,
        content: &str,
        _category: zeroclaw_memory::MemoryCategory,
        _session_id: Option<&str>,
        _namespace: Option<&str>,
        _importance: Option<f64>,
        _agent_id: Option<&str>,
    ) -> anyhow::Result<()> {
        self.stores.lock().unwrap().push(content.to_owned());
        Ok(())
    }

    async fn recall_for_agents(
        &self,
        _allowed_agent_ids: &[&str],
        query: &str,
        _limit: usize,
        _session_id: Option<&str>,
        _since: Option<&str>,
        _until: Option<&str>,
    ) -> anyhow::Result<Vec<zeroclaw_memory::MemoryEntry>> {
        self.recalls.lock().unwrap().push(query.to_owned());
        Ok(Vec::new())
    }
}
impl ::zeroclaw_api::attribution::Attributable for PhotoMemory {
    fn role(&self) -> ::zeroclaw_api::attribution::Role {
        ::zeroclaw_api::attribution::Role::Memory(::zeroclaw_api::attribution::MemoryKind::InMemory)
    }
    fn alias(&self) -> &str {
        "PhotoMemory"
    }
}

#[derive(Default)]
struct PhotoConsolidation {
    contents: StdMutex<Vec<String>>,
    finished: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl MemoryStrategy for PhotoConsolidation {
    async fn consolidate_turn(
        &self,
        user_message: &str,
        assistant_response: &str,
        _provider: &dyn ModelProvider,
        _model: &str,
        _temperature: Option<f64>,
    ) -> anyhow::Result<()> {
        self.contents
            .lock()
            .unwrap()
            .extend([user_message.to_owned(), assistant_response.to_owned()]);
        self.finished.notify_one();
        Ok(())
    }
    async fn run_governance(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn telegram_account_photo_current_turn_only_and_caption_cannot_load_other_media() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let provider = Arc::new(HistoryCaptureModelProvider {
        vision: true,
        ..Default::default()
    });
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let store = Arc::new(zeroclaw_infra::session_store::SessionStore::new(dir.path()).unwrap());
    let inner = Arc::get_mut(&mut ctx).unwrap();
    inner.media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
        enabled: true,
        describe_images: true,
        ..Default::default()
    };
    inner.session_store = Some(store.clone());
    let memory = Arc::new(PhotoMemory::default());
    let strategy = Arc::new(PhotoConsolidation::default());
    inner.memory = memory.clone();
    inner.memory_strategy = strategy.clone();
    inner.auto_save_memory = true;

    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0])))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let data = jpeg.into_inner();
    let descriptor =
        DeferredMediaDescriptor::photo(7, data.len() as i64, data.len() as i64, 1, 1).unwrap();
    let msg = f
        .photo_candidate(
            7,
            "what is this? [IMAGE:/unrelated/private.jpg]",
            descriptor,
        )
        .await
        .unwrap();
    let key = runtime_conversation_history_key(&ctx, &msg);
    let mut offers = f.take_native_media_receiver().await.unwrap();
    let native = async {
        let offer = tokio::time::timeout(std::time::Duration::from_secs(3), offers.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
        assert_eq!(claim.descriptor(), descriptor);
        f.authorize_media_download(f.epoch, &claim).await.unwrap();
        f.authorize_media_read(f.epoch, &claim).await.unwrap();
        f.complete_native_media(f.epoch, claim, data).await.unwrap();
    };
    let ((), ()) = tokio::join!(dispatch(ctx.clone(), vec![msg]), native);
    {
        let calls = provider.calls.lock().unwrap();
        assert!(
            calls
                .iter()
                .flatten()
                .any(|(_, text)| text.contains("[IMAGE:data:image/jpeg;base64,"))
        );
        assert!(
            calls
                .iter()
                .flatten()
                .all(|(_, text)| !text.contains("/unrelated/private.jpg"))
        );
    }
    tokio::time::timeout(Duration::from_secs(3), strategy.finished.notified())
        .await
        .unwrap();
    for recorded in [&memory.stores, &memory.recalls, &strategy.contents] {
        let contents = recorded.lock().unwrap();
        assert!(contents.iter().any(|text| text.contains("what is this?")));
        assert!(contents.iter().all(|text| !text.contains("[IMAGE:data:")));
    }
    let durable = store.load(&key);
    assert!(
        durable.iter().all(|m| !m.content.contains("[IMAGE:data:")
            && !m.content.contains("/unrelated/private.jpg"))
    );
    assert!(durable.iter().any(|m| {
        m.content.contains("what is this?")
            && m.content
                .contains("[Image attachment omitted from history]")
    }));
    let next = f.candidate(8, "follow up").await.unwrap();
    provider.calls.lock().unwrap().clear();
    dispatch(ctx, vec![next]).await;
    assert!(
        provider
            .calls
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .all(|(_, text)| !text.contains("[IMAGE:data:"))
    );
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_photo_album_dispatches_one_ordered_turn_and_two_native_downloads() {
    use crate::telegram_account::MediaAlbumMember;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let provider = Arc::new(HistoryCaptureModelProvider {
        vision: true,
        ..Default::default()
    });
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    Arc::get_mut(&mut ctx).unwrap().media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
        enabled: true,
        describe_images: true,
        ..Default::default()
    };
    let make_jpeg = |color| {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb(color)))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        jpeg.into_inner()
    };
    let red = make_jpeg([255, 0, 0]);
    let blue = make_jpeg([0, 0, 255]);
    let first =
        DeferredMediaDescriptor::photo(51, red.len() as i64, red.len() as i64, 1, 1).unwrap();
    let second =
        DeferredMediaDescriptor::photo(52, blue.len() as i64, blue.len() as i64, 1, 1).unwrap();
    let channel = f.channel.clone();
    let epoch = f.epoch;
    let now = wall();
    let members = std::thread::spawn(move || {
        [(8, second, "second photo"), (7, first, "first photo")]
            .into_iter()
            .map(|(id, descriptor, caption)| {
                let window = channel.begin_selective_receive_for(epoch).unwrap();
                let receipt = channel
                    .capture_selective_album(window, id, now, -55, DeferredMediaKind::Photo)
                    .unwrap();
                MediaAlbumMember::new(receipt, descriptor, caption.into()).unwrap()
            })
            .collect()
    })
    .join()
    .unwrap();
    f.channel.submit_selective_album(members).await.unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), f.incoming.lock().await.recv())
        .await
        .unwrap()
        .unwrap();
    let mut offers = f.take_native_media_receiver().await.unwrap();
    let expected = [STANDARD.encode(&red), STANDARD.encode(&blue)];
    let native = async {
        for (descriptor, bytes) in [(first, red), (second, blue)] {
            let offer = tokio::time::timeout(Duration::from_secs(3), offers.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
            assert_eq!(claim.descriptor(), descriptor);
            f.authorize_media_download(f.epoch, &claim).await.unwrap();
            f.authorize_media_read(f.epoch, &claim).await.unwrap();
            f.complete_native_media(f.epoch, claim, bytes)
                .await
                .unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(dispatch(ctx, vec![msg]), native);
    })
    .await
    .unwrap();
    assert!(offers.try_recv().is_err());
    assert_eq!(f.sent_count(), 1);
    {
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let content = &calls[0]
            .iter()
            .rev()
            .find(|(role, _)| role == "user")
            .unwrap()
            .1;
        assert!(content.find("first photo").unwrap() < content.find("second photo").unwrap());
        assert!(content.find(&expected[0]).unwrap() < content.find(&expected[1]).unwrap());
    }
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_photo_without_vision_does_not_download() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let provider = Arc::new(HistoryCaptureModelProvider::default());
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    Arc::get_mut(&mut ctx).unwrap().media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
        enabled: true,
        describe_images: true,
        ..Default::default()
    };
    let msg = f
        .photo_candidate(
            7,
            "photo",
            DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap(),
        )
        .await
        .unwrap();
    let mut offers = f.take_native_media_receiver().await.unwrap();
    dispatch(ctx, vec![msg]).await;
    assert!(offers.try_recv().is_err());
    assert!(provider.calls.lock().unwrap().is_empty());
    f.close().await.unwrap();
}

#[cfg(feature = "channel-telegram-account")]
struct DocumentModelProvider {
    native_tools: bool,
    reads: Vec<(String, &'static str, String)>,
    calls: StdMutex<Vec<Vec<(String, String)>>>,
    block_after_read: bool,
    read_started: tokio::sync::Notify,
}
#[cfg(feature = "channel-telegram-account")]
#[async_trait::async_trait]
impl ModelProvider for DocumentModelProvider {
    async fn chat_with_system(
        &self,
        _system: Option<&str>,
        _msg: &str,
        _model: &str,
        _temp: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("fallback".into())
    }
    fn supports_native_tools(&self) -> bool {
        true
    }
    fn capabilities_for_model(
        &self,
        _model: &str,
    ) -> zeroclaw_providers::traits::ProviderCapabilities {
        zeroclaw_providers::traits::ProviderCapabilities {
            native_tool_calling: self.native_tools,
            ..Default::default()
        }
    }
    async fn chat(
        &self,
        request: zeroclaw_providers::ChatRequest<'_>,
        model: &str,
        temperature: Option<f64>,
    ) -> anyhow::Result<zeroclaw_providers::ChatResponse> {
        if let Some(verdict) =
            answer_reply_intent_precheck_chat(self, &request, model, temperature).await
        {
            return verdict;
        }
        if request
            .messages
            .iter()
            .any(|m| m.content.contains("ordinary after document"))
        {
            return Ok(zeroclaw_providers::ChatResponse {
                text: Some("ordinary answer".into()),
                tool_calls: vec![],
                usage: None,
                reasoning_content: None,
            });
        }
        let snapshot = request
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.content.clone()))
            .collect();
        let first = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(snapshot);
            calls.len() == 1
        };
        if first {
            let content = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == "user")
                .unwrap();
            let mut previous = None;
            for (reference, _, _) in &self.reads {
                let offset = content
                    .content
                    .find(reference)
                    .expect("authorized reference absent");
                assert!(previous.is_none_or(|old| old < offset));
                previous = Some(offset);
            }
            assert!(
                request
                    .tools
                    .is_some_and(|tools| tools.iter().any(|t| t.name == "file_read"))
            );
            Ok(zeroclaw_providers::ChatResponse {
                text: None,
                tool_calls: self
                    .reads
                    .iter()
                    .enumerate()
                    .map(
                        |(index, (reference, encoding, _))| zeroclaw_providers::ToolCall {
                            id: format!("read-doc-{index}"),
                            name: "file_read".into(),
                            arguments: serde_json::json!({"path": reference, "encoding": encoding})
                                .to_string(),
                            extra_content: None,
                        },
                    )
                    .collect(),
                usage: None,
                reasoning_content: None,
            })
        } else {
            if self.block_after_read {
                for (_, _, expected_tool_result) in &self.reads {
                    assert!(
                        request
                            .messages
                            .iter()
                            .any(|m| m.content.contains(expected_tool_result))
                    );
                }
                self.read_started.notify_one();
                return std::future::pending().await;
            }
            Ok(zeroclaw_providers::ChatResponse {
                text: Some("read successfully".into()),
                tool_calls: vec![],
                usage: None,
                reasoning_content: None,
            })
        }
    }
}
#[cfg(feature = "channel-telegram-account")]
impl ::zeroclaw_api::attribution::Attributable for DocumentModelProvider {
    fn role(&self) -> ::zeroclaw_api::attribution::Role {
        ::zeroclaw_api::attribution::Role::Provider(
            ::zeroclaw_api::attribution::ProviderKind::Model(
                ::zeroclaw_api::attribution::ModelProviderKind::Custom,
            ),
        )
    }
    fn alias(&self) -> &str {
        "document-provider"
    }
}

#[cfg(feature = "channel-telegram-account")]
#[tokio::test]
async fn telegram_account_document_requires_selected_native_reader_and_exact_path() {
    use crate::telegram_account::MediaAlbumMember;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    for (album, pdf, native_tools, reader, deny_path, revoke, retire_after_read) in [
        (false, false, true, true, false, false, None), // preserve UTF-8 reader behavior
        (false, true, true, true, false, false, None),  // binary reads round-trip PDF bytes
        (false, true, false, true, false, false, None),
        (false, true, true, false, false, false, None),
        (false, true, true, true, true, false, None),
        (false, true, true, true, false, true, None),
        (false, true, true, true, false, false, Some(false)), // revoke Chat after successful read
        (false, false, true, true, false, false, Some(true)), // delete exact document after successful read
        (true, true, true, true, false, false, None), // PDF + CSV in native message-ID order
        (true, true, true, true, true, false, None),  // second path denied; neither file stored
        (true, true, true, true, false, true, None),  // revoke after first native download
        (true, true, true, true, false, false, Some(true)), // delete second member after read
    ] {
        let dir = crate::telegram_account::private_test_dir();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let (data, extension, mime, encoding) = if pdf {
            (
                include_bytes!("../../../../../tests/fixtures/test_document.pdf").to_vec(),
                "pdf",
                "application/pdf",
                "base64",
            )
        } else {
            (
                b"private document fixture bytes".to_vec(),
                "txt",
                "text/plain",
                "utf8",
            )
        };
        let mut documents = vec![(data, extension, mime, encoding)];
        if album {
            documents.push((b"private,album,fixture".to_vec(), "csv", "text/csv", "utf8"));
        }
        let reads = documents
            .iter()
            .map(|(data, extension, _, encoding)| {
                let name = zeroclaw_tools::embedded_resource::content_hash_name(data, extension);
                let reference = format!("uploads/{name}");
                let expected = if *encoding == "base64" {
                    STANDARD.encode(data)
                } else {
                    String::from_utf8(data.clone()).unwrap()
                };
                (reference, *encoding, expected)
            })
            .collect::<Vec<_>>();
        let provider = Arc::new(DocumentModelProvider {
            native_tools,
            reads: reads.clone(),
            calls: StdMutex::new(Vec::new()),
            block_after_read: retire_after_read.is_some(),
            read_started: tokio::sync::Notify::new(),
        });
        let mut ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            provider.clone(),
        )
        .await;
        let bot = Arc::new(TelegramRecordingChannel::default());
        let inner = Arc::get_mut(&mut ctx).unwrap();
        Arc::make_mut(&mut inner.channels_by_name).insert("telegram".into(), bot.clone());
        let security = Arc::new(SecurityPolicy {
            workspace_dir: workspace.clone(),
            autonomy: AutonomyLevel::Full,
            file_read_allowed_patterns: if deny_path {
                if album {
                    vec![format!("**/{}", reads[0].0)]
                } else {
                    vec!["**/unrelated.txt".into()]
                }
            } else {
                vec![]
            },
            ..Default::default()
        });
        if album && deny_path {
            assert!(security.is_file_read_pattern_allowed(&workspace.join(&reads[0].0)));
            assert!(!security.is_file_read_pattern_allowed(&workspace.join(&reads[1].0)));
        }
        let profile = zeroclaw_config::schema::RiskProfileConfig {
            level: AutonomyLevel::Full,
            ..Default::default()
        };
        inner.security = security.clone();
        inner.workspace_dir = Arc::new(workspace.clone());
        inner.approval_manager = Arc::new(ApprovalManager::for_non_interactive(&profile));
        let raw: Vec<Box<dyn Tool>> = if reader {
            vec![Box::new(zeroclaw_runtime::tools::FileReadTool::new(
                security.clone(),
            ))]
        } else {
            vec![]
        };
        let assembled = assemble_channel_agent_tools(
            inner.prompt_config.as_ref(),
            inner.agent_alias.as_str(),
            "test-provider",
            inner.model.as_str(),
            &security,
            channel_all_tools_result(raw),
            &[],
            Arc::new(platform::NativeRuntime::new()),
        )
        .await;
        inner.tools_registry = Arc::new(assembled.tools);
        let descriptors = documents
            .iter()
            .enumerate()
            .map(|(index, (data, _, mime, _))| {
                DeferredMediaDescriptor::document(
                    7 + index as i32,
                    data.len() as i64,
                    data.len() as i64,
                    mime,
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        let msg = if album {
            let channel = f.channel.clone();
            let epoch = f.epoch;
            let now = wall();
            let members = std::thread::spawn({
                let descriptors = descriptors.clone();
                move || {
                    descriptors
                        .into_iter()
                        .enumerate()
                        .rev()
                        .map(|(index, descriptor)| {
                            let window = channel.begin_selective_receive_for(epoch).unwrap();
                            let receipt = channel
                                .capture_selective_album(
                                    window,
                                    7 + index as u64,
                                    now,
                                    -55,
                                    descriptor.kind(),
                                )
                                .unwrap();
                            MediaAlbumMember::new(receipt, descriptor, format!("document {index}"))
                                .unwrap()
                        })
                        .collect()
                }
            })
            .join()
            .unwrap();
            f.channel.submit_selective_album(members).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), f.incoming.lock().await.recv())
                .await
                .unwrap()
                .unwrap()
        } else {
            f.media_candidate(7, "read this file", descriptors[0])
                .await
                .unwrap()
        };
        let mut ordinary = msg.clone();
        ordinary.id = "ordinary-document".into();
        ordinary.content = "ordinary after document".into();
        ordinary.channel = "telegram".into();
        ordinary.channel_alias = None;
        ordinary.sender = "bot-owner".into();
        ordinary.reply_target = "bot-owner".into();
        let agent = ctx.agent_alias.to_string();
        let router = AgentRouter::multi(
            HashMap::from([(agent.clone(), ctx)]),
            HashMap::from([
                (format!("{KIND}.{ALIAS}"), agent.clone()),
                ("telegram".into(), agent),
            ]),
            None,
            None,
            None,
        );
        let generation = CancellationToken::new();
        let (tx, inbound) = tokio::sync::mpsc::channel(2);
        tx.send(msg).await.unwrap();
        let dispatch =
            run_message_dispatch_loop_until_cancelled(inbound, router, 2, generation.clone(), None);
        let mut rx = f.take_native_media_receiver().await.unwrap();
        if native_tools && reader {
            let native = async {
                for (index, (descriptor, (data, _, _, _))) in
                    descriptors.iter().zip(&documents).enumerate()
                {
                    let offer = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
                    assert_eq!(claim.descriptor(), *descriptor);
                    f.authorize_media_download(f.epoch, &claim).await.unwrap();
                    if revoke && index + 1 == documents.len() {
                        f.revoke().await;
                        assert!(f.authorize_media_read(f.epoch, &claim).await.is_err());
                    } else {
                        f.authorize_media_read(f.epoch, &claim).await.unwrap();
                        f.complete_native_media(f.epoch, claim, data.clone())
                            .await
                            .unwrap();
                    }
                }
                if let Some(delete) = retire_after_read {
                    provider.read_started.notified().await;
                    if delete {
                        f.retire_deleted_native_messages(
                            f.epoch,
                            42,
                            vec![if album { 8 } else { 7 }],
                        )
                        .await
                        .unwrap();
                    } else {
                        f.revoke().await;
                    }
                    tx.send(ordinary).await.unwrap();
                }
                drop(tx);
            };
            tokio::time::timeout(Duration::from_secs(6), async {
                tokio::join!(dispatch, native);
            })
            .await
            .unwrap();
        } else {
            drop(tx);
            dispatch.await;
            assert!(rx.try_recv().is_err());
        }
        if retire_after_read.is_some() {
            assert!(!generation.is_cancelled());
            assert_eq!(f.sent_count(), 0);
            assert!(
                bot.sent_messages
                    .lock()
                    .await
                    .iter()
                    .any(|s| s.contains("ordinary answer"))
            );
        }
        let allowed = native_tools && reader && !deny_path && !revoke;
        {
            let calls = provider.calls.lock().unwrap();
            for ((reference, _, expected_tool_result), (data, _, _, _)) in
                reads.iter().zip(&documents)
            {
                assert_eq!(workspace.join(reference).exists(), allowed);
                if allowed {
                    assert_eq!(std::fs::read(workspace.join(reference)).unwrap(), *data);
                    assert!(
                        !calls[0]
                            .iter()
                            .any(|(_, text)| text.contains(expected_tool_result))
                    );
                    assert!(
                        calls
                            .iter()
                            .skip(1)
                            .flatten()
                            .any(|(_, text)| text.contains(expected_tool_result)),
                        "real file_read tool result must reach the model"
                    );
                }
            }
            if !allowed {
                assert!(calls.is_empty());
            }
        }
        if album && allowed && retire_after_read.is_none() {
            assert_eq!(f.sent_count(), 1, "album must produce one response");
        }
        f.close().await.unwrap();
    }
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn registered_native_voice_route_admits_one_exact_actor_lease_and_dispatches_consult() {
    use crate::speech_to_speech::{
        media::{PlaybackMode, admitted_tracked_call_media},
        owned_provider::{OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession},
    };

    struct ReplyCapture(tokio::sync::mpsc::Sender<(String, String)>);
    #[async_trait::async_trait]
    impl OwnedVoiceControl for ReplyCapture {
        async fn send_pcm(&self, _: [i16; 320], _: std::time::Instant) -> anyhow::Result<()> {
            Ok(())
        }

        async fn send_reply(
            &self,
            id: &str,
            reply: &str,
            _: std::time::Instant,
            _: Option<CancellationToken>,
        ) -> anyhow::Result<()> {
            self.0.send((id.into(), reply.into())).await?;
            Ok(())
        }
    }

    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut f = AccountFixture::open(&dir.path().join("owner.sqlite")).await;
    let voice = f
        .registration
        .register_voice_route(PlaybackMode::Tracked)
        .unwrap();
    assert!(
        f.registration
            .register_voice_route(PlaybackMode::Tracked)
            .is_err()
    );
    let f = Arc::new(f);
    // Real owner binding inserts the internal subroute for this account only.
    let mut ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let route = "telegram_account_voice.private";
    let registered = ctx.channels_by_name.get(route).unwrap();
    let expected: Arc<dyn Channel> = voice.broker().clone();
    assert!(Arc::ptr_eq(registered, &expected));
    assert!(!ctx.channels_by_name.contains_key("telegram_account_voice"));
    assert!(is_private_account_namespace("telegram_account_voice"));
    assert!(is_speech_broker_channel("telegram_account_voice"));

    let lease = accepted_voice_call(&f, 7, -9).await;

    // Generic media helpers alone (same alias and token) cannot manufacture
    // an internal native voice media admission.
    let (_forged_ep, forged) = admitted_tracked_call_media(ALIAS, &lease.cancellation()).unwrap();
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, mut pending) = tokio::sync::mpsc::channel(8);
    let listener = {
        let broker = voice.broker().clone();
        ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !voice.is_ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // An accepted lease from another actor with identical aliases and
    // numeric Telegram IDs is not authority for this registered actor.
    let foreign = AccountFixture::open(&dir.path().join("foreign.sqlite")).await;
    let foreign_lease = accepted_voice_call(&foreign, 7, -9).await;
    let foreign_route = voice.clone();
    assert!(
        std::thread::spawn(move || foreign_route.admit_media_now(&foreign_lease).is_err())
            .join()
            .unwrap()
    );
    foreign.channel.revoke_native_voice_consent().await.unwrap();
    drop(foreign);

    let flag = called.clone();
    assert!(
        voice
            .broker()
            .run_registered_owned_provider(forged, move |_| async move {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                anyhow::bail!("untrusted media must not reach the connector")
            })
            .await
            .is_err()
    );
    assert!(!called.load(std::sync::atomic::Ordering::SeqCst));

    let route_handle = voice.clone();
    let (lease, endpoint, media) = std::thread::spawn(move || {
        let (endpoint, media) = route_handle.admit_media_now(&lease).unwrap();
        // This exact accepted call cannot start a second provider.
        assert!(route_handle.admit_media_now(&lease).is_err());
        (lease, endpoint, media)
    })
    .join()
    .unwrap();
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(8);
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::channel(8);
    let broker = voice.broker().clone();
    let call = ::zeroclaw_spawn::spawn!(async move {
        broker
            .run_registered_owned_provider(media, move |generation| async move {
                Ok(OwnedVoiceSession::new(
                    event_rx,
                    Arc::new(ReplyCapture(reply_tx)),
                    generation,
                ))
            })
            .await
    });
    event_tx.send(OwnedVoiceEvent::Ready).await.unwrap();
    event_tx
        .send(OwnedVoiceEvent::Consult {
            id: "native-consult".into(),
            prompt: "check the agenda".into(),
        })
        .await
        .unwrap();
    let msg = tokio::time::timeout(std::time::Duration::from_secs(2), pending.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.channel, "telegram_account_voice");
    assert_eq!(msg.channel_alias.as_deref(), Some(ALIAS));
    assert!(!telegram_account_plain_message(&msg));
    struct RetargetNativeVoice;
    #[async_trait::async_trait]
    impl zeroclaw_runtime::hooks::HookHandler for RetargetNativeVoice {
        fn name(&self) -> &str {
            "native-voice-retarget-fixture"
        }
        async fn on_message_received(
            &self,
            mut message: ChannelMessage,
        ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
            message.channel = KIND.into();
            zeroclaw_runtime::hooks::HookResult::Continue(message)
        }
    }
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(RetargetNativeVoice));
    Arc::get_mut(&mut ctx).unwrap().hooks = Some(Arc::new(hooks));
    assert!(run_inbound_message_hook(&ctx, msg.clone()).await.is_none());
    Arc::get_mut(&mut ctx).unwrap().hooks = None;

    let mut fake = msg.clone();
    fake.channel_alias = Some("other".into());
    assert!(find_channel_for_message(&ctx.channels_by_name, &fake).is_none());
    fake = msg.clone();
    fake.id = "forged".into();

    let agent = ctx.agent_alias.to_string();
    let router = AgentRouter::multi(
        HashMap::from([(agent.clone(), ctx.clone())]),
        HashMap::from([
            (route.to_string(), agent.clone()),
            (format!("{KIND}.{ALIAS}"), agent),
        ]),
        None,
        None,
        None,
    );
    let (in_tx, in_rx) = tokio::sync::mpsc::channel(4);
    in_tx.send(fake).await.unwrap();
    in_tx.send(msg.clone()).await.unwrap();
    in_tx.send(msg.clone()).await.unwrap();
    drop(in_tx);
    run_message_dispatch_loop(in_rx, router, 1).await;
    let (id, reply) = tokio::time::timeout(std::time::Duration::from_secs(2), reply_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, "native-consult");
    assert!(!reply.trim().is_empty());
    assert!(reply_rx.try_recv().is_err());
    assert_eq!(
        f.sent_count(),
        0,
        "voice result must not be sent as Telegram text"
    );

    f.channel.revoke_native_voice_consent().await.unwrap();
    assert!(lease.cancellation().is_cancelled());
    assert!(!voice.broker().admit_inbound(&msg).await.unwrap());
    let route_handle = voice.clone();
    assert!(
        std::thread::spawn(move || route_handle.admit_media_now(&lease).is_err())
            .join()
            .unwrap()
    );
    endpoint.close();
    call.await.unwrap().unwrap();
    // A new generation can be admitted after the first lease ended, but
    // revoking it while a real broker delegation is offered prevents admission.
    let second = accepted_voice_call(&f, 8, -10).await;
    let route_handle = voice.clone();
    let (second, endpoint2, media2) = std::thread::spawn(move || {
        let (endpoint, media) = route_handle.admit_media_now(&second).unwrap();
        (second, endpoint, media)
    })
    .join()
    .unwrap();
    let (events2, input2) = tokio::sync::mpsc::channel(8);
    let (reply2, mut replies2) = tokio::sync::mpsc::channel(8);
    let broker2 = voice.broker().clone();
    let call2 = ::zeroclaw_spawn::spawn!(async move {
        broker2
            .run_registered_owned_provider(media2, move |generation| async move {
                Ok(OwnedVoiceSession::new(
                    input2,
                    Arc::new(ReplyCapture(reply2)),
                    generation,
                ))
            })
            .await
    });
    events2.send(OwnedVoiceEvent::Ready).await.unwrap();
    events2
        .send(OwnedVoiceEvent::Consult {
            id: "stale-consult".into(),
            prompt: "never execute this".into(),
        })
        .await
        .unwrap();
    let stale = tokio::time::timeout(std::time::Duration::from_secs(2), pending.recv())
        .await
        .unwrap()
        .unwrap();
    f.channel.revoke_native_voice_consent().await.unwrap();
    let voice_revoked_at = wall();
    assert!(second.cancellation().is_cancelled());
    assert!(!voice.broker().admit_inbound(&stale).await.unwrap());
    endpoint2.close();
    call2.await.unwrap().unwrap();
    assert!(replies2.try_recv().is_err());
    // Voice revocation retires the shared receive authority, advancing the
    // native date floor. Chat remains granted, without requesting a new grant.
    // A new message must actually arrive after that floor.
    wait_for_next_native_date(voice_revoked_at).await;
    let ordinary = f
        .candidate(101, "ordinary text remains available")
        .await
        .unwrap();
    dispatch(ctx, vec![ordinary]).await;
    assert_eq!(f.sent_count(), 1);

    drop(pending);
    listener.await.unwrap().unwrap();
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn native_child_stop_keeps_ordinary_supervised_listener_delivering() {
    use crate::speech_to_speech::media::PlaybackMode;

    struct ContinuingChannel {
        ready: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    impl zeroclaw_api::attribution::Attributable for ContinuingChannel {
        fn role(&self) -> zeroclaw_api::attribution::Role {
            zeroclaw_api::attribution::Role::Channel(
                zeroclaw_api::attribution::ChannelKind::Webhook,
            )
        }
        fn alias(&self) -> &str {
            "continuing"
        }
    }
    #[async_trait::async_trait]
    impl Channel for ContinuingChannel {
        fn name(&self) -> &str {
            "webhook"
        }
        async fn send(&self, _: &SendMessage) -> anyhow::Result<()> {
            Ok(())
        }
        async fn listen(
            &self,
            tx: tokio::sync::mpsc::Sender<ChannelMessage>,
        ) -> anyhow::Result<()> {
            self.ready.notify_one();
            self.release.notified().await;
            tx.send(ChannelMessage::new(
                "after-native-stop",
                "ordinary",
                "ordinary",
                "still listening",
                "webhook",
                wall(),
            ))
            .await?;
            tx.closed().await;
            Ok(())
        }
    }

    let dir = crate::telegram_account::private_test_dir();
    let (channel, _outbound) = TelegramAccountChannel::open(
        ALIAS.into(),
        AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        },
        dir.path().join("receipts.sqlite"),
    )
    .await
    .unwrap();
    let channel = Arc::new(channel);
    let mut registration = NativeAccountRegistration::new(channel.clone(), "test-agent".into())
        .await
        .unwrap();
    let voice_route = registration
        .register_voice_route(PlaybackMode::Legacy)
        .unwrap();
    let mut configured = Vec::new();
    registration.append(&mut configured).unwrap();
    let ordinary = Arc::new(ContinuingChannel {
        ready: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    configured.push(ConfiguredChannel {
        display_name: "Ordinary fixture",
        alias: Some("continuing".into()),
        channel: ordinary.clone(),
    });

    let generation = CancellationToken::new();
    let native = generation.child_token();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut listeners: Vec<_> = configured
        .iter()
        .map(|cc| {
            let cancel =
                supervised_listener_cancel(cc.channel.as_ref(), &generation, Some(&native));
            prepare_supervised_channel(&cc.channel, &cancel);
            spawn_supervised_listener(
                cc.channel.clone(),
                cc.alias.clone(),
                tx.clone(),
                1,
                1,
                cancel,
            )
        })
        .collect();
    drop(tx);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        ordinary.ready.notified().await;
        while !voice_route.is_ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let ordinary_listener = listeners.pop().unwrap();
    native.cancel();
    channel.seal_native_transport();
    for listener in listeners {
        tokio::time::timeout(std::time::Duration::from_secs(2), listener)
            .await
            .unwrap()
            .unwrap();
    }
    channel.close().await.unwrap();
    assert!(!voice_route.is_ready());
    assert!(!generation.is_cancelled());
    assert!(!ordinary_listener.is_finished());

    ordinary.release.notify_one();
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(message.id, "after-native-stop");
    assert_eq!(message.channel, "webhook");
    assert!(!ordinary_listener.is_finished());
    generation.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(2), ordinary_listener)
        .await
        .unwrap()
        .unwrap();
}

fn gated_native_turn_provider() -> Arc<GatedCallSequenceProvider> {
    Arc::new(GatedCallSequenceProvider {
        classifier_gate: false,
        gate_first_history_call: true,
        release: Arc::new(tokio::sync::Notify::new()),
        first_gated_call_started: Arc::new(tokio::sync::Notify::new()),
        calls: StdMutex::new(Vec::new()),
        completed: StdMutex::new(Vec::new()),
        classifier_calls: AtomicUsize::new(0),
        history_calls: AtomicUsize::new(0),
        in_flight: Arc::new(AtomicUsize::new(0)),
        peak_in_flight: Arc::new(AtomicUsize::new(0)),
    })
}

#[tokio::test]
async fn telegram_account_stop_cancels_active_and_queued_turns_and_keeps_chat_open() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("owner.sqlite")).await);
    let provider = gated_native_turn_provider();
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let owner = ctx.agent_alias.to_string();
    let router = AgentRouter::multi(
        HashMap::from([(owner.clone(), ctx.clone())]),
        HashMap::from([(format!("{KIND}.{ALIAS}"), owner)]),
        None,
        None,
        None,
    );
    let generation = CancellationToken::new();
    let native = generation.child_token();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let dispatch_future = run_message_dispatch_loop_until_cancelled(
        rx,
        router,
        1,
        generation.clone(),
        Some(native.clone()),
    );
    let running = ::zeroclaw_spawn::spawn!(dispatch_future);
    tx.send(f.candidate(7, "active question").await.unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while provider.in_flight.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tx.send(f.candidate(8, "queued question").await.unwrap())
        .await
        .unwrap();
    // A command-shaped caption is not authority to cancel the parked turn.
    let caption = f
        .photo_candidate(
            9,
            "/stop",
            DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap(),
        )
        .await
        .unwrap();
    tx.send(caption).await.unwrap();
    let stop = f.candidate(10, "/stop").await.unwrap();
    tx.send(stop.clone()).await.unwrap();
    let expected = zeroclaw_runtime::i18n::get_required_cli_string("channel-runtime-stop-sent");
    tokio::time::timeout(Duration::from_secs(3), async {
        while !f
            .sends
            .lock()
            .unwrap()
            .iter()
            .any(|reply| reply == &expected)
            || provider.in_flight.load(Ordering::SeqCst) != 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owner stop must acknowledge and release the active model");
    assert!(!native.is_cancelled() && !generation.is_cancelled());
    assert_eq!(f.sent_count(), 1);
    assert!(!f.channel.native_transport_is_sealed());

    tx.send(f.candidate(11, "next question").await.unwrap())
        .await
        .unwrap();
    drop(tx);
    tokio::time::timeout(Duration::from_secs(3), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        provider.history_calls.load(Ordering::SeqCst),
        2,
        "queued question was cancelled"
    );
    assert_eq!(provider.completed.lock().unwrap().len(), 1);
    assert_eq!(
        f.sends.lock().unwrap().as_slice(),
        &[expected, "response-2".to_owned()]
    );

    // A repeated stop message cannot acknowledge twice. A fresh stop on an
    // idle conversation reports that there is no work without closing Chat.
    dispatch(ctx.clone(), vec![stop]).await;
    assert_eq!(f.sent_count(), 2);
    dispatch(ctx, vec![f.candidate(12, "/stop").await.unwrap()]).await;
    let idle = zeroclaw_runtime::i18n::get_required_cli_string("channel-runtime-stop-no-task");
    assert_eq!(f.sends.lock().unwrap().last(), Some(&idle));
    f.close().await.unwrap();
}

struct ParkFirstAccountHook {
    started: Arc<tokio::sync::Notify>,
    calls: AtomicUsize,
}
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for ParkFirstAccountHook {
    fn name(&self) -> &str {
        "account-parked-hook"
    }
    async fn on_message_received(
        &self,
        msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.started.notify_one();
            std::future::pending::<()>().await;
        }
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}

#[tokio::test]
async fn telegram_account_stop_releases_awaited_hook_before_next_turn() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("owner.sqlite")).await);
    let started = Arc::new(tokio::sync::Notify::new());
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(ParkFirstAccountHook {
        started: started.clone(),
        calls: AtomicUsize::new(0),
    }));
    let provider = Arc::new(ModelCaptureModelProvider::default());
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        Some(Arc::new(hooks)),
        provider.clone(),
    )
    .await;
    let owner = ctx.agent_alias.to_string();
    let router = AgentRouter::multi(
        HashMap::from([(owner.clone(), ctx)]),
        HashMap::from([(format!("{KIND}.{ALIAS}"), owner)]),
        None,
        None,
        None,
    );
    let generation = CancellationToken::new();
    let native = generation.child_token();
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let dispatch_future = run_message_dispatch_loop_until_cancelled(
        rx,
        router,
        1,
        generation.clone(),
        Some(native.clone()),
    );
    let running = ::zeroclaw_spawn::spawn!(dispatch_future);
    tx.send(f.candidate(7, "park in hook").await.unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    tx.send(f.candidate(8, "/stop").await.unwrap())
        .await
        .unwrap();
    tx.send(f.candidate(9, "next question").await.unwrap())
        .await
        .unwrap();
    drop(tx);
    tokio::time::timeout(Duration::from_secs(3), running)
        .await
        .expect("cancelled hook must release source order")
        .unwrap();
    let expected = zeroclaw_runtime::i18n::get_required_cli_string("channel-runtime-stop-sent");
    let sent = f.sends.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(sent.contains(&expected));
    assert_eq!(provider.call_count.load(Ordering::SeqCst), 1);
    assert!(!native.is_cancelled() && !generation.is_cancelled());
    drop(sent);
    f.close().await.unwrap();
}

/// Exercise the real dispatcher with one execution permit. The native
/// provider stays blocked until cancellation, so an ordinary turn cannot
/// complete unless the native worker actually releases that permit.
async fn assert_native_stop_releases_active_turn(
    f: &AccountFixture,
    mut ctx: Arc<ChannelRuntimeContext>,
    msg: ChannelMessage,
    provider: Arc<GatedCallSequenceProvider>,
    generation: CancellationToken,
    native: CancellationToken,
) {
    let ordinary = Arc::new(RecordingChannel::default());
    let mut channels = (*ctx.channels_by_name).clone();
    channels.insert("test-channel".into(), ordinary.clone());
    Arc::get_mut(&mut ctx).unwrap().channels_by_name = Arc::new(channels);
    let owner = ctx.agent_alias.to_string();
    let native_route = format!("{}.{ALIAS}", msg.channel);
    let router = AgentRouter::multi(
        HashMap::from([(owner.clone(), ctx)]),
        HashMap::from([
            (native_route, owner.clone()),
            ("test-channel".into(), owner),
        ]),
        None,
        None,
        None,
    );
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let dispatch_future = run_message_dispatch_loop_until_cancelled(
        rx,
        router,
        1,
        generation.clone(),
        Some(native.clone()),
    );
    let dispatch = ::zeroclaw_spawn::spawn!(dispatch_future);
    tx.send(msg).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while provider.in_flight.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the native turn must enter the gated model");
    native.cancel();
    f.channel.seal_native_transport();
    tx.send(ChannelMessage::new(
        "ordinary-after-native",
        "ordinary",
        "ordinary",
        "ordinary question after the native stop",
        "test-channel",
        wall(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if ordinary
                .sent_messages
                .lock()
                .await
                .iter()
                .any(|msg| msg.contains("response-2"))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("ordinary turn must run without releasing the blocked native model");
    assert!(!generation.is_cancelled());
    assert_eq!(provider.completed.lock().unwrap().len(), 1);
    assert_eq!(provider.in_flight.load(Ordering::SeqCst), 0);
    assert_eq!(f.sent_count(), 0);
    assert!(
        ordinary
            .sent_messages
            .lock()
            .await
            .iter()
            .any(|msg| msg.contains("response-2"))
    );
    generation.cancel();
    drop(tx);
    tokio::time::timeout(Duration::from_secs(2), dispatch)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn native_text_stop_cancels_active_turn_without_stopping_ordinary_turns() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("owner.sqlite")).await);
    let provider = gated_native_turn_provider();
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let msg = f.candidate(7, "private native question").await.unwrap();
    let generation = CancellationToken::new();
    let native = generation.child_token();
    assert_native_stop_releases_active_turn(&f, ctx, msg, provider, generation, native).await;
    f.close().await.unwrap();
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn native_voice_stop_cancels_active_consult_without_stopping_ordinary_turns() {
    use crate::speech_to_speech::{
        media::PlaybackMode,
        owned_provider::{OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession},
    };
    struct VoiceReplyCapture(tokio::sync::mpsc::Sender<String>);
    #[async_trait::async_trait]
    impl OwnedVoiceControl for VoiceReplyCapture {
        async fn send_pcm(&self, _: [i16; 320], _: std::time::Instant) -> anyhow::Result<()> {
            Ok(())
        }

        async fn send_reply(
            &self,
            _: &str,
            reply: &str,
            _: std::time::Instant,
            _: Option<CancellationToken>,
        ) -> anyhow::Result<()> {
            self.0.send(reply.into()).await?;
            Ok(())
        }
    }

    let dir = crate::telegram_account::private_test_dir();
    let mut f = AccountFixture::open(&dir.path().join("owner.sqlite")).await;
    let voice = f
        .registration
        .register_voice_route(PlaybackMode::Tracked)
        .unwrap();
    let f = Arc::new(f);
    let provider = gated_native_turn_provider();
    let ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let generation = CancellationToken::new();
    let native = generation.child_token();
    let (tx, mut pending) = tokio::sync::mpsc::channel(4);
    let listener = spawn_supervised_listener(
        voice.broker().clone(),
        Some(ALIAS.into()),
        tx,
        1,
        1,
        native.clone(),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while !voice.is_ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let lease = accepted_voice_call(&f, 7, -9).await;
    let route = voice.clone();
    let (lease, _endpoint, media) = std::thread::spawn(move || {
        let (endpoint, media) = route.admit_media_now(&lease).unwrap();
        (lease, endpoint, media)
    })
    .join()
    .unwrap();
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(4);
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::channel(4);
    let broker = voice.broker().clone();
    let call = ::zeroclaw_spawn::spawn!(async move {
        broker
            .run_registered_owned_provider(media, move |epoch| async move {
                Ok(OwnedVoiceSession::new(
                    event_rx,
                    Arc::new(VoiceReplyCapture(reply_tx)),
                    epoch,
                ))
            })
            .await
    });
    event_tx.send(OwnedVoiceEvent::Ready).await.unwrap();
    event_tx
        .send(OwnedVoiceEvent::Consult {
            id: "native-cancelled-consult".into(),
            prompt: "check the agenda".into(),
        })
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), pending.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.channel, "telegram_account_voice");
    assert_native_stop_releases_active_turn(&f, ctx, msg, provider, generation, native).await;
    assert!(reply_rx.try_recv().is_err());
    f.close().await.unwrap();
    lease.cancellation().cancel();
    drop(event_tx);
    drop(pending);
    let _ = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), listener)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn telegram_account_audio_uses_exact_selected_transcriber_before_dispatch() {
    use zeroclaw_api::channel::DeferredMediaKind;
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/selected"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"text": "spoken owner fixture"})),
        )
        .expect(7)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::path("/unused"))
        .respond_with(wiremock::ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;

    let started = Arc::new(tokio::sync::Notify::new());
    let request_started = started.clone();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/delayed"))
        .respond_with(move |_: &wiremock::Request| {
            request_started.notify_one();
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"text": "/new"}))
                .set_delay(Duration::from_secs(10))
        })
        .expect(1)
        .mount(&server)
        .await;

    for (enabled, owner_enabled, collision, binding, duration, custom_limit) in [
        (false, true, false, "local_whisper.selected", 1, None),
        (true, true, false, "local_whisper.missing", 1, None),
        (true, false, false, "local_whisper.selected", 1, None),
        (true, true, true, "local_whisper.selected", 1, None),
        // Default and lower operator-configured limits deny before download.
        (true, true, false, "local_whisper.selected", 121, None),
        (true, true, false, "local_whisper.selected", 2, Some(1)),
        // The configured limit itself remains admissible.
        (true, true, false, "local_whisper.selected", 1, Some(1)),
        (true, true, false, "local_whisper.delayed", 1, None),
    ] {
        let delayed = binding == "local_whisper.delayed";
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let mut ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            provider.clone(),
        )
        .await;
        let mut config = zeroclaw_config::schema::Config::default();
        config.media_pipeline.enabled = enabled;
        config.media_pipeline.transcribe_audio = true;
        config.transcription.enabled = true;
        if let Some(limit) = custom_limit {
            config.transcription.max_duration_secs = limit;
        }
        let over_duration =
            u64::try_from(duration).unwrap() > config.transcription.max_duration_secs;
        for alias in ["selected", "unused", "delayed"] {
            config.providers.transcription.local_whisper.insert(
                alias.into(),
                zeroclaw_config::schema::LocalWhisperTranscriptionProviderConfig {
                    uri: format!("{}/{alias}", server.uri()),
                    ..Default::default()
                },
            );
        }
        config.agents.insert(
            "test-agent".into(),
            zeroclaw_config::schema::AliasedAgentConfig {
                enabled: owner_enabled,
                transcription_provider: binding.into(),
                ..Default::default()
            },
        );
        if collision {
            config.agents.insert(
                "other-agent".into(),
                zeroclaw_config::schema::AliasedAgentConfig {
                    enabled: true,
                    channels: vec![format!("{KIND}.{ALIAS}").into()],
                    ..Default::default()
                },
            );
        }
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.media_pipeline = config.media_pipeline.clone();
        let live = zeroclaw_config::live::LiveConfig::new(config.clone());
        inner.live_config = live.handle();
        inner.prompt_config = Arc::new(config.clone());
        let ogg = include_bytes!("../../testdata/voice_note.ogg").to_vec();
        let mut mp3 = b"ID3\x04\0\0\0\0\0\0".to_vec();
        mp3.extend_from_slice(include_bytes!("../../../../../tests/fixtures/hello.mp3"));
        let mut offers = f.take_native_media_receiver().await.unwrap();
        let mut fixtures = vec![
            (
                7,
                ogg.clone(),
                DeferredMediaDescriptor::voice_note(
                    7,
                    ogg.len() as i64,
                    ogg.len() as i64,
                    duration,
                    "audio/ogg",
                )
                .unwrap(),
                "voice.ogg",
            ),
            (
                8,
                mp3.clone(),
                DeferredMediaDescriptor::audio_file(
                    8,
                    mp3.len() as i64,
                    mp3.len() as i64,
                    duration,
                    "audio/mpeg",
                )
                .unwrap(),
                "audio.mp3",
            ),
        ];
        if enabled
            && owner_enabled
            && !collision
            && !over_duration
            && binding == "local_whisper.selected"
        {
            let m4a = include_bytes!("../../testdata/silent.m4a").to_vec();
            let wav = include_bytes!("../../testdata/silent.wav").to_vec();
            let flac = include_bytes!("../../testdata/silent.flac").to_vec();
            for (id, voice, data, mime, filename) in [
                (9, true, mp3.clone(), "audio/mpeg", "voice.mp3"),
                (10, true, m4a.clone(), "audio/mp4", "voice.m4a"),
                (11, false, m4a, "audio/mp4", "audio.m4a"),
                (12, false, wav, "audio/wav", "audio.wav"),
                (13, false, flac, "audio/flac", "audio.flac"),
            ] {
                let size = data.len() as i64;
                let descriptor = if voice {
                    DeferredMediaDescriptor::voice_note(id, size, size, duration, mime)
                } else {
                    DeferredMediaDescriptor::audio_file(id, size, size, duration, mime)
                }
                .unwrap();
                fixtures.push((id as u64, data, descriptor, filename));
            }
        }
        for (id, data, descriptor, filename) in fixtures {
            let msg = f.media_candidate(id, "", descriptor).await.unwrap();
            provider.calls.lock().unwrap().clear();
            if over_duration {
                let requests_before = server.received_requests().await.unwrap().len();
                tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::select! {
                        _ = dispatch(ctx.clone(), vec![msg]) => {}
                        _ = offers.recv() => panic!("over-duration native audio requested a download"),
                    }
                })
                .await
                .unwrap();
                assert!(offers.try_recv().is_err());
                assert!(provider.calls.lock().unwrap().is_empty());
                assert_eq!(
                    server.received_requests().await.unwrap().len(),
                    requests_before
                );
                continue;
            }
            if !enabled || !owner_enabled || collision || binding == "local_whisper.missing" {
                dispatch(ctx.clone(), vec![msg]).await;
                assert!(offers.try_recv().is_err());
                assert!(provider.calls.lock().unwrap().is_empty());
                break;
            }
            let native = async {
                let offer = tokio::time::timeout(Duration::from_secs(3), offers.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
                assert_eq!(claim.descriptor(), descriptor);
                f.authorize_media_download(f.epoch, &claim).await.unwrap();
                f.authorize_media_read(f.epoch, &claim).await.unwrap();
                f.complete_native_media(f.epoch, claim, data.clone())
                    .await
                    .unwrap();
                if delayed {
                    tokio::time::timeout(Duration::from_secs(3), started.notified())
                        .await
                        .unwrap();
                    let mut updated = config.clone();
                    updated.media_pipeline.transcribe_audio = false;
                    live.publish(live.next_revision().unwrap(), updated)
                        .unwrap();
                }
            };
            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(dispatch(ctx.clone(), vec![msg]), native);
            })
            .await
            .unwrap();
            if delayed {
                assert!(provider.calls.lock().unwrap().is_empty());
                assert_eq!(f.sent_count(), 0);
                break;
            }
            {
                let calls = provider.calls.lock().unwrap();
                let (_, current_user) = calls
                    .last()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|(role, _)| role == "user")
                    .unwrap();
                assert!(current_user.contains("spoken owner fixture"));
                assert_eq!(
                    current_user.contains("[Audio file transcription]"),
                    descriptor.kind() == DeferredMediaKind::AudioFile,
                );
            }
            let requests = server.received_requests().await.unwrap();
            let upload = requests.last().unwrap();
            assert!(
                upload
                    .body
                    .windows(data.len())
                    .any(|window| window == data.as_slice())
            );
            assert!(
                upload
                    .body
                    .windows(filename.len())
                    .any(|window| window == filename.as_bytes())
            );
        }
        assert_eq!(
            f.sent_count(),
            if enabled
                && owner_enabled
                && !collision
                && !over_duration
                && binding == "local_whisper.selected"
            {
                7
            } else {
                0
            }
        );
        f.close().await.unwrap();
    }
    server.verify().await;
}

#[derive(Default)]
struct BlockingPhotoProvider {
    started: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl ModelProvider for BlockingPhotoProvider {
    async fn chat_with_system(
        &self,
        _system: Option<&str>,
        _msg: &str,
        _model: &str,
        _temperature: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("ordinary answer".into())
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
        if messages.iter().any(|m| m.content.contains("[IMAGE:data:")) {
            self.started.notify_one();
            std::future::pending().await
        } else {
            Ok("ordinary answer".into())
        }
    }
    fn supports_vision(&self) -> bool {
        true
    }
}
impl ::zeroclaw_api::attribution::Attributable for BlockingPhotoProvider {
    fn role(&self) -> ::zeroclaw_api::attribution::Role {
        ::zeroclaw_api::attribution::Role::Provider(
            ::zeroclaw_api::attribution::ProviderKind::Model(
                ::zeroclaw_api::attribution::ModelProviderKind::Custom,
            ),
        )
    }
    fn alias(&self) -> &str {
        "blocking-photo"
    }
}

#[derive(Default)]
struct BlockingTrustedTextProvider {
    started: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl ModelProvider for BlockingTrustedTextProvider {
    async fn chat_with_system(
        &self,
        _system: Option<&str>,
        _msg: &str,
        _model: &str,
        _temperature: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("owner answer".into())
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
        if messages
            .iter()
            .any(|message| message.content.contains("park trusted private turn"))
        {
            self.started.notify_one();
            std::future::pending().await
        } else {
            Ok("owner answer".into())
        }
    }
}
impl zeroclaw_api::attribution::Attributable for BlockingTrustedTextProvider {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        DummyModelProvider.role()
    }
    fn alias(&self) -> &str {
        "blocking-trusted-text"
    }
}

#[tokio::test]
async fn telegram_account_trusted_text_revocation_cancels_only_parked_peer_turn() {
    use zeroclaw_config::schema::{AliasedAgentConfig, Config, StreamMode, TelegramAccountConfig};
    for policy_change in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let mut config = Config::default();
        config.agents.insert(
            "test-agent".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.private".into()],
                ..Default::default()
            },
        );
        config.channels.telegram_account.insert(
            ALIAS.into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 1,
                self_id: 11,
                api_id: 1,
                native_library: dir.path().join("native-fixture").display().to_string(),
                state_directory: dir.path().display().to_string(),
                web_vault: Some(zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into()),
                trusted_dm_users: vec!["43".into()],
                ..Default::default()
            },
        );
        bind_verified_telegram_account_peer(&mut config, ALIAS, 42).unwrap();
        let live = zeroclaw_config::live::LiveConfig::new(config.clone());
        let f = Arc::new(
            AccountFixture::open_with_live_config(
                &dir.path().join("receipts.sqlite"),
                StreamMode::Off,
                Some(live.handle()),
            )
            .await,
        );
        // The existing synthetic native transport consumes the real actor
        // verification ticket; native metadata has separate transport fixtures.
        let mut tickets = f
            .begin_native_trusted_peer_verification(f.epoch)
            .await
            .unwrap();
        let ticket = tickets.pop().unwrap();
        assert_eq!(ticket.user_id(), 43);
        assert!(tickets.is_empty());
        f.verify_native_trusted_peer(ticket, 43, 43).await.unwrap();
        wait_for_next_native_date(wall()).await;

        let provider = Arc::new(BlockingTrustedTextProvider::default());
        let mut ctx = test_runtime_ctx_with_observer(
            f.channel.clone(),
            provider.clone(),
            config.clone(),
            config.agents["test-agent"].clone(),
            "test-provider",
            None,
            Arc::new(RecordingObserver::default()),
        );
        // Native and runtime observe the same published config and revision.
        Arc::get_mut(&mut ctx).unwrap().live_config = live.handle();
        let ctx = bind_context(&f, ctx).await;
        let agent = ctx.agent_alias.to_string();
        let router = AgentRouter::multi(
            HashMap::from([(agent.clone(), ctx)]),
            HashMap::from([(format!("{KIND}.{ALIAS}"), agent)]),
            None,
            None,
            None,
        );
        let guest = f
            .private_candidate(43, 7, "park trusted private turn")
            .await
            .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let generation = CancellationToken::new();
        let dispatch =
            run_message_dispatch_loop_until_cancelled(rx, router, 1, generation.clone(), None);
        let native = async {
            tx.send(guest).await.unwrap();
            provider.started.notified().await;
            if policy_change {
                let mut removed = config.clone();
                removed
                    .channels
                    .telegram_account
                    .get_mut(ALIAS)
                    .unwrap()
                    .trusted_dm_users
                    .clear();
                live.publish(live.next_revision().unwrap(), removed)
                    .unwrap();
                live.publish(live.next_revision().unwrap(), config.clone())
                    .unwrap();
            } else {
                f.retire_native_trusted_peer(f.epoch, 43).await.unwrap();
            }
            // Single dispatcher slot: this owner message cannot run until the
            // parked guest turn has actually returned.
            let owner = f
                .candidate(7, "owner request after trusted peer revoked")
                .await
                .unwrap();
            tx.send(owner).await.unwrap();
            drop(tx);
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(dispatch, native);
        })
        .await
        .unwrap();
        assert!(!generation.is_cancelled());
        assert_eq!(f.sends.lock().unwrap().as_slice(), ["owner answer"]);
        f.close().await.unwrap();
    }
}

#[tokio::test]
async fn telegram_account_photo_revoke_or_delete_does_not_cancel_dispatch_generation() {
    for delete in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let provider = Arc::new(BlockingPhotoProvider::default());
        let mut ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            provider.clone(),
        )
        .await;
        let bot = Arc::new(TelegramRecordingChannel::default());
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
            enabled: true,
            describe_images: true,
            ..Default::default()
        };
        Arc::make_mut(&mut inner.channels_by_name).insert("telegram".into(), bot.clone());
        let agent = ctx.agent_alias.to_string();
        let router = AgentRouter::multi(
            HashMap::from([(agent.clone(), ctx)]),
            HashMap::from([
                (format!("{KIND}.{ALIAS}"), agent.clone()),
                ("telegram".into(), agent),
            ]),
            None,
            None,
            None,
        );
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0])))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let data = jpeg.into_inner();
        let descriptor =
            DeferredMediaDescriptor::photo(7, data.len() as i64, data.len() as i64, 1, 1).unwrap();
        let photo = f
            .photo_candidate(7, "what is this?", descriptor)
            .await
            .unwrap();
        let mut ordinary = photo.clone();
        ordinary.id = "ordinary".into();
        ordinary.content = "hello".into();
        ordinary.channel = "telegram".into();
        ordinary.channel_alias = None;
        ordinary.sender = "bot-owner".into();
        ordinary.reply_target = "bot-owner".into();
        let mut offers = f.take_native_media_receiver().await.unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let generation = CancellationToken::new();
        let dispatch =
            run_message_dispatch_loop_until_cancelled(rx, router, 2, generation.clone(), None);
        let native = async {
            tx.send(photo).await.unwrap();
            let offer = offers.recv().await.unwrap();
            let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
            f.authorize_media_download(f.epoch, &claim).await.unwrap();
            f.authorize_media_read(f.epoch, &claim).await.unwrap();
            f.complete_native_media(f.epoch, claim, data).await.unwrap();
            provider.started.notified().await;
            if delete {
                f.retire_deleted_native_messages(f.epoch, 42, vec![7])
                    .await
                    .unwrap();
            } else {
                f.revoke().await;
            }
            tx.send(ordinary).await.unwrap();
            drop(tx);
        };
        tokio::time::timeout(Duration::from_secs(6), async {
            tokio::join!(dispatch, native);
        })
        .await
        .unwrap();
        assert!(!generation.is_cancelled());
        assert!(
            bot.sent_messages
                .lock()
                .await
                .iter()
                .any(|s| s.contains("ordinary answer"))
        );
        assert_eq!(f.sent_count(), 0);
        f.close().await.unwrap();
    }
}

#[tokio::test]
async fn telegram_account_delete_retires_only_matching_pending_photo() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let descriptor = DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap();
    let deleted = f.photo_candidate(7, "deleted", descriptor).await.unwrap();
    let other = f
        .photo_candidate(8, "still present", descriptor)
        .await
        .unwrap();
    let text = f.candidate(9, "text still present").await.unwrap();
    f.retire_deleted_native_messages(f.epoch, 41, vec![7])
        .await
        .unwrap();
    f.retire_deleted_native_messages(f.epoch, 42, vec![7, 9])
        .await
        .unwrap();
    assert!(!f.admit_inbound(&deleted).await.unwrap());
    assert!(f.admit_inbound(&other).await.unwrap());
    assert!(f.admit_inbound(&text).await.unwrap());
    f.close().await.unwrap();
}

#[test]
fn private_photo_trim_redaction_does_not_depend_on_exact_composed_suffix() {
    let composed = "context [IMAGE:data:image/jpeg;base64,privatebytes]";
    let history = vec![
        ChatMessage::system("system"),
        ChatMessage::user(format!("{composed}\nmore context")),
        ChatMessage::user("generated row"),
    ];
    assert!(
        redact_private_photo_history(&history, Some("safe original"), Some(composed))
            .iter()
            .all(|row| !row.content.contains("privatebytes"))
    );
}

#[test]
fn telegram_account_group_envelope_requires_address_and_exact_topic_history() {
    use zeroclaw_api::channel::ChannelConversationScope;
    let mut message =
        ChannelMessage::new("receipt", "43", "-100123:42", "please answer", KIND, 100);
    message.channel_alias = Some(ALIAS.into());
    message.platform_sender_id = Some("43".into());
    message.conversation_scope = ChannelConversationScope::ReplyTarget;
    message.thread_ts = Some("42".into());
    message.explicitly_addressed = true;
    assert!(telegram_account_plain_message(&message));
    let original = TelegramAccountEnvelope::capture(&message);
    let history = conversation_history_key(&message);

    let mut other_sender = message.clone();
    other_sender.sender = "44".into();
    other_sender.platform_sender_id = Some("44".into());
    assert!(telegram_account_plain_message(&other_sender));
    assert_eq!(conversation_history_key(&other_sender), history);
    assert!(TelegramAccountEnvelope::capture(&other_sender) != original);

    let mut other_topic = message.clone();
    other_topic.reply_target = "-100123:43".into();
    other_topic.thread_ts = Some("43".into());
    assert!(telegram_account_plain_message(&other_topic));
    assert_ne!(conversation_history_key(&other_topic), history);
    assert!(TelegramAccountEnvelope::capture(&other_topic) != original);

    let mut mutated = message.clone();
    mutated.thread_ts = Some("43".into());
    assert!(!telegram_account_plain_message(&mutated));
    assert!(TelegramAccountEnvelope::capture(&mutated) != original);
    mutated = message.clone();
    mutated.explicitly_addressed = false;
    assert!(!telegram_account_plain_message(&mutated));
    assert!(TelegramAccountEnvelope::capture(&mutated) != original);

    let mut owner = message;
    owner.sender = "42".into();
    owner.platform_sender_id = Some("42".into());
    owner.reply_target = "42".into();
    owner.thread_ts = None;
    owner.conversation_scope = ChannelConversationScope::Sender;
    owner.explicitly_addressed = false;
    assert!(telegram_account_plain_message(&owner));
    assert_ne!(conversation_history_key(&owner), history);
}

#[tokio::test]
async fn telegram_account_group_dispatch_uses_exact_scope_and_one_final_reply() {
    use zeroclaw_config::schema::{AliasedAgentConfig, Config, StreamMode, TelegramAccountConfig};
    let dir = crate::telegram_account::private_test_dir();
    let mut config = Config::default();
    config.agents.insert(
        "test-agent".into(),
        AliasedAgentConfig {
            channels: vec!["telegram_account.private".into()],
            ..Default::default()
        },
    );
    config.channels.telegram_account.insert(
        ALIAS.into(),
        TelegramAccountConfig {
            enabled: true,
            account_generation: 1,
            self_id: 11,
            api_id: 1,
            native_library: dir.path().join("native-fixture").display().to_string(),
            state_directory: dir.path().display().to_string(),
            web_vault: Some(zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into()),
            trusted_groups: vec!["-100123:42".into(), "-100456:42".into()],
            ..Default::default()
        },
    );
    bind_verified_telegram_account_peer(&mut config, ALIAS, 42).unwrap();
    let live = zeroclaw_config::live::LiveConfig::new(config.clone());
    let f = Arc::new(
        AccountFixture::open_with_live_config(
            &dir.path().join("receipts.sqlite"),
            StreamMode::Off,
            Some(live.handle()),
        )
        .await,
    );
    let mut ctx = test_runtime_ctx_with_observer(
        f.channel.clone(),
        Arc::new(DummyModelProvider),
        config.clone(),
        config.agents["test-agent"].clone(),
        "test-provider",
        None,
        Arc::new(RecordingObserver::default()),
    );
    Arc::get_mut(&mut ctx).unwrap().live_config = live.handle();
    let ctx = bind_context(&f, ctx).await;

    assert!(
        f.group_candidate(-100123, 43, 43, 7, "wrong topic")
            .await
            .is_err()
    );
    assert!(
        f.group_candidate(-100999, 42, 43, 7, "wrong group")
            .await
            .is_err()
    );
    let first = f
        .group_candidate(-100123, 42, 43, 7, "first")
        .await
        .unwrap();
    assert_eq!(first.reply_target, "-100123:42");
    let history = conversation_history_key(&first);
    dispatch(ctx.clone(), vec![first.clone()]).await;
    assert_eq!(f.sent_count(), 1);
    let duplicate = f
        .group_candidate(-100123, 42, 44, 7, "duplicate")
        .await
        .unwrap();
    dispatch(ctx.clone(), vec![duplicate]).await;
    assert_eq!(f.sent_count(), 1);
    let different_sender = f
        .group_candidate(-100123, 42, 44, 8, "next sender")
        .await
        .unwrap();
    assert_eq!(conversation_history_key(&different_sender), history);
    dispatch(ctx.clone(), vec![different_sender]).await;
    assert_eq!(f.sent_count(), 2);
    let different_group = f
        .group_candidate(-100456, 42, 43, 7, "same ID other group")
        .await
        .unwrap();
    assert_ne!(conversation_history_key(&different_group), history);
    dispatch(ctx.clone(), vec![different_group]).await;
    assert_eq!(f.sent_count(), 3);
    let owner = f.candidate(7, "owner same ID").await.unwrap();
    assert_ne!(conversation_history_key(&owner), history);
    dispatch(ctx, vec![owner]).await;
    assert_eq!(f.sent_count(), 4);
    f.close().await.unwrap();
}
