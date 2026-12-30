//! Experimental ordinary Telegram account channel, default off.
//! The trusted native transport supplies verified identity and typed updates.
//! No account login, raw RPC, native dependency, or configuration factory here.

use crate::telegram_owner_gate::{
    AdmittedText, Authority, Denied, Enrollment, MAX_EVENT_AGE_SECS, MAX_TEXT_BYTES, MessageMeta,
    OwnerGate, SqliteStore,
};
use anyhow::{Result, ensure};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc as async_mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zeroclaw_api::{
    attribution::{Attributable, ChannelKind, Role},
    channel::{Channel, ChannelConversationScope, ChannelMessage, SendMessage},
};
const KIND: &str = "telegram_account";
const CAPACITY: usize = 8;
pub const MAX_ACCOUNT_TEXT_BYTES: usize = MAX_TEXT_BYTES;
pub const MAX_ACCOUNT_EVENT_AGE_SECS: u64 = MAX_EVENT_AGE_SECS;
const TTL: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);

/// Persistent local enrollment. IDs must come from explicit enrollment, not a
/// remotely supplied message, username or inference.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AccountEnrollment {
    pub account_generation: u64,
    pub self_id: u64,
    pub owner_id: u64,
    pub owner_chat_id: u64,
}
impl From<AccountEnrollment> for Enrollment {
    fn from(e: AccountEnrollment) -> Self {
        Self {
            account_generation: e.account_generation,
            self_id: e.self_id,
            owner_id: e.owner_id,
            owner_chat_id: e.owner_chat_id,
        }
    }
}

/// The native transport must resolve the verified exact ordinary private user
/// and chat with fresh, exact per-request TDLib correlation before returning.
pub struct VerifiedIdentity {
    pub self_id: u64,
    pub owner_id: u64,
    pub owner_chat_id: u64,
    pub ordinary_private: bool,
}
pub struct IdentityTicket(u128);
/// Opaque exact verified account identity epoch, independent of local consent revisions.
#[derive(Clone, Copy)]
pub struct NativeIdentityEpoch(Authority);
/// Move-only trusted local consent decision tied to the exact actor authority,
/// including identity epoch and consent revision at presentation.
pub struct NativeConsentTicket {
    authority: Authority,
    decision_revision: u64,
}
/// One native receive attempt, minted by the account actor before polling.
pub struct SelectiveReceiveWindow {
    authority: Authority,
    enrollment: AccountEnrollment,
    grant_secs: u64,
    received: Instant,
    deadline: Instant,
}
impl SelectiveReceiveWindow {
    pub fn enrollment(&self) -> AccountEnrollment {
        self.enrollment
    }
}
/// Move-only admission metadata; never a transferable native client handle.
pub struct SelectiveTextReceipt {
    window: SelectiveReceiveWindow,
    message_id: u64,
    sent_at_secs: u64,
}
impl SelectiveTextReceipt {
    /// Local monotonic bound only. The actor rechecks authority at submit.
    pub fn check_projection_deadline(&self) -> Result<()> {
        ensure!(
            Instant::now() < self.window.deadline,
            "account selective receive deadline"
        );
        Ok(())
    }
}

/// Trusted transport metadata projection, not an arbitrary JSON/RPC surface.
/// Native code must reject unsupported raw forms before constructing this.
pub struct TextUpdate {
    pub chat_id: u64,
    pub sender_id: u64,
    pub message_id: u64,
    pub sent_at_secs: u64,
    pub ordinary_private_human: bool,
    pub safe_unforwarded_non_ephemeral: bool,
    pub body: String,
}
impl TextUpdate {
    fn meta(&self) -> MessageMeta {
        MessageMeta {
            chat_id: self.chat_id,
            sender_id: self.sender_id,
            message_id: self.message_id,
            sent_at_secs: self.sent_at_secs,
            ordinary_private_human: self.ordinary_private_human,
            safe_unforwarded_non_ephemeral: self.safe_unforwarded_non_ephemeral,
        }
    }
}

/// Native transport must report Delivered only after matching final success
/// update, never local acceptance or quick ACK. Unknown is not retryable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionOutcome {
    Delivered,
    Rejected,
    Unknown,
}
/// A one-shot command produced only after exact current bound receipt. The
/// transport owns final correlation; consuming this object ends the command.
pub struct OutboundText {
    id: String,
    captured: Authority,
    text: String,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
/// Native transport may access payload only after exact actor claim; previous
/// claimed I/O may race revocation and is not retractable.
pub struct ClaimedOutboundText {
    chat_id: u64,
    text: String,
    id: String,
    captured: Authority,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
impl ClaimedOutboundText {
    pub fn chat_id(&self) -> u64 {
        self.chat_id
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    pub fn cancelled_or_expired(&self) -> bool {
        self.completion.is_closed()
            || Instant::now() >= self.deadline
            || self
                .cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }
}
struct Pending {
    captured: Authority,
    meta: MessageMeta,
    original: ChannelMessage,
    deadline: Instant,
}
struct Active {
    captured: Authority,
    native_message_id: u64,
    reaction_started: bool,
    original: ChannelMessage,
    deadline: Instant,
    admitted: Option<AdmittedText>,
    bound: bool,
    sent: bool,
    claimed: bool,
    handed_off: bool,
}
/// Move-only requested reaction, with no model-supplied native identifier.
pub struct NativeReactionOffer {
    id: String,
    captured: Authority,
    chat_id: u64,
    message_id: u64,
    emoji: String,
    deadline: Instant,
    handed_off: bool,
    completion: oneshot::Sender<bool>,
}
impl NativeReactionOffer {
    pub fn target(&self) -> (u64, u64) {
        (self.chat_id, self.message_id)
    }
    pub fn emoji(&self) -> &str {
        &self.emoji
    }
    pub fn cancelled_or_expired(&self) -> bool {
        self.completion.is_closed() || Instant::now() >= self.deadline
    }
}

struct TypingIntent {
    receipt: Option<String>,
    captured: Authority,
    deadline: Instant,
}

struct State {
    gate: OwnerGate<SqliteStore>,
    // Dropped after the gate/connection, keeping receipt ownership until close.
    _database_lease: DatabaseLease,
    enrollment: AccountEnrollment,
    alias: String,
    identity_ticket: Option<u128>,
    // Wall time is an actor-owned fact of the exact consent revision.
    selective_grant: Option<(Authority, u64)>,
    selective_wall_high_water: u64,
    pending: HashMap<String, Pending>,
    active: HashMap<String, Active>,
    route: Option<(String, String)>,
    native_registered: bool,
    typing_intent: Option<TypingIntent>,
    typing_claimed: Option<Authority>,
    // Explicit local denial invalidates presented tickets even if Chat is
    // already disabled and the generic gate's consent revision is unchanged.
    native_consent_revision: u64,
}
impl State {
    fn selective_now(&mut self) -> Result<u64> {
        match unix_now() {
            Ok(now) if now != 0 && now >= self.selective_wall_high_water => {
                self.selective_wall_high_water = now;
                Ok(now)
            }
            _ => {
                self.selective_grant = None;
                self.identity_ticket = None;
                self.clear_captures();
                self.gate
                    .invalidate()
                    .map_err(|_| anyhow::Error::msg("account authority closed"))?;
                Err(anyhow::Error::msg(
                    "account receive clock regressed or unavailable",
                ))
            }
        }
    }
    fn check_selective_window(&mut self, window: &SelectiveReceiveWindow) -> Result<u64> {
        let now = self.selective_now()?;
        ensure!(
            Instant::now() < window.deadline
                && window.enrollment == self.enrollment
                && self.selective_grant == Some((window.authority, window.grant_secs))
                && self.gate.check_chat(window.authority).is_ok(),
            "account selective receive window denied"
        );
        Ok(now)
    }
    fn check_selective_meta(
        &mut self,
        window: &SelectiveReceiveWindow,
        message_id: u64,
        sent_at_secs: u64,
    ) -> Result<()> {
        let now = self.check_selective_window(window)?;
        ensure!(self.route.is_some(), "account route absent");
        ensure!(
            sent_at_secs > window.grant_secs,
            "account pregrant message denied"
        );
        let meta = MessageMeta {
            chat_id: self.enrollment.owner_chat_id,
            sender_id: self.enrollment.owner_id,
            message_id,
            sent_at_secs,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
        };
        self.gate
            .check_text_meta(window.authority, &meta, now)
            .map_err(|_| anyhow::Error::msg("account selective metadata denied"))?;
        Ok(())
    }
    fn apply_consent(&mut self, chat: bool) -> Result<()> {
        self.clear_captures();
        let now = self.selective_now()?;
        self.gate
            .set_consent(chat)
            .map_err(|_| anyhow::Error::msg("account consent denied"))?;
        if chat {
            let authority = self
                .gate
                .capture()
                .map_err(|_| anyhow::Error::msg("account authority denied"))?;
            if !self
                .selective_grant
                .is_some_and(|(previous, _)| previous == authority)
            {
                self.selective_grant = Some((authority, now));
            }
        } else {
            self.selective_grant = None;
        }
        Ok(())
    }
    fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, p| now < p.deadline);
        self.active.retain(|_, a| now < a.deadline);
    }
    fn clear_captures(&mut self) {
        self.pending.clear();
        self.active.clear();
        self.typing_intent = None;
        self.typing_claimed = None;
    }
}
/// Single-process receipt ownership, not the TDLib database lease.
struct DatabaseLease(PathBuf);
static OWNED_DATABASES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::OnceLock::new();
impl DatabaseLease {
    #[cfg(unix)]
    fn acquire(path: PathBuf) -> Result<Self> {
        ensure!(path.is_absolute(), "account receipt path must be absolute");
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::Error::msg("account receipt parent absent"))?;
        let parent = parent.canonicalize()?;
        let path = parent.join(
            path.file_name()
                .ok_or_else(|| anyhow::Error::msg("account receipt name absent"))?,
        );
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
            ensure!(
                std::fs::metadata(&parent)?.permissions().mode() & 0o077 == 0,
                "account receipt directory not private"
            );
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => ensure!(
                    meta.is_file() && meta.nlink() == 1 && meta.permissions().mode() & 0o077 == 0,
                    "account receipt file not private regular file"
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        let mut owned = OWNED_DATABASES
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| anyhow::Error::msg("account receipt owner lock unavailable"))?;
        ensure!(
            owned.insert(path.clone()),
            "account receipt database already owned"
        );
        Ok(Self(path))
    }
    #[cfg(not(unix))]
    fn acquire(_: PathBuf) -> Result<Self> {
        anyhow::bail!("account receipt directory protection not supported on this platform")
    }
}
impl Drop for DatabaseLease {
    fn drop(&mut self) {
        if let Ok(mut owned) = OWNED_DATABASES.get_or_init(Default::default).lock() {
            owned.remove(&self.0);
        }
    }
}

