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
                        command.begin_native_handoff().unwrap();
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
        wait_for_next_native_date(wall()).await;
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
                    chat_id: 42,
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
        let mut result = ingress.offer(receipt, update).unwrap();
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
            drop(ingress.offer(receipt, update).unwrap());
        }
        let (receipt, update) = capture(27, "full inbox");
        let full = ingress.offer(receipt, update).unwrap().await.unwrap();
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
        let result = ingress.offer(receipt, update).unwrap();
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
        let revoked = ingress.offer(receipt, update).unwrap().await.unwrap();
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
    let dispatch = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop_until_cancelled(
        rx,
        router,
        1,
        generation.clone(),
        Some(native.clone()),
    ));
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
