//! Experimental ordinary Telegram account channel, default off.
//! The trusted native transport supplies verified identity and typed updates.
//! No account login, raw RPC, native dependency, or configuration factory here.

use crate::telegram_owner_gate::{
    AdmittedText, Authority, CallLease, CallToken, Denied, Direction, Enrollment, MessageMeta,
    OwnerGate, SqliteStore,
};
use anyhow::{Result, anyhow, ensure};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc as async_mpsc, oneshot};
use tokio_util::sync::{CancellationToken, DropGuard};
use zeroclaw_api::{
    attribution::{Attributable, ChannelKind, Role},
    channel::{
        Channel, ChannelConversationScope, ChannelMessage, FinalizeUndelivered,
        NativePollReadiness, PollRequest, SendMessage,
    },
    media::MediaAttachment,
};
use zeroclaw_providers::tts::TtsManager;

pub use zeroclaw_api::channel::DeferredMediaKind;

const KIND: &str = "telegram_account";
const CAPACITY: usize = 8;
/// One bounded media file; comfortably inside TDLib's JSON wire cap.
pub const MAX_ACCOUNT_MEDIA_BYTES: u64 = 2 * 1024 * 1024;
const MEDIA_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20);
const VOICE_PLACEHOLDER: &str = "[Voice note]";

/// Native files use an owned private temporary basename, not an original
/// workspace path. Restrict portable names; reject instead of silently renaming
/// or deriving a new attachment from untrusted marker syntax.
pub fn valid_outbound_document(document: &MediaAttachment) -> bool {
    let name = document.file_name.as_str();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !document.data.is_empty()
        && document.data.len() as u64 <= MAX_ACCOUNT_MEDIA_BYTES
        && document.marker.is_none()
        && !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b' '))
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.as_bytes()[name.len() - 1].is_ascii_alphanumeric()
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Use the actual owning agent's enabled TTS provider, never a runtime
/// default agent or alternate provider. Failure keeps the optional voice
/// reply path unavailable without disabling ordinary text.
pub fn configured_voice_tts(
    config: &zeroclaw_config::schema::Config,
    owner: &str,
    enabled: bool,
) -> Option<Arc<TtsManager>> {
    if !enabled || !config.tts.enabled {
        return None;
    }
    TtsManager::from_config_for_agent(config, Some(owner))
        .ok()
        .filter(|manager| manager.agent_output_format().is_some())
        .map(Arc::new)
}

/// The shared Ogg metadata probe measures playback span and declared channel
/// count, not decoded samples. Refuse unknown/stereo/oversized output.
pub fn outbound_voice_duration(data: &[u8]) -> Option<i32> {
    if data.is_empty() || data.len() as u64 > MAX_ACCOUNT_MEDIA_BYTES {
        return None;
    }
    let (channels, duration) = crate::ogg_opus::opus_stream_info(data)?;
    if channels != 1 || duration.is_zero() || duration > Duration::from_secs(300) {
        return None;
    }
    i32::try_from(duration.as_secs() + u64::from(duration.subsec_nanos() != 0)).ok()
}

#[derive(Clone, Default)]
pub struct AccountChannelOptions {
    pub draft_streaming: bool,
    pub voice_notes: bool,
    pub audio_files: bool,
    pub photos: bool,
    pub documents: bool,
    pub outbound_documents: bool,
    pub voice_tts: Option<Arc<TtsManager>>,
}