/// Authority-changing operation or sole listener that fails or is abandoned
/// must not leave the old worker eligible. Cancelling does not recall work
/// already claimed by an external transport.
struct StopOnDrop {
    stop: CancellationToken,
    armed: bool,
}
impl StopOnDrop {
    fn new(stop: CancellationToken) -> Self {
        Self { stop, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.stop.cancel();
        }
    }
}
enum CloseState {
    Waiting(oneshot::Receiver<()>),
    Closed,
    Failed,
}

type Work = Box<dyn FnOnce(&mut State) + Send>;
/// All state/SQLite operations execute on one bounded dedicated worker; no DB
/// operation runs on the async executor or holds a lock across await.
struct Worker {
    tx: SyncSender<Work>,
    stop: CancellationToken,
    done: Mutex<CloseState>,
}
impl Worker {
    async fn start(enrollment: AccountEnrollment, alias: String, db: PathBuf) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Work>(CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let stop = CancellationToken::new();
        let worker_stop = stop.clone();
        std::thread::Builder::new()
            .name("telegram-account".into())
            .spawn(move || {
                let init = (|| -> Result<State> {
                    let lease = DatabaseLease::acquire(db)?;
                    let gate = OwnerGate::new(
                        enrollment.into(),
                        uuid::Uuid::new_v4().as_u128(),
                        SqliteStore::open(&lease.0)?,
                    )
                    .map_err(|_| anyhow::Error::msg("account enrollment invalid"))?;
                    Ok(State {
                        gate,
                        _database_lease: lease,
                        enrollment,
                        alias,
                        identity_ticket: None,
                        selective_grant: None,
                        selective_wall_high_water: 0,
                        pending: HashMap::new(),
                        active: HashMap::new(),
                        route: None,
                        native_registered: false,
                        typing_intent: None,
                        typing_claimed: None,
                        native_consent_revision: 0,
                    })
                })();
                let mut state = match init {
                    Ok(state) => {
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                        state
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                while !worker_stop.is_cancelled() {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(work) if !worker_stop.is_cancelled() => work(&mut state),
                        Ok(_) => break,
                        Err(RecvTimeoutError::Timeout) => state.expire(Instant::now()),
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                drop(state);
                let _ = done_tx.send(());
            })?;
        let worker = Self {
            tx,
            stop,
            done: Mutex::new(CloseState::Waiting(done_rx)),
        };
        tokio::time::timeout(COMMAND_TIMEOUT, ready_rx).await???;
        Ok(worker)
    }
    async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        ensure!(!self.stop.is_cancelled(), "account worker closed");
        let (reply_tx, reply_rx) = oneshot::channel();
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let stop = self.stop.clone();
        self.tx
            .try_send(Box::new(move |state| {
                if stop.is_cancelled() || Instant::now() >= deadline || reply_tx.is_closed() {
                    return;
                }
                let _ = reply_tx.send(f(state));
            }))
            .map_err(|_| anyhow::Error::msg("account worker unavailable"))?;
        match tokio::time::timeout(COMMAND_TIMEOUT, reply_rx).await {
            Ok(Ok(result)) => result,
            _ => {
                self.stop.cancel();
                Err(anyhow::Error::msg("account worker outcome unknown"))
            }
        }
    }
    fn call_native<T: Send + 'static>(
        &self,
        deadline: Instant,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        ensure!(
            tokio::runtime::Handle::try_current().is_err(),
            "account native capture requires dedicated thread"
        );
        ensure!(
            !self.stop.is_cancelled() && Instant::now() < deadline,
            "account worker unavailable"
        );
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let stop = self.stop.clone();
        self.tx
            .try_send(Box::new(move |state| {
                if stop.is_cancelled() || Instant::now() >= deadline {
                    return;
                }
                let _ = reply_tx.try_send(f(state));
            }))
            .map_err(|_| anyhow::Error::msg("account worker unavailable"))?;
        match reply_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) if Instant::now() < deadline && !self.stop.is_cancelled() => result,
            _ => {
                // Never consume late authority. The exact actor is sealed on
                // ambiguous synchronous outcome, like the async command lane.
                self.stop.cancel();
                Err(anyhow::Error::msg("account native capture outcome unknown"))
            }
        }
    }
    async fn close(&self) -> Result<()> {
        self.stop.cancel();
        let mut done = self.done.lock().await;
        match &mut *done {
            CloseState::Closed => Ok(()),
            CloseState::Failed => Err(anyhow::Error::msg(
                "account worker failed before close confirmation",
            )),
            CloseState::Waiting(rx) => match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
                Ok(Ok(())) => {
                    *done = CloseState::Closed;
                    Ok(())
                }
                Ok(Err(_)) => {
                    *done = CloseState::Failed;
                    Err(anyhow::Error::msg(
                        "account worker failed before close confirmation",
                    ))
                }
                Err(_) => Err(anyhow::Error::msg("account worker close timeout")),
            },
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Programmatic experimental Channel construction only; no daemon registry
/// factory or live credentials. The owner must keep exactly one instance per
/// private database and await close before replacing it.
pub struct TelegramAccountChannel {
    alias: String,
    owner_chat_id: u64,
    worker: Worker,
    incoming_tx: async_mpsc::Sender<ChannelMessage>,
    incoming_rx: Mutex<Option<async_mpsc::Receiver<ChannelMessage>>>,
    outgoing_tx: async_mpsc::Sender<OutboundText>,
    listener_cancel: std::sync::Mutex<Option<CancellationToken>>,
    typing_pending: AtomicBool,
    explicit_reactions: bool,
    reaction_tx: async_mpsc::Sender<NativeReactionOffer>,
    reaction_rx: Mutex<Option<async_mpsc::Receiver<NativeReactionOffer>>>,
}
impl TelegramAccountChannel {
    pub async fn open(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_explicit_reactions(alias, enrollment, db, false).await
    }

    /// Explicit local opt-in for a dedicated ordinary account. TDLib has no
    /// atomic compare-and-set reaction operation across other logged-in clients.
    /// Never enable on an account whose reactions are being manually changed.
    pub async fn open_with_explicit_reactions(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        explicit_reactions: bool,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        zeroclaw_config::helpers::validate_alias_key(&alias)
            .map_err(|_| anyhow::Error::msg("invalid account alias"))?;
        let worker = Worker::start(enrollment, alias.clone(), db).await?;
        let (incoming_tx, incoming_rx) = async_mpsc::channel(CAPACITY);
        let (outgoing_tx, outgoing_rx) = async_mpsc::channel(CAPACITY);
        let (reaction_tx, reaction_rx) = async_mpsc::channel(1);
        Ok((
            Self {
                alias,
                owner_chat_id: enrollment.owner_chat_id,
                worker,
                incoming_tx,
                incoming_rx: Mutex::new(Some(incoming_rx)),
                outgoing_tx,
                listener_cancel: std::sync::Mutex::new(None),
                typing_pending: AtomicBool::new(false),
                explicit_reactions,
                reaction_tx,
                reaction_rx: Mutex::new(Some(reaction_rx)),
            },
            outgoing_rx,
        ))
    }

    /// Taken only by the sole native owner together with the outbound lane.
    pub async fn take_native_reaction_receiver(
        &self,
    ) -> Result<async_mpsc::Receiver<NativeReactionOffer>> {
        self.reaction_rx
            .lock()
            .await
            .take()
            .ok_or_else(|| anyhow::Error::msg("account reaction receiver already taken"))
    }

    async fn reaction_current(
        &self,
        epoch: NativeIdentityEpoch,
        offer: &NativeReactionOffer,
    ) -> Result<()> {
        ensure!(!offer.cancelled_or_expired(), "account reaction expired");
        let receipt = offer.id.clone();
        let captured = offer.captured;
        let deadline = offer.deadline;
        let (chat, native_message_id) = offer.target();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < deadline
                        && s.enrollment.owner_chat_id == chat
                        && s.gate.same_identity_epoch(epoch.0)
                        && s.gate.check_chat(captured).is_ok()
                        && s.active.get(&receipt).is_some_and(|a| {
                            a.bound
                                && !a.sent
                                && a.captured == captured
                                && a.native_message_id == native_message_id
                                && a.reaction_started
                        }),
                    "account reaction authority denied"
                );
                Ok(())
            })
            .await?;
        ensure!(!offer.cancelled_or_expired(), "account reaction expired");
        Ok(())
    }

    /// The read-only selection check may proceed only under current authority.
    pub async fn validate_native_reaction(
        &self,
        epoch: NativeIdentityEpoch,
        offer: &NativeReactionOffer,
    ) -> Result<()> {
        self.reaction_current(epoch, offer).await
    }

    /// A single actual add handoff, after the native owner checked selection.
    pub async fn authorize_native_reaction(
        &self,
        epoch: NativeIdentityEpoch,
        offer: &mut NativeReactionOffer,
    ) -> Result<()> {
        ensure!(!offer.handed_off, "account reaction already handed off");
        self.reaction_current(epoch, offer).await?;
        offer.handed_off = true;
        Ok(())
    }

    /// Only exact terminal Ok on an authorized native handoff can succeed.
    pub async fn complete_native_reaction(
        &self,
        epoch: NativeIdentityEpoch,
        offer: NativeReactionOffer,
        delivered: bool,
    ) {
        let accepted =
            delivered && offer.handed_off && self.reaction_current(epoch, &offer).await.is_ok();
        let _ = offer.completion.send(accepted);
    }

    async fn queue_typing(&self, recipient: &str, typing: bool) -> Result<()> {
        ensure!(
            recipient == self.owner_chat_id.to_string(),
            "account typing recipient denied"
        );
        let queued = self
            .worker
            .call(move |s| {
                let now = Instant::now();
                s.expire(now);
                let deadline = now + COMMAND_TIMEOUT;
                if typing {
                    // The shared scoped typing controller calls this only after
                    // binding the turn. Never authorize from identity alone.
                    let Some((id, active)) = s
                        .active
                        .iter()
                        .filter(|(_, a)| {
                            a.bound && !a.sent && s.gate.check_chat(a.captured).is_ok()
                        })
                        .max_by_key(|(_, a)| a.deadline)
                    else {
                        return Ok(false);
                    };
                    s.typing_intent = Some(TypingIntent {
                        receipt: Some(id.clone()),
                        captured: active.captured,
                        deadline: deadline.min(active.deadline),
                    });
                } else {
                    // Supersede an unsent start, and only send cancellation if
                    // there was an actual earlier native handoff in this epoch.
                    s.typing_intent = s
                        .typing_claimed
                        .filter(|authority| s.gate.check_chat(*authority).is_ok())
                        .map(|captured| TypingIntent {
                            receipt: None,
                            captured,
                            deadline,
                        });
                }
                Ok(s.typing_intent.is_some())
            })
            .await?;
        if queued {
            self.typing_pending.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Consume at most one action on the sole native owner after an idle
    /// receive. Re-check captured authority and the bound receipt at handoff.
    /// Revocation after a successful handoff cannot retract in-flight I/O.
    pub async fn claim_native_typing(&self, epoch: NativeIdentityEpoch) -> Result<Option<bool>> {
        if !self.typing_pending.swap(false, Ordering::AcqRel) {
            return Ok(None);
        }
        self.worker
            .call(move |s| {
                let now = Instant::now();
                s.expire(now);
                let Some(intent) = s.typing_intent.take() else {
                    return Ok(None);
                };
                if now >= intent.deadline
                    || !s.gate.same_identity_epoch(epoch.0)
                    || s.gate.check_chat(intent.captured).is_err()
                {
                    return Ok(None);
                }
                if let Some(id) = intent.receipt {
                    if !s
                        .active
                        .get(&id)
                        .is_some_and(|a| a.bound && !a.sent && a.captured == intent.captured)
                    {
                        return Ok(None);
                    }
                    s.typing_claimed = Some(intent.captured);
                    Ok(Some(true))
                } else {
                    s.typing_claimed = None;
                    Ok(Some(false))
                }
            })
            .await
    }

    /// One-shot trusted supervisor registration; no model-supplied scope.
    pub async fn claim_native_registration(&self) -> Result<ChannelMessage> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|state| {
                ensure!(
                    !state.native_registered,
                    "native supervisor registration already claimed"
                );
                state.native_registered = true;
                let mut msg = ChannelMessage::new(
                    "native-account-registration",
                    state.enrollment.owner_id.to_string(),
                    state.enrollment.owner_chat_id.to_string(),
                    "",
                    KIND,
                    0,
                );
                msg.channel_alias = Some(state.alias.clone());
                Ok(msg)
            })
            .await;
        // Worker.call itself seals ambiguous timeouts. A definite returned
        // result (including an existing registration or full queue) must not
        // seal the valid current owner. A cancelled await does seal it.
        guard.disarm();
        result
    }

    /// Trusted transport verifies it is attached to this exact actor enrollment.
    pub async fn check_transport_enrollment(&self, enrollment: AccountEnrollment) -> Result<()> {
        self.worker
            .call(move |state| {
                ensure!(
                    state.enrollment == enrollment,
                    "account transport enrollment mismatch"
                );
                Ok(())
            })
            .await
    }

    /// Fail closed if the sole native owner is lost or cannot confirm revocation.
    /// This does not close native TDLib or retract already claimed I/O.
    pub fn native_transport_is_sealed(&self) -> bool {
        self.worker.stop.is_cancelled()
    }
    pub fn seal_native_transport(&self) {
        self.worker.stop.cancel();
    }

    /// Start a fresh authorization epoch and mint one-use verification ticket.
    /// The transport owns actual getMe/user/chat request tickets and privacy
    /// projections; it may not report unverified results through this seam.
    pub async fn begin_authorization(&self) -> Result<IdentityTicket> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.gate
                    .begin_auth()
                    .map_err(|_| anyhow::Error::msg("account auth closed"))?;
                s.clear_captures();
                s.selective_grant = None;
                let ticket = uuid::Uuid::new_v4().as_u128();
                s.identity_ticket = Some(ticket);
                Ok(IdentityTicket(ticket))
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    /// The exact one-use native verification ticket yields an opaque identity
    /// epoch; the transport cannot rebind to a later actor identity.
    pub async fn verify_native_identity(
        &self,
        ticket: IdentityTicket,
        identity: VerifiedIdentity,
    ) -> Result<NativeIdentityEpoch> {
        self.worker
            .call(move |s| {
                ensure!(s.identity_ticket == Some(ticket.0), "stale identity ticket");
                s.identity_ticket = None;
                s.gate
                    .verify_identity(
                        identity.self_id,
                        identity.owner_id,
                        identity.owner_chat_id,
                        identity.ordinary_private,
                    )
                    .map_err(|_| anyhow::Error::msg("account identity denied"))?;
                s.gate
                    .capture()
                    .map(NativeIdentityEpoch)
                    .map_err(|_| anyhow::Error::msg("account identity denied"))
            })
            .await
    }
    pub async fn invalidate_identity(&self) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.identity_ticket = None;
                s.selective_grant = None;
                s.clear_captures();
                s.gate
                    .invalidate()
                    .map_err(|_| anyhow::Error::msg("account authority closed"))?;
                Ok(())
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    /// Route binding provided by the existing runtime using canonical key,
    /// not an independently invented history formula. Bind once.
    pub async fn bind_owner_route(&self, agent: String, history: String) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.native_registered && !agent.is_empty() && !history.is_empty(),
                    "invalid owner route"
                );
                if let Some(route) = s.route.as_ref() {
                    ensure!(route == &(agent, history), "owner route replacement denied");
                } else {
                    s.route = Some((agent, history));
                }
                Ok(())
            })
            .await
    }

    pub async fn prepare_native_chat_consent(&self) -> Result<NativeConsentTicket> {
        self.worker
            .call(|s| {
                s.gate
                    .capture()
                    .map(|authority| NativeConsentTicket {
                        authority,
                        decision_revision: s.native_consent_revision,
                    })
                    .map_err(|_| anyhow::Error::msg("account identity unverified"))
            })
            .await
    }
    pub async fn grant_native_chat_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                ensure!(
                    s.gate
                        .capture()
                        .is_ok_and(|current| current == ticket.authority)
                        && s.native_consent_revision == ticket.decision_revision,
                    "account native consent ticket stale"
                );
                let Some(next) = s.native_consent_revision.checked_add(1) else {
                    s.selective_grant = None;
                    s.clear_captures();
                    s.gate
                        .invalidate()
                        .map_err(|_| anyhow::Error::msg("account authority closed"))?;
                    return Err(anyhow::Error::msg(
                        "account native consent revision exhausted",
                    ));
                };
                s.native_consent_revision = next;
                s.apply_consent(true)
            })
            .await;
        guard.disarm();
        result
    }
    pub async fn revoke_native_chat_consent(&self) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.native_consent_revision =
                    s.native_consent_revision.checked_add(1).ok_or_else(|| {
                        anyhow::Error::msg("account native consent revision exhausted")
                    })?;
                s.apply_consent(false)
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    pub async fn native_identity_available(&self) -> Result<()> {
        self.worker
            .call(|s| {
                s.gate
                    .capture()
                    .map(|_| ())
                    .map_err(|_| anyhow::Error::msg("account identity unverified"))
            })
            .await
    }

    /// Capture at the trusted receive boundary, before handing the update to
    /// any backlog. Never recapture old raw messages after consent changes.
    pub fn begin_selective_receive_for(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<SelectiveReceiveWindow> {
        let received = Instant::now();
        let deadline = received
            .checked_add(COMMAND_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("account receive deadline overflow"))?;
        self.worker.call_native(deadline, move |s| {
            s.selective_now()?;
            ensure!(
                s.gate.same_identity_epoch(identity.0),
                "account native identity epoch changed"
            );
            let (authority, grant_secs) = s
                .selective_grant
                .ok_or_else(|| anyhow::Error::msg("account selective grant absent"))?;
            s.gate
                .check_chat(authority)
                .map_err(|_| anyhow::Error::msg("account Chat grant absent"))?;
            Ok(SelectiveReceiveWindow {
                authority,
                enrollment: s.enrollment,
                grant_secs,
                received,
                deadline,
            })
        })
    }
    /// Exact window and metadata must be checked before content projection.
    pub fn capture_selective_receive(
        &self,
        window: SelectiveReceiveWindow,
        message_id: u64,
        sent_at_secs: u64,
    ) -> Result<SelectiveTextReceipt> {
        self.worker.call_native(window.deadline, move |s| {
            s.check_selective_meta(&window, message_id, sent_at_secs)?;
            Ok(SelectiveTextReceipt {
                window,
                message_id,
                sent_at_secs,
            })
        })
    }
    pub async fn submit_selective_text(
        &self,
        receipt: SelectiveTextReceipt,
        update: TextUpdate,
    ) -> Result<()> {
        ensure!(
            update.message_id == receipt.message_id
                && update.sent_at_secs == receipt.sent_at_secs
                && update.chat_id == receipt.window.enrollment.owner_chat_id
                && update.sender_id == receipt.window.enrollment.owner_id,
            "account selective receipt mismatch"
        );
        ensure!(
            update.body.len() <= MAX_ACCOUNT_TEXT_BYTES && !update.body.trim().is_empty(),
            "account body denied"
        );
        // Move the receipt into the same actor transaction as prepare;
        // no await between grant validation and pending admission.
        let msg = self
            .worker
            .call(move |s| {
                let now_secs = s.check_selective_window(&receipt.window)?;
                s.check_selective_meta(&receipt.window, receipt.message_id, receipt.sent_at_secs)?;
                let captured = receipt.window.authority;
                let received = receipt.window.received;
                let now = Instant::now();
                s.expire(now);
                ensure!(
                    s.pending.len() + s.active.len() < CAPACITY,
                    "account ingress capacity"
                );
                ensure!(s.route.is_some(), "account route absent");
                let meta = update.meta();
                s.gate
                    .check_text_meta(captured, &meta, now_secs)
                    .map_err(|_| anyhow::Error::msg("account metadata denied"))?;
                ensure!(
                    update.body.len() <= MAX_ACCOUNT_TEXT_BYTES && !update.body.trim().is_empty(),
                    "account body denied"
                );
                let deadline = received
                    .checked_add(TTL)
                    .ok_or_else(|| anyhow::Error::msg("account deadline overflow"))?;
                ensure!(received <= now && now < deadline, "account message expired");
                let id = uuid::Uuid::new_v4().to_string();
                ensure!(
                    !s.pending.contains_key(&id) && !s.active.contains_key(&id),
                    "account receipt collision"
                );
                let mut msg = ChannelMessage::new(
                    id.clone(),
                    s.enrollment.owner_id.to_string(),
                    s.enrollment.owner_chat_id.to_string(),
                    update.body,
                    KIND,
                    meta.sent_at_secs,
                );
                msg.channel_alias = Some(s.alias.clone());
                msg.platform_sender_id = Some(s.enrollment.owner_id.to_string());
                s.pending.insert(
                    id,
                    Pending {
                        captured,
                        meta,
                        original: msg.clone(),
                        deadline,
                    },
                );
                Ok(msg)
            })
            .await?;
        self.enqueue_prepared(msg).await
    }
    async fn enqueue_prepared(&self, msg: ChannelMessage) -> Result<()> {
        let id = msg.id.clone();
        if self.incoming_tx.try_send(msg).is_err() {
            self.worker
                .call(move |s| {
                    s.pending.remove(&id);
                    Ok(())
                })
                .await?;
            return Err(anyhow::Error::msg("account ingress queue unavailable"));
        }
        Ok(())
    }
    /// Consume a pending outbound offer and recheck exact current authority
    /// before returning the body to the trusted native transport.
    pub async fn claim_outbound_for(
        &self,
        identity: NativeIdentityEpoch,
        offer: OutboundText,
    ) -> Result<ClaimedOutboundText> {
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let allowed = !offer.completion.is_closed()
                    && Instant::now() < offer.deadline
                    && s.gate.same_identity_epoch(identity.0)
                    && !offer
                        .cancel
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                    && s.active.get(&offer.id).is_some_and(|a| {
                        a.bound
                            && a.sent
                            && !a.claimed
                            && a.captured == offer.captured
                            && s.gate.check_chat(a.captured).is_ok()
                    });
                if !allowed {
                    let _ = offer.completion.send(SubmissionOutcome::Rejected);
                    return Err(anyhow::Error::msg("account outbound claim denied"));
                }
                let active = s
                    .active
                    .get_mut(&offer.id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                active.claimed = true;
                Ok(ClaimedOutboundText {
                    chat_id: s.enrollment.owner_chat_id,
                    text: offer.text,
                    id: offer.id,
                    captured: offer.captured,
                    cancel: offer.cancel,
                    deadline: offer.deadline.min(active.deadline),
                    completion: offer.completion,
                })
            })
            .await
    }
    pub async fn validate_native_claim(
        &self,
        identity: NativeIdentityEpoch,
        claim: &ClaimedOutboundText,
    ) -> Result<()> {
        ensure!(
            !claim.cancelled_or_expired(),
            "account native claim expired"
        );
        let id = claim.id.clone();
        let captured = claim.captured;
        let deadline = claim.deadline;
        let cancel = claim.cancel.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < deadline
                        && !cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                        && s.gate.same_identity_epoch(identity.0)
                        && s.gate.check_chat(captured).is_ok(),
                    "account native handoff authority denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account native receipt absent"))?;
                ensure!(
                    active.captured == captured
                        && active.bound
                        && active.sent
                        && active.claimed
                        && !active.handed_off,
                    "account native handoff already used or denied"
                );
                active.handed_off = true;
                Ok(())
            })
            .await?;
        ensure!(
            !claim.cancelled_or_expired(),
            "account native claim expired"
        );
        Ok(())
    }
    /// Complete the exact native submission under the same actor authority
    /// check. Unknown (including post-handoff revocation) is never retryable.
    pub async fn complete_native_claim(
        &self,
        identity: NativeIdentityEpoch,
        claim: ClaimedOutboundText,
        outcome: SubmissionOutcome,
    ) -> Result<SubmissionOutcome> {
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let allowed = !claim.cancelled_or_expired()
                    && s.gate.same_identity_epoch(identity.0)
                    && s.gate.check_chat(claim.captured).is_ok()
                    && s.active.get(&claim.id).is_some_and(|a| {
                        a.captured == claim.captured
                            && a.bound
                            && a.sent
                            && a.claimed
                            && a.handed_off
                    });
                let verdict = if allowed {
                    outcome
                } else {
                    SubmissionOutcome::Unknown
                };
                Ok(if claim.completion.send(verdict).is_ok() {
                    verdict
                } else {
                    SubmissionOutcome::Unknown
                })
            })
            .await
    }
    fn outbound_receipt(&self, message: &SendMessage) -> Result<String> {
        ensure!(
            message.recipient == self.owner_chat_id.to_string()
                && message.attachments.is_empty()
                && message.thread_ts.is_none()
                && message.subject.is_none()
                && message.routed_peer.is_none()
                && message.merged_in_reply_to.is_empty()
                && !message.error_notice
                && !message.force_voice
                && !message.content.is_empty()
                && message.content.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account send denied"
        );
        let id = message
            .in_reply_to
            .clone()
            .ok_or_else(|| anyhow::Error::msg("account reply id absent"))?;
        // ChannelMessage.references must be empty. The shared reply_to helper
        // appends the original id on every final reply, even for non-email
        // channels. Accept only that exact generated singleton (or absence),
        // never an unrelated or multi-message References chain.
        ensure!(
            message.references.is_empty()
                || (message.references.len() == 1 && message.references.first() == Some(&id)),
            "account reply references denied"
        );
        Ok(id)
    }

    async fn wait_outbound(
        &self,
        receipt: oneshot::Receiver<SubmissionOutcome>,
        cancel: Option<CancellationToken>,
    ) -> Result<()> {
        let result = tokio::select! {biased;
            _=self.worker.stop.cancelled()=>None,
            _=async{if let Some(c)=cancel.as_ref(){c.cancelled().await;}else{std::future::pending::<()>().await;}}=>None,
            receipt=tokio::time::timeout(COMMAND_TIMEOUT,receipt)=>receipt.ok().and_then(|r|r.ok()),
        };
        match result {
            Some(SubmissionOutcome::Delivered) => Ok(()),
            Some(SubmissionOutcome::Rejected) => Err(anyhow::Error::msg("account send rejected")),
            _ => {
                self.worker.stop.cancel();
                Err(anyhow::Error::msg("account send outcome unknown"))
            }
        }
    }
    pub async fn close(&self) -> Result<()> {
        self.worker.close().await
    }
}
fn unix_now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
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
impl Attributable for TelegramAccountChannel {
    fn role(&self) -> Role {
        Role::Channel(ChannelKind::TelegramAccount)
    }
    fn alias(&self) -> &str {
        &self.alias
    }
}
#[async_trait::async_trait]
impl Channel for TelegramAccountChannel {
    fn name(&self) -> &str {
        KIND
    }
    fn requires_individual_ingress(&self) -> bool {
        true
    }
    fn uses_cancel_token(&self) -> bool {
        true
    }
    fn set_cancel_token(&self, token: CancellationToken) {
        if let Ok(mut slot) = self.listener_cancel.lock() {
            *slot = Some(token);
        }
    }
    async fn listen(&self, tx: async_mpsc::Sender<ChannelMessage>) -> Result<()> {
        let mut rx = self
            .incoming_rx
            .lock()
            .await
            .take()
            .ok_or_else(|| anyhow::Error::msg("account listener already consumed"))?;
        // Only the acquired sole listener owns shutdown, not a failed
        // duplicate listen. Drop or any early error seals new claims.
        let _listener_guard = StopOnDrop::new(self.worker.stop.clone());
        let cancel = self
            .listener_cancel
            .lock()
            .map_err(|_| anyhow::Error::msg("account listener state unavailable"))?
            .clone()
            .unwrap_or_else(CancellationToken::new);
        loop {
            let msg = tokio::select! {biased; _=cancel.cancelled()=>break,_=self.worker.stop.cancelled()=>break,
            msg=rx.recv()=>match msg{Some(msg)=>msg,None=>break}};
            let check = msg.clone();
            let eligible = self
                .worker
                .call(move |s| {
                    s.expire(Instant::now());
                    Ok(s.pending.get(&check.id).is_some_and(|p| {
                        original_matches(&p.original, &check)
                            && s.gate.check_chat(p.captured).is_ok()
                    }))
                })
                .await;
            let eligible = match eligible {
                Ok(eligible) => eligible,
                Err(error) => {
                    let _ = self.close().await;
                    return Err(error);
                }
            };
            if !eligible {
                continue;
            }
            tokio::select! {biased; _=cancel.cancelled()=>break,_=self.worker.stop.cancelled()=>break,
            result=tx.send(msg)=>if result.is_err(){break;}}
        }
        self.close().await
    }
    async fn admit_inbound(&self, msg: &ChannelMessage) -> Result<bool> {
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let Some(p) = s.pending.remove(&msg.id) else {
                    return Ok(false);
                };
                if !original_matches(&p.original, &msg) || s.route.is_none() {
                    return Ok(false);
                }
                let admitted =
                    match s
                        .gate
                        .admit_text(p.captured, &p.meta, unix_now()?, msg.content.clone())
                    {
                        Ok(a) => a,
                        Err(Denied::StoreUnknown) => {
                            s.clear_captures();
                            return Err(anyhow::Error::msg("account admission unknown"));
                        }
                        Err(_) => return Ok(false),
                    };
                let mut original = p.original;
                original.content.clear();
                s.active.insert(
                    msg.id,
                    Active {
                        captured: p.captured,
                        native_message_id: p.meta.message_id,
                        reaction_started: false,
                        original,
                        deadline: p.deadline,
                        admitted: Some(admitted),
                        bound: false,
                        sent: false,
                        claimed: false,
                        handed_off: false,
                    },
                );
                Ok(true)
            })
            .await
    }
    async fn inbound_authority_current(&self, msg: &ChannelMessage) -> Result<bool> {
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                Ok(s.active.get(&msg.id).is_some_and(|a| {
                    !a.bound
                        && projection_matches(&a.original, &msg)
                        && s.gate.check_chat(a.captured).is_ok()
                }))
            })
            .await
    }
    async fn inbound_runtime_bound(
        &self,
        msg: &ChannelMessage,
        agent: &str,
        history: &str,
    ) -> Result<()> {
        let msg = msg.clone();
        let route = (agent.to_owned(), history.to_owned());
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let mut a = s
                    .active
                    .remove(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                ensure!(
                    s.route.as_ref() == Some(&route) && projection_matches(&a.original, &msg),
                    "account binding denied"
                );
                let admitted = a
                    .admitted
                    .take()
                    .ok_or_else(|| anyhow::Error::msg("account duplicate bind"))?;
                s.gate
                    .bind_text(admitted)
                    .map_err(|_| anyhow::Error::msg("account stale bind"))?;
                a.bound = true;
                s.active.insert(msg.id, a);
                Ok(())
            })
            .await
    }
    async fn inbound_returned(&self, msg: &ChannelMessage) -> Result<()> {
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let a = s
                    .active
                    .remove(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account returned unknown"))?;
                ensure!(
                    a.bound && projection_matches(&a.original, &msg),
                    "account returned denied"
                );
                Ok(())
            })
            .await
    }
    async fn inbound_control_returned(&self, msg: &ChannelMessage, _: &str) -> Result<()> {
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let a = s
                    .active
                    .remove(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account control unknown"))?;
                ensure!(
                    projection_matches(&a.original, &msg),
                    "account control denied"
                );
                Ok(())
            })
            .await
    }
    async fn add_reaction(&self, _: &str, _: &str, _: &str) -> Result<()> {
        anyhow::bail!("account automatic acknowledgement unsupported")
    }
    async fn remove_reaction(&self, _: &str, _: &str, _: &str) -> Result<()> {
        anyhow::bail!("account reaction removal unsupported")
    }
    async fn add_explicit_reaction(
        &self,
        recipient: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<()> {
        ensure!(
            self.explicit_reactions,
            "account explicit reactions disabled"
        );
        let ingress = zeroclaw_api::current_turn_ingress().ok_or_else(|| {
            anyhow::Error::msg("account reaction requires current channel ingress")
        })?;
        use zeroclaw_api::ingress::{SourceClass, Transport, TurnOrigin};
        ensure!(
            ingress.source_class == SourceClass::External
                && ingress.origin == TurnOrigin::Channel
                && ingress.thread_ts.is_none()
                && ingress.message_id.as_deref() == Some(message_id)
                && matches!(
                    &ingress.transport,
                    Transport::Channel { kind, alias } if kind == KIND && alias == &self.alias
                ),
            "account reaction ingress denied"
        );
        let sender = ingress
            .sender
            .ok_or_else(|| anyhow::Error::msg("account reaction sender absent"))?;
        ensure!(
            recipient == self.owner_chat_id.to_string(),
            "account reaction recipient denied"
        );
        // The typed native request is always ReactionTypeEmoji, never paid or
        // custom. TDLib validates the actual supported emoji for the message.
        ensure!(
            !emoji.is_empty()
                && emoji.len() <= 64
                && !emoji.is_ascii()
                && !emoji.chars().any(char::is_control),
            "account reaction emoji denied"
        );
        let id = message_id.to_owned();
        let emoji = emoji.to_owned();
        let (completion, receipt) = oneshot::channel();
        let outbound = self.reaction_tx.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let chat_id = s.enrollment.owner_chat_id;
                ensure!(
                    sender == s.enrollment.owner_id.to_string(),
                    "account reaction ingress sender denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account reaction receipt absent"))?;
                ensure!(
                    active.bound
                        && !active.sent
                        && !active.reaction_started
                        && s.gate.check_chat(active.captured).is_ok(),
                    "account reaction receipt denied"
                );
                let offer = NativeReactionOffer {
                    id,
                    captured: active.captured,
                    chat_id,
                    message_id: active.native_message_id,
                    emoji,
                    deadline: active.deadline.min(Instant::now() + COMMAND_TIMEOUT),
                    handed_off: false,
                    completion,
                };
                outbound
                    .try_send(offer)
                    .map_err(|_| anyhow::Error::msg("account reaction queue unavailable"))?;
                active.reaction_started = true;
                Ok(())
            })
            .await?;
        // Unknown is not a successful reaction. The same receipt cannot be
        // replayed even if the waiter times out while the write is in flight.
        let delivered = tokio::select! {biased;
            _ = self.worker.stop.cancelled() => false,
            result = tokio::time::timeout(COMMAND_TIMEOUT, receipt) => matches!(result, Ok(Ok(true))),
        };
        ensure!(delivered, "account reaction not confirmed");
        Ok(())
    }

    async fn start_typing(&self, recipient: &str) -> Result<()> {
        self.queue_typing(recipient, true).await
    }
    async fn stop_typing(&self, recipient: &str) -> Result<()> {
        self.queue_typing(recipient, false).await
    }
    async fn send(&self, _: &SendMessage) -> Result<()> {
        anyhow::bail!("account generic send unsupported")
    }
    /// Only shared runtime final response may consume the one-shot receipt.
    /// Progress, system notices and error routes must not consume it.
    async fn send_final(&self, message: &SendMessage) -> Result<()> {
        let id = self.outbound_receipt(message)?;
        let text = message.content.clone();
        let (completion, receipt) = oneshot::channel();
        let outbound = self.outgoing_tx.clone();
        let cancel = message.cancellation_token.clone();
        let cancel_before = cancel.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    !cancel_before
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled),
                    "account send cancelled"
                );
                let allowed = s
                    .active
                    .get(&id)
                    .is_some_and(|a| a.bound && !a.sent && s.gate.check_chat(a.captured).is_ok());
                ensure!(allowed, "account send authority denied");
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                active.sent = true;
                let captured = active.captured;
                let deadline = active.deadline.min(
                    Instant::now()
                        .checked_add(COMMAND_TIMEOUT)
                        .ok_or_else(|| anyhow::Error::msg("account outbound deadline overflow"))?,
                );
                // Commit under the same serialized authority check. Native worker
                // must additionally gate its actual claim before an external write.
                outbound
                    .try_send(OutboundText {
                        id,
                        captured,
                        text,
                        cancel: cancel_before,
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account outbound queue full"))?;
                Ok(())
            })
            .await?;
        self.wait_outbound(receipt, cancel).await
    }
}

