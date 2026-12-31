//! Shared dispatcher tests with real listener, SQLite and epoch-bound synthetic native transport.
use super::*;
use crate::telegram_account::{
    AccountChannelOptions, AccountEnrollment, DeferredMediaDescriptor, NativeIdentityEpoch,
    SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};
use std::sync::Mutex as StdMutex;
use std::time::{SystemTime, UNIX_EPOCH};
const ALIAS: &str = "private";
const KIND: &str = "telegram_account";

struct AccountFixture {
    channel: Arc<TelegramAccountChannel>,
    sends: Arc<StdMutex<Vec<String>>>,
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
impl AccountFixture {
    async fn open(db: &std::path::Path) -> Self {
        Self::open_with_photos(db, false).await
    }
    async fn open_with_photos(db: &std::path::Path, photos: bool) -> Self {
        Self::open_with_options(
            db,
            AccountChannelOptions {
                photos,
                ..Default::default()
            },
        )
        .await
    }
    async fn open_with_options(db: &std::path::Path, options: AccountChannelOptions) -> Self {
        let (channel, mut outbound) = TelegramAccountChannel::open_with_media_ingress(
            ALIAS.into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            db.to_owned(),
            options,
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
        ::zeroclaw_spawn::spawn!(async move {
            while let Some(offer) = outbound.recv().await {
                let Some(channel) = weak.upgrade() else {
                    break;
                };
                if let Ok(command) = channel.claim_outbound_for(epoch, offer).await {
                    assert_eq!(command.chat_id(), 42);
                    if channel.validate_native_claim(epoch, &command).await.is_ok() {
                        assert!(
                            channel
                                .validate_native_claim(epoch, &command)
                                .await
                                .is_err()
                        );
                        // Synthetic final native success, never a local ACK.
                        sink.lock().unwrap().push(command.text().to_owned());
                        channel
                            .complete_native_claim(epoch, command, SubmissionOutcome::Delivered)
                            .await
                            .unwrap();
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
        let cutoff = wall();
        // The native date has seconds resolution. Never manufacture a future message.
        while wall() <= cutoff {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    async fn candidate(&self, key: u64, body: &str) -> anyhow::Result<ChannelMessage> {
        let now = wall();
        let channel = self.channel.clone();
        let epoch = self.epoch;
        let receipt = std::thread::spawn(move || {
            let window = channel.begin_selective_receive_for(epoch)?;
            channel.capture_selective_receive(window, key, now)
        })
        .join()
        .unwrap()?;
        self.channel
            .submit_selective_text(
                receipt,
                TextUpdate {
                    chat_id: 42,
                    sender_id: 42,
                    message_id: key,
                    sent_at_secs: now,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: body.into(),
                },
            )
            .await?;
        Ok(tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.incoming.lock().await.recv(),
        )
        .await?
        .unwrap())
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
    let channel: Arc<dyn Channel> = f.channel.clone();
    let mut ctx = test_runtime_ctx_with_observer(
        channel.clone(),
        provider,
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        hooks,
        observer,
    );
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
    let stop = f.candidate(63, "/stop").await.unwrap();
    let approve = f.candidate(64, "approve synthetic-run#0").await.unwrap();
    dispatch(ctx, vec![colon, alias, stop, approve]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert_eq!(f.sent_count(), 0);
    // No prior durable claim for the rejected stop event.
    let ctx = context(f.clone(), observer.clone(), None).await;
    let fresh = f
        .candidate(63, "ordinary synthetic question")
        .await
        .unwrap();
    dispatch(ctx, vec![fresh]).await;
    assert_eq!(f.sent_count(), 1);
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
    let f =
        Arc::new(AccountFixture::open_with_photos(&dir.path().join("receipts.sqlite"), true).await);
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
async fn telegram_account_photo_without_vision_does_not_download() {
    let dir = crate::telegram_account::private_test_dir();
    let f =
        Arc::new(AccountFixture::open_with_photos(&dir.path().join("receipts.sqlite"), true).await);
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
    reference: String,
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
            assert!(
                request
                    .messages
                    .iter()
                    .any(|m| m.content.contains(&self.reference))
            );
            assert!(
                request
                    .tools
                    .is_some_and(|tools| tools.iter().any(|t| t.name == "file_read"))
            );
            Ok(zeroclaw_providers::ChatResponse {
                text: None,
                tool_calls: vec![zeroclaw_providers::ToolCall {
                    id: "read-doc".into(),
                    name: "file_read".into(),
                    arguments: serde_json::json!({"path": self.reference}).to_string(),
                    extra_content: None,
                }],
                usage: None,
                reasoning_content: None,
            })
        } else {
            if self.block_after_read {
                assert!(
                    request
                        .messages
                        .iter()
                        .any(|m| m.content.contains("private document fixture bytes"))
                );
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
    for (native_tools, reader, deny_path, revoke, retire_after_read) in [
        (true, true, false, false, None),
        (false, true, false, false, None),
        (true, false, false, false, None),
        (true, true, true, false, None),
        (true, true, false, true, None),
        (true, true, false, false, Some(false)), // revoke Chat after successful read
        (true, true, false, false, Some(true)),  // delete exact document after successful read
    ] {
        let dir = crate::telegram_account::private_test_dir();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let f = Arc::new(
            AccountFixture::open_with_options(
                &dir.path().join("receipts.sqlite"),
                AccountChannelOptions {
                    documents: true,
                    ..Default::default()
                },
            )
            .await,
        );
        let data = b"private document fixture bytes".to_vec();
        let name = zeroclaw_tools::embedded_resource::content_hash_name(&data, "txt");
        let reference = format!("uploads/{name}");
        let provider = Arc::new(DocumentModelProvider {
            native_tools,
            reference: reference.clone(),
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
                vec!["**/unrelated.txt".into()]
            } else {
                vec![]
            },
            ..Default::default()
        });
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
        let descriptor = DeferredMediaDescriptor::document(
            7,
            data.len() as i64,
            data.len() as i64,
            "text/plain",
        )
        .unwrap();
        let msg = f
            .media_candidate(7, "read this file", descriptor)
            .await
            .unwrap();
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
            run_message_dispatch_loop_until_cancelled(inbound, router, 2, generation.clone());
        let mut rx = f.take_native_media_receiver().await.unwrap();
        if native_tools && reader {
            let native = async {
                let offer = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
                f.authorize_media_download(f.epoch, &claim).await.unwrap();
                if revoke {
                    f.revoke().await;
                    assert!(f.authorize_media_read(f.epoch, &claim).await.is_err());
                } else {
                    f.authorize_media_read(f.epoch, &claim).await.unwrap();
                    f.complete_native_media(f.epoch, claim, data.clone())
                        .await
                        .unwrap();
                    if let Some(delete) = retire_after_read {
                        provider.read_started.notified().await;
                        if delete {
                            f.retire_deleted_native_media(f.epoch, 42, vec![7])
                                .await
                                .unwrap();
                        } else {
                            f.revoke().await;
                        }
                        tx.send(ordinary).await.unwrap();
                    }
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
        assert_eq!(workspace.join(&reference).exists(), allowed);
        {
            let calls = provider.calls.lock().unwrap();
            if allowed {
                assert_eq!(std::fs::read(workspace.join(&reference)).unwrap(), data);
                assert!(
                    !calls[0]
                        .iter()
                        .any(|(_, text)| text.contains("private document fixture bytes"))
                );
                assert!(
                    calls
                        .iter()
                        .skip(1)
                        .flatten()
                        .any(|(_, text)| text.contains("private document fixture bytes")),
                    "real file_read tool result must reach the model"
                );
            } else {
                assert!(calls.is_empty());
            }
        }
        f.close().await.unwrap();
    }
}

#[tokio::test]
async fn telegram_account_audio_uses_exact_selected_transcriber_before_dispatch() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/selected"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"text": "spoken owner fixture"})),
        )
        .expect(2)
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
        let f = Arc::new(
            AccountFixture::open_with_options(
                &dir.path().join("receipts.sqlite"),
                AccountChannelOptions {
                    voice_notes: true,
                    audio_files: true,
                    ..Default::default()
                },
            )
            .await,
        );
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
        for (id, data, descriptor, filename) in [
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
        ] {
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
            assert!(
                provider
                    .calls
                    .lock()
                    .unwrap()
                    .iter()
                    .flatten()
                    .any(|(_, text)| text.contains("spoken owner fixture"))
            );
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
                2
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

#[tokio::test]
async fn telegram_account_photo_revoke_or_delete_does_not_cancel_dispatch_generation() {
    for delete in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(
            AccountFixture::open_with_photos(&dir.path().join("receipts.sqlite"), true).await,
        );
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
        let dispatch = run_message_dispatch_loop_until_cancelled(rx, router, 2, generation.clone());
        let native = async {
            tx.send(photo).await.unwrap();
            let offer = offers.recv().await.unwrap();
            let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
            f.authorize_media_download(f.epoch, &claim).await.unwrap();
            f.authorize_media_read(f.epoch, &claim).await.unwrap();
            f.complete_native_media(f.epoch, claim, data).await.unwrap();
            provider.started.notified().await;
            if delete {
                f.retire_deleted_native_media(f.epoch, 42, vec![7])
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
    let f =
        Arc::new(AccountFixture::open_with_photos(&dir.path().join("receipts.sqlite"), true).await);
    let _ctx = context(f.clone(), Arc::new(RecordingObserver::default()), None).await;
    let descriptor = DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap();
    let deleted = f.photo_candidate(7, "deleted", descriptor).await.unwrap();
    let other = f
        .photo_candidate(8, "still present", descriptor)
        .await
        .unwrap();
    let text = f.candidate(9, "text still present").await.unwrap();
    f.retire_deleted_native_media(f.epoch, 41, vec![7])
        .await
        .unwrap();
    f.retire_deleted_native_media(f.epoch, 42, vec![7, 9])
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
