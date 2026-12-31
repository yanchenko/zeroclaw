//! Shared dispatcher tests with real listener, SQLite and epoch-bound synthetic native transport.
use super::*;
use crate::telegram_account::{
    AccountEnrollment, NativeIdentityEpoch, SubmissionOutcome, TelegramAccountChannel, TextUpdate,
    VerifiedIdentity,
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
        Self::open_with_reactions(db, false).await
    }

    async fn open_with_reactions(db: &std::path::Path, explicit_reactions: bool) -> Self {
        let (channel, mut outbound) = TelegramAccountChannel::open_with_explicit_reactions(
            ALIAS.into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            db.to_owned(),
            explicit_reactions,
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
async fn telegram_account_explicit_reaction_tool_is_owner_and_ingress_scoped() {
    use zeroclaw_api::{ingress::IngressContext, tool::Tool};
    use zeroclaw_tools::reaction::ReactionTool;

    for revoke_after_handoff in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(
            AccountFixture::open_with_reactions(&dir.path().join("receipts.sqlite"), true).await,
        );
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
            populate_reaction_tool_channels(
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
