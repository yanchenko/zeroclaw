//! Actual dispatch seam for the unregistered Telegram account experiment.
//! The fixture is deliberately offline. Its worker-facing API consumes trusted
//! synthetic metadata; no arbitrary remote event, auth, or native API exists.

use super::*;
use crate::telegram_owner_gate::{
    AdmittedText, Authority, Denied, Enrollment, MessageMeta, OwnerGate, SqliteStore,
};
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};
use zeroclaw_api::channel::ChannelConversationScope;

const ALIAS: &str = "private";
const KIND: &str = "telegram_account";
const OWNER: &str = "42";
const CAPACITY: usize = 8;
const TTL: Duration = Duration::from_secs(30);

struct Pending {
    captured: Authority,
    meta: MessageMeta,
    original: ChannelMessage,
    deadline: Instant,
}
struct Active {
    captured: Authority,
    original: ChannelMessage,
    deadline: Instant,
    admitted: Option<AdmittedText>,
    bound: bool,
    sent: bool,
}
struct State {
    gate: OwnerGate<SqliteStore>,
    pending: HashMap<String, Pending>,
    active: HashMap<String, Active>,
    route: Option<(String, String)>,
    sends: Vec<String>,
    returned: usize,
}
impl State {
    fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, p| now < p.deadline);
        self.active.retain(|_, a| now < a.deadline);
    }
}

struct AccountFixture {
    state: StdMutex<State>,
}
impl AccountFixture {
    fn open(db: &std::path::Path, worker: u128) -> Self {
        let mut gate = OwnerGate::new(
            Enrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            worker,
            SqliteStore::open(db).unwrap(),
        )
        .unwrap();
        gate.begin_auth().unwrap();
        gate.verify_identity(11, 42, 42, true).unwrap();
        gate.set_consent(true, true).unwrap();
        Self {
            state: StdMutex::new(State {
                gate,
                pending: HashMap::new(),
                active: HashMap::new(),
                route: None,
                sends: Vec::new(),
                returned: 0,
            }),
        }
    }

    fn candidate(&self, key: u64, body: &str, received: Instant) -> anyhow::Result<ChannelMessage> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.expire(now);
        anyhow::ensure!(
            state.pending.len() + state.active.len() < CAPACITY,
            "fixture capacity reached"
        );
        let captured = state
            .gate
            .capture()
            .map_err(|_| anyhow::anyhow!("unverified fixture"))?;
        let meta = MessageMeta {
            chat_id: 42,
            sender_id: 42,
            message_id: key,
            sent_at_secs: 100,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
        };
        state
            .gate
            .check_text_meta(captured, &meta, 100)
            .map_err(|_| anyhow::anyhow!("fixture metadata denied"))?;
        anyhow::ensure!(
            !body.trim().is_empty() && body.len() <= 16 * 1024,
            "fixture body denied"
        );
        let deadline = received
            .checked_add(TTL)
            .ok_or_else(|| anyhow::anyhow!("fixture deadline overflow"))?;
        anyhow::ensure!(received <= now && now < deadline, "fixture expired");
        let id = uuid::Uuid::new_v4().to_string();
        anyhow::ensure!(
            !state.pending.contains_key(&id) && !state.active.contains_key(&id),
            "fixture id collision"
        );
        let mut msg = ChannelMessage::new(id.clone(), OWNER, OWNER, body, KIND, 100);
        msg.channel_alias = Some(ALIAS.to_owned());
        msg.platform_sender_id = Some(OWNER.to_owned());
        state.pending.insert(
            id,
            Pending {
                captured,
                meta,
                original: msg.clone(),
                deadline,
            },
        );
        Ok(msg)
    }

    fn revoke(&self) {
        let mut state = self.state.lock().unwrap();
        state.gate.set_consent(false, true).unwrap();
        state.pending.clear();
        state.active.clear();
    }
}

/// Exactly the fields retained by the real IngressReceipt::new.
fn projection_matches(a: &ChannelMessage, b: &ChannelMessage) -> bool {
    a.id == b.id
        && a.sender == b.sender
        && a.reply_target == b.reply_target
        && a.channel == b.channel
        && a.timestamp == b.timestamp
        && a.channel_alias == b.channel_alias
}
fn original_matches(a: &ChannelMessage, b: &ChannelMessage) -> bool {
    projection_matches(a, b)
        && a.platform_sender_id == b.platform_sender_id
        && a.content == b.content
        && b.thread_ts.is_none()
        && b.interruption_scope_id.is_none()
        && b.attachments.is_empty()
        && b.subject.is_none()
        && b.internal_sop_event.is_none()
        && !b.passive_context
        && !b.explicitly_addressed
        && b.conversation_scope == ChannelConversationScope::Sender
        && b.references.is_empty()
        && b.merged_message_ids.is_empty()
        && !b.voice_origin
}

