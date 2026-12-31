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
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc as async_mpsc, oneshot};
use tokio_util::sync::CancellationToken;
pub use zeroclaw_api::channel::DeferredMediaKind;
use zeroclaw_api::{
    attribution::{Attributable, ChannelKind, Role},
    channel::{
        Channel, ChannelConversationScope, ChannelMessage, DeferredMediaStatus, SendMessage,
    },
    media::MediaAttachment,
};
const KIND: &str = "telegram_account";
const CAPACITY: usize = 8;
pub const MAX_ACCOUNT_TEXT_BYTES: usize = MAX_TEXT_BYTES;
pub const MAX_ACCOUNT_EVENT_AGE_SECS: u64 = MAX_EVENT_AGE_SECS;
const TTL: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DEFERRED_MEDIA_BYTES: u64 = 2 * 1024 * 1024;
const MEDIA_TIMEOUT: Duration = Duration::from_secs(15);

/// Opt-in media kinds at the trusted host boundary. Neither enables Chat consent.
#[derive(Default, Clone, Copy)]
pub struct AccountChannelOptions {
    pub photos: bool,
    pub documents: bool,
    pub voice_notes: bool,
    pub audio_files: bool,
}
impl AccountChannelOptions {
    fn allows(self, kind: DeferredMediaKind) -> bool {
        match kind {
            DeferredMediaKind::Photo => self.photos,
            DeferredMediaKind::Document => self.documents,
            DeferredMediaKind::VoiceNote => self.voice_notes,
            DeferredMediaKind::AudioFile => self.audio_files,
        }
    }
}