#[cfg(all(test, unix))]
pub(crate) fn private_test_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{future::Future, sync::Arc, task::Poll};

    const ENROLLMENT: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };

    async fn enrolled(
        db: PathBuf,
    ) -> (
        Arc<TelegramAccountChannel>,
        async_mpsc::Receiver<OutboundText>,
        NativeIdentityEpoch,
    ) {
        enrolled_with_reactions(db, false).await
    }

    async fn enrolled_with_reactions(
        db: PathBuf,
        explicit_reactions: bool,
    ) -> (
        Arc<TelegramAccountChannel>,
        async_mpsc::Receiver<OutboundText>,
        NativeIdentityEpoch,
    ) {
        let (channel, outbound) = TelegramAccountChannel::open_with_explicit_reactions(
            "private".into(),
            ENROLLMENT,
            db,
            explicit_reactions,
        )
        .await
        .unwrap();
        channel.claim_native_registration().await.unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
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
        grant(&channel).await;
        let cutoff = unix_now().unwrap();
        while unix_now().unwrap() <= cutoff {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (Arc::new(channel), outbound, epoch)
    }

    async fn grant(channel: &TelegramAccountChannel) {
        let consent = channel.prepare_native_chat_consent().await.unwrap();
        channel.grant_native_chat_consent(consent).await.unwrap();
    }

    fn capture(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
        body: String,
    ) -> (SelectiveTextReceipt, TextUpdate) {
        let now = unix_now().unwrap();
        let worker = channel.clone();
        let receipt = std::thread::spawn(move || {
            let window = worker.begin_selective_receive_for(epoch)?;
            worker.capture_selective_receive(window, 7, now)
        })
        .join()
        .unwrap()
        .unwrap();
        let update = TextUpdate {
            chat_id: 42,
            sender_id: 42,
            message_id: 7,
            sent_at_secs: now,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body,
        };
        (receipt, update)
    }

    async fn bound_text(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
    ) -> (ChannelMessage, tokio::task::JoinHandle<Result<()>>) {
        let (tx, mut rx) = async_mpsc::channel(1);
        let worker = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
        let (receipt, update) = capture(channel, epoch, "fixture".into());
        channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let msg = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        let projection = ChannelMessage {
            content: String::new(),
            platform_sender_id: None,
            ..msg.clone()
        };
        channel
            .inbound_runtime_bound(&projection, "agent", "history")
            .await
            .unwrap();
        (msg, listener)
    }

    async fn saturate_worker(channel: &TelegramAccountChannel) -> SyncSender<()> {
        // Occupy a real bounded worker and all queue slots. Dropping the
        // returned sender also releases the worker if a test fails.
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        assert!(
            channel
                .worker
                .tx
                .try_send(Box::new(move |_| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv();
                }))
                .is_ok()
        );
        started_rx.await.unwrap();
        for _ in 0..CAPACITY {
            assert!(channel.worker.tx.try_send(Box::new(|_| {})).is_ok());
        }
        release_tx
    }

    #[tokio::test]
    async fn account_open_rejects_noncanonical_alias_before_storage() {
        let dir = private_test_dir();
        let db = dir.path().join("receipts.sqlite");
        let oversized = "a".repeat(64);
        for alias in ["Upper", "bad-alias", "bad__alias", oversized.as_str()] {
            let result = TelegramAccountChannel::open(alias.into(), ENROLLMENT, db.clone()).await;
            assert_eq!(result.err().unwrap().to_string(), "invalid account alias");
            assert!(!db.exists());
        }
        let (channel, _) = TelegramAccountChannel::open("good_alias".into(), ENROLLMENT, db)
            .await
            .unwrap();
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn explicit_reaction_requires_opt_in_and_exact_current_receipt() {
        let dir = private_test_dir();
        let (disabled, _, epoch) = enrolled(dir.path().join("disabled.sqlite")).await;
        let (msg, listener) = bound_text(&disabled, epoch).await;
        assert!(
            zeroclaw_api::TOOL_LOOP_INGRESS
                .scope(
                    Some(crate::orchestrator::channel_ingress_context(&msg)),
                    disabled.add_explicit_reaction("42", &msg.id, "👍"),
                )
                .await
                .is_err()
        );
        disabled.close().await.unwrap();
        listener.await.unwrap().unwrap();

        for revoke in [false, true] {
            let (channel, _, epoch) =
                enrolled_with_reactions(dir.path().join(format!("enabled-{revoke}.sqlite")), true)
                    .await;
            let mut native = channel.take_native_reaction_receiver().await.unwrap();
            let (msg, listener) = bound_text(&channel, epoch).await;
            let ingress = crate::orchestrator::channel_ingress_context(&msg);
            // Automatic acknowledgement and arbitrary external IDs must never
            // enqueue a native side effect, even on an opted-in account.
            assert!(channel.add_reaction("42", &msg.id, "👍").await.is_err());
            assert!(channel.remove_reaction("42", &msg.id, "👍").await.is_err());
            assert!(
                channel
                    .add_explicit_reaction("42", &msg.id, "👍")
                    .await
                    .is_err()
            );
            for (recipient, receipt) in [("99", msg.id.as_str()), ("42", "7")] {
                assert!(
                    zeroclaw_api::TOOL_LOOP_INGRESS
                        .scope(
                            Some(ingress.clone()),
                            channel.add_explicit_reaction(recipient, receipt, "👍"),
                        )
                        .await
                        .is_err()
                );
            }
            assert!(native.try_recv().is_err());

            let worker = channel.clone();
            let receipt = msg.id.clone();
            let scoped = ingress.clone();
            let waiter = ::zeroclaw_spawn::spawn!(async move {
                zeroclaw_api::TOOL_LOOP_INGRESS
                    .scope(
                        Some(scoped),
                        worker.add_explicit_reaction("42", &receipt, "👍"),
                    )
                    .await
            });
            let mut offer = tokio::time::timeout(COMMAND_TIMEOUT, native.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(offer.target(), (42, 7));
            assert_eq!(offer.emoji(), "👍");
            channel
                .validate_native_reaction(epoch, &offer)
                .await
                .unwrap();
            assert!(
                zeroclaw_api::TOOL_LOOP_INGRESS
                    .scope(
                        Some(ingress),
                        channel.add_explicit_reaction("42", &msg.id, "👍"),
                    )
                    .await
                    .is_err()
            );
            if revoke {
                channel.revoke_native_chat_consent().await.unwrap();
                grant(&channel).await;
                assert!(
                    channel
                        .authorize_native_reaction(epoch, &mut offer)
                        .await
                        .is_err()
                );
            } else {
                channel
                    .authorize_native_reaction(epoch, &mut offer)
                    .await
                    .unwrap();
                assert!(
                    channel
                        .authorize_native_reaction(epoch, &mut offer)
                        .await
                        .is_err()
                );
            }
            // The actor rechecks the exact handed-off receipt when the
            // native owner reports terminal delivery; not a live TDLib test.
            channel.complete_native_reaction(epoch, offer, true).await;
            assert_eq!(waiter.await.unwrap().is_ok(), !revoke);
            assert!(native.try_recv().is_err());
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn typing_only_handoffs_current_bound_owner_activity() {
        for revoke in [false, true] {
            let dir = private_test_dir();
            let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
            assert!(channel.start_typing("99").await.is_err());
            channel.start_typing("42").await.unwrap();
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);

            let (tx, mut rx) = async_mpsc::channel(1);
            let worker = channel.clone();
            let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
            let (receipt, update) = capture(&channel, epoch, "fixture".into());
            channel
                .submit_selective_text(receipt, update)
                .await
                .unwrap();
            let msg = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(channel.admit_inbound(&msg).await.unwrap());
            channel.start_typing("42").await.unwrap();
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
            let projection = ChannelMessage {
                content: String::new(),
                platform_sender_id: None,
                ..msg
            };
            channel
                .inbound_runtime_bound(&projection, "agent", "history")
                .await
                .unwrap();

            // An unsent start may be cancelled; repeated updates coalesce.
            channel.start_typing("42").await.unwrap();
            channel.stop_typing("42").await.unwrap();
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
            channel.start_typing("42").await.unwrap();
            channel.start_typing("42").await.unwrap();
            assert_eq!(
                channel.claim_native_typing(epoch).await.unwrap(),
                Some(true)
            );
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
            channel.stop_typing("42").await.unwrap();
            channel.stop_typing("42").await.unwrap();
            assert_eq!(
                channel.claim_native_typing(epoch).await.unwrap(),
                Some(false)
            );
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);

            channel.start_typing("42").await.unwrap();
            if revoke {
                channel.revoke_native_chat_consent().await.unwrap();
                grant(&channel).await;
            } else {
                channel.inbound_returned(&projection).await.unwrap();
            }
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
            channel.stop_typing("42").await.unwrap();
            assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn account_oversized_typed_update_refused_before_actor_queue() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (receipt, update) = capture(&channel, epoch, "x".repeat(MAX_ACCOUNT_TEXT_BYTES + 1));
        let release = saturate_worker(&channel).await;
        let error = channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap_err();
        release.send(()).unwrap();
        assert_eq!(error.to_string(), "account body denied");
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_revoke_or_invalidate_queue_full_terminally_seals_old_grant() {
        for invalidate in [false, true] {
            let dir = private_test_dir();
            let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
            let (receipt, update) = capture(&channel, epoch, "fixture".into());
            let release = saturate_worker(&channel).await;
            let result = if invalidate {
                channel.invalidate_identity().await
            } else {
                channel.revoke_native_chat_consent().await
            };
            assert!(result.is_err());
            assert!(channel.worker.stop.is_cancelled());
            release.send(()).unwrap();
            assert!(
                channel
                    .submit_selective_text(receipt, update)
                    .await
                    .is_err()
            );
            channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn account_dropped_sole_listener_seals_queued_outbound_offer() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let response = SendMessage::reply_to(&msg, "response");
        let mut waiter = Box::pin(channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        assert!(channel.worker.stop.is_cancelled());
        assert!(channel.claim_outbound_for(epoch, offer).await.is_err());
        assert!(waiter.await.is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_cancelled_offer_cannot_claim_before_waiter_is_polled_again() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let cancel = CancellationToken::new();
        let mut response = SendMessage::reply_to(&msg, "response");
        response.cancellation_token = Some(cancel.clone());
        // Allow enqueue, then do not poll the sender again: the receipt
        // receiver remains alive while native claim must observe cancellation.
        let mut waiter = Box::pin(channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!offer.completion.is_closed());
        cancel.cancel();
        assert!(channel.claim_outbound_for(epoch, offer).await.is_err());
        assert!(waiter.await.is_err());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_native_claim_rechecks_exact_epoch_and_revoke_before_handoff() {
        for handoff_first in [false, true] {
            let dir = private_test_dir();
            let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
            let (msg, listener) = bound_text(&channel, epoch).await;
            let response = SendMessage::reply_to(&msg, "response");
            let mut waiter = Box::pin(channel.send_final(&response));
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            if handoff_first {
                channel.validate_native_claim(epoch, &claim).await.unwrap();
                assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            }
            channel.revoke_native_chat_consent().await.unwrap();
            grant(&channel).await;
            assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            assert_eq!(
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap(),
                SubmissionOutcome::Unknown
            );
            assert!(waiter.await.is_err());
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn account_database_exclusive_until_worker_closed() {
        let dir = private_test_dir();
        let db = dir.path().join("receipts.sqlite");
        let (first, _) = TelegramAccountChannel::open("private".into(), ENROLLMENT, db.clone())
            .await
            .unwrap();
        assert!(
            TelegramAccountChannel::open("private".into(), ENROLLMENT, db.clone())
                .await
                .is_err()
        );
        first.close().await.unwrap();
        let (second, _) = TelegramAccountChannel::open("private".into(), ENROLLMENT, db)
            .await
            .unwrap();
        second.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_rejects_nonprivate_receipt_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_test_dir();
        let db = dir.path().join("receipts.sqlite");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let result = TelegramAccountChannel::open("private".into(), ENROLLMENT, db.clone()).await;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            result.err().unwrap().to_string(),
            "account receipt directory not private"
        );
        assert!(!db.exists());
    }
}