impl zeroclaw_api::attribution::Attributable for AccountFixture {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        // Synthetic attribution bucket; no production channel enum or registry.
        zeroclaw_api::attribution::Role::Channel(zeroclaw_api::attribution::ChannelKind::Plugin)
    }
    fn alias(&self) -> &str {
        ALIAS
    }
}

#[async_trait::async_trait]
impl Channel for AccountFixture {
    fn name(&self) -> &str {
        KIND
    }
    fn requires_individual_ingress(&self) -> bool {
        true
    }
    async fn listen(&self, _: tokio::sync::mpsc::Sender<ChannelMessage>) -> anyhow::Result<()> {
        anyhow::bail!("synthetic account has no listener")
    }

    async fn admit_inbound(&self, msg: &ChannelMessage) -> anyhow::Result<bool> {
        // The fixture's synchronous DB transaction is short and local.
        // Production must execute this on the bounded account owner worker,
        // not a Tokio executor lock. No lock is held across any await.
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        let Some(pending) = state.pending.remove(&msg.id) else {
            return Ok(false);
        };
        if !original_matches(&pending.original, msg) || state.route.is_none() {
            return Ok(false);
        }
        let admitted =
            match state
                .gate
                .admit_text(pending.captured, &pending.meta, 100, msg.content.clone())
            {
                Ok(token) => token,
                Err(Denied::StoreUnknown) => {
                    state.pending.clear();
                    state.active.clear();
                    anyhow::bail!("fixture admission outcome unknown");
                }
                Err(_) => return Ok(false),
            };
        // Receipt data in memory is not a second durable history owner.
        let mut original = pending.original;
        original.content.clear();
        state.active.insert(
            msg.id.clone(),
            Active {
                captured: pending.captured,
                original,
                deadline: pending.deadline,
                admitted: Some(admitted),
                bound: false,
                sent: false,
            },
        );
        Ok(true)
    }

    async fn inbound_authority_current(&self, msg: &ChannelMessage) -> anyhow::Result<bool> {
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        Ok(state.active.get(&msg.id).is_some_and(|a| {
            !a.bound
                && projection_matches(&a.original, msg)
                && state.gate.check_chat(a.captured).is_ok()
        }))
    }

    async fn inbound_runtime_bound(
        &self,
        msg: &ChannelMessage,
        agent: &str,
        history: &str,
    ) -> anyhow::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        let mut active = state
            .active
            .remove(&msg.id)
            .ok_or_else(|| anyhow::anyhow!("fixture receipt absent"))?;
        let exact_route = state
            .route
            .as_ref()
            .is_some_and(|(a, h)| a == agent && h == history);
        anyhow::ensure!(
            exact_route && projection_matches(&active.original, msg),
            "fixture binding denied"
        );
        let admitted = active
            .admitted
            .take()
            .ok_or_else(|| anyhow::anyhow!("duplicate fixture bind"))?;
        state
            .gate
            .bind_text(admitted)
            .map_err(|_| anyhow::anyhow!("fixture stale bind"))?;
        active.bound = true;
        state.active.insert(msg.id.clone(), active);
        Ok(())
    }

    async fn inbound_returned(&self, msg: &ChannelMessage) -> anyhow::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        let active = state
            .active
            .remove(&msg.id)
            .ok_or_else(|| anyhow::anyhow!("fixture returned unknown"))?;
        anyhow::ensure!(
            active.bound && projection_matches(&active.original, msg),
            "fixture returned denied"
        );
        state.returned += 1;
        Ok(())
    }
    async fn inbound_control_returned(&self, msg: &ChannelMessage, _: &str) -> anyhow::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        let active = state
            .active
            .remove(&msg.id)
            .ok_or_else(|| anyhow::anyhow!("fixture control unknown"))?;
        anyhow::ensure!(
            projection_matches(&active.original, msg),
            "fixture control denied"
        );
        Ok(())
    }
    async fn send(&self, message: &SendMessage) -> anyhow::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.expire(Instant::now());
        anyhow::ensure!(
            message.recipient == OWNER
                && message.attachments.is_empty()
                && message.thread_ts.is_none(),
            "fixture send denied"
        );
        // Only an exact, live, bound receipt can authorize one local synthetic
        // response. Another active receipt is not authority for an old reply.
        // The runtime derives in_reply_to from the post-hook message ID; an
        // altered ID is deliberately refused, not remapped by guessing.
        anyhow::ensure!(
            message.merged_in_reply_to.is_empty(),
            "fixture merged reply denied"
        );
        let id = message
            .in_reply_to
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("fixture reply id absent"))?;
        let authorized = state
            .active
            .get(id)
            .is_some_and(|a| a.bound && !a.sent && state.gate.check_chat(a.captured).is_ok());
        anyhow::ensure!(authorized, "fixture send authority denied");
        state
            .active
            .get_mut(id)
            .expect("exact receipt under same fixture lock")
            .sent = true;
        state.sends.push(message.content.clone());
        Ok(())
    }
}