/// Only scalar TDLib metadata crosses the native projection boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeferredMediaDescriptor {
    kind: DeferredMediaKind,
    file_id: i32,
    limit: u64,
    duration_secs: Option<u64>,
}
impl DeferredMediaDescriptor {
    pub fn photo(file_id: i32, size: i64, expected: i64, width: i32, height: i32) -> Result<Self> {
        ensure!(
            (1..=2048).contains(&width) && (1..=2048).contains(&height),
            "account photo metadata denied"
        );
        Self::bounded(DeferredMediaKind::Photo, file_id, size, expected, None)
    }
    pub fn document(file_id: i32, size: i64, expected: i64, mime: &str) -> Result<Self> {
        ensure!(
            matches!(mime, "text/plain" | "text/markdown"),
            "account document type denied"
        );
        Self::bounded(DeferredMediaKind::Document, file_id, size, expected, None)
    }
    pub fn voice_note(
        file_id: i32,
        size: i64,
        expected: i64,
        duration: i32,
        mime: &str,
    ) -> Result<Self> {
        ensure!(
            (1..=300).contains(&duration) && mime == "audio/ogg",
            "account voice note metadata denied"
        );
        Self::bounded(
            DeferredMediaKind::VoiceNote,
            file_id,
            size,
            expected,
            Some(duration as u64),
        )
    }
    pub fn audio_file(
        file_id: i32,
        size: i64,
        expected: i64,
        duration: i32,
        mime: &str,
    ) -> Result<Self> {
        ensure!(
            (1..=300).contains(&duration) && mime == "audio/mpeg",
            "account audio file metadata denied"
        );
        Self::bounded(
            DeferredMediaKind::AudioFile,
            file_id,
            size,
            expected,
            Some(duration as u64),
        )
    }
    fn bounded(
        kind: DeferredMediaKind,
        file_id: i32,
        size: i64,
        expected: i64,
        duration_secs: Option<u64>,
    ) -> Result<Self> {
        let max = MAX_DEFERRED_MEDIA_BYTES;
        ensure!(
            file_id > 0 && size >= 0 && expected >= 0,
            "account media metadata denied"
        );
        let limit = u64::try_from(if size > 0 { size } else { expected })?;
        ensure!(
            (1..=max).contains(&limit) && size as u64 <= max && expected as u64 <= max,
            "account media size denied"
        );
        Ok(Self {
            kind,
            file_id,
            limit,
            duration_secs,
        })
    }
    pub fn kind(self) -> DeferredMediaKind {
        self.kind
    }
    pub fn file_id(self) -> i32 {
        self.file_id
    }
    pub fn download_limit(self) -> u64 {
        self.limit
    }
    fn attachment(self, data: Vec<u8>) -> Result<MediaAttachment> {
        ensure!(
            !data.is_empty() && data.len() as u64 <= self.limit,
            "account media bytes denied"
        );
        let (name, mime) = match self.kind {
            DeferredMediaKind::Photo => {
                ensure!(
                    zeroclaw_api::media::image_mime_from_magic(&data) == Some("image/jpeg")
                        && crate::util::jpeg_dimensions(&data)
                            .is_some_and(|(w, h)| w <= 2048 && h <= 2048),
                    "account photo data denied"
                );
                ("photo.jpg", "image/jpeg")
            }
            DeferredMediaKind::Document => {
                ensure!(
                    std::str::from_utf8(&data).is_ok_and(|text| !text
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))),
                    "account document data denied"
                );
                ("attachment.txt", "text/plain")
            }
            DeferredMediaKind::VoiceNote => {
                ensure!(
                    infer::get(&data).is_some_and(|kind| kind.mime_type() == "audio/opus"),
                    "account voice note data denied"
                );
                ("voice.ogg", "audio/ogg")
            }
            DeferredMediaKind::AudioFile => {
                ensure!(
                    infer::get(&data).is_some_and(|kind| kind.mime_type() == "audio/mpeg"),
                    "account audio file data denied"
                );
                ("audio.mp3", "audio/mpeg")
            }
        };
        Ok(MediaAttachment {
            file_name: name.into(),
            data,
            mime_type: Some(mime.into()),
            marker: None,
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaStage {
    Ready,
    Queued,
    Claimed,
    Download,
    Read,
    Done,
}
struct ActiveMedia {
    message_id: u64,
    descriptor: DeferredMediaDescriptor,
    stage: MediaStage,
    lifetime: CancellationToken,
}
impl Drop for ActiveMedia {
    fn drop(&mut self) {
        self.lifetime.cancel();
    }
}
#[derive(Clone)]
struct MediaKey {
    id: String,
    captured: Authority,
    descriptor: DeferredMediaDescriptor,
    deadline: Instant,
    cancel: CancellationToken,
    lifetime: CancellationToken,
}
impl MediaKey {
    fn expired(&self) -> bool {
        self.cancel.is_cancelled()
            || self.lifetime.is_cancelled()
            || Instant::now() >= self.deadline
    }
}
pub struct DeferredMediaOffer {
    key: MediaKey,
    completion: oneshot::Sender<MediaAttachment>,
}
pub struct ClaimedDeferredMedia {
    key: MediaKey,
    completion: oneshot::Sender<MediaAttachment>,
}
impl ClaimedDeferredMedia {
    pub fn descriptor(&self) -> DeferredMediaDescriptor {
        self.key.descriptor
    }
    pub fn cancelled_or_expired(&self) -> bool {
        self.key.expired() || self.completion.is_closed()
    }
}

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
pub struct SelectiveMediaReceipt(SelectiveTextReceipt, DeferredMediaKind);
impl SelectiveMediaReceipt {
    pub fn check_projection_deadline(&self) -> Result<()> {
        self.0.check_projection_deadline()
    }
}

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
    media: Option<DeferredMediaDescriptor>,
    captured: Authority,
    meta: MessageMeta,
    original: ChannelMessage,
    deadline: Instant,
}
struct Active {
    media: Option<ActiveMedia>,
    captured: Authority,
    original: ChannelMessage,
    deadline: Instant,
    admitted: Option<AdmittedText>,
    bound: bool,
    sent: bool,
    claimed: bool,
    handed_off: bool,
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
    fn media_current(&self, key: &MediaKey, epoch: NativeIdentityEpoch, stage: MediaStage) -> bool {
        !key.expired()
            && self.gate.same_identity_epoch(epoch.0)
            && self.gate.check_chat(key.captured).is_ok()
            && self.active.get(&key.id).is_some_and(|a| {
                a.bound
                    && !a.sent
                    && a.captured == key.captured
                    && a.media
                        .as_ref()
                        .is_some_and(|m| m.descriptor == key.descriptor && m.stage == stage)
            })
    }
    fn advance_media(
        &mut self,
        key: &MediaKey,
        epoch: NativeIdentityEpoch,
        from: MediaStage,
        to: MediaStage,
    ) -> Result<()> {
        self.expire(Instant::now());
        ensure!(
            self.media_current(key, epoch, from),
            "account media receipt denied"
        );
        let media = self
            .active
            .get_mut(&key.id)
            .and_then(|a| a.media.as_mut())
            .ok_or_else(|| anyhow::Error::msg("account media receipt absent"))?;
        media.stage = to;
        Ok(())
    }
    fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, p| now < p.deadline);
        self.active.retain(|_, a| now < a.deadline);
    }
    fn clear_captures(&mut self) {
        self.pending.clear();
        self.active.clear();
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
    options: AccountChannelOptions,
    media_tx: async_mpsc::Sender<DeferredMediaOffer>,
    media_rx: Mutex<Option<async_mpsc::Receiver<DeferredMediaOffer>>>,
    listener_cancel: std::sync::Mutex<Option<CancellationToken>>,
}
impl TelegramAccountChannel {
    pub async fn open(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_media_ingress(alias, enrollment, db, AccountChannelOptions::default()).await
    }