/// The narrow native descriptor contains no local path, remote URL, waveform,
/// transcript or arbitrary RPC method. Construct only from an authorized
/// ordinary media projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeferredMediaDescriptor {
    file_id: i32,
    limit: u64,
    kind: DeferredMediaKind,
}
impl DeferredMediaDescriptor {
    pub fn voice_note(
        file_id: i32,
        size: i64,
        expected_size: i64,
        duration: i32,
        mime: &str,
    ) -> Result<Self> {
        ensure!(
            file_id > 0
                && size >= 0
                && expected_size >= 0
                && (1..=300).contains(&duration)
                && mime == "audio/ogg",
            "account voice metadata denied"
        );
        Self::bounded(file_id, size, expected_size, DeferredMediaKind::VoiceNote)
    }
    /// Accept only ordinary MP3 audio messages, not an arbitrary document.
    pub fn audio_file(
        file_id: i32,
        size: i64,
        expected_size: i64,
        duration: i32,
        mime: &str,
    ) -> Result<Self> {
        ensure!(
            file_id > 0
                && size >= 0
                && expected_size >= 0
                && (1..=300).contains(&duration)
                && mime == "audio/mpeg",
            "account audio metadata denied"
        );
        Self::bounded(file_id, size, expected_size, DeferredMediaKind::AudioFile)
    }
    pub fn photo(
        file_id: i32,
        size: i64,
        expected_size: i64,
        width: i32,
        height: i32,
    ) -> Result<Self> {
        ensure!(
            file_id > 0
                && size >= 0
                && expected_size >= 0
                && (1..=2048).contains(&width)
                && (1..=2048).contains(&height),
            "account photo metadata denied"
        );
        Self::bounded(file_id, size, expected_size, DeferredMediaKind::Photo)
    }
    /// Only a bounded plain-text document. Sender names and MIME are not
    /// trusted as file paths or proof of format; bytes are checked separately.
    pub fn document(file_id: i32, size: i64, expected_size: i64, mime: &str) -> Result<Self> {
        ensure!(
            file_id > 0
                && size >= 0
                && expected_size >= 0
                && matches!(mime, "text/plain" | "text/markdown"),
            "account document metadata denied"
        );
        Self::bounded(file_id, size, expected_size, DeferredMediaKind::Document)
    }
    fn bounded(
        file_id: i32,
        size: i64,
        expected_size: i64,
        kind: DeferredMediaKind,
    ) -> Result<Self> {
        let limit = u64::try_from(if size > 0 { size } else { expected_size })?;
        ensure!(
            (1..=MAX_ACCOUNT_MEDIA_BYTES).contains(&limit)
                && size as u64 <= MAX_ACCOUNT_MEDIA_BYTES
                && expected_size as u64 <= MAX_ACCOUNT_MEDIA_BYTES,
            "account media size denied"
        );
        Ok(Self {
            file_id,
            limit,
            kind,
        })
    }
    pub fn kind(self) -> DeferredMediaKind {
        self.kind
    }
    fn attachment(self, data: Vec<u8>) -> Result<MediaAttachment> {
        ensure!(
            !data.is_empty() && data.len() as u64 <= self.limit,
            "account media size denied"
        );
        let (name, mime) = match self.kind {
            DeferredMediaKind::VoiceNote => {
                ensure!(valid_voice_ogg(&data), "account voice data denied");
                ("voice.ogg", "audio/ogg")
            }
            DeferredMediaKind::AudioFile => {
                // Reuse the existing workspace content sniffer. Format
                // recognition is not a decoder; transcription can still fail.
                ensure!(
                    infer::get(&data).is_some_and(|kind| kind.mime_type() == "audio/mpeg"),
                    "account audio data denied"
                );
                ("audio.mp3", "audio/mpeg")
            }
            DeferredMediaKind::Photo => {
                ensure!(
                    zeroclaw_api::media::image_mime_from_magic(&data) == Some("image/jpeg")
                        && crate::util::jpeg_dimensions(&data)
                            .is_some_and(|(width, height)| width <= 2048 && height <= 2048),
                    "account photo data denied"
                );
                ("photo.jpg", "image/jpeg")
            }
            DeferredMediaKind::Document => {
                ensure!(
                    std::str::from_utf8(&data).is_ok_and(|text| {
                        !text
                            .chars()
                            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
                    }),
                    "account document data denied"
                );
                ("attachment.txt", "text/plain")
            }
        };
        Ok(MediaAttachment {
            file_name: name.into(),
            data,
            mime_type: Some(mime.into()),
            marker: None,
        })
    }
    pub fn file_id(self) -> i32 {
        self.file_id
    }
    pub fn download_limit(self) -> u64 {
        self.limit
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeferredMediaStage {
    Ready,
    Queued,
    Claimed,
    Download,
    Read,
    Done,
}
struct ActiveDeferredMedia {
    descriptor: DeferredMediaDescriptor,
    stage: DeferredMediaStage,
    lifetime: CancellationToken,
}
impl Drop for ActiveDeferredMedia {
    fn drop(&mut self) {
        self.lifetime.cancel();
    }
}
#[derive(Clone)]
struct MediaClaimKey {
    id: String,
    captured: Authority,
    descriptor: DeferredMediaDescriptor,
    deadline: Instant,
    cancel: CancellationToken,
    lifetime: CancellationToken,
}
impl MediaClaimKey {
    fn expired(&self) -> bool {
        self.cancel.is_cancelled()
            || self.lifetime.is_cancelled()
            || Instant::now() >= self.deadline
    }
}
pub struct DeferredMediaOffer {
    key: MediaClaimKey,
    completion: oneshot::Sender<MediaAttachment>,
}
pub struct ClaimedDeferredMedia {
    key: MediaClaimKey,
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

/// Bound shared by the account worker and trusted transport projection.
pub const MAX_ACCOUNT_TEXT_BYTES: usize = crate::telegram_owner_gate::MAX_TEXT_BYTES;
/// Maximum freshness window for newly received account messages.
pub const MAX_ACCOUNT_EVENT_AGE_SECS: u64 = crate::telegram_owner_gate::MAX_EVENT_AGE_SECS;
const MAX_TEXT: usize = MAX_ACCOUNT_TEXT_BYTES;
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
    /// Exact verified chat's native document permission; absent is unknown.
    pub document_permission: Option<bool>,
    pub voice_note_permission: Option<bool>,
}
pub struct IdentityTicket(u128);
#[derive(Clone, Copy)]
pub struct ReceiveAuthority(Authority);
/// Opaque exact verified account identity epoch, independent of local consent revisions.
#[derive(Clone, Copy)]
pub struct NativeIdentityEpoch(Authority);
/// Move-only trusted local consent decision tied to the exact actor authority,
/// including identity epoch and consent revision at presentation.
pub struct NativeConsentTicket {
    authority: Authority,
    decision_revision: u64,
    voice: bool,
}
/// One observed native receive attempt, minted before polling under the
/// exact current local Voice grant. Never restamp a buffered invitation.
pub struct NativeCallObservation {
    authority: Authority,
    deadline: Instant,
}
/// One locally presented incoming-call offer. No key or signaling body.
pub struct NativeIncomingCallOffer(CallOffer);
#[derive(Clone, Copy, PartialEq, Eq)]
struct CallOffer {
    authority: Authority,
    call_id: i32,
    unique_id: i64,
    deadline: Instant,
}
impl NativeIncomingCallOffer {
    pub fn call_id(&self) -> i32 {
        self.0.call_id
    }
}
/// Opaque generation for the exact actor-owned call. Physical ClientId is
/// checked by the sole native owner which minted the verified identity.
#[derive(Clone, Copy)]
pub struct NativeCallAuthority(CallToken);
/// One-use accepted reservation, consumed by the native owner.
pub struct NativeCallLease {
    lease: CallLease,
    offer: CallOffer,
    outgoing: bool,
}
impl NativeCallLease {
    pub fn authority(&self) -> NativeCallAuthority {
        NativeCallAuthority(self.lease.token())
    }
    /// Provider correlation derives only from the exact actor-owned call generation.
    pub fn generation(&self) -> u64 {
        self.lease.generation()
    }
    pub fn cancellation(&self) -> CancellationToken {
        self.lease.cancellation()
    }
    pub fn call_id(&self) -> i32 {
        self.offer.call_id
    }
    pub fn unique_id(&self) -> i64 {
        self.offer.unique_id
    }
    pub fn deadline(&self) -> Instant {
        self.offer.deadline
    }
    pub fn outgoing(&self) -> bool {
        self.outgoing
    }
}

/// Local outgoing approval has no destination supplied by the model: only
/// the enrolled exact ordinary owner and current Voice grant.
#[derive(Clone, Copy, PartialEq, Eq)]
struct OutgoingOffer {
    authority: Authority,
    nonce: u128,
    deadline: Instant,
}
pub struct NativeOutgoingCallOffer(OutgoingOffer);
/// One-use native create reservation with the immutable call generation.
/// Local/persistent native IDs are not known until the exact receipt binds.
pub struct NativeOutgoingCreateLease {
    lease: CallLease,
    offer: OutgoingOffer,
    peer_id: u64,
}
impl NativeOutgoingCreateLease {
    pub fn authority(&self) -> NativeCallAuthority {
        NativeCallAuthority(self.lease.token())
    }
    pub fn cancellation(&self) -> CancellationToken {
        self.lease.cancellation()
    }
    pub fn deadline(&self) -> Instant {
        self.offer.deadline
    }
    pub fn peer_id(&self) -> u64 {
        self.peer_id
    }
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
/// Separate move-only capability; a text receipt cannot authorize a media read.
pub struct SelectiveMediaReceipt(SelectiveTextReceipt, DeferredMediaKind);
impl SelectiveMediaReceipt {
    pub fn check_projection_deadline(&self) -> Result<()> {
        self.0.check_projection_deadline()
    }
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

/// Exactly one initial message creation per receipt; later mutations are only
/// of the server-confirmed message created by that receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountOutboundAction {
    Create,
    CreateDraft,
    Edit { message_id: i64, revision: u64 },
    Delete { message_id: i64, revision: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundMediaKind {
    Document,
    VoiceNote,
}

pub enum AccountOutboundMedia {
    Document(MediaAttachment),
    VoiceNote { data: Vec<u8>, duration_secs: i32 },
}
impl AccountOutboundMedia {
    pub fn kind(&self) -> OutboundMediaKind {
        match self {
            Self::Document(_) => OutboundMediaKind::Document,
            Self::VoiceNote { .. } => OutboundMediaKind::VoiceNote,
        }
    }
}

/// A one-shot command produced only after exact current bound receipt. The
/// transport owns final correlation; consuming this object ends the command.
pub struct OutboundText {
    id: String,
    action: AccountOutboundAction,
    captured: Authority,
    text: String,
    media: Option<AccountOutboundMedia>,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
/// Native transport may access payload only after exact actor claim; previous
/// claimed I/O may race revocation and is not retractable.
pub struct ClaimedOutboundText {
    pub chat_id: u64,
    pub action: AccountOutboundAction,
    pub text: String,
    media: Option<AccountOutboundMedia>,
    media_kind: Option<OutboundMediaKind>,
    id: String,
    captured: Authority,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
impl ClaimedOutboundText {
    /// Move the one already authorized native media payload; never reload a path.
    pub fn take_media(&mut self) -> Option<AccountOutboundMedia> {
        self.media.take()
    }
    pub fn media_kind(&self) -> Option<OutboundMediaKind> {
        self.media_kind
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
    /// Compatibility for synthetic trusted fixtures. Native owners must use
    /// the actor's serialized complete_native_claim instead.
    pub fn complete(self, outcome: SubmissionOutcome) {
        let _ = self.completion.send(outcome);
    }
}

struct Pending {
    captured: Authority,
    meta: MessageMeta,
    original: ChannelMessage,
    deadline: Instant,
    media: Option<DeferredMediaDescriptor>,
}
struct Active {
    captured: Authority,
    original: ChannelMessage,
    deadline: Instant,
    admitted: Option<AdmittedText>,
    bound: bool,
    sent: bool,
    claimed: bool,
    handed_off: bool,
    voice_preparation: Option<DropGuard>,
    draft: Option<ActiveDraft>,
    media: Option<ActiveDeferredMedia>,
}
struct ActiveDraft {
    server_id: Option<i64>,
    pending: Option<AccountOutboundAction>,
    revision: u64,
    last_text: Option<String>,
    pending_text: Option<String>,
    last_edit: Option<Instant>,
    cancel: Option<CancellationToken>,
    finalizing: bool,
    closed: bool,
}
impl ActiveDraft {
    fn reject_unsubmitted(&mut self, action: AccountOutboundAction) {
        if self.pending == Some(action) {
            self.pending = None;
            self.pending_text = None;
            // A cancelled turn can still clean up its already confirmed draft
            // under fresh authority; all text mutations retain the cancelled token.
            self.closed |= !self
                .cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled);
        }
    }
}
impl Active {
    // A privacy denial permanently cancels an already reserved voice turn,
    // even if the remote user changes the setting back before native claim.
    fn media_current(&self, kind: Option<OutboundMediaKind>) -> bool {
        kind != Some(OutboundMediaKind::VoiceNote) || self.voice_preparation.is_some()
    }
    fn action_current(&self, action: AccountOutboundAction) -> bool {
        match &self.draft {
            None => action == AccountOutboundAction::Create,
            Some(draft) => {
                draft.pending == Some(action)
                    && (!draft.closed || matches!(action, AccountOutboundAction::Delete { .. }))
            }
        }
    }
}

// A single coalesced best-effort activity request, not an outbound message.
// None receipt denotes cancellation of a previously claimed activity.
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
    document_permission: Option<bool>,
    voice_note_permission: Option<bool>,
    voice_note_restricted: Option<bool>,
    // Wall time is an actor-owned fact of the exact consent revision.
    selective_grant: Option<(Authority, u64)>,
    selective_wall_high_water: u64,
    pending: HashMap<String, Pending>,
    active: HashMap<String, Active>,
    typing_intent: Option<TypingIntent>,
    typing_claimed: Option<Authority>,
    route: Option<(String, String)>,
    native_registered: bool,
    // Explicit local denial invalidates presented tickets even if Chat is
    // already disabled and the generic gate's consent revision is unchanged.
    native_consent_revision: u64,
    pending_native_call: Option<CallOffer>,
    approved_native_call: Option<NativeCallLease>,
    pending_native_outgoing: Option<OutgoingOffer>,
    approved_native_outgoing: Option<NativeOutgoingCreateLease>,
    seen_native_calls: HashSet<(i32, i64)>,
    #[cfg(test)]
    returned: usize,
    #[cfg(test)]
    revoke_before_authority_check: bool,
}
impl State {
    fn voice_note_allowed(&self) -> bool {
        self.voice_note_permission == Some(true) && self.voice_note_restricted == Some(false)
    }
    fn media_allowed(&self, kind: Option<OutboundMediaKind>) -> bool {
        match kind {
            None => true,
            Some(OutboundMediaKind::Document) => self.document_permission == Some(true),
            Some(OutboundMediaKind::VoiceNote) => self.voice_note_allowed(),
        }
    }
    fn cancel_voice_preparation_if_denied(&mut self) {
        if !self.voice_note_allowed() {
            for active in self.active.values_mut() {
                drop(active.voice_preparation.take());
            }
        }
    }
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
                    .map_err(|_| anyhow!("account authority closed"))?;
                Err(anyhow!("account receive clock regressed or unavailable"))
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
            .map_err(|_| anyhow!("account selective metadata denied"))?;
        Ok(())
    }
    fn apply_consent(&mut self, chat: bool, voice: bool) -> Result<()> {
        self.clear_captures();
        let now = self.selective_now()?;
        self.gate
            .set_consent(chat, voice)
            .map_err(|_| anyhow!("account consent denied"))?;
        if chat {
            let authority = self
                .gate
                .capture()
                .map_err(|_| anyhow!("account authority denied"))?;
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
    fn media_claim_current(
        &self,
        key: &MediaClaimKey,
        epoch: NativeIdentityEpoch,
        stage: DeferredMediaStage,
    ) -> bool {
        !key.expired()
            && self.gate.same_identity_epoch(epoch.0)
            && self.gate.check_chat(key.captured).is_ok()
            && self.active.get(&key.id).is_some_and(|active| {
                active.bound
                    && !active.sent
                    && active.captured == key.captured
                    && active.media.as_ref().is_some_and(|voice| {
                        voice.descriptor == key.descriptor && voice.stage == stage
                    })
            })
    }
    fn advance_media_claim(
        &mut self,
        key: &MediaClaimKey,
        epoch: NativeIdentityEpoch,
        from: DeferredMediaStage,
        to: DeferredMediaStage,
    ) -> Result<()> {
        ensure!(
            self.media_claim_current(key, epoch, from),
            "account voice receipt denied"
        );
        let voice = self
            .active
            .get_mut(&key.id)
            .and_then(|a| a.media.as_mut())
            .ok_or_else(|| anyhow::Error::msg("account voice receipt absent"))?;
        voice.stage = to;
        Ok(())
    }
    fn expire(&mut self, now: Instant) {
        if self
            .pending_native_call
            .is_some_and(|offer| now >= offer.deadline)
        {
            self.pending_native_call = None;
        }
        if self
            .approved_native_call
            .as_ref()
            .is_some_and(|lease| now >= lease.offer.deadline)
        {
            if let Some(lease) = self.approved_native_call.take() {
                self.gate.stop_call(lease.lease.token());
            }
        }
        if self
            .pending_native_outgoing
            .is_some_and(|offer| now >= offer.deadline)
        {
            self.pending_native_outgoing = None;
        }
        if self
            .approved_native_outgoing
            .as_ref()
            .is_some_and(|lease| now >= lease.deadline())
        {
            if let Some(lease) = self.approved_native_outgoing.take() {
                self.gate.stop_call(lease.lease.token());
            }
        }
        self.pending.retain(|_, p| now < p.deadline);
        self.active.retain(|_, a| now < a.deadline);
    }
    fn clear_captures(&mut self) {
        self.pending.clear();
        self.active.clear();
        self.typing_intent = None;
        self.typing_claimed = None;
        self.pending_native_call = None;
        if let Some(lease) = self.approved_native_call.take() {
            self.gate.stop_call(lease.lease.token());
        }
        self.pending_native_outgoing = None;
        if let Some(lease) = self.approved_native_outgoing.take() {
            self.gate.stop_call(lease.lease.token());
        }
    }
}

/// Single-process private receipt database ownership. This is not a native
/// TDLib database lease or a cross-process ownership implementation.
struct DatabaseLease(PathBuf);
static OWNED_DATABASES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::OnceLock::new();
impl DatabaseLease {
    #[cfg(unix)]
    fn acquire(path: PathBuf) -> Result<Self> {
        ensure!(path.is_absolute(), "account receipt path must be absolute");
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("account receipt parent absent"))?;
        let parent = parent.canonicalize()?;
        let path = parent.join(
            path.file_name()
                .ok_or_else(|| anyhow!("account receipt name absent"))?,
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
            .map_err(|_| anyhow!("account receipt owner lock unavailable"))?;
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
                    .map_err(|_| anyhow!("account enrollment invalid"))?;
                    Ok(State {
                        gate,
                        _database_lease: lease,
                        enrollment,
                        alias,
                        identity_ticket: None,
                        document_permission: None,
                        voice_note_permission: None,
                        voice_note_restricted: None,
                        selective_grant: None,
                        selective_wall_high_water: 0,
                        pending: HashMap::new(),
                        active: HashMap::new(),
                        typing_intent: None,
                        typing_claimed: None,
                        route: None,
                        native_registered: false,
                        native_consent_revision: 0,
                        pending_native_call: None,
                        approved_native_call: None,
                        pending_native_outgoing: None,
                        approved_native_outgoing: None,
                        seen_native_calls: HashSet::new(),
                        #[cfg(test)]
                        returned: 0,
                        #[cfg(test)]
                        revoke_before_authority_check: false,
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
            .map_err(|_| anyhow!("account worker unavailable"))?;
        match tokio::time::timeout(COMMAND_TIMEOUT, reply_rx).await {
            Ok(Ok(result)) => result,
            _ => {
                self.stop.cancel();
                Err(anyhow!("account worker outcome unknown"))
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
            .map_err(|_| anyhow!("account worker unavailable"))?;
        match reply_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) if Instant::now() < deadline && !self.stop.is_cancelled() => result,
            _ => {
                // Never consume late authority. The exact actor is sealed on
                // ambiguous synchronous outcome, like the async command lane.
                self.stop.cancel();
                Err(anyhow!("account native capture outcome unknown"))
            }
        }
    }
    async fn close(&self) -> Result<()> {
        self.stop.cancel();
        let mut done = self.done.lock().await;
        match &mut *done {
            CloseState::Closed => Ok(()),
            CloseState::Failed => Err(anyhow!("account worker failed before close confirmation")),
            CloseState::Waiting(rx) => match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
                Ok(Ok(())) => {
                    *done = CloseState::Closed;
                    Ok(())
                }
                Ok(Err(_)) => {
                    *done = CloseState::Failed;
                    Err(anyhow!("account worker failed before close confirmation"))
                }
                Err(_) => Err(anyhow!("account worker close timeout")),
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
    // Hint only, never authority: avoid an actor round trip on every idle poll.
    typing_pending: AtomicBool,
    draft_streaming: bool,
    voice_notes: bool,
    audio_files: bool,
    photos: bool,
    documents: bool,
    outbound_documents: bool,
    voice_tts: Option<Arc<TtsManager>>,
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
        Self::open_with_streaming(alias, enrollment, db, false).await
    }
    pub async fn open_with_streaming(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        draft_streaming: bool,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_options(
            alias,
            enrollment,
            db,
            AccountChannelOptions {
                draft_streaming,
                ..Default::default()
            },
        )
        .await
    }
    pub async fn open_with_options(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        options: AccountChannelOptions,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        ensure!(
            !alias.is_empty()
                && alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid account alias"
        );
        let worker = Worker::start(enrollment, alias.clone(), db).await?;
        let (incoming_tx, incoming_rx) = async_mpsc::channel(CAPACITY);
        let (outgoing_tx, outgoing_rx) = async_mpsc::channel(CAPACITY);
        let (media_tx, media_rx) = async_mpsc::channel(1);
        Ok((
            Self {
                alias,
                owner_chat_id: enrollment.owner_chat_id,
                worker,
                incoming_tx,
                incoming_rx: Mutex::new(Some(incoming_rx)),
                outgoing_tx,
                typing_pending: AtomicBool::new(false),
                draft_streaming: options.draft_streaming,
                voice_notes: options.voice_notes,
                audio_files: options.audio_files,
                photos: options.photos,
                documents: options.documents,
                outbound_documents: options.outbound_documents,
                voice_tts: options.voice_tts,
                media_tx,
                media_rx: Mutex::new(Some(media_rx)),
                listener_cancel: std::sync::Mutex::new(None),
            },
            outgoing_rx,
        ))
    }

    /// One-shot trusted supervisor registration; no model-supplied scope.
    pub(crate) async fn claim_native_registration(&self) -> Result<ChannelMessage> {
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
                    .map_err(|_| anyhow!("account auth closed"))?;
                s.clear_captures();
                s.selective_grant = None;
                let ticket = uuid::Uuid::new_v4().as_u128();
                s.identity_ticket = Some(ticket);
                s.document_permission = None;
                s.voice_note_permission = None;
                s.voice_note_restricted = None;
                Ok(IdentityTicket(ticket))
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    #[cfg(any(test, feature = "test-util"))]
    pub async fn verify_identity(
        &self,
        ticket: IdentityTicket,
        identity: VerifiedIdentity,
    ) -> Result<()> {
        self.verify_native_identity(ticket, identity)
            .await
            .map(|_| ())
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
                    .map_err(|_| anyhow!("account identity denied"))?;
                s.document_permission = identity.document_permission;
                s.voice_note_permission = identity.voice_note_permission;
                s.voice_note_restricted = None;
                s.gate
                    .capture()
                    .map(NativeIdentityEpoch)
                    .map_err(|_| anyhow!("account identity denied"))
            })
            .await
    }
    /// Native owner only, after observing the exact enrolled chat's permission
    /// update on the same verified client. Never grants chat consent.
    pub async fn update_native_chat_media_permissions(
        &self,
        identity: NativeIdentityEpoch,
        document: Option<bool>,
        voice_note: Option<bool>,
    ) -> Result<bool> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "stale account media permission"
                );
                s.document_permission = document;
                s.voice_note_permission = voice_note;
                s.cancel_voice_preparation_if_denied();
                Ok(s.voice_note_allowed())
            })
            .await
    }
    /// Exact correlated private owner full-info metadata, not general user data.
    pub async fn update_native_voice_note_restriction(
        &self,
        identity: NativeIdentityEpoch,
        restricted: Option<bool>,
    ) -> Result<bool> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "stale account voice note privacy"
                );
                s.voice_note_restricted = restricted;
                s.cancel_voice_preparation_if_denied();
                Ok(s.voice_note_allowed())
            })
            .await
    }
    pub fn outbound_voice_notes_enabled(&self) -> bool {
        self.voice_tts.is_some() && !self.draft_streaming
    }
    pub async fn invalidate_identity(&self) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.identity_ticket = None;
                s.document_permission = None;
                s.voice_note_permission = None;
                s.voice_note_restricted = None;
                s.selective_grant = None;
                s.clear_captures();
                s.gate
                    .invalidate()
                    .map_err(|_| anyhow!("account authority closed"))?;
                Ok(())
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    /// Synthetic fixture consent; production uses exact native consent tickets.
    #[cfg(any(test, feature = "test-util"))]
    pub async fn set_consent(&self, chat: bool, voice: bool) -> Result<()> {
        let mut guard = (!chat || !voice).then(|| StopOnDrop::new(self.worker.stop.clone()));
        let result = self
            .worker
            .call(move |s| s.apply_consent(chat, voice))
            .await;
        if result.is_ok() {
            if let Some(guard) = guard.as_mut() {
                guard.disarm();
            }
        }
        result
    }
    /// Route binding provided by the existing runtime using canonical key,
    /// not an independently invented history formula. Bind once.
    pub async fn bind_owner_route(&self, agent: String, history: String) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    !agent.is_empty() && !history.is_empty(),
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
    pub async fn begin_native_call_observation(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<NativeCallObservation> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "account incoming call epoch stale"
                );
                let authority = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow!("account call authority denied"))?;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow!("account Voice grant absent"))?;
                let deadline = Instant::now()
                    .checked_add(COMMAND_TIMEOUT)
                    .ok_or_else(|| anyhow!("account call observation deadline overflow"))?;
                Ok(NativeCallObservation {
                    authority,
                    deadline,
                })
            })
            .await
    }
    /// Native metadata-only callback observed an incoming one-to-one voice
    /// call from the exact verified owner. No acceptance or native work.
    pub async fn record_native_incoming_call(
        &self,
        observed: NativeCallObservation,
        peer: u64,
        call_id: i32,
        unique_id: i64,
    ) -> Result<bool> {
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < observed.deadline
                        && peer == s.enrollment.owner_id
                        && call_id > 0
                        && unique_id != 0,
                    "account incoming call denied"
                );
                let authority = observed.authority;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow!("account Voice grant absent"))?;
                if s.seen_native_calls
                    .iter()
                    .any(|(local, unique)| *local == call_id || *unique == unique_id)
                {
                    return Ok(false);
                }
                ensure!(
                    s.seen_native_calls.len() < 1024,
                    "account incoming call seen capacity"
                );
                s.seen_native_calls.insert((call_id, unique_id));
                ensure!(
                    s.pending_native_call.is_none()
                        && s.approved_native_call.is_none()
                        && s.pending_native_outgoing.is_none()
                        && !s.gate.has_active_call(),
                    "account incoming call capacity"
                );
                let deadline = Instant::now()
                    .checked_add(TTL)
                    .ok_or_else(|| anyhow!("account call deadline overflow"))?;
                s.pending_native_call = Some(CallOffer {
                    authority,
                    call_id,
                    unique_id,
                    deadline,
                });
                Ok(true)
            })
            .await
    }
    /// Present the one pending exact offer to trusted local acceptance UI.
    pub async fn prepare_native_incoming_call(&self) -> Result<Option<NativeIncomingCallOffer>> {
        self.worker
            .call(|s| {
                s.expire(Instant::now());
                match s.pending_native_call {
                    Some(offer) if s.gate.check_voice(offer.authority).is_ok() => {
                        Ok(Some(NativeIncomingCallOffer(offer)))
                    }
                    _ => Ok(None),
                }
            })
            .await
    }
    /// Explicit local acceptance, not a remotely supplied flag. No native
    /// acceptance is issued until the sole owner takes this exact lease.
    pub async fn accept_native_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    s.pending_native_call == Some(offer.0),
                    "account incoming call offer stale"
                );
                let lease = s
                    .gate
                    .reserve_call(
                        offer.0.authority,
                        s.enrollment.owner_id,
                        offer.0.call_id,
                        offer.0.unique_id,
                        Direction::Incoming,
                        true,
                        false,
                    )
                    .map_err(|_| anyhow!("account incoming call acceptance denied"))?;
                s.pending_native_call = None;
                s.approved_native_call = Some(NativeCallLease {
                    lease,
                    offer: offer.0,
                    outgoing: false,
                });
                Ok(())
            })
            .await;
        guard.disarm();
        result
    }
    pub async fn decline_native_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                if s.pending_native_call != Some(offer.0) {
                    return Ok(false);
                }
                s.pending_native_call = None;
                Ok(true)
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        ensure!(result?, "account incoming call offer stale");
        Ok(())
    }
    /// Native state transition ended this exact offer before handoff.
    pub async fn withdraw_native_incoming_call(
        &self,
        identity: NativeIdentityEpoch,
        call_id: i32,
        unique_id: i64,
    ) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                if !s.gate.same_identity_epoch(identity.0) {
                    return Ok(false);
                }
                if call_id > 0 && unique_id != 0 && s.seen_native_calls.len() < 1024 {
                    s.seen_native_calls.insert((call_id, unique_id));
                }
                if s.pending_native_call
                    .is_some_and(|offer| offer.call_id == call_id && offer.unique_id == unique_id)
                {
                    s.pending_native_call = None;
                }
                if s.approved_native_call.as_ref().is_some_and(|lease| {
                    lease.call_id() == call_id && lease.unique_id() == unique_id
                }) {
                    if let Some(lease) = s.approved_native_call.take() {
                        s.gate.stop_call(lease.lease.token());
                    }
                }
                Ok(true)
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        ensure!(result?, "account incoming call epoch stale");
        Ok(())
    }
    /// One-use transfer to the sole owner, already correlated to its exact
    /// typed ClientId by that owner; old epochs never receive a lease.
    pub async fn take_native_incoming_call(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<Option<NativeCallLease>> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "account incoming call epoch stale"
                );
                if s.approved_native_call
                    .as_ref()
                    .is_some_and(|lease| s.gate.call_is_current(lease.lease.token()))
                {
                    Ok(s.approved_native_call.take())
                } else {
                    Ok(None)
                }
            })
            .await;
        guard.disarm();
        result
    }
    /// Prepare an exact local approval prompt, never an agent tool.
    pub async fn prepare_native_outgoing_call(&self) -> Result<NativeOutgoingCallOffer> {
        self.worker
            .call(|s| {
                s.expire(Instant::now());
                let authority = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow!("account identity unverified"))?;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow!("account Voice grant absent"))?;
                ensure!(
                    s.pending_native_call.is_none()
                        && s.approved_native_call.is_none()
                        && s.pending_native_outgoing.is_none()
                        && !s.gate.has_active_call(),
                    "account call slot occupied"
                );
                let offer = OutgoingOffer {
                    authority,
                    nonce: uuid::Uuid::new_v4().as_u128(),
                    deadline: Instant::now()
                        .checked_add(TTL)
                        .ok_or_else(|| anyhow!("outgoing approval deadline overflow"))?,
                };
                s.pending_native_outgoing = Some(offer);
                Ok(NativeOutgoingCallOffer(offer))
            })
            .await
    }

    /// Consume the presented prompt and reserve the call generation before
    /// any CreateCall can be handed to the native transport.
    pub async fn approve_native_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    s.pending_native_outgoing == Some(offer.0),
                    "account outgoing approval stale"
                );
                s.pending_native_outgoing = None;
                let lease = s
                    .gate
                    .reserve_outgoing_create(offer.0.authority, s.enrollment.owner_id)
                    .map_err(|_| anyhow!("account outgoing approval denied"))?;
                s.approved_native_outgoing = Some(NativeOutgoingCreateLease {
                    lease,
                    offer: offer.0,
                    peer_id: s.enrollment.owner_id,
                });
                Ok(())
            })
            .await;
        guard.disarm();
        result
    }

    pub async fn decline_native_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.pending_native_outgoing == Some(offer.0),
                    "account outgoing approval stale"
                );
                s.pending_native_outgoing = None;
                Ok(())
            })
            .await
    }

    pub async fn take_native_outgoing_call(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<Option<NativeOutgoingCreateLease>> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "account outgoing epoch stale"
                );
                if s.approved_native_outgoing
                    .as_ref()
                    .is_some_and(|lease| s.gate.call_is_current(lease.lease.token()))
                {
                    Ok(s.approved_native_outgoing.take())
                } else {
                    Ok(None)
                }
            })
            .await;
        guard.disarm();
        result
    }

    /// The sole native owner has already verified the exact typed physical
    /// client, CreateCall receipt and matching outgoing metadata. Bind the
    /// same call generation once, inside the callback before any Ready body.
    pub fn bind_native_outgoing_call_now(
        &self,
        identity: NativeIdentityEpoch,
        creation: &NativeOutgoingCreateLease,
        peer: u64,
        local: i32,
        unique: i64,
        transport_deadline: Instant,
    ) -> Result<NativeCallLease> {
        let token = creation.lease.token();
        let offer = creation.offer;
        let deadline = Instant::now()
            .checked_add(COMMAND_TIMEOUT)
            .ok_or_else(|| anyhow!("outgoing call binding deadline overflow"))?
            .min(offer.deadline)
            .min(transport_deadline);
        self.worker.call_native(deadline, move |s| {
            ensure!(
                Instant::now() < deadline
                    && s.gate.same_identity_epoch(identity.0)
                    && peer == s.enrollment.owner_id
                    && local > 0
                    && unique != 0
                    && s.seen_native_calls.len() < 1024
                    && !s
                        .seen_native_calls
                        .iter()
                        .any(|(id, server)| *id == local || *server == unique),
                "account outgoing call binding denied"
            );
            let lease = s
                .gate
                .bind_outgoing_create(token, local, unique)
                .map_err(|_| anyhow!("account outgoing call binding stale"))?;
            s.seen_native_calls.insert((local, unique));
            Ok(NativeCallLease {
                lease,
                offer: CallOffer {
                    authority: offer.authority,
                    call_id: local,
                    unique_id: unique,
                    deadline: offer.deadline,
                },
                outgoing: true,
            })
        })
    }

    pub async fn check_native_call(
        &self,
        identity: NativeIdentityEpoch,
        authority: NativeCallAuthority,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0) && s.gate.call_is_current(authority.0),
                    "account native call authority denied"
                );
                Ok(())
            })
            .await
    }
    /// Bounded synchronous capture inside the native HRTB callback, before
    /// projecting Ready key/servers or signaling payload. Dedicated thread only.
    pub fn check_native_call_now(
        &self,
        identity: NativeIdentityEpoch,
        authority: NativeCallAuthority,
    ) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(COMMAND_TIMEOUT)
            .ok_or_else(|| anyhow!("account call authority deadline overflow"))?;
        self.worker.call_native(deadline, move |s| {
            ensure!(
                s.gate.same_identity_epoch(identity.0) && s.gate.call_is_current(authority.0),
                "account native call authority denied"
            );
            Ok(())
        })
    }
    /// Consume this exact normal call completion under the same account actor
    /// which serializes revocation. The existing history owner serializes the
    /// append with all other history writers. Once claimed, an unknown write
    /// is never retried and this generation cannot finalize again.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) async fn archive_native_call(
        &self,
        authority: NativeCallAuthority,
        media_stop: CancellationToken,
        agent: String,
        owner: std::sync::Arc<dyn zeroclaw_api::conversation_binding::ConversationBindingOwner>,
        binding: zeroclaw_api::conversation_binding::ConversationBinding,
        messages: [zeroclaw_api::model_provider::ChatMessage; 2],
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    !media_stop.is_cancelled()
                        && s.route.as_ref() == Some(&(agent, binding.key.clone()))
                        && binding.route == format!("{KIND}.{}", s.alias)
                        && s.gate.call_is_current(authority.0),
                    "account call completion authority denied"
                );
                // Linearize completion before append, not after a second async
                // check. Revocation already processed wins; later revocation
                // cannot undo the already claimed local history write.
                ensure!(
                    s.gate.stop_call(authority.0),
                    "account call completion retired"
                );
                owner.append_atomic(&binding, &messages)
            })
            .await
    }

    pub async fn stop_native_call(&self, authority: NativeCallAuthority) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.gate.stop_call(authority.0);
                Ok(())
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }

    /// Snapshot the exact verified authority for a trusted local consent
    /// decision; the resulting ticket cannot be rebound to another epoch.
    pub async fn prepare_native_chat_consent(&self) -> Result<NativeConsentTicket> {
        self.prepare_native_consent(false).await
    }
    pub async fn prepare_native_voice_consent(&self) -> Result<NativeConsentTicket> {
        self.prepare_native_consent(true).await
    }
    async fn prepare_native_consent(&self, voice: bool) -> Result<NativeConsentTicket> {
        self.worker
            .call(move |s| {
                s.gate
                    .capture()
                    .map(|authority| NativeConsentTicket {
                        authority,
                        decision_revision: s.native_consent_revision,
                        voice,
                    })
                    .map_err(|_| anyhow!("account identity unverified"))
            })
            .await
    }
    /// Atomically compare the ticket and grant Chat only. A canceled
    /// authority-changing command must fail closed, a definite stale ticket
    /// must not revoke an unrelated current identity.
    pub async fn grant_native_chat_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        self.grant_native_consent(ticket, false).await
    }
    pub async fn grant_native_voice_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        self.grant_native_consent(ticket, true).await
    }
    async fn grant_native_consent(&self, ticket: NativeConsentTicket, voice: bool) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                ensure!(
                    s.gate
                        .capture()
                        .is_ok_and(|current| current == ticket.authority)
                        && s.native_consent_revision == ticket.decision_revision
                        && ticket.voice == voice,
                    "account native consent ticket stale"
                );
                let Some(next) = s.native_consent_revision.checked_add(1) else {
                    s.selective_grant = None;
                    s.clear_captures();
                    s.gate
                        .invalidate()
                        .map_err(|_| anyhow!("account authority closed"))?;
                    return Err(anyhow!("account native consent revision exhausted"));
                };
                s.native_consent_revision = next;
                let (chat, current_voice) = s.gate.consent_flags();
                if voice {
                    s.apply_consent(chat, true)
                } else {
                    s.apply_consent(true, current_voice)
                }
            })
            .await;
        guard.disarm();
        result
    }

    /// Explicit local denial/revocation also retires pending consent
    /// presentations while Chat is already disabled.
    pub async fn revoke_native_chat_consent(&self) -> Result<()> {
        self.revoke_native_consent(false).await
    }
    pub async fn revoke_native_voice_consent(&self) -> Result<()> {
        self.revoke_native_consent(true).await
    }
    async fn revoke_native_consent(&self, voice: bool) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.native_consent_revision = s
                    .native_consent_revision
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("account native consent revision exhausted"))?;
                let (chat, current_voice) = s.gate.consent_flags();
                if voice {
                    s.apply_consent(chat, false)
                } else {
                    s.apply_consent(false, current_voice)
                }
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }

    /// Trusted local control can distinguish an unverified actor before
    /// presenting a consent request. Advisory only; never a consent ticket.
    pub async fn native_identity_available(&self) -> Result<()> {
        self.worker
            .call(|s| {
                s.gate
                    .capture()
                    .map(|_| ())
                    .map_err(|_| anyhow!("account identity unverified"))
            })
            .await
    }

    /// Synthetic fixture capture; native ingress requires a verified epoch.
    #[cfg(any(test, feature = "test-util"))]
    pub async fn capture_receive_authority(&self) -> Result<ReceiveAuthority> {
        self.worker
            .call(|s| {
                let captured = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow!("account authority denied"))?;
                s.gate
                    .check_chat(captured)
                    .map_err(|_| anyhow!("account Chat grant absent"))?;
                Ok(ReceiveAuthority(captured))
            })
            .await
    }
    /// Synthetic owner-thread fixture without a verified native epoch.
    #[cfg(any(test, feature = "test-util"))]
    pub fn begin_selective_receive(&self) -> Result<SelectiveReceiveWindow> {
        self.begin_selective_receive_inner(None)
    }
    /// Native owner must provide the verified identity epoch, not just
    /// whichever current local consent happens to be valid.
    pub fn begin_selective_receive_for(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<SelectiveReceiveWindow> {
        self.begin_selective_receive_inner(Some(identity))
    }
    fn begin_selective_receive_inner(
        &self,
        identity: Option<NativeIdentityEpoch>,
    ) -> Result<SelectiveReceiveWindow> {
        let received = Instant::now();
        let deadline = received
            .checked_add(COMMAND_TIMEOUT)
            .ok_or_else(|| anyhow!("account receive deadline overflow"))?;
        self.worker.call_native(deadline, move |s| {
            s.selective_now()?;
            if let Some(identity) = identity {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "account native identity epoch changed"
                );
            }
            let (authority, grant_secs) = s
                .selective_grant
                .ok_or_else(|| anyhow!("account selective grant absent"))?;
            s.gate
                .check_chat(authority)
                .map_err(|_| anyhow!("account Chat grant absent"))?;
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
        ensure!(self.media_enabled(kind), "account media disabled");
        self.capture_selective_receive(window, message_id, sent_at_secs)
            .map(|r| SelectiveMediaReceipt(r, kind))
    }
    fn media_enabled(&self, kind: DeferredMediaKind) -> bool {
        match kind {
            DeferredMediaKind::VoiceNote => self.voice_notes,
            DeferredMediaKind::AudioFile => self.audio_files,
            DeferredMediaKind::Photo => self.photos,
            DeferredMediaKind::Document => self.documents,
        }
    }
    /// Queue safe metadata only. The dispatcher still owns durable admission,
    /// route verification and runtime binding; no DownloadFile is issued here.
    pub async fn submit_selective_media(
        &self,
        receipt: SelectiveMediaReceipt,
        descriptor: DeferredMediaDescriptor,
        caption: String,
    ) -> Result<()> {
        ensure!(
            self.media_enabled(descriptor.kind()) && receipt.1 == descriptor.kind(),
            "account media disabled or mismatched"
        );
        ensure!(
            caption.len() <= MAX_ACCOUNT_TEXT_BYTES
                && (!matches!(
                    descriptor.kind(),
                    DeferredMediaKind::VoiceNote | DeferredMediaKind::AudioFile
                ) || caption.is_empty()),
            "account media caption denied"
        );
        let body = if caption.trim().is_empty() {
            match descriptor.kind() {
                DeferredMediaKind::VoiceNote => VOICE_PLACEHOLDER,
                DeferredMediaKind::AudioFile => "[Audio file]",
                DeferredMediaKind::Photo => "[Photo]",
                DeferredMediaKind::Document => "[Document]",
            }
            .to_owned()
        } else {
            caption
        };
        let receipt = receipt.0;
        let update = TextUpdate {
            chat_id: receipt.window.enrollment.owner_chat_id,
            sender_id: receipt.window.enrollment.owner_id,
            message_id: receipt.message_id,
            sent_at_secs: receipt.sent_at_secs,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body,
        };
        let captured = ReceiveAuthority(receipt.window.authority);
        let received = receipt.window.received;
        let msg = self
            .prepare_with_receipt(
                captured,
                update,
                received,
                unix_now()?,
                Some(receipt),
                Some(descriptor),
            )
            .await?;
        self.enqueue_prepared(msg).await
    }
    /// Consume once and recheck before existing durable admission.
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
        let captured = ReceiveAuthority(receipt.window.authority);
        let received = receipt.window.received;
        // Move the receipt into the same actor transaction as prepare;
        // no await between grant validation and pending admission.
        let msg = self
            .prepare_with_receipt(captured, update, received, unix_now()?, Some(receipt), None)
            .await?;
        self.enqueue_prepared(msg).await
    }
    #[cfg(any(test, feature = "test-util"))]
    async fn prepare(
        &self,
        captured: ReceiveAuthority,
        update: TextUpdate,
        received: Instant,
        now_secs: u64,
    ) -> Result<ChannelMessage> {
        self.prepare_with_receipt(captured, update, received, now_secs, None, None)
            .await
    }
    async fn prepare_with_receipt(
        &self,
        captured: ReceiveAuthority,
        update: TextUpdate,
        received: Instant,
        now_secs: u64,
        receipt: Option<SelectiveTextReceipt>,
        media: Option<DeferredMediaDescriptor>,
    ) -> Result<ChannelMessage> {
        ensure!(
            !update.body.trim().is_empty() && update.body.len() <= MAX_TEXT,
            "account body denied"
        );
        self.worker
            .call(move |s| {
                if let Some(receipt) = receipt {
                    s.check_selective_meta(
                        &receipt.window,
                        receipt.message_id,
                        receipt.sent_at_secs,
                    )?;
                }
                let now = Instant::now();
                s.expire(now);
                ensure!(
                    s.pending.len() + s.active.len() < CAPACITY,
                    "account ingress capacity"
                );
                ensure!(s.route.is_some(), "account route absent");
                let meta = update.meta();
                s.gate
                    .check_text_meta(captured.0, &meta, now_secs)
                    .map_err(|_| anyhow!("account metadata denied"))?;
                ensure!(
                    !update.body.trim().is_empty() && update.body.len() <= MAX_TEXT,
                    "account body denied"
                );
                let deadline = received
                    .checked_add(TTL)
                    .ok_or_else(|| anyhow!("account deadline overflow"))?;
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
                        captured: captured.0,
                        meta,
                        original: msg.clone(),
                        deadline,
                        media,
                    },
                );
                Ok(msg)
            })
            .await
    }
    #[cfg(any(test, feature = "test-util"))]
    pub async fn submit_text(
        &self,
        captured: ReceiveAuthority,
        update: TextUpdate,
        received: Instant,
    ) -> Result<()> {
        let msg = self
            .prepare(captured, update, received, unix_now()?)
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
            return Err(anyhow!("account ingress queue unavailable"));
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
        self.claim_outbound_inner(Some(identity), offer).await
    }
    /// Single prehandoff linearization. The subsequent FFI write cannot be
    /// recalled if revocation races it, so terminal authority is checked again.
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
        let action = claim.action;
        let media_kind = claim.media_kind;
        let deadline = claim.deadline;
        let cancel = claim.cancel.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < deadline
                        && !cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                        && s.gate.same_identity_epoch(identity.0)
                        && s.gate.check_chat(captured).is_ok()
                        && s.media_allowed(media_kind),
                    "account native handoff authority denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow!("account native receipt absent"))?;
                ensure!(
                    active.captured == captured
                        && active.bound
                        && active.sent
                        && active.claimed
                        && !active.handed_off
                        && active.action_current(action)
                        && active.media_current(media_kind),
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
        self.complete_native_claim_with_id(identity, claim, outcome, None)
            .await
    }
    /// The native reducer supplies a final server ID only from its correlated
    /// successful initial SendMessage update; local/temp IDs cannot bind drafts.
    pub async fn complete_native_claim_with_id(
        &self,
        identity: NativeIdentityEpoch,
        claim: ClaimedOutboundText,
        outcome: SubmissionOutcome,
        confirmed_id: Option<i64>,
    ) -> Result<SubmissionOutcome> {
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let allowed = !claim.cancelled_or_expired()
                    && s.gate.same_identity_epoch(identity.0)
                    && s.gate.check_chat(claim.captured).is_ok()
                    && s.media_allowed(claim.media_kind)
                    && s.active.get(&claim.id).is_some_and(|a| {
                        a.captured == claim.captured
                            && a.bound
                            && a.sent
                            && a.claimed
                            && a.handed_off
                            && a.action_current(claim.action)
                            && a.media_current(claim.media_kind)
                    });
                let mut verdict = if allowed {
                    outcome
                } else {
                    SubmissionOutcome::Unknown
                };
                if let Some(draft) = s.active.get_mut(&claim.id).and_then(|a| a.draft.as_mut()) {
                    if draft.pending == Some(claim.action) {
                        if verdict == SubmissionOutcome::Delivered
                            && claim.action == AccountOutboundAction::CreateDraft
                        {
                            match confirmed_id.filter(|id| *id > 0) {
                                Some(id) => draft.server_id = Some(id),
                                None => verdict = SubmissionOutcome::Unknown,
                            }
                        }
                        draft.pending = None;
                        let pending_text = draft.pending_text.take();
                        if verdict == SubmissionOutcome::Delivered {
                            draft.last_text = pending_text;
                        }
                        draft.closed |= draft.finalizing || verdict != SubmissionOutcome::Delivered;
                    }
                }
                Ok(if claim.completion.send(verdict).is_ok() {
                    verdict
                } else {
                    if let Some(draft) = s.active.get_mut(&claim.id).and_then(|a| a.draft.as_mut())
                    {
                        draft.closed = true;
                    }
                    SubmissionOutcome::Unknown
                })
            })
            .await
    }
    /// Native owner only: finish a draft command before invoking its mutation
    /// FFI. This never authorizes delivery or a write, including after revoke.
    /// Do not use after a possible native submission.
    pub async fn reject_native_draft_unsubmitted(
        &self,
        claim: ClaimedOutboundText,
    ) -> Result<SubmissionOutcome> {
        ensure!(
            claim.action != AccountOutboundAction::Create,
            "not a draft command"
        );
        self.worker
            .call(move |s| {
                if let Some(active) = s.active.get_mut(&claim.id)
                    && active.captured == claim.captured
                    && let Some(draft) = active.draft.as_mut()
                {
                    draft.reject_unsubmitted(claim.action);
                }
                let _ = claim.completion.send(SubmissionOutcome::Rejected);
                Ok(SubmissionOutcome::Rejected)
            })
            .await
    }
    #[cfg(test)]
    pub async fn claim_outbound(&self, offer: OutboundText) -> Result<ClaimedOutboundText> {
        self.claim_outbound_inner(None, offer).await
    }
    async fn claim_outbound_inner(
        &self,
        identity: Option<NativeIdentityEpoch>,
        offer: OutboundText,
    ) -> Result<ClaimedOutboundText> {
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let allowed = !offer.completion.is_closed()
                    && Instant::now() < offer.deadline
                    && identity.is_none_or(|epoch| s.gate.same_identity_epoch(epoch.0))
                    && s.media_allowed(offer.media.as_ref().map(AccountOutboundMedia::kind))
                    && !offer
                        .cancel
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                    && s.active.get(&offer.id).is_some_and(|a| {
                        a.bound
                            && a.sent
                            && !a.claimed
                            && a.action_current(offer.action)
                            && a.media_current(offer.media.as_ref().map(AccountOutboundMedia::kind))
                            && a.captured == offer.captured
                            && s.gate.check_chat(a.captured).is_ok()
                    });
                if !allowed {
                    if let Some(active) = s.active.get_mut(&offer.id)
                        && active.captured == offer.captured
                        && !active.claimed
                        && let Some(draft) = active.draft.as_mut()
                    {
                        draft.reject_unsubmitted(offer.action);
                    }
                    let _ = offer.completion.send(SubmissionOutcome::Rejected);
                    return Err(anyhow!("account outbound claim denied"));
                }
                let active = s
                    .active
                    .get_mut(&offer.id)
                    .ok_or_else(|| anyhow!("account receipt absent"))?;
                active.claimed = true;
                Ok(ClaimedOutboundText {
                    chat_id: s.enrollment.owner_chat_id,
                    action: offer.action,
                    text: offer.text,
                    media_kind: offer.media.as_ref().map(AccountOutboundMedia::kind),
                    media: offer.media,
                    id: offer.id,
                    captured: offer.captured,
                    cancel: offer.cancel,
                    deadline: offer.deadline.min(active.deadline),
                    completion: offer.completion,
                })
            })
            .await
    }
    fn outbound_receipt(&self, message: &SendMessage, final_reply: bool) -> Result<String> {
        let document_allowed = message.attachments.is_empty()
            || (final_reply
                && self.outbound_documents
                && !self.draft_streaming
                && !message.inline_attachments
                && message.suppress_voice
                && crate::util::media_caption(&message.content).is_some()
                && matches!(message.attachments.as_slice(), [document] if valid_outbound_document(document)));
        let voice_allowed = !message.force_voice
            || (final_reply
                && self.outbound_voice_notes_enabled()
                && !message.suppress_voice
                && message.attachments.is_empty());
        ensure!(
            message.recipient == self.owner_chat_id.to_string()
                && document_allowed
                && message.thread_ts.is_none()
                && message.subject.is_none()
                && message.routed_peer.is_none()
                && message.merged_in_reply_to.is_empty()
                && !message.error_notice
                && voice_allowed
                && !message.content.is_empty()
                && message.content.len() <= MAX_TEXT,
            "account send denied"
        );
        let id = message
            .in_reply_to
            .clone()
            .ok_or_else(|| anyhow!("account reply id absent"))?;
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

    async fn prepare_outbound_voice(
        &self,
        id: &str,
        text: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<(Authority, CancellationToken, AccountOutboundMedia)> {
        let manager = self
            .voice_tts
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("account voice TTS unavailable"))?;
        ensure!(
            crate::util::voice_reply_skip_reason(text).is_none(),
            "account voice text denied"
        );
        ensure!(
            text.chars().count() <= manager.max_text_length(),
            "account voice text too long"
        );
        let id = id.to_owned();
        let cancellation = cancel.clone();
        let (captured, deadline, lifetime) = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    !cancellation
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                        && s.voice_note_allowed()
                        && s.active.get(&id).is_some_and(|a| a.bound
                            && !a.sent
                            && a.draft.is_none()
                            && s.gate.check_chat(a.captured).is_ok()),
                    "account voice synthesis denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                let lifetime = CancellationToken::new();
                active.sent = true;
                active.voice_preparation = Some(lifetime.clone().drop_guard());
                Ok((active.captured, active.deadline, lifetime))
            })
            .await?;
        let data = tokio::select! { biased;
            _ = self.worker.stop.cancelled() => Err(anyhow::Error::msg("account voice stopped")),
            _ = lifetime.cancelled() => Err(anyhow::Error::msg("account voice permission revoked")),
            _ = async { if let Some(cancel)=cancel.as_ref() { cancel.cancelled().await; } else { std::future::pending::<()>().await; } } => Err(anyhow::Error::msg("account voice cancelled")),
            result = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), manager.synthesize_opus(text)) => {
                result.ok().and_then(|r| r.ok()).ok_or_else(|| anyhow::Error::msg("account voice synthesis unavailable"))
            }
        }?;
        let duration_secs = outbound_voice_duration(&data)
            .ok_or_else(|| anyhow::Error::msg("account voice output is not bounded mono Opus"))?;
        Ok((
            captured,
            lifetime,
            AccountOutboundMedia::VoiceNote {
                data,
                duration_secs,
            },
        ))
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
            Some(SubmissionOutcome::Rejected) => Err(anyhow!("account send rejected")),
            _ => {
                self.worker.stop.cancel();
                Err(anyhow!("account send outcome unknown"))
            }
        }
    }

    /// Queue the one initial draft, or a mutation of the exact confirmed
    /// server ID only. Core's draft updater already serializes/coalesces edits.
    async fn submit_draft(
        &self,
        recipient: &str,
        id: &str,
        text: Option<&str>,
        finalizing: bool,
    ) -> Result<()> {
        ensure!(
            self.draft_streaming && recipient == self.owner_chat_id.to_string(),
            "account draft recipient denied"
        );
        if let Some(text) = text {
            ensure!(
                !text.trim().is_empty() && text.len() <= MAX_TEXT,
                "account draft text denied"
            );
        }
        let id = id.to_owned();
        let text = text.map(str::to_owned);
        let (completion, receipt) = oneshot::channel();
        let outbound = self.outgoing_tx.clone();
        let queued = self
            .worker
            .call(move |s| {
                let now = Instant::now();
                s.expire(now);
                let Some(active) = s.active.get_mut(&id) else {
                    return Err(anyhow!("account draft receipt absent"));
                };
                ensure!(
                    active.bound && s.gate.check_chat(active.captured).is_ok(),
                    "account draft authority denied"
                );
                let draft = active
                    .draft
                    .as_mut()
                    .ok_or_else(|| anyhow!("account draft absent"))?;
                if text.is_none() && draft.closed {
                    return Ok(false);
                }
                if text.is_none() && draft.pending.is_some() {
                    // A cancellation with uncertain native I/O cannot create a
                    // new mutation or infer an ID. Stop all later activity.
                    draft.closed = true;
                    return Ok(false);
                }
                ensure!(
                    !draft.closed && draft.pending.is_none(),
                    "account draft unavailable"
                );
                let cancel = if text.is_some() {
                    draft.cancel.clone()
                } else {
                    None
                };
                ensure!(
                    !cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
                    "account draft cancelled"
                );
                if text
                    .as_ref()
                    .is_some_and(|text| draft.last_text.as_ref() == Some(text))
                {
                    draft.closed |= finalizing;
                    return Ok(false);
                }
                if text.is_some()
                    && !finalizing
                    && draft.last_edit.is_some_and(|last| {
                        now.saturating_duration_since(last)
                            < Duration::from_millis(
                                zeroclaw_config::schema::DEFAULT_DRAFT_UPDATE_INTERVAL_MS,
                            )
                    })
                {
                    // Core passes cumulative answer text. Skipping intermediate
                    // frames is lossless because finalization bypasses cadence.
                    return Ok(false);
                }
                let action = match (draft.server_id, text.is_some()) {
                    (None, true) if !active.sent => AccountOutboundAction::CreateDraft,
                    (Some(message_id), edit) => {
                        draft.revision = draft
                            .revision
                            .checked_add(1)
                            .ok_or_else(|| anyhow!("account draft revision exhausted"))?;
                        if edit {
                            AccountOutboundAction::Edit {
                                message_id,
                                revision: draft.revision,
                            }
                        } else {
                            AccountOutboundAction::Delete {
                                message_id,
                                revision: draft.revision,
                            }
                        }
                    }
                    (None, false) => {
                        draft.closed = true;
                        return Ok(false);
                    }
                    _ => return Err(anyhow!("account draft initial send was already used")),
                };
                let deadline = active.deadline.min(now + COMMAND_TIMEOUT);
                active.sent = true;
                active.claimed = false;
                active.handed_off = false;
                draft.pending = Some(action);
                draft.last_edit = Some(now);
                draft.pending_text = text.clone();
                draft.finalizing = finalizing;
                if outbound
                    .try_send(OutboundText {
                        id,
                        action,
                        captured: active.captured,
                        text: text.unwrap_or_default(),
                        media: None,
                        cancel: cancel.clone(),
                        deadline,
                        completion,
                    })
                    .is_err()
                {
                    draft.pending = None;
                    draft.pending_text = None;
                    draft.closed = true;
                    return Err(anyhow!("account draft outbound queue full"));
                }
                Ok(true)
            })
            .await?;
        if queued {
            self.wait_outbound(receipt, None).await
        } else {
            Ok(())
        }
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
            .call(move |s| {
                s.advance_media_claim(
                    &key,
                    epoch,
                    DeferredMediaStage::Queued,
                    DeferredMediaStage::Claimed,
                )
            })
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
            .call(move |s| {
                s.advance_media_claim(
                    &key,
                    epoch,
                    DeferredMediaStage::Claimed,
                    DeferredMediaStage::Download,
                )
            })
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
            .call(move |s| {
                s.advance_media_claim(
                    &key,
                    epoch,
                    DeferredMediaStage::Download,
                    DeferredMediaStage::Read,
                )
            })
            .await
    }
    /// Check authority before projecting the correlated reply body.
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
            Ok(s.media_claim_current(&key, epoch, DeferredMediaStage::Read))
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
            .call(move |s| {
                s.advance_media_claim(
                    &key,
                    epoch,
                    DeferredMediaStage::Read,
                    DeferredMediaStage::Done,
                )
            })
            .await?;
        let _ = claim.completion.send(attachment);
        Ok(())
    }

    pub async fn close(&self) -> Result<()> {
        self.worker.close().await
    }
}
// The first Ogg page must carry the Opus identification header.
fn valid_voice_ogg(data: &[u8]) -> bool {
    if data.len() < 28 || &data[..4] != b"OggS" || data[4] != 0 || data[5] & 2 == 0 {
        return false;
    }
    let segments = usize::from(data[26]);
    let body = 27 + segments;
    segments > 0
        && data.get(27).is_some_and(|size| *size >= 19)
        && data
            .get(body..body + 19)
            .is_some_and(|header| &header[..8] == b"OpusHead")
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
    // The generic send/ask/choice APIs cannot carry this account's bound
    // receipt. This does not describe the separate send_final contract.
    fn supports_outbound_send(&self) -> bool {
        false
    }
    fn supports_free_form_ask(&self) -> bool {
        false
    }
    async fn request_choice(
        &self,
        _question: &str,
        _choices: &[String],
        _timeout: Duration,
    ) -> Result<Option<String>> {
        anyhow::bail!("account interactive choices unsupported")
    }
    async fn request_multi_choice(
        &self,
        _question: &str,
        _choices: &[String],
        _min_items: usize,
        _max_items: usize,
        _timeout: Duration,
    ) -> Result<Option<Vec<String>>> {
        anyhow::bail!("account interactive choices unsupported")
    }
    /// The only supported ordinary-account route is a verified human private
    /// chat, for which TDLib does not permit native polls. Do not report an
    /// absent identity as evidence and never fall back to another chat.
    async fn native_poll_readiness(&self, recipient: &str) -> NativePollReadiness {
        if recipient != self.owner_chat_id.to_string() {
            return NativePollReadiness::Blocked;
        }
        self.worker
            .call(|state| {
                Ok(if state.gate.capture().is_ok() {
                    NativePollReadiness::Blocked
                } else {
                    NativePollReadiness::Unknown
                })
            })
            .await
            .unwrap_or(NativePollReadiness::Unknown)
    }
    async fn inbound_media_readiness(
        &self,
        msg: &ChannelMessage,
    ) -> (NativePollReadiness, Option<DeferredMediaKind>) {
        if !self.voice_notes && !self.audio_files && !self.photos && !self.documents {
            return (NativePollReadiness::Unsupported, None);
        }
        let msg = msg.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let Some(active) = s.active.get(&msg.id) else {
                    return Ok((NativePollReadiness::Unknown, None));
                };
                if !active.bound
                    || !projection_matches(&active.original, &msg)
                    || s.gate.check_chat(active.captured).is_err()
                {
                    return Ok((NativePollReadiness::Blocked, None));
                }
                Ok(match &active.media {
                    None => (NativePollReadiness::Unsupported, None),
                    Some(v)
                        if matches!(
                            v.stage,
                            DeferredMediaStage::Ready | DeferredMediaStage::Done
                        ) && !active.sent =>
                    {
                        (NativePollReadiness::Available, Some(v.descriptor.kind()))
                    }
                    Some(_) => (NativePollReadiness::Blocked, None),
                })
            })
            .await
            .unwrap_or((NativePollReadiness::Unknown, None))
    }
    async fn materialize_inbound_media(
        &self,
        msg: &ChannelMessage,
        cancel: CancellationToken,
    ) -> Result<(MediaAttachment, CancellationToken)> {
        ensure!(
            (self.voice_notes || self.audio_files || self.photos || self.documents)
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
                let active = s
                    .active
                    .get_mut(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account media no receipt"))?;
                ensure!(
                    active.bound
                        && !active.sent
                        && projection_matches(&active.original, &msg)
                        && s.gate.check_chat(active.captured).is_ok(),
                    "account media receipt denied"
                );
                let voice = active
                    .media
                    .as_mut()
                    .ok_or_else(|| anyhow::Error::msg("account media no descriptor"))?;
                ensure!(
                    voice.stage == DeferredMediaStage::Ready,
                    "account media already consumed"
                );
                voice.stage = DeferredMediaStage::Queued;
                Ok(MediaClaimKey {
                    id: msg.id,
                    captured: active.captured,
                    descriptor: voice.descriptor,
                    deadline: active.deadline.min(now + MEDIA_DOWNLOAD_TIMEOUT),
                    cancel: cancel_key,
                    lifetime: voice.lifetime.clone(),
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
            _ = cancel.cancelled() => Err(anyhow::Error::msg("account media cancelled")),
            _ = lifetime.cancelled() => Err(anyhow::Error::msg("account media revoked")),
            result = tokio::time::timeout_at(deadline.into(), rx) => {
                result.ok().and_then(|r| r.ok()).map(|data| (data, lifetime.clone())).ok_or_else(|| anyhow::Error::msg("account media unavailable"))
            }
        }
    }
    async fn send_poll(&self, _poll: &PollRequest) -> Result<()> {
        // Ordinary human-private scope cannot become a native poll route by
        // changing permission, Premium status, or model-selected recipient.
        anyhow::bail!("native polls are not permitted in the enrolled ordinary private chat")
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
            .ok_or_else(|| anyhow!("account listener already consumed"))?;
        // Only the acquired sole listener owns shutdown, not a failed
        // duplicate listen. Drop or any early error seals new claims.
        let _listener_guard = StopOnDrop::new(self.worker.stop.clone());
        let cancel = self
            .listener_cancel
            .lock()
            .map_err(|_| anyhow!("account listener state unavailable"))?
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
                            return Err(anyhow!("account admission unknown"));
                        }
                        Err(_) => return Ok(false),
                    };
                let mut original = p.original;
                original.content.clear();
                s.active.insert(
                    msg.id,
                    Active {
                        captured: p.captured,
                        original,
                        deadline: p.deadline,
                        admitted: Some(admitted),
                        bound: false,
                        sent: false,
                        claimed: false,
                        handed_off: false,
                        voice_preparation: None,
                        draft: None,
                        media: p.media.map(|descriptor| ActiveDeferredMedia {
                            descriptor,
                            stage: DeferredMediaStage::Ready,
                            lifetime: CancellationToken::new(),
                        }),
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
                #[cfg(test)]
                if std::mem::take(&mut s.revoke_before_authority_check) {
                    s.gate
                        .set_consent(false, true)
                        .map_err(|_| anyhow!("test revoke denied"))?;
                    s.clear_captures();
                }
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
                    .ok_or_else(|| anyhow!("account receipt absent"))?;
                ensure!(
                    s.route.as_ref() == Some(&route) && projection_matches(&a.original, &msg),
                    "account binding denied"
                );
                let admitted = a
                    .admitted
                    .take()
                    .ok_or_else(|| anyhow!("account duplicate bind"))?;
                s.gate
                    .bind_text(admitted)
                    .map_err(|_| anyhow!("account stale bind"))?;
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
                    .ok_or_else(|| anyhow!("account returned unknown"))?;
                ensure!(
                    a.bound && projection_matches(&a.original, &msg),
                    "account returned denied"
                );
                #[cfg(test)]
                {
                    s.returned += 1;
                }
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
                    .ok_or_else(|| anyhow!("account control unknown"))?;
                ensure!(
                    projection_matches(&a.original, &msg),
                    "account control denied"
                );
                Ok(())
            })
            .await
    }
    async fn start_typing(&self, recipient: &str) -> Result<()> {
        self.queue_typing(recipient, true).await
    }
    async fn stop_typing(&self, recipient: &str) -> Result<()> {
        self.queue_typing(recipient, false).await
    }
    async fn final_reply_attachment_readiness(
        &self,
        recipient: &str,
        receipt: &str,
    ) -> zeroclaw_api::channel::ConversationCapabilityReadiness {
        use zeroclaw_api::channel::ConversationCapabilityReadiness as R;
        if recipient != self.owner_chat_id.to_string() {
            return R::Blocked;
        }
        if !self.outbound_documents || self.draft_streaming {
            return R::Unsupported;
        }
        let receipt = receipt.to_owned();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let Some(active) = s.active.get(&receipt) else {
                    return Ok(R::Unknown);
                };
                match s.document_permission {
                    Some(true) => {}
                    Some(false) => return Ok(R::Blocked),
                    None => return Ok(R::Unknown),
                }
                Ok(
                    if active.bound
                        && !active.sent
                        && active.draft.is_none()
                        && s.gate.check_chat(active.captured).is_ok()
                    {
                        R::Available
                    } else {
                        R::Blocked
                    },
                )
            })
            .await
            .unwrap_or(R::Unknown)
    }
    fn supports_draft_updates(&self) -> bool {
        self.draft_streaming
    }
    fn draft_previews_require_unhooked_outbound(&self) -> bool {
        true
    }
    async fn draft_update_readiness(
        &self,
        recipient: &str,
    ) -> zeroclaw_api::channel::ConversationCapabilityReadiness {
        use zeroclaw_api::channel::ConversationCapabilityReadiness as R;
        if recipient != self.owner_chat_id.to_string() {
            return R::Blocked;
        }
        if !self.draft_streaming {
            return R::Unsupported;
        }
        self.worker
            .call(|s| {
                s.expire(Instant::now());
                let Ok(authority) = s.gate.capture() else {
                    return Ok(R::Unknown);
                };
                if s.gate.check_chat(authority).is_err() {
                    return Ok(R::Blocked);
                }
                Ok(
                    if s.active.values().any(|a| {
                        a.bound
                            && !a.sent
                            && a.draft.is_none()
                            && s.gate.check_chat(a.captured).is_ok()
                    }) {
                        R::Available
                    } else {
                        R::Unknown
                    },
                )
            })
            .await
            .unwrap_or(R::Unknown)
    }
    async fn send_draft(&self, message: &SendMessage) -> Result<Option<String>> {
        if !self.draft_streaming {
            return Ok(None);
        }
        let id = self.outbound_receipt(message, false)?;
        let receipt = id.clone();
        let cancel = message.cancellation_token.clone();
        ensure!(
            !cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
            "account draft cancelled"
        );
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let active = s
                    .active
                    .get_mut(&receipt)
                    .ok_or_else(|| anyhow!("account draft receipt absent"))?;
                ensure!(
                    active.bound
                        && !active.sent
                        && active.draft.is_none()
                        && s.gate.check_chat(active.captured).is_ok(),
                    "account draft authority denied"
                );
                active.draft = Some(ActiveDraft {
                    server_id: None,
                    pending: None,
                    revision: 0,
                    last_text: None,
                    pending_text: None,
                    last_edit: None,
                    cancel,
                    finalizing: false,
                    closed: false,
                });
                Ok(())
            })
            .await?;
        self.submit_draft(&message.recipient, &id, Some(&message.content), false)
            .await?;
        Ok(Some(id))
    }
    async fn update_draft(&self, recipient: &str, message_id: &str, text: &str) -> Result<()> {
        // An empty or temporarily oversized preview is not final delivery.
        if text.trim().is_empty() || text.len() > MAX_TEXT {
            return Ok(());
        }
        self.submit_draft(recipient, message_id, Some(text), false)
            .await
    }
    async fn finalize_draft(
        &self,
        recipient: &str,
        message_id: &str,
        text: &str,
        _: bool,
    ) -> Result<()> {
        self.submit_draft(recipient, message_id, Some(text), true)
            .await
            .map_err(|_| {
                FinalizeUndelivered {
                    reason: "account draft final edit not confirmed; no resend".into(),
                }
                .into()
            })
    }
    async fn cancel_draft(&self, recipient: &str, message_id: &str) -> Result<()> {
        self.submit_draft(recipient, message_id, None, true).await
    }
    async fn send(&self, _: &SendMessage) -> Result<()> {
        anyhow::bail!("account generic send unsupported")
    }
    /// Only shared runtime final response may consume the one-shot receipt.
    /// Progress, system notices and error routes must not consume it.
    async fn send_final(&self, message: &SendMessage) -> Result<()> {
        let id = self.outbound_receipt(message, true)?;
        let text = message.content.clone();
        let cancel = message.cancellation_token.clone();
        let (reservation, media) = if message.force_voice {
            let (captured, lifetime, media) = self
                .prepare_outbound_voice(&id, &text, cancel.clone())
                .await?;
            (Some((captured, lifetime)), Some(media))
        } else {
            (
                None,
                message
                    .attachments
                    .first()
                    .cloned()
                    .map(AccountOutboundMedia::Document),
            )
        };
        let (completion, receipt) = oneshot::channel();
        let outbound = self.outgoing_tx.clone();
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
                let allowed = s.active.get(&id).is_some_and(|a| {
                    a.bound
                        && a.draft.is_none()
                        && s.gate.check_chat(a.captured).is_ok()
                        && match reservation.as_ref() {
                            None => !a.sent,
                            Some((captured, lifetime)) => {
                                a.sent
                                    && !a.claimed
                                    && !a.handed_off
                                    && a.captured == *captured
                                    && a.voice_preparation.is_some()
                                    && !lifetime.is_cancelled()
                            }
                        }
                });
                ensure!(
                    allowed && s.media_allowed(media.as_ref().map(AccountOutboundMedia::kind)),
                    "account send authority denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow!("account receipt absent"))?;
                active.sent = true;
                // Retain the voice preparation lease through native terminal;
                // a later permission denial invalidates even this queued offer.
                let captured = active.captured;
                let deadline = active.deadline.min(
                    Instant::now()
                        .checked_add(COMMAND_TIMEOUT)
                        .ok_or_else(|| anyhow!("account outbound deadline overflow"))?,
                );
                // Commit under the same serialized authority check. Native worker
                // must additionally gate its actual claim before an external write.
                outbound
                    .try_send(OutboundText {
                        id,
                        action: AccountOutboundAction::Create,
                        captured,
                        text,
                        media,
                        cancel: cancel_before,
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow!("account outbound queue full"))?;
                Ok(())
            })
            .await?;
        self.wait_outbound(receipt, cancel).await
    }
}