fn context(
    f: Arc<AccountFixture>,
    observer: Arc<RecordingObserver>,
    hooks: Option<Arc<zeroclaw_runtime::hooks::HookRunner>>,
) -> Arc<ChannelRuntimeContext> {
    let channel: Arc<dyn Channel> = f.clone();
    let mut ctx = test_runtime_ctx_with_observer(
        channel.clone(),
        Arc::new(DummyModelProvider),
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        hooks,
        observer,
    );
    // Exact test registration. Existing global dispatcher may bypass admission
    // on registry miss and permits some bare-channel fallbacks. No production
    // registration is enabled by this fixture; fix that boundary before use.
    let key = format!("{KIND}.{ALIAS}");
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(HashMap::from([(key.clone(), channel.clone())]));
    assert!(Arc::ptr_eq(
        ctx.channels_by_name.get(&key).unwrap(),
        &channel
    ));
    let mut canonical = ChannelMessage::new("canonical-projection", OWNER, OWNER, "", KIND, 100);
    canonical.channel_alias = Some(ALIAS.into());
    let history = runtime_conversation_history_key(&ctx, &canonical);
    f.state.lock().unwrap().route = Some((ctx.agent_alias.to_string(), history));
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
async fn telegram_account_dispatch_single_real_agent_bracket_and_durable_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("receipts.sqlite");
    let f = Arc::new(AccountFixture::open(&db, 1));
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None);
    let first = f
        .candidate(7, "synthetic private question", Instant::now())
        .unwrap();
    let repeat = f
        .candidate(7, "synthetic private question", Instant::now())
        .unwrap();
    assert_ne!(first.id, repeat.id);
    dispatch(ctx, vec![first, repeat]).await;
    {
        let state = f.state.lock().unwrap();
        assert_eq!(state.sends.len(), 1);
        assert_eq!(state.returned, 1);
        assert!(state.pending.is_empty() && state.active.is_empty());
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
    drop(f);
    let f = Arc::new(AccountFixture::open(&db, 2));
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None);
    let replay = f
        .candidate(7, "synthetic private question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert!(f.state.lock().unwrap().sends.is_empty());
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
        let dir = tempfile::tempdir().unwrap();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
        let observer = Arc::new(RecordingObserver::default());
        let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
        hooks.register(Box::new(Rewrite {
            change_route,
            change_id,
            change_platform_identity,
        }));
        let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks)));
        let msg = f
            .candidate(7, "synthetic original question", Instant::now())
            .unwrap();
        dispatch(ctx, vec![msg]).await;
        let state = f.state.lock().unwrap();
        let allowed = !change_route && !change_id && !change_platform_identity;
        assert_eq!(state.sends.len(), usize::from(allowed));
        assert_eq!(state.returned, usize::from(allowed));
        assert!(state.active.is_empty());
        let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
        assert_eq!(starts.len(), usize::from(allowed));
        assert_eq!(starts, ends);
    }
}

#[tokio::test]
async fn telegram_account_dispatch_tamper_revocation_and_expired_no_runtime_effect() {
    let dir = tempfile::tempdir().unwrap();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None);
    let old = f
        .candidate(8, "synthetic stale question", Instant::now())
        .unwrap();
    f.revoke();
    assert!(
        f.candidate(9, "synthetic no grant", Instant::now())
            .is_err()
    );
    {
        let mut state = f.state.lock().unwrap();
        state.gate.set_consent(true, true).unwrap();
    }
    let mut tampered = f
        .candidate(7, "synthetic question", Instant::now())
        .unwrap();
    tampered.sender = "43".into();
    let expired = f
        .candidate(10, "synthetic expiring question", Instant::now())
        .unwrap();
    f.state
        .lock()
        .unwrap()
        .pending
        .get_mut(&expired.id)
        .unwrap()
        .deadline = Instant::now();
    dispatch(ctx, vec![tampered, old, expired]).await;
    assert!(f.state.lock().unwrap().sends.is_empty());
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
}