    /// Explicit trusted opt-in; not a model tool or an account-wide grant.
    pub async fn open_with_photo_ingress(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        photos: bool,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_media_ingress(
            alias,
            enrollment,
            db,
            AccountChannelOptions {
                photos,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn open_with_media_ingress(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        options: AccountChannelOptions,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        zeroclaw_config::helpers::validate_alias_key(&alias)
            .map_err(|_| anyhow::Error::msg("invalid account alias"))?;
        let worker = Worker::start(enrollment, alias.clone(), db).await?;
        let (incoming_tx, incoming_rx) = async_mpsc::channel(CAPACITY);
        let (outgoing_tx, outgoing_rx) = async_mpsc::channel(CAPACITY);
        let (media_tx, media_rx) = async_mpsc::channel(CAPACITY);
        Ok((
            Self {
                alias,
                owner_chat_id: enrollment.owner_chat_id,
                worker,
                incoming_tx,
                incoming_rx: Mutex::new(Some(incoming_rx)),
                outgoing_tx,
                options,
                media_tx,
                media_rx: Mutex::new(Some(media_rx)),
                listener_cancel: std::sync::Mutex::new(None),
            },
            outgoing_rx,
        ))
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
    /// A permanent deletion in the verified owner chat retires only the
    /// matching media captures, including an already-materialized receipt.
    pub async fn retire_deleted_native_media(
        &self,
        epoch: NativeIdentityEpoch,
        chat_id: u64,
        message_ids: Vec<u64>,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                if !s.gate.same_identity_epoch(epoch.0) || chat_id != s.enrollment.owner_chat_id {
                    return Ok(());
                }
                s.pending.retain(|_, pending| {
                    pending.media.is_none() || !message_ids.contains(&pending.meta.message_id)
                });
                s.active.retain(|_, active| {
                    !active
                        .media
                        .as_ref()
                        .is_some_and(|media| message_ids.contains(&media.message_id))
                });
                Ok(())
            })
            .await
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
    pub fn capture_selective_media(
        &self,
        window: SelectiveReceiveWindow,
        message_id: u64,
        sent_at_secs: u64,
        kind: DeferredMediaKind,
    ) -> Result<SelectiveMediaReceipt> {
        ensure!(self.options.allows(kind), "account media ingress disabled");
        self.capture_selective_receive(window, message_id, sent_at_secs)
            .map(|receipt| SelectiveMediaReceipt(receipt, kind))
    }
    pub async fn submit_selective_media(
        &self,
        receipt: SelectiveMediaReceipt,
        descriptor: DeferredMediaDescriptor,
        caption: String,
    ) -> Result<()> {
        ensure!(
            self.options.allows(descriptor.kind())
                && receipt.1 == descriptor.kind()
                && caption.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account media caption denied"
        );
        let receipt = receipt.0;
        let update = TextUpdate {
            chat_id: receipt.window.enrollment.owner_chat_id,
            sender_id: receipt.window.enrollment.owner_id,
            message_id: receipt.message_id,
            sent_at_secs: receipt.sent_at_secs,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body: if caption.trim().is_empty() {
                match descriptor.kind() {
                    DeferredMediaKind::Photo => "[Photo]".into(),
                    DeferredMediaKind::Document => "[Document]".into(),
                    DeferredMediaKind::VoiceNote => "[Voice note]".into(),
                    DeferredMediaKind::AudioFile => "[Audio file]".into(),
                }
            } else {
                caption
            },
        };
        self.submit_selective(receipt, update, Some(descriptor))
            .await
    }
    pub async fn submit_selective_text(
        &self,
        receipt: SelectiveTextReceipt,
        update: TextUpdate,
    ) -> Result<()> {
        self.submit_selective(receipt, update, None).await
    }

    async fn submit_selective(
        &self,
        receipt: SelectiveTextReceipt,
        update: TextUpdate,
        media: Option<DeferredMediaDescriptor>,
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
                        media,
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
    pub async fn take_native_media_receiver(
        &self,
    ) -> Result<async_mpsc::Receiver<DeferredMediaOffer>> {
        self.media_rx
            .lock()
            .await
            .take()
            .ok_or_else(|| anyhow::Error::msg("account media receiver already claimed"))
    }
    pub async fn claim_native_media(
        &self,
        epoch: NativeIdentityEpoch,
        offer: DeferredMediaOffer,
    ) -> Result<ClaimedDeferredMedia> {
        ensure!(!offer.completion.is_closed(), "account media no recipient");
        let key = offer.key.clone();
        self.worker
            .call(move |s| s.advance_media(&key, epoch, MediaStage::Queued, MediaStage::Claimed))
            .await?;
        Ok(ClaimedDeferredMedia {
            key: offer.key,
            completion: offer.completion,
        })
    }
    pub async fn authorize_media_download(
        &self,
        epoch: NativeIdentityEpoch,
        claim: &ClaimedDeferredMedia,
    ) -> Result<()> {
        ensure!(!claim.cancelled_or_expired(), "account media cancelled");
        let key = claim.key.clone();
        self.worker
            .call(move |s| s.advance_media(&key, epoch, MediaStage::Claimed, MediaStage::Download))
            .await
    }
    pub async fn authorize_media_read(
        &self,
        epoch: NativeIdentityEpoch,
        claim: &ClaimedDeferredMedia,
    ) -> Result<()> {
        ensure!(!claim.cancelled_or_expired(), "account media cancelled");
        let key = claim.key.clone();
        self.worker
            .call(move |s| s.advance_media(&key, epoch, MediaStage::Download, MediaStage::Read))
            .await
    }
    pub fn native_media_read_current(
        &self,
        epoch: NativeIdentityEpoch,
        claim: &ClaimedDeferredMedia,
    ) -> Result<bool> {
        if claim.cancelled_or_expired() {
            return Ok(false);
        }
        let key = claim.key.clone();
        let deadline = key.deadline.min(Instant::now() + COMMAND_TIMEOUT);
        self.worker.call_native(deadline, move |s| {
            Ok(s.media_current(&key, epoch, MediaStage::Read))
        })
    }
    pub async fn complete_native_media(
        &self,
        epoch: NativeIdentityEpoch,
        claim: ClaimedDeferredMedia,
        data: Vec<u8>,
    ) -> Result<()> {
        ensure!(!claim.cancelled_or_expired(), "account media cancelled");
        let attachment = claim.key.descriptor.attachment(data)?;
        let key = claim.key.clone();
        self.worker
            .call(move |s| s.advance_media(&key, epoch, MediaStage::Read, MediaStage::Done))
            .await?;
        ensure!(!claim.cancelled_or_expired(), "account media cancelled");
        claim
            .completion
            .send(attachment)
            .map_err(|_| anyhow::Error::msg("account media receiver lost"))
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
                        media: p.media.map(|descriptor| ActiveMedia {
                            message_id: p.meta.message_id,
                            descriptor,
                            stage: MediaStage::Ready,
                            lifetime: CancellationToken::new(),
                        }),
                        captured: p.captured,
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
    async fn inbound_media_status(&self, msg: &ChannelMessage) -> DeferredMediaStatus {
        if !self.options.photos
            && !self.options.documents
            && !self.options.voice_notes
            && !self.options.audio_files
        {
            return DeferredMediaStatus::None;
        }
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let Some(a) = s.active.get(&msg.id) else {
                    return Ok(DeferredMediaStatus::Blocked);
                };
                if !a.bound
                    || !projection_matches(&a.original, &msg)
                    || s.gate.check_chat(a.captured).is_err()
                {
                    return Ok(DeferredMediaStatus::Blocked);
                }
                Ok(match &a.media {
                    None => DeferredMediaStatus::None,
                    Some(m)
                        if matches!(m.stage, MediaStage::Ready | MediaStage::Done) && !a.sent =>
                    {
                        DeferredMediaStatus::Ready {
                            kind: m.descriptor.kind(),
                            duration_secs: m.descriptor.duration_secs,
                        }
                    }
                    Some(_) => DeferredMediaStatus::Blocked,
                })
            })
            .await
            .unwrap_or(DeferredMediaStatus::Blocked)
    }

    async fn materialize_inbound_media(
        &self,
        msg: &ChannelMessage,
        cancel: CancellationToken,
    ) -> Result<(MediaAttachment, CancellationToken)> {
        ensure!(
            (self.options.photos
                || self.options.documents
                || self.options.voice_notes
                || self.options.audio_files)
                && !cancel.is_cancelled(),
            "account media disabled or cancelled"
        );
        let msg = msg.clone();
        let cancel_key = cancel.clone();
        let key = self
            .worker
            .call(move |s| {
                let now = Instant::now();
                s.expire(now);
                let a = s
                    .active
                    .get_mut(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account media receipt absent"))?;
                ensure!(
                    a.bound
                        && !a.sent
                        && projection_matches(&a.original, &msg)
                        && s.gate.check_chat(a.captured).is_ok(),
                    "account media receipt denied"
                );
                let m = a
                    .media
                    .as_mut()
                    .ok_or_else(|| anyhow::Error::msg("account media descriptor absent"))?;
                ensure!(
                    m.stage == MediaStage::Ready,
                    "account media already consumed"
                );
                m.stage = MediaStage::Queued;
                Ok(MediaKey {
                    id: msg.id,
                    captured: a.captured,
                    descriptor: m.descriptor,
                    deadline: a.deadline.min(now + MEDIA_TIMEOUT),
                    cancel: cancel_key,
                    lifetime: m.lifetime.clone(),
                })
            })
            .await?;
        let deadline = key.deadline;
        let lifetime = key.lifetime.clone();
        let (completion, rx) = oneshot::channel();
        self.media_tx
            .try_send(DeferredMediaOffer { key, completion })
            .map_err(|_| anyhow::Error::msg("account media queue unavailable"))?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => anyhow::bail!("account media cancelled"),
            _ = lifetime.cancelled() => anyhow::bail!("account media revoked"),
            _ = self.worker.stop.cancelled() => anyhow::bail!("account media actor closed"),
            result = tokio::time::timeout_at(deadline.into(), rx) =>
                result.ok().and_then(|r| r.ok()).map(|data| (data, lifetime.clone())).ok_or_else(|| anyhow::Error::msg("account media unavailable")),
        }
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
        enrolled_with_photo_ingress(db, false).await
    }

    async fn enrolled_with_photo_ingress(
        db: PathBuf,
        photos: bool,
    ) -> (
        Arc<TelegramAccountChannel>,
        async_mpsc::Receiver<OutboundText>,
        NativeIdentityEpoch,
    ) {
        let (channel, outbound) = TelegramAccountChannel::open_with_photo_ingress(
            "private".into(),
            ENROLLMENT,
            db,
            photos,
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

    #[test]
    fn audio_descriptor_rejects_unrecognized_bytes_and_unbounded_metadata() {
        let voice = DeferredMediaDescriptor::voice_note(7, 128, 128, 2, "audio/ogg").unwrap();
        let audio = DeferredMediaDescriptor::audio_file(8, 128, 128, 2, "audio/mpeg").unwrap();
        for descriptor in [voice, audio] {
            assert!(
                descriptor
                    .attachment(b"arbitrary unauthenticated body".to_vec())
                    .is_err()
            );
            assert!(descriptor.attachment(vec![0; 129]).is_err());
        }
        assert!(DeferredMediaDescriptor::voice_note(7, 128, 128, 0, "audio/ogg").is_err());
        assert!(DeferredMediaDescriptor::voice_note(7, 128, 128, 2, "audio/mpeg").is_err());
        assert!(DeferredMediaDescriptor::audio_file(8, 128, 128, 301, "audio/mpeg").is_err());
        assert!(DeferredMediaDescriptor::audio_file(8, 128, 3_000_000, 2, "audio/mpeg").is_err());
    }

    #[test]
    fn document_descriptor_accepts_only_bounded_plain_text_bytes() {
        let doc = DeferredMediaDescriptor::document(7, 128, 128, "text/markdown").unwrap();
        assert_eq!(doc.kind(), DeferredMediaKind::Document);
        let attachment = doc.attachment(b"# heading\nvalid\ttext".to_vec()).unwrap();
        assert_eq!(attachment.file_name, "attachment.txt");
        assert_eq!(attachment.mime_type.as_deref(), Some("text/plain"));
        for data in [vec![], vec![0xff], vec![0], vec![0x1b], vec![b'x'; 129]] {
            assert!(doc.attachment(data).is_err());
        }
        assert!(DeferredMediaDescriptor::document(7, 128, 128, "application/pdf").is_err());
        assert!(DeferredMediaDescriptor::document(7, 128, 3_000_000, "text/plain").is_err());
    }

    #[tokio::test]
    async fn photo_materialization_requires_exact_bound_receipt_and_revocation_retires_it() {
        for revoke in [false, true] {
            use zeroclaw_api::channel::DeferredMediaStatus;
            let dir = private_test_dir();
            let (channel, _, epoch) =
                enrolled_with_photo_ingress(dir.path().join("receipts.sqlite"), true).await;
            let (tx, mut inbound) = async_mpsc::channel(1);
            let worker = channel.clone();
            let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
            let mut offers = channel.take_native_media_receiver().await.unwrap();
            let now = unix_now().unwrap();
            let worker = channel.clone();
            let receipt = std::thread::spawn(move || {
                let window = worker.begin_selective_receive_for(epoch)?;
                worker.capture_selective_media(window, 7, now, DeferredMediaKind::Photo)
            })
            .join()
            .unwrap()
            .unwrap();
            let data = crate::util::jpeg_test_header(0xc0, 16, 16, false);
            let descriptor =
                DeferredMediaDescriptor::photo(17, data.len() as i64, data.len() as i64, 16, 16)
                    .unwrap();
            channel
                .submit_selective_media(receipt, descriptor, "caption".into())
                .await
                .unwrap();
            let msg = tokio::time::timeout(COMMAND_TIMEOUT, inbound.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(msg.attachments.is_empty());
            assert_eq!(
                channel.inbound_media_status(&msg).await,
                DeferredMediaStatus::Blocked
            );
            assert!(channel.admit_inbound(&msg).await.unwrap());
            assert!(
                channel
                    .materialize_inbound_media(&msg, CancellationToken::new())
                    .await
                    .is_err()
            );
            channel
                .inbound_runtime_bound(&msg, "agent", "history")
                .await
                .unwrap();
            assert_eq!(
                channel.inbound_media_status(&msg).await,
                DeferredMediaStatus::Ready {
                    kind: DeferredMediaKind::Photo,
                    duration_secs: None,
                }
            );
            let cancel = CancellationToken::new();
            let work = channel.materialize_inbound_media(&msg, cancel.clone());
            tokio::pin!(work);
            let offer = tokio::select! {
                offer = offers.recv() => offer.unwrap(),
                _ = &mut work => panic!("materialization completed before native claim"),
            };
            let claim = channel.claim_native_media(epoch, offer).await.unwrap();
            assert_eq!(claim.descriptor(), descriptor);
            channel
                .authorize_media_download(epoch, &claim)
                .await
                .unwrap();
            if revoke {
                channel.revoke_native_chat_consent().await.unwrap();
                assert!(channel.authorize_media_read(epoch, &claim).await.is_err());
                assert!(work.await.is_err());
            } else {
                channel.authorize_media_read(epoch, &claim).await.unwrap();
                channel
                    .complete_native_media(epoch, claim, data.clone())
                    .await
                    .unwrap();
                let (attachment, lifetime) = work.await.unwrap();
                assert_eq!(attachment.data, data);
                assert!(!lifetime.is_cancelled());
                assert!(
                    channel
                        .materialize_inbound_media(&msg, CancellationToken::new())
                        .await
                        .is_err()
                );
                channel.inbound_returned(&msg).await.unwrap();
                assert!(lifetime.is_cancelled());
            }
            assert!(offers.try_recv().is_err());
            channel.close().await.unwrap();
            listener.abort();
        }
    }

    #[test]
    fn photo_descriptor_rejects_unbounded_or_inconsistent_metadata() {
        for (id, size, expected, width, height) in [
            (0, 1, 1, 1, 1),
            (1, 0, 0, 1, 1),
            (1, 1, 1, 2049, 1),
            (1, 1, -1, 1, 1),
            (1, i64::MAX, 1, 1, 1),
            (1, 1, 1, 0, 1),
        ] {
            assert!(DeferredMediaDescriptor::photo(id, size, expected, width, height).is_err());
        }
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