#[cfg(test)]
impl TelegramAccountChannel {
    pub(crate) async fn test_candidate(
        &self,
        key: u64,
        body: &str,
        received: Instant,
    ) -> Result<ChannelMessage> {
        let authority = self.capture_receive_authority().await?;
        let now = unix_now()?;
        self.prepare(
            authority,
            TextUpdate {
                chat_id: self.owner_chat_id,
                sender_id: 42,
                message_id: key,
                sent_at_secs: now,
                ordinary_private_human: true,
                safe_unforwarded_non_ephemeral: true,
                body: body.to_owned(),
            },
            received,
            now,
        )
        .await
    }
    pub(crate) async fn test_media_candidate(
        &self,
        key: u64,
        body: &str,
        descriptor: DeferredMediaDescriptor,
    ) -> Result<ChannelMessage> {
        ensure!(
            self.media_enabled(descriptor.kind()),
            "account media disabled"
        );
        let authority = self.capture_receive_authority().await?;
        let now = unix_now()?;
        self.prepare_with_receipt(
            authority,
            TextUpdate {
                chat_id: self.owner_chat_id,
                sender_id: 42,
                message_id: key,
                sent_at_secs: now,
                ordinary_private_human: true,
                safe_unforwarded_non_ephemeral: true,
                body: body.into(),
            },
            Instant::now(),
            now,
            None,
            Some(descriptor),
        )
        .await
    }
    pub(crate) async fn test_counts(&self) -> Result<(usize, usize, usize)> {
        self.worker
            .call(|s| Ok((s.pending.len(), s.active.len(), s.returned)))
            .await
    }
    pub(crate) async fn test_expire(&self, id: String) -> Result<()> {
        self.worker
            .call(move |s| {
                s.pending
                    .get_mut(&id)
                    .ok_or_else(|| anyhow!("pending absent"))?
                    .deadline = Instant::now();
                Ok(())
            })
            .await
    }
    pub(crate) async fn test_revoke_before_authority_check(&self) -> Result<()> {
        self.worker
            .call(|s| {
                s.revoke_before_authority_check = true;
                Ok(())
            })
            .await
    }
    pub(crate) async fn test_route(&self) -> Result<(String, String)> {
        self.worker
            .call(|s| s.route.clone().ok_or_else(|| anyhow!("route absent")))
            .await
    }
}