/// The two receipts enter through the actual Channel methods and the real
/// IngressReceipt projection. This is a focused outbound-correlation test,
/// not a second dispatcher or native delivery protocol.
#[tokio::test]
async fn telegram_account_dispatch_reply_requires_exact_bound_receipt_not_any_active() {
    let dir = tempfile::tempdir().unwrap();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
    let observer = Arc::new(RecordingObserver::default());
    let _ctx = context(f.clone(), observer, None);
    let (agent, history) = f.state.lock().unwrap().route.clone().unwrap();
    let a = f.candidate(20, "first", Instant::now()).unwrap();
    assert!(f.admit_inbound(&a).await.unwrap());
    let a_receipt = IngressReceipt::new(f.clone(), &a);
    f.inbound_runtime_bound(&a_receipt.message, &agent, &history)
        .await
        .unwrap();
    f.inbound_returned(&a_receipt.message).await.unwrap();
    let b = f.candidate(21, "second", Instant::now()).unwrap();
    assert!(f.admit_inbound(&b).await.unwrap());
    let b_receipt = IngressReceipt::new(f.clone(), &b);
    f.inbound_runtime_bound(&b_receipt.message, &agent, &history)
        .await
        .unwrap();
    assert!(f.send(&SendMessage::reply_to(&a, "stale A")).await.is_err());
    assert!(
        f.send(&SendMessage::new("unassociated", OWNER))
            .await
            .is_err()
    );
    let mut wrong = SendMessage::reply_to(&b, "wrong owner");
    wrong.recipient = "43".into();
    assert!(f.send(&wrong).await.is_err());
    f.send(&SendMessage::reply_to(&b, "exact B")).await.unwrap();
    assert!(
        f.send(&SendMessage::reply_to(&b, "duplicate B"))
            .await
            .is_err()
    );
    f.inbound_returned(&b_receipt.message).await.unwrap();
    assert_eq!(
        f.state.lock().unwrap().sends.as_slice(),
        &["exact B".to_string()]
    );
}

#[tokio::test]
async fn telegram_account_dispatch_missing_exact_registry_denies_before_claim() {
    let dir = tempfile::tempdir().unwrap();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
    let observer = Arc::new(RecordingObserver::default());
    let mut ctx = context(f.clone(), observer.clone(), None);
    let channel: Arc<dyn Channel> = f.clone();
    // A bare entry must not authorize a qualified account, even though legacy
    // lookup falls back to bare entries for other channel types.
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(HashMap::from([(KIND.into(), channel)]));
    let a = f
        .candidate(60, "synthetic question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![a]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    let ctx = context(f.clone(), observer.clone(), None);
    let same_key = f
        .candidate(60, "synthetic question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![same_key]).await;
    assert_eq!(f.state.lock().unwrap().sends.len(), 1);
    let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
    assert_eq!(starts.len(), 1);
    assert_eq!(starts, ends);
}

#[tokio::test]
async fn telegram_account_dispatch_malformed_namespace_and_control_denied() {
    let dir = tempfile::tempdir().unwrap();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None);
    let mut colon = f
        .candidate(61, "synthetic question", Instant::now())
        .unwrap();
    colon.channel = "telegram_account:other".into();
    let mut alias = f
        .candidate(62, "synthetic question", Instant::now())
        .unwrap();
    alias.channel_alias = None;
    let stop = f.candidate(63, "/stop", Instant::now()).unwrap();
    let approve = f
        .candidate(64, "approve synthetic-run#0", Instant::now())
        .unwrap();
    dispatch(ctx, vec![colon, alias, stop, approve]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert!(f.state.lock().unwrap().sends.is_empty());
    // No prior durable claim for the rejected stop event.
    let ctx = context(f.clone(), observer.clone(), None);
    let fresh = f
        .candidate(63, "ordinary synthetic question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![fresh]).await;
    assert_eq!(f.state.lock().unwrap().sends.len(), 1);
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
        self.0.revoke();
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_revocation_after_admitted_hook_blocks_agent_bind() {
    let dir = tempfile::tempdir().unwrap();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite"), 1));
    let observer = Arc::new(RecordingObserver::default());
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(RevokeInsideHook(f.clone())));
    let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks)));
    let msg = f
        .candidate(65, "ordinary synthetic question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![msg]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert!(f.state.lock().unwrap().sends.is_empty());
    // The admitted-unknown row survives even after the grant is renewed.
    f.state
        .lock()
        .unwrap()
        .gate
        .set_consent(true, true)
        .unwrap();
    let ctx = context(f.clone(), observer.clone(), None);
    let replay = f
        .candidate(65, "ordinary synthetic question", Instant::now())
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert!(f.state.lock().unwrap().sends.is_empty());
}