/// Test fixtures explicitly provision the same private directory required
/// by production, independent of the process umask/tempfile defaults.
#[cfg(all(test, unix))]
pub(crate) fn private_test_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    dir
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    async fn enrolled(db: PathBuf) -> (TelegramAccountChannel, async_mpsc::Receiver<OutboundText>) {
        enrolled_with_streaming(db, false).await
    }
    async fn enrolled_with_streaming(
        db: PathBuf,
        streaming: bool,
    ) -> (TelegramAccountChannel, async_mpsc::Receiver<OutboundText>) {
        let (channel, rx) = TelegramAccountChannel::open_with_streaming(
            "private".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            db,
            streaming,
        )
        .await
        .unwrap();
        let old = channel.begin_authorization().await.unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let identity = || VerifiedIdentity {
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
            ordinary_private: true,
            document_permission: None,
            voice_note_permission: None,
        };
        assert!(channel.verify_identity(old, identity()).await.is_err());
        channel.verify_identity(ticket, identity()).await.unwrap();
        assert!(channel.capture_receive_authority().await.is_err());
        channel.set_consent(true, false).await.unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        (channel, rx)
    }
    #[tokio::test]
    async fn voice_note_requires_bound_receipt_and_revoke_stops_exact_claim() {
        deferred_media_lifecycle(
            DeferredMediaKind::VoiceNote,
            sample_opus_header(),
            "audio/ogg",
        )
        .await;
    }
    #[tokio::test]
    async fn audio_file_requires_bound_receipt_and_revoke_stops_exact_claim() {
        let mut data = b"ID3\x04\0\0\0\0\0\0".to_vec();
        data.extend_from_slice(include_bytes!("../../../tests/fixtures/hello.mp3"));
        deferred_media_lifecycle(DeferredMediaKind::AudioFile, data, "audio/mpeg").await;
    }

    #[test]
    fn audio_file_rejects_wrong_metadata_and_conflicting_bytes() {
        assert!(DeferredMediaDescriptor::audio_file(1, 128, 128, 1, "audio/ogg").is_err());
        assert!(DeferredMediaDescriptor::audio_file(1, 128, 128, 301, "audio/mpeg").is_err());
        assert!(
            DeferredMediaDescriptor::audio_file(
                1,
                MAX_ACCOUNT_MEDIA_BYTES as i64 + 1,
                1,
                1,
                "audio/mpeg"
            )
            .is_err()
        );
        let d = DeferredMediaDescriptor::audio_file(1, 128, 128, 1, "audio/mpeg").unwrap();
        assert!(d.attachment(b"not audio".to_vec()).is_err());
        assert!(d.attachment(sample_opus_header()).is_err());
    }

    #[tokio::test]
    async fn photo_requires_bound_receipt_and_revoke_stops_exact_claim() {
        deferred_media_lifecycle(
            DeferredMediaKind::Photo,
            sample_jpeg_header(640, 480),
            "image/jpeg",
        )
        .await;
    }
    #[tokio::test]
    async fn text_document_uses_exact_deferred_media_lifecycle() {
        deferred_media_lifecycle(
            DeferredMediaKind::Document,
            b"document text\n".to_vec(),
            "text/plain",
        )
        .await;
        assert!(DeferredMediaDescriptor::document(1, 12, 12, "application/pdf").is_err());
        let descriptor = DeferredMediaDescriptor::document(1, 12, 12, "text/plain").unwrap();
        assert!(descriptor.attachment(vec![0, 255]).is_err());
    }

    async fn deferred_media_lifecycle(kind: DeferredMediaKind, data: Vec<u8>, mime: &str) {
        use zeroclaw_api::channel::ConversationCapabilityReadiness as R;
        let dir = private_test_dir();
        let (channel, _) = TelegramAccountChannel::open_with_options(
            "private".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("voice.sqlite"),
            AccountChannelOptions {
                voice_notes: kind == DeferredMediaKind::VoiceNote,
                audio_files: kind == DeferredMediaKind::AudioFile,
                photos: kind == DeferredMediaKind::Photo,
                documents: kind == DeferredMediaKind::Document,
                ..Default::default()
            },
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
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        channel.set_consent(true, false).await.unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        let mut rx = channel.take_native_media_receiver().await.unwrap();
        let captured = channel.capture_receive_authority().await.unwrap();
        let now = unix_now().unwrap();
        let descriptor = |id| {
            match kind {
                DeferredMediaKind::VoiceNote => DeferredMediaDescriptor::voice_note(
                    id,
                    data.len() as i64,
                    data.len() as i64,
                    2,
                    "audio/ogg",
                ),
                DeferredMediaKind::AudioFile => DeferredMediaDescriptor::audio_file(
                    id,
                    data.len() as i64,
                    data.len() as i64,
                    2,
                    "audio/mpeg",
                ),
                DeferredMediaKind::Photo => DeferredMediaDescriptor::photo(
                    id,
                    data.len() as i64,
                    data.len() as i64,
                    640,
                    480,
                ),
                DeferredMediaKind::Document => DeferredMediaDescriptor::document(
                    id,
                    data.len() as i64,
                    data.len() as i64,
                    "text/plain",
                ),
            }
            .unwrap()
        };
        let d = descriptor(7);
        let msg = channel
            .prepare_with_receipt(
                captured,
                TextUpdate {
                    chat_id: 42,
                    sender_id: 42,
                    message_id: 5,
                    sent_at_secs: now,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: VOICE_PLACEHOLDER.into(),
                },
                Instant::now(),
                now,
                None,
                Some(d),
            )
            .await
            .unwrap();
        assert!(
            channel
                .materialize_inbound_media(&msg, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(rx.try_recv().is_err());
        assert!(channel.admit_inbound(&msg).await.unwrap());
        assert_eq!(
            channel.inbound_media_readiness(&msg).await,
            (R::Blocked, None)
        );
        assert!(
            channel
                .materialize_inbound_media(&msg, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(rx.try_recv().is_err());
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();
        assert_eq!(
            channel.inbound_media_readiness(&msg).await,
            (R::Available, Some(kind))
        );
        let receive = channel.materialize_inbound_media(&msg, CancellationToken::new());
        let native = async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_native_media(epoch, offer).await.unwrap();
            assert_eq!(claim.descriptor(), d);
            channel
                .authorize_media_download(epoch, &claim)
                .await
                .unwrap();
            assert!(
                channel
                    .materialize_inbound_media(&msg, CancellationToken::new())
                    .await
                    .is_err()
            );
            channel.set_consent(false, false).await.unwrap();
            assert!(claim.cancelled_or_expired());
            assert!(channel.authorize_media_read(epoch, &claim).await.is_err());
        };
        let (result, _) = tokio::join!(receive, native);
        assert!(result.is_err());
        assert!(rx.try_recv().is_err());
        // A distinct authorized receipt can complete once; the material
        // carries the same revocable lifetime as its actor admission.
        channel.set_consent(true, false).await.unwrap();
        let captured = channel.capture_receive_authority().await.unwrap();
        let now = unix_now().unwrap();
        let d2 = descriptor(8);
        let msg2 = channel
            .prepare_with_receipt(
                captured,
                TextUpdate {
                    chat_id: 42,
                    sender_id: 42,
                    message_id: 6,
                    sent_at_secs: now,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: VOICE_PLACEHOLDER.into(),
                },
                Instant::now(),
                now,
                None,
                Some(d2),
            )
            .await
            .unwrap();
        assert!(channel.admit_inbound(&msg2).await.unwrap());
        channel
            .inbound_runtime_bound(&msg2, "agent", "history")
            .await
            .unwrap();
        let incoming = channel.materialize_inbound_media(&msg2, CancellationToken::new());
        let native = async {
            let claim = channel
                .claim_native_media(
                    epoch,
                    tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                        .await
                        .unwrap()
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(claim.descriptor(), d2);
            channel
                .authorize_media_download(epoch, &claim)
                .await
                .unwrap();
            channel.authorize_media_read(epoch, &claim).await.unwrap();
            channel
                .complete_native_media(epoch, claim, data.clone())
                .await
                .unwrap();
        };
        let (result, _) = tokio::join!(incoming, native);
        let (attachment, lifetime) = result.unwrap();
        assert_eq!(attachment.data, data);
        assert_eq!(attachment.mime_type.as_deref(), Some(mime));
        assert!(!lifetime.is_cancelled());
        assert!(
            channel
                .materialize_inbound_media(&msg2, CancellationToken::new())
                .await
                .is_err()
        );
        channel.set_consent(false, false).await.unwrap();
        assert!(lifetime.is_cancelled());
        channel.close().await.unwrap();
    }

    fn sample_jpeg_header(width: u16, height: u16) -> Vec<u8> {
        crate::util::jpeg_test_header(0xc0, width, height, false)
    }
    #[test]
    fn photo_rejects_wrong_format_and_oversized_actual_header() {
        let d = DeferredMediaDescriptor::photo(1, 128, 128, 640, 480).unwrap();
        assert!(d.attachment(sample_jpeg_header(640, 480)).is_ok());
        assert!(d.attachment(sample_jpeg_header(4096, 480)).is_err());
        assert!(d.attachment(sample_opus_header()).is_err());
        let mut malformed = sample_jpeg_header(640, 480);
        let sof = malformed
            .windows(2)
            .position(|b| b == [0xff, 0xc0])
            .unwrap();
        malformed[sof + 2..sof + 4].copy_from_slice(&2u16.to_be_bytes());
        assert!(d.attachment(malformed).is_err());
        let mut truncated = sample_jpeg_header(640, 480);
        truncated.truncate(20);
        assert!(d.attachment(truncated).is_err());
        assert!(DeferredMediaDescriptor::photo(1, 128, 128, 4096, 480).is_err());
    }

    fn sample_opus_header() -> Vec<u8> {
        let mut page = vec![0u8; 47];
        page[..4].copy_from_slice(b"OggS");
        page[5] = 2;
        page[26] = 1;
        page[27] = 19;
        page[28..36].copy_from_slice(b"OpusHead");
        page
    }

    #[test]
    fn voice_note_bounds_and_container() {
        assert!(
            DeferredMediaDescriptor::voice_note(
                1,
                MAX_ACCOUNT_MEDIA_BYTES as i64 + 1,
                1,
                1,
                "audio/ogg"
            )
            .is_err()
        );
        assert!(DeferredMediaDescriptor::voice_note(1, 0, 0, 1, "audio/ogg").is_err());
        assert!(DeferredMediaDescriptor::voice_note(1, 12, 12, 1, "audio/mpeg").is_err());
        assert!(!valid_voice_ogg(b"not audio"));
        assert!(valid_voice_ogg(&sample_opus_header()));
    }

    async fn bound_draft_candidate(channel: &TelegramAccountChannel, key: u64) -> ChannelMessage {
        let msg = channel
            .test_candidate(key, "hello", Instant::now())
            .await
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();
        msg
    }
    async fn finish_draft_action(
        channel: &TelegramAccountChannel,
        rx: &mut async_mpsc::Receiver<OutboundText>,
        epoch: NativeIdentityEpoch,
        expected: AccountOutboundAction,
        final_id: Option<i64>,
    ) {
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
        assert_eq!(claim.action, expected);
        assert_eq!(claim.chat_id, 42);
        channel.validate_native_claim(epoch, &claim).await.unwrap();
        assert_eq!(
            channel
                .complete_native_claim_with_id(epoch, claim, SubmissionOutcome::Delivered, final_id)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
    }
    #[tokio::test]
    async fn draft_receipt_creates_once_and_mutates_only_confirmed_server_id() {
        use zeroclaw_api::channel::ConversationCapabilityReadiness as R;
        let dir = private_test_dir();
        let (channel, mut rx) =
            enrolled_with_streaming(dir.path().join("receipts.sqlite"), true).await;
        let epoch = channel
            .worker
            .call(|s| Ok(NativeIdentityEpoch(s.gate.capture().unwrap())))
            .await
            .unwrap();
        assert_eq!(channel.draft_update_readiness("42").await, R::Unknown);
        assert_eq!(channel.draft_update_readiness("99").await, R::Blocked);
        let msg = bound_draft_candidate(&channel, 1).await;
        assert_eq!(channel.draft_update_readiness("42").await, R::Available);
        let placeholder = SendMessage::reply_to(&msg, "...");
        let (draft, ()) = tokio::join!(
            channel.send_draft(&placeholder),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::CreateDraft,
                Some(100)
            )
        );
        let draft = draft.unwrap().unwrap();
        assert!(channel.send_draft(&placeholder).await.is_err());
        assert!(
            channel
                .send_final(&SendMessage::reply_to(&msg, "duplicate"))
                .await
                .is_err()
        );
        assert!(
            channel
                .update_draft("99", &draft, "wrong peer")
                .await
                .is_err()
        );
        assert!(
            channel
                .update_draft("42", "native-message-id", "wrong handle")
                .await
                .is_err()
        );
        channel
            .update_draft("42", &draft, "too soon")
            .await
            .unwrap();
        assert!(rx.try_recv().is_err());
        tokio::time::sleep(Duration::from_millis(
            zeroclaw_config::schema::DEFAULT_DRAFT_UPDATE_INTERVAL_MS + 1,
        ))
        .await;
        let (edit, ()) = tokio::join!(
            channel.update_draft("42", &draft, "response"),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::Edit {
                    message_id: 100,
                    revision: 1
                },
                None
            )
        );
        edit.unwrap();
        // Core final text frequently equals the last successful preview. No
        // redundant native edit or second message is needed.
        channel
            .finalize_draft("42", &draft, "response", false)
            .await
            .unwrap();
        assert!(
            channel
                .update_draft("42", &draft, "late edit")
                .await
                .is_err()
        );
        assert!(rx.try_recv().is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn draft_cancel_and_revoke_never_mutate_an_unconfirmed_or_other_message() {
        let dir = private_test_dir();
        let (channel, mut rx) =
            enrolled_with_streaming(dir.path().join("receipts.sqlite"), true).await;
        let epoch = channel
            .worker
            .call(|s| Ok(NativeIdentityEpoch(s.gate.capture().unwrap())))
            .await
            .unwrap();
        let msg = bound_draft_candidate(&channel, 1).await;
        let placeholder = SendMessage::reply_to(&msg, "...");
        let (draft, ()) = tokio::join!(
            channel.send_draft(&placeholder),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::CreateDraft,
                Some(101)
            )
        );
        let draft = draft.unwrap().unwrap();
        let (deleted, ()) = tokio::join!(
            channel.cancel_draft("42", &draft),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::Delete {
                    message_id: 101,
                    revision: 1
                },
                None
            )
        );
        deleted.unwrap();
        assert!(channel.update_draft("42", &draft, "late").await.is_err());
        assert!(rx.try_recv().is_err());
        let msg = bound_draft_candidate(&channel, 2).await;
        let placeholder = SendMessage::reply_to(&msg, "...");
        let (draft, ()) = tokio::join!(
            channel.send_draft(&placeholder),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::CreateDraft,
                Some(102)
            )
        );
        let draft = draft.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(
            zeroclaw_config::schema::DEFAULT_DRAFT_UPDATE_INTERVAL_MS + 1,
        ))
        .await;
        let (edit, ()) = tokio::join!(channel.update_draft("42", &draft, "new"), async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            channel.set_consent(false, false).await.unwrap();
            assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            assert_eq!(
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Unknown)
                    .await
                    .unwrap(),
                SubmissionOutcome::Unknown
            );
        });
        assert!(edit.is_err());
        assert!(rx.try_recv().is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_unsubmitted_draft_edit_can_cleanup_exact_message_without_stopping_actor() {
        let dir = private_test_dir();
        let (channel, mut rx) =
            enrolled_with_streaming(dir.path().join("receipts.sqlite"), true).await;
        let epoch = channel
            .worker
            .call(|s| Ok(NativeIdentityEpoch(s.gate.capture().unwrap())))
            .await
            .unwrap();
        let msg = bound_draft_candidate(&channel, 1).await;
        let cancel = CancellationToken::new();
        let placeholder = SendMessage::reply_to(&msg, "...").with_cancellation(cancel.clone());
        let (draft, ()) = tokio::join!(
            channel.send_draft(&placeholder),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::CreateDraft,
                Some(103)
            )
        );
        let draft = draft.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(
            zeroclaw_config::schema::DEFAULT_DRAFT_UPDATE_INTERVAL_MS + 1,
        ))
        .await;
        let (edit, ()) = tokio::join!(
            channel.update_draft("42", &draft, "cancelled text"),
            async {
                let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                cancel.cancel();
                assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
                assert_eq!(
                    channel
                        .reject_native_draft_unsubmitted(claim)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Rejected
                );
            }
        );
        assert!(edit.is_err());
        // The cancelled turn cannot edit; cleanup is allowed for the exact
        // previously confirmed server ID under the still valid Chat grant.
        assert!(channel.update_draft("42", &draft, "late").await.is_err());
        let (cleanup, ()) = tokio::join!(
            channel.cancel_draft("42", &draft),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::Delete {
                    message_id: 103,
                    revision: 2
                },
                None
            )
        );
        cleanup.unwrap();
        let next = bound_draft_candidate(&channel, 2).await;
        let final_reply = SendMessage::reply_to(&next, "next turn");
        let (sent, ()) = tokio::join!(
            channel.send_final(&final_reply),
            finish_draft_action(
                &channel,
                &mut rx,
                epoch,
                AccountOutboundAction::Create,
                None
            )
        );
        sent.unwrap();
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn typing_hooks_only_claim_current_bound_owner_activity() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let epoch = channel
            .worker
            .call(|s| Ok(NativeIdentityEpoch(s.gate.capture().unwrap())))
            .await
            .unwrap();
        assert!(channel.start_typing("99").await.is_err());
        channel.start_typing("42").await.unwrap();
        assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);

        let msg = channel
            .test_candidate(1, "hello", Instant::now())
            .await
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        channel.start_typing("42").await.unwrap();
        assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();

        // Multiple refreshes coalesce; an unsent start is cancelled locally.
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
        channel.inbound_returned(&msg).await.unwrap();
        assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);

        let msg = channel
            .test_candidate(2, "hello", Instant::now())
            .await
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();
        channel.start_typing("42").await.unwrap();
        channel.revoke_native_chat_consent().await.unwrap();
        assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
        channel.stop_typing("42").await.unwrap();
        assert_eq!(channel.claim_native_typing(epoch).await.unwrap(), None);
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn actual_ordinary_account_native_poll_is_blocked_only_for_verified_scope() {
        let dir = private_test_dir();
        let (channel, mut outbound) = enrolled(dir.path().join("receipts.sqlite")).await;
        assert_eq!(
            channel.native_poll_readiness("42").await,
            NativePollReadiness::Blocked
        );
        assert_eq!(
            channel.native_poll_readiness("99").await,
            NativePollReadiness::Blocked
        );
        assert!(
            channel
                .send_poll(&PollRequest::new(
                    "42",
                    "Question?",
                    vec!["A".into(), "B".into()]
                ))
                .await
                .is_err()
        );
        assert!(outbound.try_recv().is_err());
        channel.invalidate_identity().await.unwrap();
        assert_eq!(
            channel.native_poll_readiness("42").await,
            NativePollReadiness::Unknown
        );
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn ordinary_account_interactive_tools_fail_without_consuming_bound_final_reply() {
        use zeroclaw_api::tool::Tool;
        use zeroclaw_config::policy::SecurityPolicy;
        use zeroclaw_tools::{ask_user::AskUserTool, poll::PollTool};

        let dir = private_test_dir();
        let (channel, mut outbound) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = Arc::new(channel);
        let msg = bound_draft_candidate(&channel, 1).await;
        let name = "telegram_account.private";
        let route: Arc<dyn Channel> = channel.clone();
        let channels = Arc::new(parking_lot::RwLock::new(HashMap::from([(
            name.to_owned(),
            route,
        )])));
        let security = Arc::new(SecurityPolicy::default());
        let ask = AskUserTool::new(security.clone(), channels.clone());
        let poll = PollTool::new(security, channels);
        assert!(!channel.supports_outbound_send());
        assert!(!channel.supports_free_form_ask());
        let free = ask
            .execute(serde_json::json!({"channel":name,"question":"Question?","timeout_secs":1}))
            .await
            .unwrap();
        assert!(!free.success);
        let choices = ask
            .execute(serde_json::json!({"channel":name,"question":"Question?","choices":["A","B"],"timeout_secs":1}))
            .await
            .unwrap();
        assert!(!choices.success);
        assert!(
            choices
                .error
                .unwrap()
                .contains("account interactive choices unsupported")
        );
        for multi in [false, true] {
            let result = poll
                .execute(serde_json::json!({"channel":name,"recipient":"42","question":"Question?","options":["A","B"],"multi_select":multi}))
                .await
                .unwrap();
            assert!(!result.success);
            assert!(
                result
                    .error
                    .unwrap()
                    .contains("account interactive choices unsupported")
            );
        }
        assert_eq!(
            channel.native_poll_readiness("42").await,
            NativePollReadiness::Blocked
        );
        assert!(outbound.try_recv().is_err());
        // Unsupported tools have not fabricated an intermediate prompt or
        // consumed the current exact reply. The normal final still delivers.
        let reply = SendMessage::reply_to(&msg, "one final reply");
        let (result, ()) = tokio::join!(channel.send_final(&reply), async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound(offer).await.unwrap();
            assert_eq!(claim.chat_id, 42);
            assert_eq!(claim.text, "one final reply");
            claim.complete(SubmissionOutcome::Delivered);
        });
        result.unwrap();
        assert!(channel.send_final(&reply).await.is_err());
        assert!(outbound.try_recv().is_err());
        channel.inbound_returned(&msg).await.unwrap();
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_selective_native_capture_requires_exact_grant_and_receipt() {
        use std::sync::Arc;
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = Arc::new(channel);
        let start = unix_now().unwrap();
        // Avoid assuming a clock second boundary. A grant and message in
        // the same second are deliberately denied.
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            while unix_now().unwrap() <= start {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let date = unix_now().unwrap();
        let begin = |channel: Arc<TelegramAccountChannel>| {
            std::thread::spawn(move || channel.begin_selective_receive())
                .join()
                .unwrap()
        };
        let capture = |channel: Arc<TelegramAccountChannel>, window, id, timestamp| {
            std::thread::spawn(move || channel.capture_selective_receive(window, id, timestamp))
                .join()
                .unwrap()
        };
        assert!(
            channel.begin_selective_receive().is_err(),
            "async executor may not block"
        );
        let stale = begin(channel.clone()).unwrap();
        channel.set_consent(false, false).await.unwrap();
        channel.set_consent(true, false).await.unwrap();
        assert!(capture(channel.clone(), stale, 7, date).is_err());
        let current = begin(channel.clone()).unwrap();
        assert!(capture(channel.clone(), current, 7, date).is_err());
        let cutoff = channel
            .worker
            .call(|s| Ok(s.selective_grant.unwrap().1))
            .await
            .unwrap();
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let fresh = unix_now().unwrap();
        let current = begin(channel.clone()).unwrap();
        let receipt = capture(channel.clone(), current, 7, fresh).unwrap();
        let update = |id| TextUpdate {
            chat_id: 42,
            sender_id: 42,
            message_id: id,
            sent_at_secs: fresh,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body: "fixture".into(),
        };
        assert!(
            channel
                .submit_selective_text(receipt, update(8))
                .await
                .is_err()
        );
        let current = begin(channel.clone()).unwrap();
        let receipt = capture(channel.clone(), current, 7, fresh).unwrap();
        assert!(
            channel
                .submit_selective_text(receipt, update(7))
                .await
                .is_ok()
        );
        let current = begin(channel.clone()).unwrap();
        let receipt = capture(channel.clone(), current, 9, fresh).unwrap();
        channel.invalidate_identity().await.unwrap();
        assert!(
            channel
                .submit_selective_text(receipt, update(9))
                .await
                .is_err()
        );
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_outgoing_call_reserves_before_create_and_binds_only_once() {
        use std::sync::Arc;
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = Arc::new(channel);
        let ticket = channel.begin_authorization().await.unwrap();
        let identity = channel
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        assert!(channel.prepare_native_outgoing_call().await.is_err());
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let declined = channel.prepare_native_outgoing_call().await.unwrap();
        channel
            .decline_native_outgoing_call(declined)
            .await
            .unwrap();
        assert!(
            channel
                .take_native_outgoing_call(identity)
                .await
                .unwrap()
                .is_none()
        );
        let approved = channel.prepare_native_outgoing_call().await.unwrap();
        channel
            .approve_native_outgoing_call(approved)
            .await
            .unwrap();
        let create = channel
            .take_native_outgoing_call(identity)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(create.peer_id(), 42);
        assert!(
            channel
                .take_native_outgoing_call(identity)
                .await
                .unwrap()
                .is_none()
        );
        let old = create.authority();
        let cancel = create.cancellation();
        assert!(channel.check_native_call(identity, old).await.is_ok());
        assert!(channel.prepare_native_outgoing_call().await.is_err());

        let bound = {
            let channel = channel.clone();
            std::thread::spawn(move || {
                assert!(
                    channel
                        .bind_native_outgoing_call_now(
                            identity,
                            &create,
                            42,
                            7,
                            0,
                            create.deadline()
                        )
                        .is_err()
                );
                assert!(
                    channel
                        .bind_native_outgoing_call_now(
                            identity,
                            &create,
                            43,
                            7,
                            -9,
                            create.deadline()
                        )
                        .is_err()
                );
                let bound = channel
                    .bind_native_outgoing_call_now(identity, &create, 42, 7, -9, create.deadline())
                    .unwrap();
                assert!(
                    channel
                        .bind_native_outgoing_call_now(
                            identity,
                            &create,
                            42,
                            8,
                            -10,
                            create.deadline()
                        )
                        .is_err()
                );
                bound
            })
            .join()
            .unwrap()
        };
        assert!(bound.outgoing());
        assert_eq!((bound.call_id(), bound.unique_id()), (7, -9));
        assert!(channel.check_native_call(identity, old).await.is_err());
        assert!(
            channel
                .check_native_call(identity, bound.authority())
                .await
                .is_ok()
        );
        assert!(!cancel.is_cancelled());
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(cancel.is_cancelled() && bound.cancellation().is_cancelled());
        assert!(
            channel
                .check_native_call(identity, bound.authority())
                .await
                .is_err()
        );
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_native_incoming_call_requires_voice_and_deduplicates_exact_offer() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let ticket = channel.begin_authorization().await.unwrap();
        let identity = channel
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        channel.set_consent(true, false).await.unwrap();
        assert!(
            channel
                .begin_native_call_observation(identity)
                .await
                .is_err()
        );
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(channel.capture_receive_authority().await.is_ok()); // Chat preserved.
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 43, 7, -9)
                .await
                .is_err()
        );
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 7, 0)
                .await
                .is_err()
        );
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 7, -9)
                .await
                .is_err()
        );
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 7, -9)
                .await
                .unwrap()
        );
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            !channel
                .record_native_incoming_call(observed, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        assert!(
            channel
                .take_native_incoming_call(identity)
                .await
                .unwrap()
                .is_none()
        );
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(identity)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.call_id(), 7);
        assert_eq!(lease.unique_id(), -9);
        assert!(
            channel
                .check_native_call(identity, lease.authority())
                .await
                .is_ok()
        );
        assert!(
            channel
                .take_native_incoming_call(identity)
                .await
                .unwrap()
                .is_none()
        );
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(lease.cancellation().is_cancelled());
        assert!(
            channel
                .check_native_call(identity, lease.authority())
                .await
                .is_err()
        );
        assert!(channel.capture_receive_authority().await.is_ok()); // Chat still granted.
        channel.close().await.unwrap();
    }
    #[cfg(all(
        feature = "channel-telegram-account",
        feature = "channel-speech-to-speech"
    ))]
    #[tokio::test]
    async fn account_normal_voice_end_archives_exact_final_transcript_once() {
        use crate::speech_to_speech::{SpeechToSpeechChannel, build_broker_setup, media};
        use std::sync::{Arc, Mutex};
        use zeroclaw_api::conversation_binding::{
            ConversationBinding, ConversationBindingOwner, ConversationSurface,
        };
        use zeroclaw_api::model_provider::ChatMessage;
        use zeroclaw_config::schema::SpeechToSpeechConfig;
        use zeroclaw_gemini_live::session::{ClientConfig, Session};
        use zeroclaw_gemini_live::transport::FakeTransport;
        struct History(Mutex<Vec<ChatMessage>>);
        impl ConversationBindingOwner for History {
            fn load(&self, binding: &ConversationBinding) -> Result<Vec<ChatMessage>> {
                ensure!(binding.key == "history", "wrong binding");
                Ok(self.0.lock().unwrap().clone())
            }
            fn append(
                &self,
                binding: &ConversationBinding,
                messages: &[ChatMessage],
            ) -> Result<()> {
                ensure!(binding.key == "history", "wrong binding");
                self.0.lock().unwrap().extend_from_slice(messages);
                Ok(())
            }
            fn append_atomic(
                &self,
                binding: &ConversationBinding,
                messages: &[ChatMessage],
            ) -> Result<()> {
                self.append(binding, messages)
            }
        }
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let account = Arc::new(channel);
        let ticket = account.begin_authorization().await.unwrap();
        let identity = account
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        let voice = account.prepare_native_voice_consent().await.unwrap();
        account.grant_native_voice_consent(voice).await.unwrap();
        let history = Arc::new(History(Mutex::new(vec![
            ChatMessage::user("prior fact"),
            ChatMessage::assistant("prior answer"),
        ])));
        let owner: Arc<dyn ConversationBindingOwner> = history.clone();
        let binding = ConversationBinding {
            surface: ConversationSurface::Channel,
            route: "telegram_account.private".into(),
            key: "history".into(),
        };
        let broker = Arc::new(SpeechToSpeechChannel::new_owned("desk", "agent").unwrap());
        broker
            .bind_prior_conversation(Arc::downgrade(&owner), binding.clone())
            .unwrap();
        let (tx, _rx) = async_mpsc::channel(1);
        let listener = {
            let broker = broker.clone();
            tokio::spawn(async move { broker.listen(tx).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while !broker.registered_media_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for (id, complete) in [(7, true), (8, false)] {
            let observed = account
                .begin_native_call_observation(identity)
                .await
                .unwrap();
            assert!(
                account
                    .record_native_incoming_call(observed, 42, id, i64::from(id))
                    .await
                    .unwrap()
            );
            let offer = account
                .prepare_native_incoming_call()
                .await
                .unwrap()
                .unwrap();
            account.accept_native_incoming_call(offer).await.unwrap();
            let lease = account
                .take_native_incoming_call(identity)
                .await
                .unwrap()
                .unwrap();
            let authority = lease.authority();
            let (_endpoint, media) =
                media::admitted_call_media("desk", &lease.cancellation()).unwrap();
            let mut fake = FakeTransport::new(true);
            fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
            fake.push_data(serde_json::to_vec(&serde_json::json!({"serverContent":{"inputTranscription":{"text":"spoken distinct fact","finished":complete}}})).unwrap());
            fake.push_data(br#"{"serverContent":{"outputTranscription":{"text":"spoken answer","finished":true},"turnComplete":true}}"#.to_vec());
            fake.push_data(
                br#"{"toolCall":{"functionCalls":[{"name":"end_session","id":"end","args":{}}]}}"#
                    .to_vec(),
            );
            let setup = build_broker_setup(&SpeechToSpeechConfig::default(), "broker");
            let cfg = ClientConfig {
                model: setup.model,
                api_key: "fixture".into(),
                proxy: None,
                setup,
                max_reconnect_attempts: Some(0),
            };
            broker
                .run_registered_native_media_session(
                    media,
                    move || Session::connect_once_with_transport(cfg, fake),
                    account.clone(),
                    authority,
                )
                .await
                .unwrap();
            assert_eq!(history.0.lock().unwrap().len(), 4);
            if complete {
                assert!(lease.cancellation().is_cancelled());
                assert!(
                    account
                        .archive_native_call(
                            authority,
                            CancellationToken::new(),
                            "agent".into(),
                            owner.clone(),
                            binding.clone(),
                            [
                                ChatMessage::user("duplicate"),
                                ChatMessage::assistant("duplicate")
                            ]
                        )
                        .await
                        .is_err()
                );
            } else {
                account.stop_native_call(authority).await.unwrap();
            }
        }
        let saved = history.0.lock().unwrap();
        assert_eq!(saved[0].content, "prior fact");
        assert_eq!(saved[2].content.matches("spoken distinct fact").count(), 1);
        assert!(saved[3].content.contains("spoken answer"));
        drop(saved);
        listener.abort();
        account.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_native_chat_consent_ticket_cannot_grant_reauthorized_identity() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let identity = || VerifiedIdentity {
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
            ordinary_private: true,
            document_permission: None,
            voice_note_permission: None,
        };
        let a = channel.begin_authorization().await.unwrap();
        channel.verify_native_identity(a, identity()).await.unwrap();
        let stale = channel.prepare_native_chat_consent().await.unwrap();
        let b = channel.begin_authorization().await.unwrap();
        channel.verify_native_identity(b, identity()).await.unwrap();
        assert!(channel.grant_native_chat_consent(stale).await.is_err());
        assert!(channel.capture_receive_authority().await.is_err());
        let pending_denied = channel.prepare_native_chat_consent().await.unwrap();
        channel.revoke_native_chat_consent().await.unwrap();
        assert!(
            channel
                .grant_native_chat_consent(pending_denied)
                .await
                .is_err()
        );
        assert!(channel.capture_receive_authority().await.is_err());
        let current = channel.prepare_native_chat_consent().await.unwrap();
        channel.grant_native_chat_consent(current).await.unwrap();
        assert!(channel.capture_receive_authority().await.is_ok());
        let stale_revision = channel.prepare_native_chat_consent().await.unwrap();
        channel.set_consent(false, false).await.unwrap();
        assert!(
            channel
                .grant_native_chat_consent(stale_revision)
                .await
                .is_err()
        );
        assert!(channel.capture_receive_authority().await.is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_native_identity_epoch_does_not_restamp_reauthorized_actor() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = std::sync::Arc::new(channel);
        let identity = || VerifiedIdentity {
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
            ordinary_private: true,
            document_permission: None,
            voice_note_permission: None,
        };
        let ticket = channel.begin_authorization().await.unwrap();
        let old = channel
            .verify_native_identity(ticket, identity())
            .await
            .unwrap();
        channel.set_consent(true, false).await.unwrap();
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.begin_selective_receive_for(old))
                .join()
                .unwrap()
                .is_ok()
        );
        // Local consent revision may change without changing the exact
        // independently verified native identity epoch.
        channel.set_consent(false, false).await.unwrap();
        channel.set_consent(true, false).await.unwrap();
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.begin_selective_receive_for(old))
                .join()
                .unwrap()
                .is_ok()
        );
        let ticket = channel.begin_authorization().await.unwrap();
        let current = channel
            .verify_native_identity(ticket, identity())
            .await
            .unwrap();
        channel.set_consent(true, false).await.unwrap();
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.begin_selective_receive_for(old))
                .join()
                .unwrap()
                .is_err()
        );
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.begin_selective_receive_for(current))
                .join()
                .unwrap()
                .is_ok()
        );
        channel.seal_native_transport();
        assert!(channel.capture_receive_authority().await.is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_selective_native_clock_and_expired_window_fail_closed() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = std::sync::Arc::new(channel);
        let c = channel.clone();
        let mut window = std::thread::spawn(move || c.begin_selective_receive())
            .join()
            .unwrap()
            .unwrap();
        window.deadline = Instant::now();
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.capture_selective_receive(window, 7, unix_now().unwrap()))
                .join()
                .unwrap()
                .is_err()
        );
        // Inject only the monotonic actor clock observation, never change
        // the process/system time.
        channel
            .worker
            .call(|s| {
                s.selective_wall_high_water = unix_now()?.checked_add(3600).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.begin_selective_receive())
                .join()
                .unwrap()
                .is_err()
        );
        assert!(channel.capture_receive_authority().await.is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_selective_native_queue_saturation_returns_without_capture() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = std::sync::Arc::new(channel);
        let c = channel.clone();
        let window = std::thread::spawn(move || c.begin_selective_receive())
            .join()
            .unwrap()
            .unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        assert!(
            channel
                .worker
                .tx
                .try_send(Box::new(move |_| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(COMMAND_TIMEOUT);
                }))
                .is_ok()
        );
        started_rx.recv_timeout(COMMAND_TIMEOUT).unwrap();
        for _ in 0..CAPACITY {
            assert!(channel.worker.tx.try_send(Box::new(|_| {})).is_ok());
        }
        let c = channel.clone();
        assert!(
            std::thread::spawn(move || c.capture_selective_receive(window, 7, unix_now().unwrap()))
                .join()
                .unwrap()
                .is_err()
        );
        release_tx.send(()).unwrap();
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_native_registration_is_exact_and_one_shot() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let projection = channel.claim_native_registration().await.unwrap();
        assert_eq!(projection.channel, KIND);
        assert_eq!(projection.channel_alias.as_deref(), Some("private"));
        assert_eq!(projection.sender, "42");
        assert_eq!(projection.reply_target, "42");
        assert!(projection.content.is_empty());
        assert!(channel.claim_native_registration().await.is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_native_registration_cancelled_await_seals_worker() {
        use std::{future::Future, task::Poll};
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        assert!(
            channel
                .worker
                .tx
                .try_send(Box::new(move |_| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(COMMAND_TIMEOUT);
                }))
                .is_ok()
        );
        started_rx.recv_timeout(COMMAND_TIMEOUT).unwrap();
        let mut claim = Box::pin(channel.claim_native_registration());
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(claim.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        drop(claim);
        assert!(channel.worker.stop.is_cancelled());
        release_tx.send(()).unwrap();
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_database_exclusive_until_worker_closed() {
        let dir = private_test_dir();
        let db = dir.path().join("receipts.sqlite");
        let (a, _) = enrolled(db.clone()).await;
        let config = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        assert!(
            TelegramAccountChannel::open("private".into(), config, db.clone())
                .await
                .is_err()
        );
        a.close().await.unwrap();
        let (b, _) = TelegramAccountChannel::open("private".into(), config, db)
            .await
            .unwrap();
        b.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_native_claim_rechecks_exact_epoch_and_revoke_before_handoff() {
        for handoff_first in [false, true] {
            let dir = private_test_dir();
            let (channel, mut rx) = enrolled(dir.path().join("receipts.sqlite")).await;
            let channel = std::sync::Arc::new(channel);
            let ticket = channel.begin_authorization().await.unwrap();
            let identity = channel
                .verify_native_identity(
                    ticket,
                    VerifiedIdentity {
                        self_id: 11,
                        owner_id: 42,
                        owner_chat_id: 42,
                        ordinary_private: true,
                        document_permission: None,
                        voice_note_permission: None,
                    },
                )
                .await
                .unwrap();
            channel.set_consent(true, false).await.unwrap();
            let msg = channel
                .test_candidate(7, "fixture", Instant::now())
                .await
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
            let c = channel.clone();
            let task = tokio::spawn(async move {
                c.send_final(&SendMessage::reply_to(&msg, "fixture response"))
                    .await
            });
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(identity, offer).await.unwrap();
            if handoff_first {
                assert!(
                    channel
                        .validate_native_claim(identity, &claim)
                        .await
                        .is_ok()
                );
                assert!(
                    channel
                        .validate_native_claim(identity, &claim)
                        .await
                        .is_err()
                );
            }
            channel.set_consent(false, false).await.unwrap();
            channel.set_consent(true, false).await.unwrap();
            assert!(
                channel
                    .validate_native_claim(identity, &claim)
                    .await
                    .is_err()
            );
            assert_eq!(
                channel
                    .complete_native_claim(identity, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap(),
                SubmissionOutcome::Unknown
            );
            assert!(task.await.unwrap().is_err());
            channel.close().await.unwrap();
        }
    }
    #[tokio::test]
    async fn account_outbound_offer_revoked_before_claim_never_yields_payload() {
        let dir = private_test_dir();
        let (channel, mut rx) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = std::sync::Arc::new(channel);
        let msg = channel
            .test_candidate(7, "fixture", Instant::now())
            .await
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
        let sender = channel.clone();
        let reply = tokio::spawn(async move {
            sender
                .send_final(&SendMessage::reply_to(&msg, "response"))
                .await
        });
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, rx.recv())
            .await
            .unwrap()
            .unwrap();
        channel.set_consent(false, false).await.unwrap();
        assert!(channel.claim_outbound(offer).await.is_err());
        assert!(reply.await.unwrap().is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_revoke_or_invalidate_queue_full_terminally_seals_old_grant() {
        for invalidate in [false, true] {
            let dir = private_test_dir();
            let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
            // Park the actor on a bounded barrier and fill exactly the command
            // queue. The authoritative reduction must not fail open.
            let (started_tx, started_rx) = std::sync::mpsc::sync_channel(1);
            let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
            assert!(
                channel
                    .worker
                    .tx
                    .try_send(Box::new(move |_| {
                        let _ = started_tx.send(());
                        let _ = release_rx.recv_timeout(COMMAND_TIMEOUT);
                    }))
                    .is_ok()
            );
            started_rx.recv_timeout(COMMAND_TIMEOUT).unwrap();
            for _ in 0..CAPACITY {
                assert!(channel.worker.tx.try_send(Box::new(|_| {})).is_ok());
            }
            let result = if invalidate {
                channel.invalidate_identity().await
            } else {
                channel.set_consent(false, false).await
            };
            assert!(result.is_err());
            assert!(channel.worker.stop.is_cancelled());
            assert!(channel.capture_receive_authority().await.is_err());
            release_tx.send(()).unwrap();
            channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn account_failed_worker_close_is_sticky_not_repolled() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let result: Result<()> = channel
            .worker
            .call(|_| panic!("synthetic worker failure"))
            .await;
        assert!(result.is_err());
        assert!(channel.close().await.is_err());
        assert!(channel.close().await.is_err());
        assert!(channel.capture_receive_authority().await.is_err());
    }

    #[tokio::test]
    async fn account_dropped_sole_listener_seals_queued_outbound_offer() {
        let dir = private_test_dir();
        let (channel, mut outbound) = enrolled(dir.path().join("receipts.sqlite")).await;
        let channel = std::sync::Arc::new(channel);
        let (tx, mut rx) = async_mpsc::channel(1);
        let worker = channel.clone();
        let listener = tokio::spawn(async move { worker.listen(tx).await });
        let captured = channel.capture_receive_authority().await.unwrap();
        channel
            .submit_text(
                captured,
                TextUpdate {
                    chat_id: 42,
                    sender_id: 42,
                    message_id: 99,
                    sent_at_secs: unix_now().unwrap(),
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: "fixture".into(),
                },
                Instant::now(),
            )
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
        let sender = channel.clone();
        let reply = tokio::spawn(async move {
            sender
                .send_final(&SendMessage::reply_to(&msg, "response"))
                .await
        });
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
        assert!(channel.worker.stop.is_cancelled());
        assert!(channel.claim_outbound(offer).await.is_err());
        assert!(reply.await.unwrap().is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_oversized_typed_update_refused_before_actor_queue() {
        let dir = private_test_dir();
        let (channel, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let captured = channel.capture_receive_authority().await.unwrap();
        let error = channel
            .submit_text(
                captured,
                TextUpdate {
                    chat_id: 42,
                    sender_id: 42,
                    message_id: 7,
                    sent_at_secs: unix_now().unwrap(),
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: "x".repeat(MAX_TEXT + 1),
                },
                Instant::now(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "account body denied");
        assert_eq!(channel.test_counts().await.unwrap(), (0, 0, 0));
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_cancelled_offer_cannot_claim_before_waiter_is_polled_again() {
        use std::{future::Future, task::Poll};
        let dir = private_test_dir();
        let (channel, mut outbound) = enrolled(dir.path().join("receipts.sqlite")).await;
        let msg = channel
            .test_candidate(101, "fixture", Instant::now())
            .await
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
        let cancel = CancellationToken::new();
        let mut response = SendMessage::reply_to(&msg, "response");
        response.cancellation_token = Some(cancel.clone());
        // Enqueue the sender's worker operation, then do not poll its future
        // again while the native transport receives the offer and cancellation
        // wins. Its completion receiver is still alive.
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
        assert!(channel.claim_outbound(offer).await.is_err());
        assert!(waiter.await.is_err());
        channel.close().await.unwrap();
    }
    #[tokio::test]
    async fn account_rejects_nonprivate_receipt_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = private_test_dir();
        let db = dir.path().join("receipts.sqlite");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let result = TelegramAccountChannel::open("private".into(), config, db.clone()).await;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = match result {
            Err(error) => error,
            Ok((channel, _)) => {
                channel.close().await.unwrap();
                panic!("nonprivate receipt directory unexpectedly accepted")
            }
        };
        assert_eq!(error.to_string(), "account receipt directory not private");
        assert!(!db.exists());
    }
}
