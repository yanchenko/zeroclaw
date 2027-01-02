//! Experimental ordinary Telegram account channel, default off.
//! The trusted native transport supplies verified identity and typed updates.
//! No account login, raw RPC, native dependency, or configuration factory here.

#[cfg(feature = "channel-speech-to-speech")]
use crate::speech_to_speech::voice_transcript::{
    AutoSummaryClaim, AutoSummaryGrant, AutoSummaryRoute, TranscriptPermit, TranscriptSlot,
    VoiceSummaryClaim, VoiceTranscriptCaptureStatus, VoiceTranscriptStatus,
};
pub use crate::telegram_owner_gate::ChatId;
#[cfg(feature = "channel-speech-to-speech")]
use crate::telegram_owner_gate::valid_id;
use crate::telegram_owner_gate::{
    AdmittedText, Authority, CallLease, CallToken, Denied, Enrollment, MAX_EVENT_AGE_SECS,
    MAX_TEXT_BYTES, MessageMeta, OwnerGate, SqliteStore,
};
use anyhow::{Context, Result, ensure};
use portable_atomic::AtomicU64;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
    mpsc::{self, RecvTimeoutError, SyncSender},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc as async_mpsc, oneshot};
use tokio_util::sync::{CancellationToken, DropGuard};
pub use zeroclaw_api::channel::DeferredMediaKind;
use zeroclaw_api::{
    attribution::{Attributable, ChannelKind, Role},
    channel::{
        ApprovalSource, AskOutcome, AttributedApprovalResponse, Channel, ChannelApprovalRequest,
        ChannelApprovalResponse, ChannelConversationScope, ChannelMessage,
        ConversationCapabilityReadiness, DeferredMediaStatus, FinalStickerPolicy, ProgressEvent,
        ProtectedSopGateHandoff, SendMessage, StickerSelection,
    },
    media::MediaAttachment,
};
use zeroclaw_config::schema::StreamMode;
use zeroclaw_providers::tts::TtsManager;
const KIND: &str = "telegram_account";
const CAPACITY: usize = 8;
pub const MAX_ACCOUNT_TEXT_BYTES: usize = MAX_TEXT_BYTES;
pub const MAX_ACCOUNT_EVENT_AGE_SECS: u64 = MAX_EVENT_AGE_SECS;
const TTL: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DEFERRED_MEDIA_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_ACCOUNT_ALBUM_BYTES: u64 = MAX_DEFERRED_MEDIA_BYTES;
const MEDIA_TIMEOUT: Duration = Duration::from_secs(15);

const MEDIA_SEND_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OUTBOUND_MEDIA_BYTES: u64 = 2 * 1024 * 1024;

/// A native upload uses a private snapshot's portable basename, never a path.
pub fn valid_outbound_document(document: &MediaAttachment) -> bool {
    let name = document.file_name.as_str();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !document.data.is_empty()
        && document.data.len() as u64 <= MAX_OUTBOUND_MEDIA_BYTES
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

/// Bind only the exact owning agent's explicitly configured TTS provider.
pub fn configured_voice_tts(
    config: &zeroclaw_config::schema::Config,
    owner: &str,
) -> Option<Arc<TtsManager>> {
    if !config.tts.enabled {
        return None;
    }
    TtsManager::from_config_for_agent(config, Some(owner))
        .ok()
        .filter(|manager| manager.agent_output_format().is_some())
        .map(Arc::new)
}

/// Managed voice note synthesis always resolves from the same live config
/// authority as the owning daemon generation. No cached provider or key.
struct LiveVoiceTts {
    owner: String,
    enrollment: AccountEnrollment,
    live: zeroclaw_config::live::LiveConfigHandle,
}

#[derive(Clone)]
struct VoiceConfigFence {
    live: zeroclaw_config::live::LiveConfigHandle,
    revision: zeroclaw_config::live::ConfigRevision,
}
impl VoiceConfigFence {
    fn current(&self) -> bool {
        self.live.revision() == self.revision
    }
}
impl LiveVoiceTts {
    fn resolve(&self, alias: &str) -> Result<(Arc<TtsManager>, VoiceConfigFence)> {
        let (config, revision) = self.live.snapshot_with_revision();
        crate::orchestrator::validate_native_account_owner(
            &config,
            &crate::orchestrator::enabled_agent_aliases(&config),
            &format!("{KIND}.{alias}"),
            &self.owner,
        )?;
        let profile = config.telegram_account_web_profile(alias, &self.owner)?;
        ensure!(
            profile.account_generation == self.enrollment.account_generation
                && profile.self_id == self.enrollment.self_id
                && self.enrollment.owner_chat_id == self.enrollment.owner_id
                && config.telegram_account_bound_peer(alias)? == Some(self.enrollment.owner_id),
            "account voice TTS owner enrollment changed"
        );
        let manager = configured_voice_tts(&config, &self.owner)
            .ok_or_else(|| anyhow::Error::msg("account voice TTS unavailable"))?;
        let fence = VoiceConfigFence {
            live: self.live.clone(),
            revision,
        };
        ensure!(fence.current(), "account voice configuration changed");
        Ok((manager, fence))
    }
}

/// Measure one bounded mono Ogg/Opus stream, without decoding audio.
pub fn outbound_voice_duration(data: &[u8]) -> Option<i32> {
    if data.is_empty() || data.len() as u64 > MAX_OUTBOUND_MEDIA_BYTES {
        return None;
    }
    let (channels, duration) = crate::ogg_opus::opus_stream_info(data)?;
    if channels != 1 || duration.is_zero() || duration > Duration::from_secs(300) {
        return None;
    }
    i32::try_from(duration.as_secs() + u64::from(duration.subsec_nanos() != 0)).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundMediaKind {
    Document,
    VoiceNote,
    Sticker,
}
pub enum OutboundMedia {
    Document(MediaAttachment),
    VoiceNote {
        data: Vec<u8>,
        duration_secs: i32,
    },
    Sticker {
        selection: StickerSelection,
        policy_current: FinalStickerPolicy,
    },
}
impl OutboundMedia {
    fn kind(&self) -> OutboundMediaKind {
        match self {
            Self::Document(_) => OutboundMediaKind::Document,
            Self::VoiceNote { .. } => OutboundMediaKind::VoiceNote,
            Self::Sticker { .. } => OutboundMediaKind::Sticker,
        }
    }
    fn sticker_policy(&self) -> Option<&FinalStickerPolicy> {
        match self {
            Self::Sticker { policy_current, .. } => Some(policy_current),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocumentFormat {
    PlainText,
    Csv,
    Json,
    Pdf,
}
impl DocumentFormat {
    fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "text/plain" | "text/markdown" => Some(Self::PlainText),
            "text/csv" => Some(Self::Csv),
            "application/json" => Some(Self::Json),
            "application/pdf" => Some(Self::Pdf),
            _ => None,
        }
    }
    fn canonical(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::PlainText => ("attachment.txt", "text/plain", "txt"),
            Self::Csv => ("attachment.csv", "text/csv", "csv"),
            Self::Json => ("attachment.json", "application/json", "json"),
            Self::Pdf => ("attachment.pdf", "application/pdf", "pdf"),
        }
    }
    fn valid_bytes(self, data: &[u8]) -> bool {
        let pdf = infer::get(data).is_some_and(|kind| kind.mime_type() == "application/pdf");
        if self == Self::Pdf {
            return pdf;
        }
        !pdf && std::str::from_utf8(data).is_ok_and(|text| {
            !text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        })
    }
}

/// Only our own validated canonical name and MIME determine persistent storage.
#[cfg(feature = "channel-telegram-account")]
pub(crate) fn document_storage_extension(attachment: &MediaAttachment) -> Option<&'static str> {
    let (name, mime, ext) =
        DocumentFormat::from_mime(attachment.mime_type.as_deref()?)?.canonical();
    (attachment.file_name == name && attachment.mime_type.as_deref() == Some(mime)).then_some(ext)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioFormat {
    OggOpus,
    Mp3,
    M4a,
    Wav,
    Flac,
}
impl AudioFormat {
    fn from_mime(mime: &str) -> Option<Self> {
        match zeroclaw_providers::transcription::extension_for_audio_mime(mime)? {
            "ogg" | "opus" => Some(Self::OggOpus),
            "mp3" => Some(Self::Mp3),
            "m4a" => Some(Self::M4a),
            "wav" => Some(Self::Wav),
            "flac" => Some(Self::Flac),
            _ => None,
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Self::OggOpus => "ogg",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Wav => "wav",
            Self::Flac => "flac",
        }
    }
    fn validated_attachment(self, stem: &str, data: &[u8]) -> Result<(String, &'static str)> {
        let extension = self.extension();
        // Unlike generic MP4, the M4A signature is an audio-specific container.
        // Ogg must carry Opus, not just an Ogg container of unknown content.
        let signature = if self == Self::OggOpus {
            "opus"
        } else {
            extension
        };
        ensure!(
            infer::get(data).is_some_and(|kind| kind.extension() == signature),
            "account audio bytes denied"
        );
        let mime = zeroclaw_providers::transcription::mime_for_audio(extension)
            .ok_or_else(|| anyhow::anyhow!("account audio format unsupported by transcription"))?;
        Ok((format!("{stem}.{extension}"), mime))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeferredMediaFormat {
    Photo,
    Document(DocumentFormat),
    VoiceNote(AudioFormat),
    AudioFile(AudioFormat),
}

/// Only scalar TDLib metadata crosses the native projection boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeferredMediaDescriptor {
    format: DeferredMediaFormat,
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
        Self::bounded(DeferredMediaFormat::Photo, file_id, size, expected, None)
    }
    pub fn document(file_id: i32, size: i64, expected: i64, mime: &str) -> Result<Self> {
        let format = DocumentFormat::from_mime(mime)
            .ok_or_else(|| anyhow::anyhow!("account document type denied"))?;
        Self::bounded(
            DeferredMediaFormat::Document(format),
            file_id,
            size,
            expected,
            None,
        )
    }
    pub fn voice_note(
        file_id: i32,
        size: i64,
        expected: i64,
        duration: i32,
        mime: &str,
    ) -> Result<Self> {
        let format = AudioFormat::from_mime(mime)
            .ok_or_else(|| anyhow::anyhow!("account voice note type denied"))?;
        ensure!(
            (1..=300).contains(&duration)
                && matches!(
                    format,
                    AudioFormat::OggOpus | AudioFormat::Mp3 | AudioFormat::M4a
                ),
            "account voice note metadata denied"
        );
        Self::bounded(
            DeferredMediaFormat::VoiceNote(format),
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
        let format = AudioFormat::from_mime(mime)
            .ok_or_else(|| anyhow::anyhow!("account audio file type denied"))?;
        ensure!(
            (1..=300).contains(&duration)
                && matches!(
                    format,
                    AudioFormat::Mp3 | AudioFormat::M4a | AudioFormat::Wav | AudioFormat::Flac
                ),
            "account audio file metadata denied"
        );
        Self::bounded(
            DeferredMediaFormat::AudioFile(format),
            file_id,
            size,
            expected,
            Some(duration as u64),
        )
    }
    fn bounded(
        format: DeferredMediaFormat,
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
            format,
            file_id,
            limit,
            duration_secs,
        })
    }
    pub fn kind(self) -> DeferredMediaKind {
        match self.format {
            DeferredMediaFormat::Photo => DeferredMediaKind::Photo,
            DeferredMediaFormat::Document(_) => DeferredMediaKind::Document,
            DeferredMediaFormat::VoiceNote(_) => DeferredMediaKind::VoiceNote,
            DeferredMediaFormat::AudioFile(_) => DeferredMediaKind::AudioFile,
        }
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
        let (name, mime) = match self.format {
            DeferredMediaFormat::Photo => {
                ensure!(
                    zeroclaw_api::media::image_mime_from_magic(&data) == Some("image/jpeg")
                        && crate::util::jpeg_dimensions(&data)
                            .is_some_and(|(w, h)| w <= 2048 && h <= 2048),
                    "account photo data denied"
                );
                ("photo.jpg".into(), "image/jpeg")
            }
            DeferredMediaFormat::Document(format) => {
                ensure!(format.valid_bytes(&data), "account document data denied");
                let (name, mime, _) = format.canonical();
                (name.into(), mime)
            }
            DeferredMediaFormat::VoiceNote(format) => {
                format.validated_attachment("voice", &data)?
            }
            DeferredMediaFormat::AudioFile(format) => {
                format.validated_attachment("audio", &data)?
            }
        };
        Ok(MediaAttachment {
            file_name: name,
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
struct ActiveMediaMember {
    message_id: u64,
    descriptor: DeferredMediaDescriptor,
    stage: MediaStage,
}
struct ActiveMedia {
    members: Vec<ActiveMediaMember>,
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
    member_id: u64,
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

#[derive(Clone, Copy)]
enum MediaPermission {
    Document(u64),
    Voice(u64),
    Sticker(u64),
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
/// Exact native group object identity, learned from GetChat, never computed
/// from a signed chat ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountGroupKind {
    Basic(u64),
    Super(u64),
}

/// Exact native topic kind (a forum ID is not a non-forum thread ID).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountGroupTopic {
    Forum(i32),
    Thread(i64),
}
impl AccountGroupTopic {
    pub fn id(self) -> i64 {
        match self {
            Self::Forum(id) => i64::from(id),
            Self::Thread(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountGroupTarget {
    chat_id: ChatId,
    topic: Option<AccountGroupTopic>,
}
impl AccountGroupTarget {
    pub fn new(chat_id: ChatId, topic: Option<AccountGroupTopic>) -> Option<Self> {
        (chat_id.get() < 0
            && topic.is_none_or(|topic| topic.id() > 0 && ChatId::new(topic.id()).is_some()))
        .then_some(Self { chat_id, topic })
    }
    pub fn chat_id(self) -> ChatId {
        self.chat_id
    }
    pub fn topic(self) -> Option<AccountGroupTopic> {
        self.topic
    }
    fn reply_target(self) -> String {
        self.topic.map_or_else(
            || self.chat_id.get().to_string(),
            |topic| format!("{}:{}", self.chat_id.get(), topic.id()),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountGroupAnchor {
    pub target: AccountGroupTarget,
    pub sender_id: u64,
    pub message_id: u64,
    pub sent_at_secs: u64,
}

/// A single candidate from a pre-poll window. The native owner must obtain
/// correlated group, member, sender and address evidence before consuming it.
pub struct NativeTrustedGroupTicket {
    window: SelectiveReceiveWindow,
    anchor: AccountGroupAnchor,
    live: zeroclaw_config::live::LiveConfigHandle,
    revision: zeroclaw_config::live::ConfigRevision,
}
impl NativeTrustedGroupTicket {
    pub fn anchor(&self) -> AccountGroupAnchor {
        self.anchor
    }
    pub fn current(&self) -> bool {
        self.live.revision() == self.revision
            && Instant::now() < self.window.deadline
            && self
                .window
                .grant_stop
                .as_ref()
                .is_some_and(|stop| !stop.is_cancelled())
    }
}

#[derive(Clone, Copy)]
struct VerifiedGroupText {
    anchor: AccountGroupAnchor,
    kind: AccountGroupKind,
    verified_at: Instant,
}

/// One configured private user, bound to this native identity and live revision.
/// The native receive owner must consume correlated GetUser/CreatePrivateChat
/// responses before returning this one-use verification ticket.
pub struct NativeTrustedPeerTicket {
    user_id: u64,
    nonce: u128,
    identity: NativeIdentityEpoch,
    live: zeroclaw_config::live::LiveConfigHandle,
    revision: zeroclaw_config::live::ConfigRevision,
}

impl NativeTrustedPeerTicket {
    pub fn user_id(&self) -> u64 {
        self.user_id
    }

    pub fn current(&self) -> bool {
        self.live.revision() == self.revision
    }
}

#[derive(Clone)]
pub(crate) struct TrustedPeerProof {
    user_id: u64,
    identity: NativeIdentityEpoch,
    live: zeroclaw_config::live::LiveConfigHandle,
    revision: zeroclaw_config::live::ConfigRevision,
    verified_secs: u64,
    group: Option<VerifiedGroupText>,
    stop: CancellationToken,
}

impl TrustedPeerProof {
    fn current(&self) -> bool {
        !self.stop.is_cancelled() && self.live.revision() == self.revision
    }

    pub(crate) fn user_id(&self) -> u64 {
        self.user_id
    }

    pub(crate) fn group_anchor(&self) -> Option<AccountGroupAnchor> {
        self.group.map(|group| group.anchor)
    }

    pub(crate) fn permits(&self, captured: Authority, meta: &MessageMeta) -> bool {
        self.current()
            && self.identity.0.same_identity_epoch(captured)
            && meta.sender_id == self.user_id
            && match self.group {
                Some(group) => {
                    let anchor = group.anchor;
                    !meta.ordinary_private_human
                        && anchor.target.chat_id() == meta.chat_id
                        && anchor.message_id == meta.message_id
                        && anchor.sent_at_secs == meta.sent_at_secs
                        && group.verified_at.elapsed() < COMMAND_TIMEOUT
                }
                None => {
                    meta.ordinary_private_human
                        && Some(meta.chat_id) == ChatId::from_private(self.user_id)
                        && meta.sent_at_secs > self.verified_secs
                }
            }
    }
}

/// Move-only trusted local consent decision tied to the exact actor authority,
/// including identity epoch and consent revision at presentation.
pub struct NativeConsentTicket {
    authority: Authority,
    decision_revision: u64,
    voice: bool,
}
impl NativeConsentTicket {
    pub fn same_voice_identity_epoch(&self, other: &Self) -> bool {
        self.voice && other.voice && self.authority.same_identity_epoch(other.authority)
    }
}
/// One observed native receive attempt, minted before polling under the
/// exact current local Voice grant. Never restamp a buffered invitation.
pub struct NativeCallObservation {
    authority: Authority,
    decision_revision: u64,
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
    actor_stop: CancellationToken,
    deadline: Instant,
    #[cfg(feature = "channel-speech-to-speech")]
    media_claimed: AtomicBool,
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
        self.lease.call_id()
    }
    pub fn unique_id(&self) -> i64 {
        self.lease.unique_id()
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    /// Nonblocking liveness of the already transferred exact call. Every
    /// authority mutation cancels its token before changing the gate. Worker
    /// stop also denies immediately, even if its actor is still parked.
    /// This is not new call admission, secret projection or a write barrier.
    pub fn check_current(&self, identity: NativeIdentityEpoch) -> Result<()> {
        ensure!(
            !self.actor_stop.is_cancelled() && self.lease.is_current_for(identity.0),
            "account native call authority denied"
        );
        Ok(())
    }
    pub fn outgoing(&self) -> bool {
        self.lease.outgoing()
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
    trusted_peers: Option<Arc<HashMap<u64, TrustedPeerProof>>>,
    trusted_peer: Option<TrustedPeerProof>,
    group_scope_revision: Option<zeroclaw_config::live::ConfigRevision>,
    grant_stop: Option<CancellationToken>,
    enrollment: AccountEnrollment,
    grant_secs: u64,
    received: Instant,
    deadline: Instant,
    // A live capture must never be reinterpreted as an ordinary chat turn.
    live_call: Option<CallToken>,
    #[cfg(feature = "channel-speech-to-speech")]
    live_projection: Option<LiveProjection>,
}
impl SelectiveReceiveWindow {
    pub fn enrollment(&self) -> AccountEnrollment {
        self.enrollment
    }

    /// Select the exact native header identity from the pre-poll snapshot.
    pub fn select_private_peer(mut self, chat_id: u64, sender_id: u64) -> Result<Self> {
        ensure!(self.trusted_peer.is_none(), "account peer already selected");
        if (chat_id, sender_id) == (self.enrollment.owner_chat_id, self.enrollment.owner_id) {
            return Ok(self);
        }
        ensure!(
            self.live_call.is_none() && chat_id == sender_id,
            "account private peer denied"
        );
        self.trusted_peer = self
            .trusted_peers
            .as_ref()
            .and_then(|peers| peers.get(&sender_id))
            .filter(|proof| proof.current() && proof.identity.0.same_identity_epoch(self.authority))
            .cloned();
        ensure!(self.trusted_peer.is_some(), "account private peer denied");
        Ok(self)
    }

    fn selected_group(&self) -> Option<AccountGroupAnchor> {
        self.trusted_peer
            .as_ref()
            .and_then(TrustedPeerProof::group_anchor)
    }

    fn selected_peer(&self) -> Result<(ChatId, u64)> {
        if let Some(group) = self.selected_group() {
            return Ok((group.target.chat_id(), group.sender_id));
        }
        let (chat_id, sender_id) = self.private_peer();
        Ok((
            ChatId::from_private(chat_id)
                .ok_or_else(|| anyhow::Error::msg("invalid private chat ID"))?,
            sender_id,
        ))
    }

    pub fn private_peer(&self) -> (u64, u64) {
        self.trusted_peer.as_ref().map_or(
            (self.enrollment.owner_chat_id, self.enrollment.owner_id),
            |proof| (proof.user_id(), proof.user_id()),
        )
    }
}

/// One exact call grant prepared by the actor before the provider starts.
/// The native receive owner subsequently mints one move-only window before
/// each poll without an actor round-trip. Call/grant revocation cancels all
/// of these windows; the actor still exclusively claims the durable receipt.
#[cfg(feature = "channel-speech-to-speech")]
pub struct NativeLiveReceivePermit {
    authority: Authority,
    enrollment: AccountEnrollment,
    grant_secs: u64,
    call: CallToken,
    projection: LiveProjection,
}
#[cfg(feature = "channel-speech-to-speech")]
impl NativeLiveReceivePermit {
    pub fn begin_receive(&self, identity: NativeIdentityEpoch) -> Result<SelectiveReceiveWindow> {
        self.begin_receive_with_clock(identity, unix_now)
    }

    fn begin_receive_with_clock(
        &self,
        identity: NativeIdentityEpoch,
        sample: impl Fn() -> Result<u64>,
    ) -> Result<SelectiveReceiveWindow> {
        ensure!(
            tokio::runtime::Handle::try_current().is_err()
                && self.authority.same_identity_epoch(identity.0)
                && self.projection.is_current(),
            "account live receive permit denied"
        );
        // Match the ordinary receive boundary: even a quiet call advances
        // the one wall high-water before every poll.
        self.projection
            .clock
            .sample(sample)
            .inspect_err(|_| self.projection.fail_closed())?;
        ensure!(
            self.projection.is_current(),
            "account live receive permit revoked"
        );
        let received = Instant::now();
        let deadline = received
            .checked_add(COMMAND_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("account receive deadline overflow"))?;
        Ok(SelectiveReceiveWindow {
            authority: self.authority,
            trusted_peers: None,
            trusted_peer: None,
            group_scope_revision: None,
            grant_stop: None,
            enrollment: self.enrollment,
            grant_secs: self.grant_secs,
            received,
            deadline,
            live_call: Some(self.call),
            live_projection: Some(self.projection.clone()),
        })
    }
}

#[cfg(feature = "channel-speech-to-speech")]
#[derive(Clone)]
struct LiveProjection {
    clock: Arc<SelectiveClock>,
    actor_stop: CancellationToken,
    call_stop: CancellationToken,
    media_stop: CancellationToken,
}
#[cfg(feature = "channel-speech-to-speech")]
impl LiveProjection {
    fn is_current(&self) -> bool {
        !self.actor_stop.is_cancelled()
            && !self.call_stop.is_cancelled()
            && !self.media_stop.is_cancelled()
    }

    fn fail_closed(&self) {
        // A busy actor cannot delay revocation of a provider/media owner
        // which already holds an input receipt.
        self.call_stop.cancel();
        self.media_stop.cancel();
        self.actor_stop.cancel();
    }
}

/// Move-only admission metadata; never a transferable native client handle.
pub struct SelectiveMediaReceipt(SelectiveTextReceipt, DeferredMediaKind, Option<i64>);
impl SelectiveMediaReceipt {
    pub fn check_projection_deadline(&self) -> Result<()> {
        self.0.check_projection_deadline()
    }
}

/// One photo or document member captured at the original native receive
/// boundary. The opaque receipt keeps album identity and authorization bound
/// to its metadata.
pub struct MediaAlbumMember {
    receipt: SelectiveMediaReceipt,
    descriptor: DeferredMediaDescriptor,
    caption: String,
}
impl MediaAlbumMember {
    pub fn new(
        receipt: SelectiveMediaReceipt,
        descriptor: DeferredMediaDescriptor,
        caption: String,
    ) -> Result<Self> {
        ensure!(
            receipt.2.is_some()
                && matches!(
                    receipt.1,
                    DeferredMediaKind::Photo | DeferredMediaKind::Document
                )
                && receipt.1 == descriptor.kind()
                && caption.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account album member denied"
        );
        receipt.check_projection_deadline()?;
        Ok(Self {
            receipt,
            descriptor,
            caption,
        })
    }
    pub fn album_id(&self) -> i64 {
        self.receipt
            .2
            .expect("album receipt checked at construction")
    }
    pub fn message_id(&self) -> u64 {
        self.receipt.0.message_id
    }
    pub fn download_limit(&self) -> u64 {
        self.descriptor.download_limit()
    }
    fn kind(&self) -> DeferredMediaKind {
        self.descriptor.kind()
    }
    pub fn is_current(&self) -> bool {
        self.receipt.check_projection_deadline().is_ok()
    }
    pub fn same_scope(&self, other: &Self) -> bool {
        self.album_id() == other.album_id()
            && self.kind() == other.kind()
            && self.receipt.0.window.enrollment == other.receipt.0.window.enrollment
            && self.receipt.0.window.authority == other.receipt.0.window.authority
    }
}

pub struct SelectiveTextReceipt {
    window: SelectiveReceiveWindow,
    message_id: u64,
    sent_at_secs: u64,
}
impl SelectiveTextReceipt {
    /// Local monotonic bound only. The actor rechecks authority at submit.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn matches_live_call(&self, call: NativeCallAuthority) -> bool {
        self.window.live_call == Some(call.0)
    }
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn matches_update(&self, update: &TextUpdate) -> bool {
        update.message_id == self.message_id
            && update.sent_at_secs == self.sent_at_secs
            && Some(update.chat_id) == ChatId::from_private(self.window.enrollment.owner_chat_id)
            && update.sender_id == self.window.enrollment.owner_id
            && update.ordinary_private_human
            && update.safe_unforwarded_non_ephemeral
    }

    pub fn check_projection_deadline(&self) -> Result<()> {
        #[cfg(feature = "channel-speech-to-speech")]
        ensure!(
            self.window
                .live_projection
                .as_ref()
                .is_none_or(LiveProjection::is_current),
            "account live projection revoked"
        );
        ensure!(
            Instant::now() < self.window.deadline
                && self
                    .window
                    .grant_stop
                    .as_ref()
                    .is_none_or(|stop| !stop.is_cancelled())
                && self
                    .window
                    .trusted_peer
                    .as_ref()
                    .is_none_or(TrustedPeerProof::current),
            "account selective receive deadline"
        );
        Ok(())
    }
}

/// Trusted transport metadata projection, not an arbitrary JSON/RPC surface.
/// Native code must reject unsupported raw forms before constructing this.
pub struct TextUpdate {
    pub chat_id: ChatId,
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
/// Only the actor chooses a confirmed outgoing server ID. The external draft
/// handle is the original opaque inbound receipt, never a TDLib ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountDraftAction {
    Create,
    Edit { message_id: i64, finalize: bool },
    Delete { message_id: i64 },
}
#[derive(Clone)]
enum OutboundPurpose {
    OwnerProactive(u64, Option<ProtectedSopGateHandoff>),
    AgentFinal(String),
    ControlPrompt {
        id: String,
        nonce: String,
    },
    AgentDraft {
        id: String,
        revision: u64,
        action: AccountDraftAction,
    },
    #[cfg(feature = "channel-speech-to-speech")]
    LiveNotice(u64),
    #[cfg(feature = "channel-speech-to-speech")]
    AutoSummary(Arc<AutoSummaryGrant>),
}

// One marker spans actor authorization and the irreversible native handoff
// boundary. A timeout can retire either unoffered phase without sealing the
// transport. Once claimed, the external outcome cannot be assumed.
#[derive(Default)]
struct OutboundHandoff(AtomicU8);
impl OutboundHandoff {
    const PENDING: u8 = 0;
    const AUTHORIZED: u8 = 1;
    const CLAIMED: u8 = 2;
    const EXPIRED: u8 = 3;
    const UNKNOWN: u8 = 4;

    fn authorize(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::AUTHORIZED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn claim(&self) -> bool {
        self.0
            .compare_exchange(
                Self::AUTHORIZED,
                Self::CLAIMED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    // Only the native owner can discover that the final local check failed
    // after claiming but before invoking FFI. A waiting caller may already
    // have atomically settled that claim as unknown; never retract that.
    fn abort_before_ffi(&self) {
        let _ = self.0.compare_exchange(
            Self::CLAIMED,
            Self::EXPIRED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn is_unoffered(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::EXPIRED
    }
    fn is_claimed(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::CLAIMED
    }

    fn retire_unoffered(&self, unknown_if_claimed: bool) -> bool {
        loop {
            let state = self.0.load(Ordering::Acquire);
            let next = match state {
                Self::UNKNOWN => return false,
                Self::EXPIRED => return true,
                Self::CLAIMED if !unknown_if_claimed => return false,
                Self::CLAIMED => Self::UNKNOWN,
                _ => Self::EXPIRED,
            };
            if self
                .0
                .compare_exchange(state, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return next == Self::EXPIRED;
            }
        }
    }
}

/// A one-shot command produced only under an exact current receipt or
/// explicitly consented owner notification authority. The transport owns final
/// correlation; consuming this object ends the command.
pub struct OutboundText {
    handoff: Arc<OutboundHandoff>,
    purpose: OutboundPurpose,
    captured: Authority,
    text: String,
    media: Option<OutboundMedia>,
    permission: Option<MediaPermission>,
    voice_config: Option<VoiceConfigFence>,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
/// Native transport may access payload only after exact actor claim; previous
/// claimed I/O may race revocation and is not retractable.
pub struct ClaimedOutboundText {
    chat_id: ChatId,
    trusted_peer: Option<TrustedPeerProof>,
    text: String,
    purpose: OutboundPurpose,
    handoff: Arc<OutboundHandoff>,
    grant_stop: CancellationToken,
    actor_stop: CancellationToken,
    media: Option<OutboundMedia>,
    media_kind: Option<OutboundMediaKind>,
    sticker_policy: Option<FinalStickerPolicy>,
    permission: Option<MediaPermission>,
    permission_stop: Option<CancellationToken>,
    voice_config: Option<VoiceConfigFence>,
    captured: Authority,
    cancel: Option<CancellationToken>,
    deadline: Instant,
    completion: oneshot::Sender<SubmissionOutcome>,
}
impl ClaimedOutboundText {
    pub fn chat_id(&self) -> ChatId {
        self.chat_id
    }

    pub fn group_anchor(&self) -> Option<AccountGroupAnchor> {
        self.trusted_peer
            .as_ref()
            .and_then(TrustedPeerProof::group_anchor)
    }
    pub fn group_kind(&self) -> Option<AccountGroupKind> {
        self.trusted_peer
            .as_ref()
            .and_then(|peer| peer.group.map(|group| group.kind))
    }

    fn reply_target(&self) -> String {
        self.group_anchor().map_or_else(
            || self.chat_id.get().to_string(),
            |anchor| anchor.target.reply_target(),
        )
    }

    pub fn is_trusted_group_text(&self) -> bool {
        self.group_anchor().is_some()
            && self
                .trusted_peer
                .as_ref()
                .is_some_and(TrustedPeerProof::current)
            && matches!(&self.purpose, OutboundPurpose::AgentFinal(_))
            && self.media_kind.is_none()
    }

    pub fn is_trusted_private_text(&self) -> bool {
        self.trusted_peer.as_ref().is_some_and(|peer| {
            peer.group_anchor().is_none()
                && Some(self.chat_id) == ChatId::from_private(peer.user_id())
                && peer.current()
                && matches!(&self.purpose, OutboundPurpose::AgentFinal(_))
                && self.media_kind.is_none()
        })
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    /// The protected SOP notice is already the final literal presentation.
    /// Other owner notifications and model replies keep normal formatting.
    pub fn is_protected_sop_gate_notice(&self) -> bool {
        matches!(&self.purpose, OutboundPurpose::OwnerProactive(_, Some(_)))
    }
    /// A fixed local outcome replies to its exact original native message;
    /// ordinary agent final replies retain their existing behavior.
    pub fn notice_reply_to(&self) -> Option<u64> {
        if let Some(anchor) = self.group_anchor() {
            return Some(anchor.message_id);
        }
        match &self.purpose {
            OutboundPurpose::OwnerProactive(..)
            | OutboundPurpose::AgentFinal(_)
            | OutboundPurpose::AgentDraft { .. }
            | OutboundPurpose::ControlPrompt { .. } => None,
            #[cfg(feature = "channel-speech-to-speech")]
            OutboundPurpose::LiveNotice(message_id) => Some(*message_id),
            #[cfg(feature = "channel-speech-to-speech")]
            OutboundPurpose::AutoSummary(_) => None,
        }
    }

    /// Recaps retain exact plain text so confirmed delivery can be appended
    /// to the canonical history without preserving unseen formatting markup.
    pub fn is_auto_summary(&self) -> bool {
        #[cfg(feature = "channel-speech-to-speech")]
        {
            matches!(&self.purpose, OutboundPurpose::AutoSummary(_))
        }
        #[cfg(not(feature = "channel-speech-to-speech"))]
        {
            false
        }
    }

    /// Control prompts are protocol-literal, not markdown or media.
    pub fn is_control_prompt(&self) -> bool {
        matches!(&self.purpose, OutboundPurpose::ControlPrompt { .. })
    }

    pub fn draft_action(&self) -> Option<AccountDraftAction> {
        match &self.purpose {
            OutboundPurpose::AgentDraft { action, .. } => Some(*action),
            _ => None,
        }
    }

    pub fn take_media(&mut self) -> Option<OutboundMedia> {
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
            || self
                .trusted_peer
                .as_ref()
                .is_some_and(|peer| !peer.current())
            || self
                .voice_config
                .as_ref()
                .is_some_and(|fence| !fence.current())
            || self.grant_stop.is_cancelled()
            || {
                #[cfg(feature = "channel-speech-to-speech")]
                {
                    matches!(&self.purpose, OutboundPurpose::AutoSummary(grant) if !grant.current())
                }
                #[cfg(not(feature = "channel-speech-to-speech"))]
                {
                    false
                }
            }
            || self.actor_stop.is_cancelled()
            || self
                .permission_stop
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            || self
                .sticker_policy
                .as_ref()
                .is_some_and(|current| !current())
            || Instant::now() >= self.deadline
            || self
                .cancel
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }
    /// Sole native owner calls this immediately before submitting the already
    /// authorized request. This is not a claim of remote delivery.
    pub fn begin_native_handoff(&self) -> Result<()> {
        ensure!(
            self.group_anchor().is_none(),
            "group membership proof required"
        );
        self.begin_native_handoff_with(|| {})
    }

    /// Called only after the native owner has correlated fresh membership
    /// replies for the exact original anchor. TDLib does not provide an
    /// atomic membership-conditioned SendMessage.
    pub fn begin_native_group_handoff(
        &self,
        anchor: AccountGroupAnchor,
        membership_verified_at: Instant,
    ) -> Result<()> {
        ensure!(
            self.group_anchor() == Some(anchor)
                && self.is_trusted_group_text()
                && Instant::now()
                    .checked_duration_since(membership_verified_at)
                    .is_some_and(|age| age < COMMAND_TIMEOUT),
            "group send membership proof denied"
        );
        self.begin_native_handoff_with(|| {})
    }

    fn begin_native_handoff_with(&self, after_claim: impl FnOnce()) -> Result<()> {
        let mut after_claim = Some(after_claim);
        let mut claim = || {
            ensure!(
                !self.cancelled_or_expired(),
                "account native handoff expired"
            );
            ensure!(self.handoff.claim(), "account native handoff denied");
            if let Some(after_claim) = after_claim.take() {
                after_claim();
            }
            if self.cancelled_or_expired() {
                self.handoff.abort_before_ffi();
                anyhow::bail!("account native handoff expired");
            }
            Ok(())
        };
        if let OutboundPurpose::OwnerProactive(_, Some(authority)) = &self.purpose {
            authority(&mut claim)
        } else {
            claim()
        }
    }
}
/// A fixed local input outcome, never an agent-authored or caller-supplied
/// message. Its source is the exact move-only captured or durably claimed
/// live input receipt.
#[cfg(feature = "channel-speech-to-speech")]
pub struct LiveInputNotice {
    source: LiveNoticeSource,
    kind: LiveNoticeKind,
}

#[cfg(feature = "channel-speech-to-speech")]
pub(crate) enum LiveNoticeSource {
    Unclaimed(Box<SelectiveTextReceipt>),
    Claimed(LiveNoticeTicket),
}

#[cfg(feature = "channel-speech-to-speech")]
pub(crate) struct LiveNoticeTicket {
    captured: Authority,
    message_id: u64,
    deadline: Instant,
}

#[cfg(feature = "channel-speech-to-speech")]
pub(crate) enum LiveNoticeKind {
    Unsupported,
    UnsupportedMedia,
    NotOffered,
    Unknown,
}
#[cfg(feature = "channel-speech-to-speech")]
impl LiveNoticeKind {
    fn text(self) -> String {
        let key = match self {
            Self::Unsupported => "channel-telegram-account-live-input-unsupported",
            Self::UnsupportedMedia => "channel-telegram-account-live-input-unsupported-media",
            Self::NotOffered => "channel-telegram-account-live-input-not-offered",
            Self::Unknown => "channel-telegram-account-live-input-delivery-unknown",
        };
        zeroclaw_i18n::get_required_cli_string(key)
    }
}
#[cfg(feature = "channel-speech-to-speech")]
impl LiveInputNotice {
    /// The trusted native owner may report unavailable input only with a
    /// genuine current-at-capture live receipt, never arbitrary text.
    pub fn unsupported(receipt: SelectiveTextReceipt) -> Self {
        Self {
            source: LiveNoticeSource::Unclaimed(Box::new(receipt)),
            kind: LiveNoticeKind::Unsupported,
        }
    }

    /// Exact metadata-only local refusal. No attachment body or file is
    /// projected, and no ordinary-agent fallback is authorized.
    pub fn unsupported_media(receipt: SelectiveTextReceipt) -> Self {
        Self {
            source: LiveNoticeSource::Unclaimed(Box::new(receipt)),
            kind: LiveNoticeKind::UnsupportedMedia,
        }
    }

    /// Exact captured input that could not be offered to its original call.
    pub fn not_offered(receipt: Box<SelectiveTextReceipt>) -> Self {
        Self {
            source: LiveNoticeSource::Unclaimed(receipt),
            kind: LiveNoticeKind::NotOffered,
        }
    }

    pub(crate) fn new(source: LiveNoticeSource, kind: LiveNoticeKind) -> Self {
        Self { source, kind }
    }

    #[cfg(test)]
    fn claimed(ticket: LiveNoticeTicket, kind: LiveNoticeKind) -> Self {
        Self::new(LiveNoticeSource::Claimed(ticket), kind)
    }
}

#[cfg(feature = "channel-speech-to-speech")]
pub(crate) struct ClaimedLiveUserText {
    pub(crate) body: String,
    pub(crate) deadline: Instant,
    pub(crate) notice: LiveNoticeTicket,
}

/// A pre-claim media cancellation or deadline can preserve the exact
/// receipt for a local notice. A duplicate or ambiguous durable claim cannot.
#[cfg(feature = "channel-speech-to-speech")]
pub(crate) enum LiveUserTextClaim {
    Claimed(ClaimedLiveUserText),
    Unoffered(Box<SelectiveTextReceipt>),
    Denied,
}

enum PendingMedia {
    Single(DeferredMediaDescriptor),
    Album {
        album_id: i64,
        members: Vec<(MessageMeta, DeferredMediaDescriptor)>,
    },
}
impl PendingMedia {
    fn contains_deleted(&self, primary: u64, deleted: &[u64]) -> bool {
        match self {
            Self::Single(_) => deleted.contains(&primary),
            Self::Album { members, .. } => members
                .iter()
                .any(|(meta, _)| deleted.contains(&meta.message_id)),
        }
    }
    fn into_active(self, primary: u64) -> ActiveMedia {
        let members = match self {
            Self::Single(descriptor) => vec![(primary, descriptor)],
            Self::Album { members, .. } => members
                .into_iter()
                .map(|(meta, descriptor)| (meta.message_id, descriptor))
                .collect(),
        }
        .into_iter()
        .map(|(message_id, descriptor)| ActiveMediaMember {
            message_id,
            descriptor,
            stage: MediaStage::Ready,
        })
        .collect();
        ActiveMedia {
            members,
            lifetime: CancellationToken::new(),
        }
    }
}
struct Pending {
    trusted_peer: Option<TrustedPeerProof>,
    media: Option<PendingMedia>,
    captured: Authority,
    meta: MessageMeta,
    original: ChannelMessage,
    deadline: Instant,
}
const DRAFT_PREVIEW_INTERVAL: Duration = Duration::from_secs(1);
struct ConfirmedDraft {
    message_id: i64,
    last_text: String,
    last_update: Instant,
}
struct PendingDraftAction {
    action: AccountDraftAction,
    handoff: Arc<OutboundHandoff>,
}
struct ActiveDraft {
    cancel: Option<CancellationToken>,
    revision: u64,
    pending: Option<PendingDraftAction>,
    confirmed: Option<ConfirmedDraft>,
    answer_preview_started: bool,
    edits_blocked: bool,
    closed: bool,
}
impl ActiveDraft {
    fn matches(
        &self,
        revision: u64,
        action: AccountDraftAction,
        handoff: &Arc<OutboundHandoff>,
    ) -> bool {
        !self.closed
            && self.revision == revision
            && self
                .pending
                .as_ref()
                .is_some_and(|p| p.action == action && Arc::ptr_eq(&p.handoff, handoff))
    }

    // A caller can cancel while an operation is still queued. The shared
    // physical handoff marker proves it never reached FFI; only cleanup of a
    // prior confirmed ID remains possible. Unknown is never retired here.
    fn retire_unoffered(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.handoff.is_unoffered())
        {
            let Some(pending) = self.pending.take() else {
                return;
            };
            match pending.action {
                AccountDraftAction::Edit { .. } => self.edits_blocked = true,
                AccountDraftAction::Create | AccountDraftAction::Delete { .. } => {
                    self.closed = true
                }
            }
        }
    }
}

enum DraftMutation {
    Lifecycle(String),
    Preview(String),
    Finalize(String),
    Cancel,
}

// Correlation only, not authentication: the selective receive gate has
// already verified the owner. A UUID avoids recycling a short code across
// sequential turns. The reserved prefix recognizes stale/malformed replies.
const APPROVAL_PREFIX: &str = "zc-approval-";
const QUESTION_PREFIX: &str = "zc-question-";

fn control_text(body: &str) -> bool {
    [APPROVAL_PREFIX, QUESTION_PREFIX].iter().any(|prefix| {
        body.trim_start()
            .get(..prefix.len())
            .is_some_and(|actual| actual.eq_ignore_ascii_case(prefix))
    })
}

fn control_preview_valid(text: &str) -> bool {
    text.encode_utf16().count() <= 4096
        && text.len() <= MAX_ACCOUNT_TEXT_BYTES
        && control_preview_chars_valid(text)
}

fn control_preview_chars_valid(text: &str) -> bool {
    !text.chars().any(|c| {
        (c.is_control() && c != '\n')
            || matches!(
                c,
                '\u{061c}'
                    | '\u{200e}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    })
}

enum PendingControl {
    Approval(crate::util::PendingApproval),
    Question(PendingQuestion),
}

struct PendingQuestion {
    choices: Vec<String>,
    sender: oneshot::Sender<AskOutcome>,
}

enum ControlReply {
    Approval(ChannelApprovalResponse),
    Question(AskOutcome),
}

impl PendingControl {
    fn is_closed(&self) -> bool {
        match self {
            Self::Approval(pending) => pending.sender.is_closed(),
            Self::Question(pending) => pending.sender.is_closed(),
        }
    }

    fn response(&self, destination: &str, action: &str) -> Option<ControlReply> {
        match self {
            Self::Approval(pending) => {
                let response = match action {
                    "yes" => ChannelApprovalResponse::Approve,
                    "no" => ChannelApprovalResponse::Deny,
                    _ => return None,
                };
                pending
                    .accepts(destination, &response)
                    .then_some(ControlReply::Approval(response))
            }
            Self::Question(pending) => {
                let response = if action == "dismiss" {
                    AskOutcome::Dismissed
                } else if let Some(number) = action.strip_prefix("choose ") {
                    let index = number.parse::<usize>().ok()?;
                    if number != index.to_string() {
                        return None;
                    }
                    AskOutcome::Answered(pending.choices.get(index.checked_sub(1)?)?.clone())
                } else {
                    let text = action.strip_prefix("answer ")?;
                    if text.trim().is_empty() {
                        return None;
                    }
                    AskOutcome::Answered(text.to_owned())
                };
                Some(ControlReply::Question(response))
            }
        }
    }

    fn resolve(self, response: ControlReply) {
        match (self, response) {
            (Self::Approval(pending), ControlReply::Approval(response)) => {
                let _ = pending.resolve(response);
            }
            (Self::Question(pending), ControlReply::Question(response)) => {
                let _ = pending.sender.send(response);
            }
            _ => {}
        }
    }
}

// The approval wrapper carries the runtime's full original projection;
// questions are authorized through the task-local ingress and effective
// execution agent, never through a model-provided message id or recipient.
enum ControlOrigin {
    Approval {
        receipt: Box<ChannelMessage>,
        route: (String, String),
    },
    Question {
        ingress: zeroclaw_api::ingress::IngressContext,
        agent: String,
        recipient: String,
    },
}

impl ControlOrigin {
    fn receipt_id(&self) -> Option<&str> {
        match self {
            Self::Approval { receipt, .. } => Some(&receipt.id),
            Self::Question { ingress, .. } => ingress.message_id.as_deref(),
        }
    }

    fn matches(
        &self,
        active: &Active,
        route: &(String, String),
        enrollment: &AccountEnrollment,
        alias: &str,
    ) -> bool {
        match self {
            Self::Approval {
                receipt,
                route: expected,
            } => route == expected && projection_matches(&active.original, receipt),
            Self::Question {
                ingress,
                agent,
                recipient,
            } => {
                use zeroclaw_api::ingress::{SourceClass, Transport, TurnOrigin};
                ingress.source_class == SourceClass::External
                    && ingress.origin == TurnOrigin::Channel
                    && ingress.thread_ts.is_none()
                    && ingress.message_id.as_deref() == Some(active.original.id.as_str())
                    && ingress.sender.as_deref() == Some(active.original.sender.as_str())
                    && active.original.sender == enrollment.owner_id.to_string()
                    && active.original.reply_target == *recipient
                    && *recipient == enrollment.owner_chat_id.to_string()
                    && active.original.channel == KIND
                    && active.original.channel_alias.as_deref() == Some(alias)
                    && matches!(&ingress.transport, Transport::Channel { kind, alias: ingress_alias } if kind == KIND && ingress_alias == alias)
                    && route.0 == *agent
            }
        }
    }
}

struct ActiveControlPrompt {
    nonce: String,
    pending: PendingControl,
    route: (String, String),
    deadline: Instant,
    cancel: CancellationToken,
    handoff: Arc<OutboundHandoff>,
    delivered: bool,
}

impl ActiveControlPrompt {
    fn current(&self, nonce: &str, route: Option<&(String, String)>) -> bool {
        self.nonce == nonce
            && route == Some(&self.route)
            && Instant::now() < self.deadline
            && !self.cancel.is_cancelled()
            && !self.pending.is_closed()
    }
}

struct Active {
    trusted_peer: Option<TrustedPeerProof>,
    trusted_lifetime: Option<CancellationToken>,
    control_prompt: Option<ActiveControlPrompt>,
    draft: Option<ActiveDraft>,
    media: Option<ActiveMedia>,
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
    voice_preparation: Option<DropGuard>,
}
impl Active {
    fn control_eligible(&self) -> bool {
        self.trusted_peer.is_none()
            && self.bound
            && self.media.is_none()
            && (self.reply_unspent()
                || self.draft.as_ref().is_some_and(|draft| {
                    !draft.closed
                        && !draft
                            .cancel
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled)
                }))
    }

    /// A released invisible draft retains its original cancellation token.
    fn reply_unspent(&self) -> bool {
        !self.sent
            && self.draft.as_ref().is_none_or(|draft| {
                !draft
                    .cancel
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
            })
    }

    /// The exact create was proven not visible. Keep a closed draft marker to
    /// prohibit a second create, but release the single ordinary final receipt.
    fn release_invisible_draft(&mut self) {
        if let Some(draft) = self.draft.as_mut() {
            draft.closed = true;
            draft.pending = None;
        }
        self.sent = false;
        self.claimed = false;
        self.handed_off = false;
    }
}
/// A single wall-time high-water shared by the dedicated actor and the
/// optional locally prepared live receive permit. Read the previous value
/// before sampling the wall clock; a competing sample forces a fresh read,
/// not a false regression from out-of-order scheduling.
#[derive(Default)]
struct SelectiveClock(AtomicU64);
impl SelectiveClock {
    fn now(&self) -> Result<u64> {
        self.sample(unix_now)
    }

    fn sample(&self, sample: impl Fn() -> Result<u64>) -> Result<u64> {
        loop {
            let previous = self.0.load(Ordering::Acquire);
            let now = sample()?;
            ensure!(
                now != 0 && now >= previous,
                "account receive clock regressed"
            );
            if self
                .0
                .compare_exchange(previous, now, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(now);
            }
        }
    }
}

struct SelectiveGrant {
    proactive_text: bool,
    authority: Authority,
    grant_secs: u64,
    stop: CancellationToken,
}
impl Drop for SelectiveGrant {
    fn drop(&mut self) {
        self.stop.cancel();
    }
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
    #[cfg(feature = "channel-speech-to-speech")]
    transcript: Arc<TranscriptSlot>,
    #[cfg(feature = "channel-speech-to-speech")]
    transcript_authority: Option<(Authority, u64)>,
    #[cfg(feature = "channel-speech-to-speech")]
    auto_summary_authority: Option<(Authority, u64)>,
    // Dropped after the gate/connection, keeping receipt ownership until close.
    _database_lease: DatabaseLease,
    enrollment: AccountEnrollment,
    alias: String,
    identity_ticket: Option<u128>,
    trusted_peer_batch_started: bool,
    trusted_peer_pending: HashMap<u64, u128>,
    trusted_peers: Arc<HashMap<u64, TrustedPeerProof>>,
    document_permission: Option<bool>,
    document_permission_revision: u64,
    document_permission_stop: CancellationToken,
    sticker_permission: Option<bool>,
    sticker_permission_revision: u64,
    sticker_permission_stop: CancellationToken,
    voice_allowed: bool,
    voice_permission_revision: u64,
    voice_permission_stop: CancellationToken,
    // Wall time is an actor-owned fact of the exact consent revision.
    selective_grant: Option<SelectiveGrant>,
    proactive_ready: tokio::sync::watch::Sender<bool>,
    selective_clock: Arc<SelectiveClock>,
    pending: HashMap<String, Pending>,
    active: HashMap<String, Active>,
    route: Option<(String, String)>,
    native_registered: bool,
    typing_intent: Option<TypingIntent>,
    typing_claimed: Option<Authority>,
    // Explicit local denial invalidates presented tickets even if Chat is
    // already disabled and the generic gate's consent revision is unchanged.
    native_consent_revision: u64,
    // The last Chat/proactive decision; Voice-only changes must not
    // invalidate an already queued ordinary proactive send.
    chat_consent_revision: u64,
    pending_native_call: Option<CallOffer>,
    approved_native_call: Option<NativeCallLease>,
    pending_native_outgoing: Option<OutgoingOffer>,
    approved_native_outgoing: Option<NativeOutgoingCreateLease>,
    seen_native_calls: HashSet<(i32, i64)>,
}
impl State {
    fn prepare_pending_message(
        &mut self,
        window: SelectiveReceiveWindow,
        meta: MessageMeta,
        body: String,
        deadline: Instant,
        media: Option<PendingMedia>,
    ) -> Result<ChannelMessage> {
        let captured = window.authority;
        ensure!(
            self.pending.len() + self.active.len() < CAPACITY,
            "account ingress capacity"
        );
        let id = uuid::Uuid::new_v4().to_string();
        ensure!(
            !self.pending.contains_key(&id) && !self.active.contains_key(&id),
            "account receipt collision"
        );
        let mut msg = ChannelMessage::new(
            id.clone(),
            meta.sender_id.to_string(),
            meta.chat_id.get().to_string(),
            body,
            KIND,
            meta.sent_at_secs,
        );
        msg.channel_alias = Some(self.alias.clone());
        msg.platform_sender_id = Some(meta.sender_id.to_string());
        if let Some(group) = window.selected_group() {
            msg.reply_target = group.target.reply_target();
            msg.thread_ts = group.target.topic().map(|topic| topic.id().to_string());
            msg.conversation_scope = ChannelConversationScope::ReplyTarget;
            msg.explicitly_addressed = true;
        }
        self.pending.insert(
            id,
            Pending {
                trusted_peer: window.trusted_peer,
                media,
                captured,
                meta,
                original: msg.clone(),
                deadline,
            },
        );
        Ok(msg)
    }

    fn clear_voice_transcript(&mut self) {
        #[cfg(feature = "channel-speech-to-speech")]
        {
            self.transcript_authority = None;
            self.auto_summary_authority = None;
            self.transcript.clear_all();
        }
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn clear_viewer_transcript(&mut self) {
        self.transcript_authority = None;
        self.transcript.set_enabled(false);
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn auto_summary_allowed(&self) -> bool {
        self.auto_summary_authority
            .is_some_and(|(authority, revision)| {
                self.native_registered
                    && self.route.is_some()
                    && revision == self.native_consent_revision
                    && self.selective_grant.as_ref().is_some_and(|grant| {
                        grant.authority == authority && !grant.stop.is_cancelled()
                    })
                    && self.gate.check_chat(authority).is_ok()
                    && self.gate.check_voice(authority).is_ok()
            })
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn auto_summary_current(&self, captured: Authority, grant: &Arc<AutoSummaryGrant>) -> bool {
        self.auto_summary_allowed()
            && self
                .auto_summary_authority
                .is_some_and(|(authority, _)| authority == captured)
            && self.transcript.auto_summary_current(grant)
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn transcript_current(&self) -> bool {
        self.transcript_authority
            .is_some_and(|(authority, revision)| {
                revision == self.native_consent_revision && self.gate.check_voice(authority).is_ok()
            })
    }

    fn accept_incoming_offer(
        &mut self,
        offer: CallOffer,
        actor_stop: CancellationToken,
    ) -> Result<()> {
        ensure!(
            self.pending_native_call == Some(offer),
            "account incoming call offer stale"
        );
        let lease = self
            .gate
            .reserve_incoming_call(
                offer.authority,
                self.enrollment.owner_id,
                offer.call_id,
                offer.unique_id,
            )
            .map_err(|_| anyhow::Error::msg("account incoming call acceptance denied"))?;
        self.pending_native_call = None;
        self.approved_native_call = Some(NativeCallLease {
            lease,
            actor_stop,
            deadline: offer.deadline,
            #[cfg(feature = "channel-speech-to-speech")]
            media_claimed: AtomicBool::new(false),
        });
        Ok(())
    }

    fn proactive_current(&self, captured: Authority, revision: u64) -> bool {
        self.native_registered
            && self.route.is_some()
            && self.chat_consent_revision == revision
            && self.gate.check_chat(captured).is_ok()
            && self.selective_grant.as_ref().is_some_and(|grant| {
                grant.proactive_text && grant.authority == captured && !grant.stop.is_cancelled()
            })
    }

    fn publish_proactive_readiness(&self) {
        let ready = self.selective_grant.as_ref().is_some_and(|grant| {
            self.proactive_current(grant.authority, self.chat_consent_revision)
        });
        self.proactive_ready.send_replace(ready);
    }

    fn grant_identity(&self) -> Option<(Authority, u64)> {
        self.selective_grant
            .as_ref()
            .map(|grant| (grant.authority, grant.grant_secs))
    }
    fn set_document_permission(&mut self, permission: Option<bool>) -> Result<()> {
        if self.document_permission != permission {
            self.document_permission_stop.cancel();
            self.document_permission_revision = self
                .document_permission_revision
                .checked_add(1)
                .ok_or_else(|| {
                    anyhow::Error::msg("account document permission revision exhausted")
                })?;
            self.document_permission = permission;
            self.document_permission_stop = CancellationToken::new();
        }
        Ok(())
    }
    fn set_sticker_permission(&mut self, permission: Option<bool>) -> Result<()> {
        if self.sticker_permission != permission {
            self.sticker_permission_stop.cancel();
            self.sticker_permission_revision = self
                .sticker_permission_revision
                .checked_add(1)
                .ok_or_else(|| {
                    anyhow::Error::msg("account sticker permission revision exhausted")
                })?;
            self.sticker_permission = permission;
            self.sticker_permission_stop = CancellationToken::new();
        }
        Ok(())
    }
    fn set_voice_permission(&mut self, allowed: bool) -> Result<()> {
        if self.voice_allowed != allowed {
            self.voice_permission_stop.cancel();
            self.voice_permission_revision = self
                .voice_permission_revision
                .checked_add(1)
                .ok_or_else(|| anyhow::Error::msg("account voice permission revision exhausted"))?;
            self.voice_allowed = allowed;
            self.voice_permission_stop = CancellationToken::new();
            if !allowed {
                for active in self.active.values_mut() {
                    drop(active.voice_preparation.take());
                }
            }
        }
        Ok(())
    }
    fn check_media_permission(&self, permission: Option<MediaPermission>) -> bool {
        match permission {
            None => true,
            Some(MediaPermission::Document(revision)) => {
                self.document_permission == Some(true)
                    && self.document_permission_revision == revision
            }
            Some(MediaPermission::Sticker(revision)) => {
                self.sticker_permission == Some(true)
                    && self.sticker_permission_revision == revision
            }
            Some(MediaPermission::Voice(revision)) => {
                self.voice_allowed && self.voice_permission_revision == revision
            }
        }
    }
    fn selective_now(&mut self) -> Result<u64> {
        match self.selective_clock.now() {
            Ok(now) => Ok(now),
            Err(_) => {
                self.selective_grant = None;
                self.identity_ticket = None;
                self.clear_voice_transcript();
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
        #[cfg(feature = "channel-speech-to-speech")]
        ensure!(
            window.live_projection.as_ref().is_none_or(|proof| {
                proof.is_current() && Arc::ptr_eq(&proof.clock, &self.selective_clock)
            }),
            "account live projection revoked"
        );
        ensure!(
            Instant::now() < window.deadline
                && window
                    .grant_stop
                    .as_ref()
                    .is_none_or(|stop| !stop.is_cancelled())
                && window.enrollment == self.enrollment
                && self.grant_identity() == Some((window.authority, window.grant_secs))
                && self.gate.check_chat(window.authority).is_ok()
                && window
                    .live_call
                    .is_none_or(|call| self.gate.call_is_current(call)),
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
        let (chat_id, sender_id) = window.selected_peer()?;
        let meta = MessageMeta {
            chat_id,
            sender_id,
            message_id,
            sent_at_secs,
            ordinary_private_human: window.selected_group().is_none(),
            safe_unforwarded_non_ephemeral: true,
        };
        match &window.trusted_peer {
            Some(peer) => self
                .gate
                .check_trusted_text_meta(window.authority, &meta, now, peer),
            None => self.gate.check_text_meta(window.authority, &meta, now),
        }
        .map_err(|_| anyhow::Error::msg("account selective metadata denied"))?;
        Ok(())
    }
    fn apply_consent(&mut self, chat: bool, voice: bool, proactive_text: bool) -> Result<()> {
        self.clear_voice_transcript();
        self.clear_captures();
        let now = self.selective_now()?;
        self.gate
            .set_consent(chat, voice)
            .map_err(|_| anyhow::Error::msg("account consent denied"))?;
        self.chat_consent_revision = self.native_consent_revision;
        if chat {
            let authority = self
                .gate
                .capture()
                .map_err(|_| anyhow::Error::msg("account authority denied"))?;
            let grant_secs = self
                .grant_identity()
                .filter(|(previous, _)| *previous == authority)
                .map_or(now, |(_, previous)| previous);
            self.selective_grant = Some(SelectiveGrant {
                proactive_text,
                authority,
                grant_secs,
                stop: CancellationToken::new(),
            });
        } else {
            self.selective_grant = None;
        }
        self.publish_proactive_readiness();
        Ok(())
    }
    fn apply_voice_consent(&mut self, voice: bool) -> Result<()> {
        self.selective_now()?;
        self.clear_voice_transcript();
        self.clear_voice_captures();
        self.gate
            .set_voice_consent(voice)
            .map_err(|_| anyhow::Error::msg("account consent denied"))
    }
    fn media_current(&self, key: &MediaKey, epoch: NativeIdentityEpoch, stage: MediaStage) -> bool {
        !key.expired()
            && self.gate.same_identity_epoch(epoch.0)
            && self.gate.check_chat(key.captured).is_ok()
            && self.active.get(&key.id).is_some_and(|a| {
                a.bound
                    && !a.sent
                    && a.captured == key.captured
                    && a.media.as_ref().is_some_and(|m| {
                        m.members.iter().any(|member| {
                            member.message_id == key.member_id
                                && member.descriptor == key.descriptor
                                && member.stage == stage
                        })
                    })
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
            .and_then(|m| {
                m.members
                    .iter_mut()
                    .find(|member| member.message_id == key.member_id)
            })
            .ok_or_else(|| anyhow::Error::msg("account media receipt absent"))?;
        media.stage = to;
        Ok(())
    }
    fn expire(&mut self, now: Instant) {
        #[cfg(feature = "channel-speech-to-speech")]
        self.transcript.prune_expired();
        if self
            .pending_native_call
            .is_some_and(|offer| now >= offer.deadline)
        {
            self.pending_native_call = None;
        }
        if self
            .approved_native_call
            .as_ref()
            .is_some_and(|lease| now >= lease.deadline)
            && let Some(lease) = self.approved_native_call.take()
        {
            self.gate.stop_call(lease.lease.token());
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
            && let Some(lease) = self.approved_native_outgoing.take()
        {
            self.gate.stop_call(lease.lease.token());
        }
        self.pending.retain(|_, p| now < p.deadline);
        self.active.retain(|_, a| {
            let current = now < a.deadline;
            if !current && let Some(lifetime) = &a.trusted_lifetime {
                lifetime.cancel();
            }
            current
        });
        for active in self.active.values_mut() {
            if active
                .control_prompt
                .as_ref()
                .is_some_and(|prompt| !prompt.current(&prompt.nonce, self.route.as_ref()))
            {
                active.control_prompt = None;
            }
        }
    }
    fn clear_trusted_peers(&mut self) {
        self.trusted_peer_pending.clear();
        for proof in self.trusted_peers.values() {
            proof.stop.cancel();
        }
        self.trusted_peers = Arc::new(HashMap::new());
    }

    fn clear_voice_captures(&mut self) {
        self.pending_native_outgoing = None;
        if let Some(lease) = self.approved_native_outgoing.take() {
            self.gate.stop_call(lease.lease.token());
        }
        self.pending_native_call = None;
        if let Some(lease) = self.approved_native_call.take() {
            self.gate.stop_call(lease.lease.token());
        }
    }

    fn clear_captures(&mut self) {
        self.clear_voice_captures();
        self.proactive_ready.send_replace(false);
        if let Some(grant) = &self.selective_grant {
            grant.stop.cancel();
        }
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
#[derive(Clone, Copy)]
enum ActorTimeoutPolicy {
    FailClosed,
    BeforeNativeHandoff,
    #[cfg(feature = "channel-speech-to-speech")]
    DurableNotice,
}

/// All state/SQLite operations execute on one bounded dedicated worker; no DB
/// operation runs on the async executor or holds a lock across await.
struct Worker {
    proactive_ready: tokio::sync::watch::Sender<bool>,
    tx: SyncSender<Work>,
    stop: CancellationToken,
    #[cfg(feature = "channel-speech-to-speech")]
    selective_clock: Arc<SelectiveClock>,
    #[cfg(feature = "channel-speech-to-speech")]
    transcript: Arc<TranscriptSlot>,
    done: Mutex<CloseState>,
}
impl Worker {
    async fn start(enrollment: AccountEnrollment, alias: String, db: PathBuf) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Work>(CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let stop = CancellationToken::new();
        let worker_stop = stop.clone();
        #[cfg(feature = "channel-speech-to-speech")]
        let transcript = TranscriptSlot::new(stop.clone());
        #[cfg(feature = "channel-speech-to-speech")]
        let actor_transcript = transcript.clone();
        let (proactive_ready, _) = tokio::sync::watch::channel(false);
        let actor_proactive_ready = proactive_ready.clone();
        let selective_clock = Arc::new(SelectiveClock::default());
        let actor_clock = selective_clock.clone();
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
                        #[cfg(feature = "channel-speech-to-speech")]
                        transcript: actor_transcript,
                        #[cfg(feature = "channel-speech-to-speech")]
                        transcript_authority: None,
                        #[cfg(feature = "channel-speech-to-speech")]
                        auto_summary_authority: None,
                        _database_lease: lease,
                        enrollment,
                        alias,
                        identity_ticket: None,
                        trusted_peer_batch_started: false,
                        trusted_peer_pending: HashMap::new(),
                        trusted_peers: Arc::new(HashMap::new()),
                        document_permission: None,
                        document_permission_revision: 0,
                        document_permission_stop: CancellationToken::new(),
                        sticker_permission: None,
                        sticker_permission_revision: 0,
                        sticker_permission_stop: CancellationToken::new(),
                        voice_allowed: false,
                        voice_permission_revision: 0,
                        voice_permission_stop: CancellationToken::new(),
                        selective_grant: None,
                        proactive_ready: actor_proactive_ready,
                        selective_clock: actor_clock,
                        pending: HashMap::new(),
                        active: HashMap::new(),
                        route: None,
                        native_registered: false,
                        typing_intent: None,
                        typing_claimed: None,
                        native_consent_revision: 0,
                        chat_consent_revision: 0,
                        pending_native_call: None,
                        approved_native_call: None,
                        pending_native_outgoing: None,
                        approved_native_outgoing: None,
                        seen_native_calls: HashSet::new(),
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
                state.clear_voice_transcript();
                drop(state);
                let _ = done_tx.send(());
            })?;
        let worker = Self {
            proactive_ready,
            tx,
            stop,
            #[cfg(feature = "channel-speech-to-speech")]
            selective_clock,
            #[cfg(feature = "channel-speech-to-speech")]
            transcript,
            done: Mutex::new(CloseState::Waiting(done_rx)),
        };
        tokio::time::timeout(COMMAND_TIMEOUT, ready_rx).await???;
        Ok(worker)
    }
    async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_with_timeout_policy(f, ActorTimeoutPolicy::FailClosed)
            .await
    }

    // Preparation or local receipt-only completion cannot perform external
    // I/O. A lost reply retires its move-only offer/authorization rather
    // than retrying or sealing an unrelated live call.
    async fn call_before_native_handoff<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_with_timeout_policy(f, ActorTimeoutPolicy::BeforeNativeHandoff)
            .await
    }

    #[cfg(feature = "channel-speech-to-speech")]
    async fn call_durable_notice<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_with_timeout_policy(f, ActorTimeoutPolicy::DurableNotice)
            .await
    }

    async fn call_with_timeout_policy<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
        policy: ActorTimeoutPolicy,
    ) -> Result<T> {
        ensure!(!self.stop.is_cancelled(), "account worker closed");
        let (reply_tx, reply_rx) = oneshot::channel();
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let stop = self.stop.clone();
        // Only the durable notice needs to distinguish never-started from
        // possibly committed SQLite work. The actor and timeout race this
        // single start gate; the loser cannot run or cancel started work.
        #[cfg(feature = "channel-speech-to-speech")]
        let start_gate = matches!(policy, ActorTimeoutPolicy::DurableNotice)
            .then(|| Arc::new(AtomicBool::new(false)));
        #[cfg(not(feature = "channel-speech-to-speech"))]
        let start_gate: Option<Arc<AtomicBool>> = None;
        let actor_start_gate = start_gate.clone();
        self.tx
            .try_send(Box::new(move |state| {
                if stop.is_cancelled() || Instant::now() >= deadline || reply_tx.is_closed() {
                    return;
                }
                if actor_start_gate
                    .as_ref()
                    .is_some_and(|gate| gate.swap(true, Ordering::AcqRel))
                {
                    return;
                }
                let _ = reply_tx.send(f(state));
            }))
            .map_err(|_| anyhow::Error::msg("account worker unavailable"))?;
        match tokio::time::timeout(COMMAND_TIMEOUT, reply_rx).await {
            Ok(Ok(result)) => result,
            _ if matches!(policy, ActorTimeoutPolicy::BeforeNativeHandoff)
                || start_gate
                    .as_ref()
                    .is_some_and(|gate| !gate.swap(true, Ordering::AcqRel)) =>
            {
                Err(anyhow::Error::msg("account native preparation unavailable"))
            }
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
        #[cfg(feature = "channel-speech-to-speech")]
        self.transcript.clear_all();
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
        #[cfg(feature = "channel-speech-to-speech")]
        self.transcript.clear_all();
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
    media_tx: async_mpsc::Sender<DeferredMediaOffer>,
    media_rx: Mutex<Option<async_mpsc::Receiver<DeferredMediaOffer>>>,
    voice_tts: Option<LiveVoiceTts>,
    stream_mode: StreamMode,
    listener_cancel: std::sync::Mutex<Option<CancellationToken>>,
    typing_pending: AtomicBool,
    reaction_tx: async_mpsc::Sender<NativeReactionOffer>,
    reaction_rx: Mutex<Option<async_mpsc::Receiver<NativeReactionOffer>>>,
}
impl TelegramAccountChannel {
    async fn send_owner_text(
        &self,
        agent: Option<&str>,
        message: &SendMessage,
        authority: Option<ProtectedSopGateHandoff>,
    ) -> Result<()> {
        ensure!(
            message.recipient == self.owner_chat_id.to_string()
                && message.subject.is_none()
                && message.thread_ts.is_none()
                && message.in_reply_to.is_none()
                && message.merged_in_reply_to.is_empty()
                && message.references.is_empty()
                && message.routed_peer.is_none()
                && message.attachments.is_empty()
                && !message.force_voice
                && !message.error_notice
                && !message.content.trim().is_empty()
                && message.content.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account standalone text denied"
        );
        let agent = agent.map(str::to_owned);
        let text = message.content.clone();
        let cancel = message.cancellation_token.clone();
        let (completion, receipt) = oneshot::channel();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let offer_cancel = cancel.clone();
        let outbound = self.outgoing_tx.clone();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                let captured = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow::Error::msg("account identity unverified"))?;
                let revision = s.chat_consent_revision;
                ensure!(
                    s.proactive_current(captured, revision)
                        && agent.as_ref().is_none_or(|agent| s
                            .route
                            .as_ref()
                            .is_some_and(|(owner, _)| owner == agent))
                        && !offer_cancel
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled)
                        && !completion.is_closed(),
                    "account proactive text authority denied"
                );
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff,
                        purpose: OutboundPurpose::OwnerProactive(revision, authority),
                        captured,
                        text,
                        media: None,
                        permission: None,
                        voice_config: None,
                        cancel: offer_cancel,
                        deadline: Instant::now() + COMMAND_TIMEOUT,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account outbound queue unavailable"))?;
                Ok(())
            })
            .await;
        if let Err(error) = enqueued {
            if !handoff.retire_unoffered(true) {
                self.worker.stop.cancel();
                anyhow::bail!("account send outcome unknown");
            }
            return Err(error);
        }
        self.wait_outbound(receipt, cancel, handoff, COMMAND_TIMEOUT)
            .await
    }
    /// One generation-scoped readiness wait, no notice replay or polling.
    pub(crate) async fn wait_protected_gate_ready(&self, cancel: &CancellationToken) -> bool {
        let mut readiness = self.worker.proactive_ready.subscribe();
        loop {
            if cancel.is_cancelled() || self.worker.stop.is_cancelled() {
                return false;
            }
            if *readiness.borrow_and_update() {
                return true;
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return false,
                () = self.worker.stop.cancelled() => return false,
                result = readiness.changed() => if result.is_err() { return false; },
            }
        }
    }

    pub async fn open(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_tts(alias, enrollment, db, None).await
    }

    /// Native capabilities are inherent to the verified private account actor.
    /// Only the exact owning agent's resolved TTS manager is optional.
    pub async fn open_with_tts(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        voice_tts: Option<(String, zeroclaw_config::live::LiveConfigHandle)>,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        Self::open_with_tts_and_stream_mode(alias, enrollment, db, voice_tts, StreamMode::Off).await
    }

    pub async fn open_with_tts_and_stream_mode(
        alias: String,
        enrollment: AccountEnrollment,
        db: PathBuf,
        voice_tts: Option<(String, zeroclaw_config::live::LiveConfigHandle)>,
        stream_mode: StreamMode,
    ) -> Result<(Self, async_mpsc::Receiver<OutboundText>)> {
        ensure!(
            stream_mode != StreamMode::MultiMessage,
            "account multi-message streaming unsupported"
        );
        zeroclaw_config::helpers::validate_alias_key(&alias)
            .map_err(|_| anyhow::Error::msg("invalid account alias"))?;
        let worker = Worker::start(enrollment, alias.clone(), db).await?;
        let (incoming_tx, incoming_rx) = async_mpsc::channel(CAPACITY);
        let (outgoing_tx, outgoing_rx) = async_mpsc::channel(CAPACITY);
        let (reaction_tx, reaction_rx) = async_mpsc::channel(1);
        let (media_tx, media_rx) = async_mpsc::channel(CAPACITY);
        Ok((
            Self {
                alias,
                owner_chat_id: enrollment.owner_chat_id,
                worker,
                incoming_tx,
                incoming_rx: Mutex::new(Some(incoming_rx)),
                outgoing_tx,
                media_tx,
                media_rx: Mutex::new(Some(media_rx)),
                stream_mode,
                voice_tts: voice_tts.map(|(owner, live)| LiveVoiceTts {
                    owner,
                    enrollment,
                    live,
                }),
                listener_cancel: std::sync::Mutex::new(None),
                typing_pending: AtomicBool::new(false),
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
                            a.bound
                                && a.trusted_peer.is_none()
                                && !a.sent
                                && s.gate.check_chat(a.captured).is_ok()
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
                    if !s.active.get(&id).is_some_and(|a| {
                        a.bound
                            && a.trusted_peer.is_none()
                            && !a.sent
                            && a.captured == intent.captured
                    }) {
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

    pub fn outbound_voice_notes_enabled(&self) -> bool {
        self.voice_tts
            .as_ref()
            .is_some_and(|source| source.resolve(&self.alias).is_ok())
    }

    /// The exact managed peer's note privacy metadata is needed if an
    /// operator enables a selected TTS later, without restarting the host.
    pub fn tracks_voice_note_permission(&self) -> bool {
        self.voice_tts.is_some()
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
        #[cfg(feature = "channel-speech-to-speech")]
        self.worker.transcript.clear_all();
        self.worker.stop.cancel();
    }

    /// Explicit, process-local retention consent for this actor's exact
    /// current Voice grant. It applies only to a subsequently admitted call.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn set_voice_transcript_enabled(&self, enabled: bool) -> Result<()> {
        if !enabled {
            self.worker.transcript.set_enabled(false);
            return self
                .worker
                .call_before_native_handoff(|s| {
                    s.clear_viewer_transcript();
                    Ok(())
                })
                .await;
        }
        let request = CancellationToken::new();
        let mut guard = StopOnDrop::new(request.clone());
        let result = self
            .worker
            .call_before_native_handoff(move |s| {
                ensure!(
                    !request.is_cancelled(),
                    "account transcript request cancelled"
                );
                let authority = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow::Error::msg("account authority denied"))?;
                ensure!(
                    s.native_registered
                        && s.route.is_some()
                        && s.gate.check_voice(authority).is_ok(),
                    "account Voice transcript authority denied"
                );
                s.transcript_authority = Some((authority, s.native_consent_revision));
                s.transcript.enable_request(request);
                Ok(())
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }

    /// Install an independently protected recap route for subsequent calls.
    /// No automatic capture or send is authorized by a viewer toggle.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn set_auto_summary(&self, route: Option<AutoSummaryRoute>) -> Result<()> {
        if route.is_none() {
            self.worker
                .transcript
                .set_auto_summary(None, CancellationToken::new());
            return self
                .worker
                .call_before_native_handoff(|s| {
                    s.auto_summary_authority = None;
                    Ok(())
                })
                .await;
        }
        let request = CancellationToken::new();
        let mut guard = StopOnDrop::new(request.clone());
        let result = self
            .worker
            .call_before_native_handoff(move |s| {
                let route =
                    route.ok_or_else(|| anyhow::Error::msg("account recap route absent"))?;
                ensure!(
                    !request.is_cancelled()
                        && !route.provider_ref.trim().is_empty()
                        && route.provider_ref.len() <= 256
                        && !route.model.trim().is_empty()
                        && route.model.len() <= 256
                        && !route.consent_nonce.is_empty()
                        && route.consent_nonce.len() <= 256,
                    "account recap route invalid"
                );
                let authority = s
                    .gate
                    .capture()
                    .map_err(|_| anyhow::Error::msg("account recap authority denied"))?;
                ensure!(
                    s.native_registered
                        && s.route.is_some()
                        && s.gate.check_chat(authority).is_ok()
                        && s.gate.check_voice(authority).is_ok(),
                    "account recap authority denied"
                );
                ensure!(
                    s.transcript.set_auto_summary(Some(route), request),
                    "account recap proof denied"
                );
                s.auto_summary_authority = Some((authority, s.native_consent_revision));
                Ok(())
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }

    /// One bounded completion consumer belongs to this exact actor registration.
    #[cfg(feature = "channel-speech-to-speech")]
    pub fn take_auto_summary_receiver(&self) -> Result<async_mpsc::Receiver<AutoSummaryClaim>> {
        self.worker
            .transcript
            .take_auto_summary_receiver()
            .ok_or_else(|| anyhow::Error::msg("account recap receiver already claimed"))
    }

    /// Confirm a previously projected exact typed terminal. The call lease
    /// may already have stopped; its media-minted completion key is retained
    /// only until this fact or the native owner's explicit abort.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn confirm_native_call_terminal(&self, authority: NativeCallAuthority) -> Result<()> {
        self.worker
            .call_before_native_handoff(move |s| {
                if s.auto_summary_allowed() {
                    s.transcript.confirm_terminal(authority.0);
                } else {
                    s.transcript.abort_auto_summary(authority.0);
                }
                Ok(())
            })
            .await
    }

    #[cfg(feature = "channel-speech-to-speech")]
    pub fn native_recap_provider_ended(&self, authority: NativeCallAuthority) -> bool {
        self.worker.transcript.provider_ended(authority.0)
    }

    #[cfg(feature = "channel-speech-to-speech")]
    pub fn abort_native_call_recap(&self, authority: NativeCallAuthority) {
        self.worker.transcript.abort_auto_summary(authority.0);
    }

    /// Read capture and retention metadata without copying transcript contents.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn voice_transcript_capture_status(&self) -> Result<VoiceTranscriptCaptureStatus> {
        let mut status = self
            .worker
            .call_before_native_handoff(|s| {
                if !s.transcript_current() {
                    s.clear_viewer_transcript();
                }
                Ok(s.transcript.capture_status())
            })
            .await?;
        if !self.worker.transcript.is_enabled() {
            return Ok(VoiceTranscriptCaptureStatus::default());
        }
        if status
            .last_call_id
            .as_ref()
            .is_some_and(|id| !self.worker.transcript.still_current(id))
        {
            status.last_call_id = None;
        }
        Ok(status)
    }

    /// Read the last sealed snapshot only under current actor authority.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn voice_transcript_status(&self) -> Result<VoiceTranscriptStatus> {
        let mut status = self
            .worker
            .call_before_native_handoff(|s| {
                if !s.transcript_current() {
                    s.clear_viewer_transcript();
                }
                Ok(s.transcript.status())
            })
            .await?;
        if !self.worker.transcript.is_enabled() {
            status.enabled = false;
        }
        if !status.enabled
            || status
                .last
                .as_ref()
                .is_some_and(|snapshot| !self.worker.transcript.still_current(&snapshot.call_id))
        {
            status.last = None;
            status.expires_in_secs = 0;
        }
        Ok(status)
    }

    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn claim_voice_summary(
        &self,
        call_id: String,
        provider_ref: String,
        model: String,
    ) -> Result<VoiceSummaryClaim> {
        let claim = self
            .worker
            .call_before_native_handoff(move |s| {
                ensure!(
                    s.transcript_current(),
                    "account Voice transcript authority denied"
                );
                s.transcript
                    .claim_summary(&call_id, provider_ref, model)
                    .ok_or_else(|| anyhow::Error::msg("account transcript summary unavailable"))
            })
            .await?;
        ensure!(
            !claim.cancellation().is_cancelled()
                && self
                    .worker
                    .transcript
                    .still_current(&claim.snapshot().call_id),
            "account transcript summary stale"
        );
        Ok(claim)
    }

    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn complete_voice_summary(
        &self,
        claim: VoiceSummaryClaim,
        text: String,
    ) -> Result<VoiceTranscriptStatus> {
        let call_id = claim.snapshot().call_id.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                ensure!(
                    s.transcript_current() && s.transcript.complete_summary(claim, text),
                    "account transcript summary stale"
                );
                Ok(())
            })
            .await?;
        let status = self.voice_transcript_status().await?;
        ensure!(
            status
                .last
                .as_ref()
                .is_some_and(|last| last.call_id == call_id),
            "account transcript summary stale"
        );
        Ok(status)
    }

    /// Start a fresh authorization epoch and mint one-use verification ticket.
    /// The transport owns actual getMe/user/chat request tickets and privacy
    /// projections; it may not report unverified results through this seam.
    pub async fn begin_authorization(&self) -> Result<IdentityTicket> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.clear_voice_transcript();
                s.gate
                    .begin_auth()
                    .map_err(|_| anyhow::Error::msg("account auth closed"))?;
                s.clear_captures();
                s.clear_trusted_peers();
                s.trusted_peer_batch_started = false;
                s.selective_grant = None;
                let ticket = uuid::Uuid::new_v4().as_u128();
                s.identity_ticket = Some(ticket);
                s.set_document_permission(None)?;
                s.set_sticker_permission(None)?;
                s.set_voice_permission(false)?;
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
        self.verify_native_identity_with_document_permission(ticket, identity, None)
            .await
    }

    /// Only exact native GetChat metadata from the same verification batch
    /// may establish a positive document permission.
    pub async fn verify_native_identity_with_document_permission(
        &self,
        ticket: IdentityTicket,
        identity: VerifiedIdentity,
        document_permission: Option<bool>,
    ) -> Result<NativeIdentityEpoch> {
        self.verify_native_identity_with_media_permissions(
            ticket,
            identity,
            document_permission,
            None,
        )
        .await
    }

    pub async fn verify_native_identity_with_media_permissions(
        &self,
        ticket: IdentityTicket,
        identity: VerifiedIdentity,
        document_permission: Option<bool>,
        sticker_permission: Option<bool>,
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
                s.set_document_permission(document_permission)?;
                s.set_sticker_permission(sticker_permission)?;
                s.gate
                    .capture()
                    .map(NativeIdentityEpoch)
                    .map_err(|_| anyhow::Error::msg("account identity denied"))
            })
            .await
    }
    /// Snapshot the explicitly configured additional peers once per identity
    /// epoch. A direct host without a live config remains owner-only.
    pub async fn begin_native_trusted_peer_verification(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<Vec<NativeTrustedPeerTicket>> {
        let Some(source) = &self.voice_tts else {
            return Ok(Vec::new());
        };
        let live = source.live.clone();
        let (ids, revision) = {
            let config = live.read();
            let profile = config.telegram_account_web_profile(&self.alias, &source.owner)?;
            ensure!(
                profile.account_generation == source.enrollment.account_generation
                    && profile.self_id == source.enrollment.self_id
                    && config.telegram_account_bound_peer(&self.alias)?
                        == Some(source.enrollment.owner_id),
                "account trusted peer enrollment mismatch"
            );
            (
                config.telegram_account_trusted_dm_ids(&self.alias)?,
                config.revision(),
            )
        };
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0)
                        && !s.trusted_peer_batch_started
                        && live.revision() == revision,
                    "account trusted peer verification stale"
                );
                s.trusted_peer_batch_started = true;
                let mut tickets = Vec::new();
                for user_id in ids.into_iter().filter(|id| *id != s.enrollment.owner_id) {
                    let nonce = uuid::Uuid::new_v4().as_u128();
                    s.trusted_peer_pending.insert(user_id, nonce);
                    tickets.push(NativeTrustedPeerTicket {
                        user_id,
                        nonce,
                        identity,
                        live: live.clone(),
                        revision,
                    });
                }
                Ok(tickets)
            })
            .await
    }

    /// Accept only the exact configured candidate ticket after native metadata
    /// verification. This does not change the protected owner or grant Voice.
    pub async fn verify_native_trusted_peer(
        &self,
        ticket: NativeTrustedPeerTicket,
        user_id: u64,
        chat_id: u64,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.trusted_peer_pending.remove(&ticket.user_id) == Some(ticket.nonce)
                        && ticket.user_id == user_id
                        && user_id == chat_id
                        && s.gate.same_identity_epoch(ticket.identity.0)
                        && ticket.current(),
                    "account trusted peer verification denied"
                );
                let verified_secs = s.selective_now()?;
                Arc::make_mut(&mut s.trusted_peers).insert(
                    user_id,
                    TrustedPeerProof {
                        user_id,
                        identity: ticket.identity,
                        live: ticket.live,
                        revision: ticket.revision,
                        verified_secs,
                        group: None,
                        stop: CancellationToken::new(),
                    },
                );
                Ok(())
            })
            .await
    }

    /// Snapshot the exact addressed group candidate before native metadata
    /// reads. Extend its deadline only from the original receive timestamp.
    pub fn begin_native_group_verification(
        &self,
        mut window: SelectiveReceiveWindow,
        anchor: AccountGroupAnchor,
    ) -> Result<NativeTrustedGroupTicket> {
        ensure!(
            window.live_call.is_none() && window.trusted_peer.is_none(),
            "group window denied"
        );
        let source = self
            .voice_tts
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("group configuration absent"))?;
        let live = source.live.clone();
        let revision = {
            let config = live.read();
            let profile = config.telegram_account_web_profile(&self.alias, &source.owner)?;
            ensure!(
                profile.enabled
                    && profile.account_generation == source.enrollment.account_generation
                    && profile.self_id == source.enrollment.self_id
                    && config.telegram_account_bound_peer(&self.alias)?
                        == Some(source.enrollment.owner_id)
                    && config.telegram_account_trusted_group_allows(
                        &self.alias,
                        anchor.target.chat_id().get(),
                        anchor.target.topic().map(AccountGroupTopic::id),
                        anchor.sender_id,
                    )?,
                "group scope denied"
            );
            config.revision()
        };
        ensure!(
            window.group_scope_revision == Some(revision),
            "group policy changed during receive"
        );
        let initial_deadline = window.deadline;
        self.worker.call_native(initial_deadline, move |s| {
            let now = s.check_selective_window(&window)?;
            ensure!(
                live.revision() == revision
                    && s.route.is_some()
                    && anchor.sent_at_secs > window.grant_secs
                    && anchor.sent_at_secs <= now
                    && now - anchor.sent_at_secs <= MAX_EVENT_AGE_SECS
                    && (1..=(1u64 << 53) - 1).contains(&anchor.message_id),
                "group candidate denied"
            );
            window.deadline = window
                .received
                .checked_add(TTL)
                .ok_or_else(|| anyhow::Error::msg("group candidate deadline overflow"))?;
            Ok(NativeTrustedGroupTicket {
                window,
                anchor,
                live,
                revision,
            })
        })
    }

    /// Native transport has consumed correlated verification replies and
    /// checked the exact reread header. No body is admitted by this operation.
    pub fn finish_native_group_verification(
        &self,
        ticket: NativeTrustedGroupTicket,
        kind: AccountGroupKind,
        membership_verified_at: Instant,
    ) -> Result<SelectiveTextReceipt> {
        let mut window = ticket.window;
        let anchor = ticket.anchor;
        self.worker.call_native(window.deadline, move |s| {
            let verified_secs = s.check_selective_window(&window)?;
            ensure!(
                ticket.live.revision() == ticket.revision
                    && (match kind {
                        AccountGroupKind::Basic(id) =>
                            ChatId::from_private(id).is_some() && anchor.target.topic().is_none(),
                        AccountGroupKind::Super(id) => ChatId::from_private(id).is_some(),
                    })
                    && Instant::now()
                        .checked_duration_since(membership_verified_at)
                        .is_some_and(|age| age < COMMAND_TIMEOUT),
                "group scope or membership proof stale"
            );
            window.trusted_peer = Some(TrustedPeerProof {
                user_id: anchor.sender_id,
                identity: NativeIdentityEpoch(window.authority),
                live: ticket.live,
                revision: ticket.revision,
                verified_secs,
                group: Some(VerifiedGroupText {
                    anchor,
                    kind,
                    verified_at: membership_verified_at,
                }),
                stop: CancellationToken::new(),
            });
            s.check_selective_meta(&window, anchor.message_id, anchor.sent_at_secs)?;
            Ok(SelectiveTextReceipt {
                window,
                message_id: anchor.message_id,
                sent_at_secs: anchor.sent_at_secs,
            })
        })
    }

    /// Retire only captured/admitted turns whose native group identity
    /// was restricted, or whose original message was permanently deleted.
    pub fn retire_native_trusted_group(
        &self,
        identity: NativeIdentityEpoch,
        chat_id: ChatId,
    ) -> Result<()> {
        self.retire_group_turns(identity, move |group| {
            group.anchor.target.chat_id() == chat_id
        })
    }

    pub fn retire_native_group_kind(
        &self,
        identity: NativeIdentityEpoch,
        kind: AccountGroupKind,
        forum: Option<bool>,
        denied: bool,
    ) -> Result<()> {
        self.retire_group_turns(identity, move |group| {
            group.kind == kind
                && (denied
                    || forum.is_some_and(|forum| {
                        matches!(
                            group.anchor.target.topic(),
                            Some(AccountGroupTopic::Forum(_))
                        ) != forum
                    }))
        })
    }

    pub fn retire_deleted_group_messages(
        &self,
        identity: NativeIdentityEpoch,
        chat_id: ChatId,
        message_ids: Vec<u64>,
    ) -> Result<()> {
        self.retire_group_turns(identity, move |group| {
            group.anchor.target.chat_id() == chat_id
                && message_ids.contains(&group.anchor.message_id)
        })
    }

    fn retire_group_turns(
        &self,
        identity: NativeIdentityEpoch,
        matches_group: impl Fn(VerifiedGroupText) -> bool + Send + 'static,
    ) -> Result<()> {
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        self.worker.call_native(deadline, move |s| {
            ensure!(
                s.gate.same_identity_epoch(identity.0),
                "group retirement stale"
            );
            let matches = |peer: &TrustedPeerProof| peer.group.is_some_and(&matches_group);
            s.pending.retain(|_, pending| {
                let denied = pending.trusted_peer.as_ref().is_some_and(&matches);
                if denied && let Some(peer) = &pending.trusted_peer {
                    peer.stop.cancel();
                }
                !denied
            });
            for active in s.active.values() {
                if let Some(peer) = active.trusted_peer.as_ref().filter(|peer| matches(peer)) {
                    peer.stop.cancel();
                    if let Some(lifetime) = &active.trusted_lifetime {
                        lifetime.cancel();
                    }
                }
            }
            Ok(())
        })
    }

    /// Restrictive evidence retires the candidate and any issued proof; the
    /// same identity epoch cannot silently grant it again.
    pub async fn retire_native_trusted_peer(
        &self,
        identity: NativeIdentityEpoch,
        user_id: u64,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "account trusted peer retirement stale"
                );
                s.trusted_peer_pending.remove(&user_id);
                if let Some(proof) = Arc::make_mut(&mut s.trusted_peers).remove(&user_id) {
                    proof.stop.cancel();
                }
                for active in s.active.values() {
                    if active.trusted_peer.as_ref().is_some_and(|peer| {
                        peer.group_anchor().is_none() && peer.user_id() == user_id
                    }) && let Some(lifetime) = &active.trusted_lifetime
                    {
                        lifetime.cancel();
                    }
                }
                Ok(())
            })
            .await
    }

    /// Exact native owner chat permission update; does not grant Chat.
    pub async fn update_native_document_permission(
        &self,
        identity: NativeIdentityEpoch,
        permission: Option<bool>,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "stale document permission"
                );
                s.set_document_permission(permission)?;
                Ok(())
            })
            .await
    }
    /// Commit the single verified peer's chat-permission snapshot together.
    /// Voice still needs the independently scoped owner privacy evidence.
    pub async fn update_native_chat_media_permissions(
        &self,
        identity: NativeIdentityEpoch,
        document: Option<bool>,
        sticker: Option<bool>,
        voice: Option<bool>,
        restricted: Option<bool>,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "stale chat media permission"
                );
                s.set_document_permission(document)?;
                s.set_sticker_permission(sticker)?;
                s.set_voice_permission(voice == Some(true) && restricted == Some(false))
            })
            .await
    }
    /// Only exact native peer evidence; both chat permission and owner privacy
    /// must be explicitly positive before any TTS request or upload.
    pub async fn update_native_voice_permissions(
        &self,
        identity: NativeIdentityEpoch,
        permission: Option<bool>,
        restricted: Option<bool>,
    ) -> Result<()> {
        self.worker
            .call(move |s| {
                ensure!(
                    s.gate.same_identity_epoch(identity.0),
                    "stale voice permission"
                );
                s.set_voice_permission(permission == Some(true) && restricted == Some(false))
            })
            .await
    }

    pub async fn invalidate_identity(&self) -> Result<()> {
        let mut guard = StopOnDrop::new(self.worker.stop.clone());
        let result = self
            .worker
            .call(|s| {
                s.clear_voice_transcript();
                s.identity_ticket = None;
                s.clear_trusted_peers();
                s.set_document_permission(None)?;
                s.set_sticker_permission(None)?;
                s.set_voice_permission(false)?;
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
                s.publish_proactive_readiness();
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
                    .map_err(|_| anyhow::Error::msg("account call authority denied"))?;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow::Error::msg("account Voice grant absent"))?;
                let deadline = Instant::now().checked_add(COMMAND_TIMEOUT).ok_or_else(|| {
                    anyhow::Error::msg("account call observation deadline overflow")
                })?;
                Ok(NativeCallObservation {
                    authority,
                    decision_revision: s.native_consent_revision,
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
        self.record_incoming_call(observed, peer, call_id, unique_id, false)
            .await
    }

    /// Trusted managed Voice policy: record and admit the exact offer in one actor operation.
    pub async fn admit_native_incoming_call(
        &self,
        observed: NativeCallObservation,
        peer: u64,
        call_id: i32,
        unique_id: i64,
    ) -> Result<bool> {
        self.record_incoming_call(observed, peer, call_id, unique_id, true)
            .await
    }

    async fn record_incoming_call(
        &self,
        observed: NativeCallObservation,
        peer: u64,
        call_id: i32,
        unique_id: i64,
        accept: bool,
    ) -> Result<bool> {
        let actor_stop = self.worker.stop.clone();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < observed.deadline
                        && observed.decision_revision == s.native_consent_revision
                        && peer == s.enrollment.owner_id
                        && call_id > 0
                        && unique_id != 0,
                    "account incoming call denied"
                );
                let authority = observed.authority;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow::Error::msg("account Voice grant absent"))?;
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
                    .ok_or_else(|| anyhow::Error::msg("account call deadline overflow"))?;
                let offer = CallOffer {
                    authority,
                    call_id,
                    unique_id,
                    deadline,
                };
                s.pending_native_call = Some(offer);
                if accept {
                    s.accept_incoming_offer(offer, actor_stop)?;
                }
                Ok(true)
            })
            .await
    }
    /// Present the one pending exact offer to trusted local acceptance UI.
    pub async fn prepare_native_incoming_call(&self) -> Result<Option<NativeIncomingCallOffer>> {
        self.worker
            .call_before_native_handoff(|s| {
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
        let actor_stop = self.worker.stop.clone();
        let mut guard = StopOnDrop::new(actor_stop.clone());
        let result = self
            .worker
            .call(move |s| {
                s.expire(Instant::now());
                s.accept_incoming_offer(offer.0, actor_stop)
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
                }) && let Some(lease) = s.approved_native_call.take()
                {
                    s.gate.stop_call(lease.lease.token());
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
                    .map_err(|_| anyhow::Error::msg("account identity unverified"))?;
                s.gate
                    .check_voice(authority)
                    .map_err(|_| anyhow::Error::msg("account Voice grant absent"))?;
                ensure!(
                    s.native_registered && s.route.is_some(),
                    "native outgoing route unbound"
                );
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
                        .ok_or_else(|| anyhow::Error::msg("outgoing approval deadline overflow"))?,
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
                    s.native_registered
                        && s.route.is_some()
                        && s.pending_native_outgoing == Some(offer.0),
                    "account outgoing approval stale"
                );
                s.pending_native_outgoing = None;
                let lease = s
                    .gate
                    .reserve_outgoing_create(offer.0.authority, s.enrollment.owner_id)
                    .map_err(|_| anyhow::Error::msg("account outgoing approval denied"))?;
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
                s.expire(Instant::now());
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
                if s.native_registered
                    && s.route.is_some()
                    && s.approved_native_outgoing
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
            .ok_or_else(|| anyhow::Error::msg("outgoing call binding deadline overflow"))?
            .min(offer.deadline)
            .min(transport_deadline);
        let actor_stop = self.worker.stop.clone();
        self.worker.call_native(deadline, move |s| {
            ensure!(
                Instant::now() < deadline
                    && s.native_registered
                    && s.route.is_some()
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
                .map_err(|_| anyhow::Error::msg("account outgoing call binding stale"))?;
            s.seen_native_calls.insert((local, unique));
            Ok(NativeCallLease {
                lease,
                actor_stop,
                deadline: offer.deadline,
                #[cfg(feature = "channel-speech-to-speech")]
                media_claimed: AtomicBool::new(false),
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
            .ok_or_else(|| anyhow::Error::msg("account call authority deadline overflow"))?;
        self.worker.call_native(deadline, move |s| {
            ensure!(
                s.gate.same_identity_epoch(identity.0) && s.gate.call_is_current(authority.0),
                "account native call authority denied"
            );
            Ok(())
        })
    }
    /// Dedicated native owner thread only. Check this actor's exact current
    /// call token before claiming the single local provider/media construction.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn claim_native_voice_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<Option<TranscriptPermit>> {
        let transcript = self.check_native_voice_media_now(lease, true)?;
        ensure!(
            !lease.media_claimed.swap(true, Ordering::AcqRel),
            "native voice lease already claimed"
        );
        ensure!(
            !lease.cancellation().is_cancelled() && Instant::now() < lease.deadline(),
            "native voice lease revoked"
        );
        Ok(transcript)
    }

    /// Revalidate the already allocated pair at the final provider start
    /// boundary. Never consumes a second media claim for this lease.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn recheck_native_voice_media_now(&self, lease: &NativeCallLease) -> Result<()> {
        ensure!(
            lease.media_claimed.load(Ordering::Acquire),
            "native voice media not claimed"
        );
        self.check_native_voice_media_now(lease, false).map(|_| ())
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn check_native_voice_media_now(
        &self,
        lease: &NativeCallLease,
        mint_transcript: bool,
    ) -> Result<Option<TranscriptPermit>> {
        let now = Instant::now();
        ensure!(
            now < lease.deadline() && !lease.cancellation().is_cancelled(),
            "native voice lease revoked"
        );
        let authority = lease.authority();
        let deadline = lease.deadline().min(
            now.checked_add(COMMAND_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("account media authority deadline overflow"))?,
        );
        let call_stop = lease.cancellation();
        let transcript = self.worker.call_native(deadline, move |s| {
            s.expire(Instant::now());
            ensure!(
                s.native_registered && s.route.is_some() && s.gate.call_is_current(authority.0),
                "native voice actor authority denied"
            );
            Ok(if mint_transcript {
                s.transcript.permit_for_call(
                    call_stop,
                    authority.0,
                    s.transcript_current(),
                    s.auto_summary_allowed(),
                )
            } else {
                None
            })
        })?;
        ensure!(
            !lease.cancellation().is_cancelled() && Instant::now() < lease.deadline(),
            "native voice lease revoked"
        );
        Ok(transcript)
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
            .call_before_native_handoff(move |s| {
                s.gate
                    .capture()
                    .map(|authority| NativeConsentTicket {
                        authority,
                        decision_revision: s.native_consent_revision,
                        voice,
                    })
                    .map_err(|_| anyhow::Error::msg("account identity unverified"))
            })
            .await
    }
    /// Read-only validation of a presented Voice decision. The web owner
    /// consumes its one-use local nonce; this neither grants nor changes consent.
    pub async fn native_voice_consent_ticket_current(
        &self,
        ticket: &NativeConsentTicket,
    ) -> Result<()> {
        let (authority, revision, voice) =
            (ticket.authority, ticket.decision_revision, ticket.voice);
        self.worker
            .call_before_native_handoff(move |s| {
                ensure!(
                    voice
                        && s.gate.capture().is_ok_and(|current| current == authority)
                        && s.native_consent_revision == revision,
                    "account native consent ticket stale"
                );
                Ok(())
            })
            .await
    }

    /// Atomically compare the ticket and grant Chat only. A canceled
    /// authority-changing command must fail closed, a definite stale ticket
    /// must not revoke an unrelated current identity.
    pub async fn grant_native_chat_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        self.grant_native_chat_consent_with_proactive(ticket, false)
            .await
    }
    pub async fn grant_native_chat_consent_with_proactive(
        &self,
        ticket: NativeConsentTicket,
        proactive_text: bool,
    ) -> Result<()> {
        self.grant_native_consent(ticket, false, proactive_text)
            .await
    }
    pub async fn grant_native_voice_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        self.grant_native_consent(ticket, true, false).await
    }
    async fn grant_native_consent(
        &self,
        ticket: NativeConsentTicket,
        voice: bool,
        proactive_text: bool,
    ) -> Result<()> {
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
                    s.clear_voice_transcript();
                    s.clear_captures();
                    s.gate
                        .invalidate()
                        .map_err(|_| anyhow::Error::msg("account authority closed"))?;
                    return Err(anyhow::Error::msg(
                        "account native consent revision exhausted",
                    ));
                };
                s.native_consent_revision = next;
                let (_, current_voice) = s.gate.consent_flags();
                if voice {
                    s.apply_voice_consent(true)
                } else {
                    s.apply_consent(true, current_voice, proactive_text)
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
                s.native_consent_revision =
                    s.native_consent_revision.checked_add(1).ok_or_else(|| {
                        anyhow::Error::msg("account native consent revision exhausted")
                    })?;
                let (_, current_voice) = s.gate.consent_flags();
                if voice {
                    s.apply_voice_consent(false)
                } else {
                    s.apply_consent(false, current_voice, false)
                }
            })
            .await;
        if result.is_ok() {
            guard.disarm();
        }
        result
    }
    /// A permanent deletion in the verified owner chat retires only matching
    /// incoming media and server-confirmed outgoing drafts.
    pub async fn retire_deleted_native_messages(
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
                    pending.media.as_ref().is_none_or(|media| {
                        !media.contains_deleted(pending.meta.message_id, &message_ids)
                    })
                });
                s.active.retain(|_, active| {
                    !active.media.as_ref().is_some_and(|media| {
                        media
                            .members
                            .iter()
                            .any(|member| message_ids.contains(&member.message_id))
                    })
                });
                for active in s.active.values_mut() {
                    let Some(draft) = active.draft.as_mut() else {
                        continue;
                    };
                    if !draft.confirmed.as_ref().is_some_and(|c| {
                        u64::try_from(c.message_id)
                            .ok()
                            .is_some_and(|id| message_ids.contains(&id))
                    }) {
                        continue;
                    }
                    if let Some(pending) = draft.pending.as_ref()
                        && !pending.handoff.retire_unoffered(false)
                        && matches!(pending.action, AccountDraftAction::Delete { .. })
                    {
                        // This may be the physical delete's own update,
                        // before the correlated Ok. No other action can run.
                        continue;
                    }
                    draft.closed = true;
                }
                Ok(())
            })
            .await
    }

    /// Trusted local control can distinguish an unverified actor before
    /// presenting a consent request. Advisory only.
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

    /// Prepare the exact current live grant once, before starting the local
    /// provider. The actor and its lease still exclusively own authorization.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn prepare_live_receive_permit(
        &self,
        lease: &NativeCallLease,
        media_stop: CancellationToken,
    ) -> Result<Option<NativeLiveReceivePermit>> {
        ensure!(
            lease.media_claimed.load(Ordering::Acquire),
            "account live media not claimed"
        );
        let authority = lease.authority();
        let call_stop = lease.cancellation();
        let actor_stop = self.worker.stop.clone();
        let clock = self.worker.selective_clock.clone();
        let deadline = (Instant::now() + COMMAND_TIMEOUT).min(lease.deadline());
        self.worker.call_native(deadline, move |s| {
            s.selective_now()?;
            ensure!(
                s.native_registered && s.route.is_some() && s.gate.call_is_current(authority.0),
                "account live receive permit denied"
            );
            // Voice consent alone must still permit the call. It does not
            // authorize reading or sending typed user content.
            let Some((captured, grant_secs)) = s.grant_identity() else {
                return Ok(None);
            };
            ensure!(
                s.gate.check_chat(captured).is_ok(),
                "account live Chat grant denied"
            );
            let projection = LiveProjection {
                clock,
                actor_stop,
                call_stop,
                media_stop,
            };
            ensure!(
                projection.is_current(),
                "account live receive permit revoked"
            );
            Ok(Some(NativeLiveReceivePermit {
                authority: captured,
                enrollment: s.enrollment,
                grant_secs,
                call: authority.0,
                projection,
            }))
        })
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
        let group_scope_revision = self.voice_tts.as_ref().map(|source| source.live.revision());
        self.worker.call_native(deadline, move |s| {
            s.selective_now()?;
            ensure!(
                s.gate.same_identity_epoch(identity.0),
                "account native identity epoch changed"
            );
            let (authority, grant_secs) = s
                .grant_identity()
                .ok_or_else(|| anyhow::Error::msg("account selective grant absent"))?;
            s.gate
                .check_chat(authority)
                .map_err(|_| anyhow::Error::msg("account Chat grant absent"))?;
            Ok(SelectiveReceiveWindow {
                authority,
                trusted_peers: Some(s.trusted_peers.clone()),
                trusted_peer: None,
                group_scope_revision,
                grant_stop: s.selective_grant.as_ref().map(|grant| grant.stop.clone()),
                enrollment: s.enrollment,
                grant_secs,
                received,
                deadline,
                live_call: None,
                #[cfg(feature = "channel-speech-to-speech")]
                live_projection: None,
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
        #[cfg(feature = "channel-speech-to-speech")]
        if let Some(proof) = &window.live_projection {
            // The exact actor issued this grant before the receive. No actor
            // command or storage on the native media owner; the durable claim
            // rechecks all metadata and the exact current call.
            ensure!(
                tokio::runtime::Handle::try_current().is_err()
                    && Arc::ptr_eq(&proof.clock, &self.worker.selective_clock)
                    && proof.is_current()
                    && Instant::now() < window.deadline,
                "account live projection denied"
            );
            let now = proof.clock.now().inspect_err(|_| proof.fail_closed())?;
            ensure!(
                valid_id(message_id)
                    && sent_at_secs > window.grant_secs
                    && sent_at_secs <= now
                    && now - sent_at_secs <= MAX_EVENT_AGE_SECS
                    && proof.is_current(),
                "account live metadata denied"
            );
            return Ok(SelectiveTextReceipt {
                window,
                message_id,
                sent_at_secs,
            });
        }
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
        ensure!(
            window.trusted_peer.is_none(),
            "account media requires owner"
        );
        self.capture_selective_receive(window, message_id, sent_at_secs)
            .map(|receipt| SelectiveMediaReceipt(receipt, kind, None))
    }
    pub fn capture_selective_album(
        &self,
        window: SelectiveReceiveWindow,
        message_id: u64,
        sent_at_secs: u64,
        album_id: i64,
        kind: DeferredMediaKind,
    ) -> Result<SelectiveMediaReceipt> {
        ensure!(
            album_id != 0
                && matches!(kind, DeferredMediaKind::Photo | DeferredMediaKind::Document)
                && window.trusted_peer.is_none()
                && window.live_call.is_none(),
            "account media album owner required"
        );
        self.capture_selective_receive(window, message_id, sent_at_secs)
            .map(|receipt| SelectiveMediaReceipt(receipt, kind, Some(album_id)))
    }
    pub async fn submit_selective_media(
        &self,
        receipt: SelectiveMediaReceipt,
        descriptor: DeferredMediaDescriptor,
        caption: String,
    ) -> Result<()> {
        ensure!(
            receipt.2.is_none()
                && receipt.1 == descriptor.kind()
                && caption.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account media caption denied"
        );
        let receipt = receipt.0;
        let update = TextUpdate {
            chat_id: ChatId::from_private(receipt.window.enrollment.owner_chat_id)
                .ok_or_else(|| anyhow::Error::msg("invalid account owner chat ID"))?,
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
        self.submit_selective(receipt, update, Some(PendingMedia::Single(descriptor)))
            .await
    }
    pub async fn submit_selective_album(&self, mut members: Vec<MediaAlbumMember>) -> Result<()> {
        ensure!(
            (2..=10).contains(&members.len()),
            "account media album count denied"
        );
        members.sort_unstable_by_key(MediaAlbumMember::message_id);
        ensure!(
            members
                .windows(2)
                .all(|pair| pair[0].message_id() != pair[1].message_id())
                && members.iter().all(|member| members[0].same_scope(member))
                && members
                    .iter()
                    .map(MediaAlbumMember::download_limit)
                    .sum::<u64>()
                    <= MAX_DEFERRED_MEDIA_BYTES,
            "account media album scope or size denied"
        );
        let album_id = members[0].album_id();
        let (album_label, member_label) = match members[0].kind() {
            DeferredMediaKind::Photo => ("Photo", "photos"),
            DeferredMediaKind::Document => ("Document", "documents"),
            _ => anyhow::bail!("account media album kind denied"),
        };
        let mut body = format!(
            "[{album_label} album: {} observed {member_label}; other members may be unavailable]",
            members.len()
        );
        for member in &members {
            if !member.caption.trim().is_empty() {
                body.push('\n');
                body.push_str(&member.caption);
            }
        }
        ensure!(
            body.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account media album caption denied"
        );
        let msg = self
            .worker
            .call(move |s| {
                let now = Instant::now();
                s.expire(now);
                ensure!(s.route.is_some(), "account route absent");
                let mut descriptors = Vec::with_capacity(members.len());
                let mut deadline = now + TTL;
                for member in &members {
                    let receipt = &member.receipt.0;
                    let now_secs = s.check_selective_window(&receipt.window)?;
                    s.check_selective_meta(
                        &receipt.window,
                        receipt.message_id,
                        receipt.sent_at_secs,
                    )?;
                    ensure!(
                        receipt.window.trusted_peer.is_none() && receipt.window.live_call.is_none(),
                        "account media album owner required"
                    );
                    let meta = MessageMeta {
                        chat_id: ChatId::from_private(receipt.window.enrollment.owner_chat_id)
                            .ok_or_else(|| anyhow::Error::msg("invalid album owner chat ID"))?,
                        sender_id: receipt.window.enrollment.owner_id,
                        message_id: receipt.message_id,
                        sent_at_secs: receipt.sent_at_secs,
                        ordinary_private_human: true,
                        safe_unforwarded_non_ephemeral: true,
                    };
                    s.gate
                        .check_text_meta(receipt.window.authority, &meta, now_secs)
                        .map_err(|_| anyhow::Error::msg("account media album member denied"))?;
                    deadline =
                        deadline.min(receipt.window.received.checked_add(TTL).ok_or_else(
                            || anyhow::Error::msg("account album deadline overflow"),
                        )?);
                    descriptors.push((meta, member.descriptor));
                }
                ensure!(now < deadline, "account media album expired");
                let meta = descriptors[0].0;
                let window = members
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::Error::msg("account media album absent"))?
                    .receipt
                    .0
                    .window;
                s.prepare_pending_message(
                    window,
                    meta,
                    body,
                    deadline,
                    Some(PendingMedia::Album {
                        album_id,
                        members: descriptors,
                    }),
                )
            })
            .await?;
        self.enqueue_prepared(msg).await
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
        media: Option<PendingMedia>,
    ) -> Result<()> {
        ensure!(
            receipt.window.live_call.is_none()
                && update.message_id == receipt.message_id
                && update.sent_at_secs == receipt.sent_at_secs
                && (update.chat_id, update.sender_id) == receipt.window.selected_peer()?
                && update.ordinary_private_human == receipt.window.selected_group().is_none()
                && (media.is_none() || receipt.window.trusted_peer.is_none()),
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
                ensure!(s.route.is_some(), "account route absent");
                let meta = update.meta();
                match &receipt.window.trusted_peer {
                    Some(peer) => s
                        .gate
                        .check_trusted_text_meta(captured, &meta, now_secs, peer),
                    None => s.gate.check_text_meta(captured, &meta, now_secs),
                }
                .map_err(|_| anyhow::Error::msg("account metadata denied"))?;
                ensure!(
                    update.body.len() <= MAX_ACCOUNT_TEXT_BYTES && !update.body.trim().is_empty(),
                    "account body denied"
                );
                let deadline = received
                    .checked_add(TTL)
                    .ok_or_else(|| anyhow::Error::msg("account deadline overflow"))?;
                ensure!(received <= now && now < deadline, "account message expired");
                // Reserved text replies never enter the ordinary sender lane,
                // even if unknown, malformed, early, or already retired.
                if media.is_none() && control_text(&update.body) {
                    match s
                        .gate
                        .admit_text(captured, &meta, now_secs, update.body.clone())
                    {
                        Ok(_) => {}
                        Err(Denied::StoreUnknown) => {
                            s.clear_captures();
                            return Err(anyhow::Error::msg("account control admission unknown"));
                        }
                        Err(_) => return Ok(None),
                    }
                    let Some((nonce, action)) = update.body.split_once(' ') else {
                        return Ok(None);
                    };
                    let destination = update.chat_id.get().to_string();
                    let route = s.route.as_ref();
                    let selected = s.active.values_mut().find_map(|active| {
                        if !active.control_eligible() || active.captured != captured {
                            return None;
                        }
                        let prompt = active.control_prompt.as_ref()?;
                        if !prompt.current(nonce, route) || !prompt.delivered {
                            return None;
                        }
                        let response = prompt.pending.response(&destination, action)?;
                        Some((active, response))
                    });
                    if let Some((active, response)) = selected
                        && let Some(prompt) = active.control_prompt.take()
                    {
                        prompt.pending.resolve(response);
                    }
                    return Ok(None);
                }
                s.prepare_pending_message(receipt.window, meta, update.body, deadline, media)
                    .map(Some)
            })
            .await?;
        if let Some(msg) = msg {
            self.enqueue_prepared(msg).await?;
        }
        Ok(())
    }
    /// The live provider owns this receipt instead of the normal dispatcher.
    /// It claims the same durable inbound key and rechecks both current grants
    /// under the exact call token. No result can be dispatched a second way.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) async fn claim_live_user_text(
        &self,
        authority: NativeCallAuthority,
        receipt: Box<SelectiveTextReceipt>,
        update: TextUpdate,
    ) -> Result<LiveUserTextClaim> {
        ensure!(
            receipt.matches_live_call(authority) && receipt.matches_update(&update),
            "account live receipt mismatch"
        );
        self.worker
            .call(move |s| {
                let now = match s.check_selective_window(&receipt.window) {
                    Ok(now) => now,
                    Err(_) => return Ok(LiveUserTextClaim::Unoffered(receipt)),
                };
                if s.check_selective_meta(&receipt.window, receipt.message_id, receipt.sent_at_secs)
                    .is_err()
                {
                    return Ok(LiveUserTextClaim::Unoffered(receipt));
                }
                let admitted = match s.gate.admit_text(
                    receipt.window.authority,
                    &update.meta(),
                    now,
                    update.body,
                ) {
                    Ok(admitted) => admitted,
                    Err(Denied::StoreUnknown) => {
                        s.clear_captures();
                        anyhow::bail!("account live admission unknown");
                    }
                    Err(_) => return Ok(LiveUserTextClaim::Denied),
                };
                let body = s
                    .gate
                    .bind_text(admitted)
                    .map_err(|_| anyhow::Error::msg("account live bind denied"))?;
                // A reserved account text decision is not live-provider input.
                // The exact durable receipt has already been consumed; voice
                // never resolves a tool approval or text question.
                if control_text(&body) {
                    return Ok(LiveUserTextClaim::Denied);
                }
                Ok(LiveUserTextClaim::Claimed(ClaimedLiveUserText {
                    body,
                    deadline: receipt.window.deadline,
                    notice: LiveNoticeTicket {
                        captured: receipt.window.authority,
                        message_id: receipt.message_id,
                        deadline: receipt.window.received.checked_add(TTL).ok_or_else(|| {
                            anyhow::Error::msg("account live notice deadline overflow")
                        })?,
                    },
                }))
            })
            .await
    }

    /// Consume the exact admitted recap once through the existing ordinary
    /// account native send receipt. Return only text whose delivery was confirmed.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn send_auto_summary(&self, claim: AutoSummaryClaim, text: String) -> Result<String> {
        ensure!(
            claim.current()
                && !text.trim().is_empty()
                && text.len() <= MAX_ACCOUNT_TEXT_BYTES
                && text.encode_utf16().count() <= 4096,
            "account recap text or proof denied"
        );
        let (completion, receipt) = oneshot::channel();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let deadline = claim.deadline().min(
            Instant::now()
                .checked_add(COMMAND_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("account recap deadline overflow"))?,
        );
        let grant = claim.grant();
        let cancel = claim.cancellation();
        let offer_cancel = cancel.clone();
        let outbound = self.outgoing_tx.clone();
        let wire_text = text.clone();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let captured = s
                    .auto_summary_authority
                    .map(|(authority, _)| authority)
                    .ok_or_else(|| anyhow::Error::msg("account recap authority absent"))?;
                ensure!(
                    Instant::now() < deadline && s.auto_summary_current(captured, &grant),
                    "account recap authority denied"
                );
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff,
                        purpose: OutboundPurpose::AutoSummary(grant),
                        captured,
                        text: wire_text,
                        media: None,
                        permission: None,
                        voice_config: None,
                        cancel: Some(offer_cancel),
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account recap queue unavailable"))?;
                Ok(())
            })
            .await;
        if let Err(error) = enqueued {
            if !handoff.retire_unoffered(true) {
                self.worker.stop.cancel();
                anyhow::bail!("account recap delivery unknown");
            }
            return Err(error);
        }
        self.wait_outbound(
            receipt,
            Some(cancel),
            handoff,
            deadline.saturating_duration_since(Instant::now()),
        )
        .await?;
        self.worker
            .transcript
            .complete_auto_summary(&claim, text.clone());
        Ok(text)
    }

    /// A local notice may report a failed old live call once, under the same
    /// still-current Chat grant. It never claims a second model or agent
    /// turn, and no body is required to report unavailable input.
    #[cfg(feature = "channel-speech-to-speech")]
    pub async fn send_live_input_notice(&self, notice: LiveInputNotice) -> Result<()> {
        let (completion, receipt) = oneshot::channel();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        // Reserve capacity before consuming the durable receipt. Waiting
        // happens only in the async local outcome task, not the native owner.
        let outbound =
            tokio::time::timeout(COMMAND_TIMEOUT, self.outgoing_tx.clone().reserve_owned())
                .await
                .map_err(|_| anyhow::Error::msg("account notice queue unavailable"))?
                .map_err(|_| anyhow::Error::msg("account notice queue closed"))?;
        let text = notice.kind.text();
        self.worker
            .call_durable_notice(move |s| {
                s.expire(Instant::now());
                let now = s.selective_now()?;
                let ticket = match notice.source {
                    LiveNoticeSource::Claimed(ticket) => ticket,
                    LiveNoticeSource::Unclaimed(capture) => {
                        let window = &capture.window;
                        let deadline = window.received.checked_add(TTL).ok_or_else(|| {
                            anyhow::Error::msg("account live notice deadline overflow")
                        })?;
                        ensure!(
                            window.live_call.is_some()
                                && window.live_projection.as_ref().is_some_and(|proof| {
                                    Arc::ptr_eq(&proof.clock, &s.selective_clock)
                                })
                                && window.enrollment == s.enrollment
                                && s.grant_identity()
                                    == Some((window.authority, window.grant_secs))
                                && s.gate.check_chat(window.authority).is_ok()
                                && s.route.is_some()
                                && Instant::now() < deadline
                                && capture.sent_at_secs > window.grant_secs,
                            "account live notice metadata denied"
                        );
                        let meta = MessageMeta {
                            chat_id: ChatId::from_private(s.enrollment.owner_chat_id).ok_or_else(
                                || anyhow::Error::msg("invalid account owner chat ID"),
                            )?,
                            sender_id: s.enrollment.owner_id,
                            message_id: capture.message_id,
                            sent_at_secs: capture.sent_at_secs,
                            ordinary_private_human: true,
                            safe_unforwarded_non_ephemeral: true,
                        };
                        match s.gate.claim_notice_meta(window.authority, &meta, now) {
                            Ok(()) => {}
                            Err(Denied::StoreUnknown) => {
                                s.clear_captures();
                                anyhow::bail!("account live notice admission unknown");
                            }
                            Err(_) => anyhow::bail!("account live notice admission denied"),
                        }
                        LiveNoticeTicket {
                            captured: window.authority,
                            message_id: capture.message_id,
                            deadline,
                        }
                    }
                };
                ensure!(
                    Instant::now() < ticket.deadline
                        && s.gate.check_chat(ticket.captured).is_ok()
                        && s.route.is_some(),
                    "account live notice authority denied"
                );
                let _ = outbound.send(OutboundText {
                    handoff: offer_handoff,
                    purpose: OutboundPurpose::LiveNotice(ticket.message_id),
                    captured: ticket.captured,
                    text,
                    media: None,
                    permission: None,
                    voice_config: None,
                    cancel: None,
                    deadline: ticket.deadline.min(Instant::now() + COMMAND_TIMEOUT),
                    completion,
                });
                Ok(())
            })
            .await?;
        self.wait_outbound(receipt, None, handoff, COMMAND_TIMEOUT)
            .await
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
        let actor_stop = self.worker.stop.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let purpose_allowed = match &offer.purpose {
                    OutboundPurpose::OwnerProactive(revision, _) => {
                        s.proactive_current(offer.captured, *revision)
                    }
                    OutboundPurpose::AgentFinal(id) => s.active.get(id).is_some_and(|a| {
                        a.bound
                            && a.sent
                            && !a.claimed
                            && a.captured == offer.captured
                            && a.trusted_peer
                                .as_ref()
                                .is_none_or(|peer| peer.current() && offer.media.is_none())
                    }),
                    OutboundPurpose::ControlPrompt { id, nonce } => {
                        s.active.get(id).is_some_and(|a| {
                            a.control_eligible()
                                && a.captured == offer.captured
                                && a.control_prompt.as_ref().is_some_and(|approval| {
                                    approval.current(nonce, s.route.as_ref())
                                        && !approval.delivered
                                        && Arc::ptr_eq(&approval.handoff, &offer.handoff)
                                })
                        })
                    }
                    OutboundPurpose::AgentDraft {
                        id,
                        revision,
                        action,
                    } => s.active.get(id).is_some_and(|a| {
                        a.bound
                            && a.sent
                            && !a.claimed
                            && a.captured == offer.captured
                            && a.draft
                                .as_ref()
                                .is_some_and(|d| d.matches(*revision, *action, &offer.handoff))
                    }),
                    #[cfg(feature = "channel-speech-to-speech")]
                    OutboundPurpose::LiveNotice(_) => s.route.is_some(),
                    #[cfg(feature = "channel-speech-to-speech")]
                    OutboundPurpose::AutoSummary(grant) => {
                        s.auto_summary_current(offer.captured, grant)
                    }
                };
                let grant = s.selective_grant.as_ref().filter(|grant| {
                    grant.authority == offer.captured && !grant.stop.is_cancelled()
                });
                let allowed = purpose_allowed
                    && offer
                        .media
                        .as_ref()
                        .and_then(OutboundMedia::sticker_policy)
                        .is_none_or(|current| current())
                    && grant.is_some()
                    && !offer.completion.is_closed()
                    && Instant::now() < offer.deadline
                    && s.gate.same_identity_epoch(identity.0)
                    && s.gate.check_chat(offer.captured).is_ok()
                    && s.check_media_permission(offer.permission)
                    && offer
                        .voice_config
                        .as_ref()
                        .is_none_or(VoiceConfigFence::current)
                    && !offer
                        .cancel
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled);
                if !allowed {
                    if matches!(&offer.purpose, OutboundPurpose::AgentDraft { .. }) {
                        offer.handoff.retire_unoffered(false);
                    }
                    let _ = offer.completion.send(SubmissionOutcome::Rejected);
                    return Err(anyhow::Error::msg("account outbound claim denied"));
                }
                let grant_stop = grant
                    .ok_or_else(|| anyhow::Error::msg("account outbound grant absent"))?
                    .stop
                    .clone();
                let permission_stop = match offer.permission {
                    Some(MediaPermission::Document(_)) => Some(s.document_permission_stop.clone()),
                    Some(MediaPermission::Voice(_)) => Some(s.voice_permission_stop.clone()),
                    Some(MediaPermission::Sticker(_)) => Some(s.sticker_permission_stop.clone()),
                    None => None,
                };
                let (deadline, chat_id, trusted_peer) = match &offer.purpose {
                    OutboundPurpose::OwnerProactive(..) => (
                        offer.deadline,
                        ChatId::from_private(s.enrollment.owner_chat_id)
                            .ok_or_else(|| anyhow::Error::msg("invalid outbound owner chat ID"))?,
                        None,
                    ),
                    OutboundPurpose::AgentFinal(id) | OutboundPurpose::AgentDraft { id, .. } => {
                        let active = s
                            .active
                            .get_mut(id)
                            .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                        active.claimed = true;
                        let peer = active.trusted_peer.clone();
                        let chat_id = match peer.as_ref().and_then(TrustedPeerProof::group_anchor) {
                            Some(anchor) => anchor.target.chat_id(),
                            None => ChatId::from_private(
                                peer.as_ref()
                                    .map_or(s.enrollment.owner_chat_id, TrustedPeerProof::user_id),
                            )
                            .ok_or_else(|| {
                                anyhow::Error::msg("invalid outbound private chat ID")
                            })?,
                        };
                        (offer.deadline.min(active.deadline), chat_id, peer)
                    }
                    OutboundPurpose::ControlPrompt { .. } => (
                        offer.deadline,
                        ChatId::from_private(s.enrollment.owner_chat_id)
                            .ok_or_else(|| anyhow::Error::msg("invalid outbound owner chat ID"))?,
                        None,
                    ),
                    #[cfg(feature = "channel-speech-to-speech")]
                    OutboundPurpose::LiveNotice(_) | OutboundPurpose::AutoSummary(_) => (
                        offer.deadline,
                        ChatId::from_private(s.enrollment.owner_chat_id)
                            .ok_or_else(|| anyhow::Error::msg("invalid outbound owner chat ID"))?,
                        None,
                    ),
                };
                Ok(ClaimedOutboundText {
                    chat_id,
                    trusted_peer,
                    text: offer.text,
                    handoff: offer.handoff,
                    grant_stop,
                    actor_stop,
                    purpose: offer.purpose,
                    media_kind: offer.media.as_ref().map(OutboundMedia::kind),
                    sticker_policy: offer
                        .media
                        .as_ref()
                        .and_then(OutboundMedia::sticker_policy)
                        .cloned(),
                    permission: offer.permission,
                    media: offer.media,
                    permission_stop,
                    voice_config: offer.voice_config,
                    captured: offer.captured,
                    cancel: offer.cancel,
                    deadline,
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
        let purpose = claim.purpose.clone();
        let captured = claim.captured;
        let deadline = claim.deadline;
        let cancel = claim.cancel.clone();
        let handoff = claim.handoff.clone();
        let grant_stop = claim.grant_stop.clone();
        let permission = claim.permission;
        let voice_config = claim.voice_config.clone();
        let reply_target = claim.reply_target();
        let trusted_peer = claim.trusted_peer.clone();
        let sticker_policy = claim.sticker_policy.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                ensure!(
                    Instant::now() < deadline
                        && !cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                        && !grant_stop.is_cancelled()
                        && s.gate.same_identity_epoch(identity.0)
                        && s.gate.check_chat(captured).is_ok()
                        && s.check_media_permission(permission)
                        && voice_config.as_ref().is_none_or(VoiceConfigFence::current)
                        && trusted_peer.as_ref().is_none_or(TrustedPeerProof::current)
                        && sticker_policy.as_ref().is_none_or(|current| current()),
                    "account native handoff authority denied"
                );
                match purpose {
                    OutboundPurpose::OwnerProactive(revision, _) => {
                        ensure!(
                            s.proactive_current(captured, revision) && handoff.authorize(),
                            "account proactive handoff denied"
                        );
                    }
                    OutboundPurpose::AgentFinal(id) => {
                        let active = s
                            .active
                            .get_mut(&id)
                            .ok_or_else(|| anyhow::Error::msg("account native receipt absent"))?;
                        ensure!(
                            active.captured == captured
                                && active.bound
                                && active.sent
                                && active.claimed
                                && !active.handed_off
                                && active.original.reply_target == reply_target
                                && active
                                    .trusted_peer
                                    .as_ref()
                                    .is_none_or(TrustedPeerProof::current),
                            "account native handoff already used or denied"
                        );
                        ensure!(
                            handoff.authorize(),
                            "account native handoff already used or retired"
                        );
                        active.handed_off = true;
                    }
                    OutboundPurpose::ControlPrompt { id, nonce } => {
                        ensure!(
                            s.active.get(&id).is_some_and(|active| {
                                active.control_eligible()
                                    && active.captured == captured
                                    && active.control_prompt.as_ref().is_some_and(|approval| {
                                        approval.current(&nonce, s.route.as_ref())
                                            && !approval.delivered
                                            && Arc::ptr_eq(&approval.handoff, &handoff)
                                    })
                            }) && handoff.authorize(),
                            "account control handoff denied"
                        );
                    }
                    OutboundPurpose::AgentDraft {
                        id,
                        revision,
                        action,
                    } => {
                        let active = s
                            .active
                            .get_mut(&id)
                            .ok_or_else(|| anyhow::Error::msg("account draft receipt absent"))?;
                        ensure!(
                            active.captured == captured
                                && active.bound
                                && active.sent
                                && active.claimed
                                && !active.handed_off
                                && active
                                    .draft
                                    .as_ref()
                                    .is_some_and(|d| d.matches(revision, action, &handoff))
                                && handoff.authorize(),
                            "account draft handoff denied"
                        );
                        active.handed_off = true;
                    }
                    #[cfg(feature = "channel-speech-to-speech")]
                    OutboundPurpose::LiveNotice(_) => {
                        ensure!(
                            s.route.is_some() && handoff.authorize(),
                            "account notice handoff already used or denied"
                        );
                    }
                    #[cfg(feature = "channel-speech-to-speech")]
                    OutboundPurpose::AutoSummary(grant) => {
                        ensure!(
                            s.auto_summary_current(captured, &grant) && handoff.authorize(),
                            "account recap handoff denied"
                        );
                    }
                }
                Ok(())
            })
            .await?;
        ensure!(
            !claim.cancelled_or_expired(),
            "account native claim expired"
        );
        Ok(())
    }
    /// Keep the existing preparation-failure API backed by the exact common
    /// unoffered command state, never by a second native authority.
    pub async fn reject_unsubmitted_media(
        &self,
        identity: NativeIdentityEpoch,
        claim: ClaimedOutboundText,
    ) -> Result<SubmissionOutcome> {
        ensure!(
            claim.media_kind.is_some(),
            "account media preparation absent"
        );
        self.complete_native_claim(identity, claim, SubmissionOutcome::Rejected)
            .await
    }

    /// Retire a known unoffered command or complete an externally offered
    /// submission under the same actor authority. Unknown (including
    /// post-handoff revocation) is never retryable.
    pub async fn complete_native_claim(
        &self,
        identity: NativeIdentityEpoch,
        claim: ClaimedOutboundText,
        outcome: SubmissionOutcome,
    ) -> Result<SubmissionOutcome> {
        self.complete_native_claim_with_server_id(identity, claim, outcome, None)
            .await
    }

    /// A successful draft creation carries only the server-confirmed outgoing
    /// ID correlated to this exact native submission; never a temporary ID.
    pub async fn complete_native_claim_with_server_id(
        &self,
        identity: NativeIdentityEpoch,
        claim: ClaimedOutboundText,
        outcome: SubmissionOutcome,
        server_id: Option<i64>,
    ) -> Result<SubmissionOutcome> {
        if claim.handoff.retire_unoffered(false) {
            let _ = claim.completion.send(SubmissionOutcome::Rejected);
            return Ok(SubmissionOutcome::Rejected);
        }
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let allowed = !claim.cancelled_or_expired()
                    && s.gate.same_identity_epoch(identity.0)
                    && s.gate.check_chat(claim.captured).is_ok()
                    && s.check_media_permission(claim.permission)
                    && match &claim.purpose {
                        OutboundPurpose::OwnerProactive(revision, _) => {
                            s.proactive_current(claim.captured, *revision)
                        }
                        OutboundPurpose::AgentFinal(id) => s.active.get(id).is_some_and(|a| {
                            a.captured == claim.captured
                                && a.bound
                                && a.sent
                                && a.claimed
                                && a.handed_off
                                && a.original.reply_target == claim.reply_target()
                                && a.trusted_peer
                                    .as_ref()
                                    .is_none_or(TrustedPeerProof::current)
                        }),
                        OutboundPurpose::ControlPrompt { id, nonce } => {
                            s.active.get(id).is_some_and(|a| {
                                a.control_eligible()
                                    && a.captured == claim.captured
                                    && a.control_prompt.as_ref().is_some_and(|approval| {
                                        approval.current(nonce, s.route.as_ref())
                                            && !approval.delivered
                                            && Arc::ptr_eq(&approval.handoff, &claim.handoff)
                                    })
                            })
                        }
                        OutboundPurpose::AgentDraft {
                            id,
                            revision,
                            action,
                        } => s.active.get(id).is_some_and(|a| {
                            a.captured == claim.captured
                                && a.bound
                                && a.sent
                                && a.claimed
                                && a.handed_off
                                && a.draft
                                    .as_ref()
                                    .is_some_and(|d| d.matches(*revision, *action, &claim.handoff))
                        }),
                        #[cfg(feature = "channel-speech-to-speech")]
                        OutboundPurpose::LiveNotice(_) => s.route.is_some(),
                        #[cfg(feature = "channel-speech-to-speech")]
                        OutboundPurpose::AutoSummary(grant) => {
                            s.auto_summary_current(claim.captured, grant)
                        }
                    };
                let mut verdict = if allowed {
                    outcome
                } else {
                    SubmissionOutcome::Unknown
                };
                let rejected_create = allowed
                    && verdict == SubmissionOutcome::Rejected
                    && matches!(
                        &claim.purpose,
                        OutboundPurpose::AgentDraft {
                            action: AccountDraftAction::Create,
                            ..
                        }
                    );
                if allowed && let OutboundPurpose::AgentDraft { id, action, .. } = &claim.purpose {
                    let draft = s
                        .active
                        .get_mut(id)
                        .and_then(|a| a.draft.as_mut())
                        .ok_or_else(|| anyhow::Error::msg("account draft receipt absent"))?;
                    // A known invisible create retains its exact handoff
                    // marker until the original waiting caller retires it.
                    if !rejected_create {
                        draft.pending = None;
                    }
                    match (action, verdict) {
                        (AccountDraftAction::Create, SubmissionOutcome::Delivered) => {
                            if let Some(message_id) =
                                server_id.filter(|id| *id > 0 && *id < (1i64 << 53))
                            {
                                draft.confirmed = Some(ConfirmedDraft {
                                    message_id,
                                    last_text: claim.text.clone(),
                                    last_update: Instant::now(),
                                });
                            } else {
                                verdict = SubmissionOutcome::Unknown;
                                draft.closed = true;
                            }
                        }
                        (
                            AccountDraftAction::Edit { finalize, .. },
                            SubmissionOutcome::Delivered,
                        ) => {
                            let confirmed = draft.confirmed.as_mut().ok_or_else(|| {
                                anyhow::Error::msg("account draft server ID absent")
                            })?;
                            confirmed.last_text = claim.text.clone();
                            confirmed.last_update = Instant::now();
                            draft.closed = *finalize;
                        }
                        (AccountDraftAction::Delete { .. }, SubmissionOutcome::Delivered) => {
                            draft.closed = true
                        }
                        (AccountDraftAction::Edit { .. }, SubmissionOutcome::Rejected) => {
                            draft.edits_blocked = true
                        }
                        _ => draft.closed = true,
                    }
                }
                if allowed && let OutboundPurpose::ControlPrompt { id, .. } = &claim.purpose {
                    let active = s
                        .active
                        .get_mut(id)
                        .ok_or_else(|| anyhow::Error::msg("account control receipt absent"))?;
                    if verdict == SubmissionOutcome::Delivered {
                        let approval = active
                            .control_prompt
                            .as_mut()
                            .ok_or_else(|| anyhow::Error::msg("account control prompt absent"))?;
                        approval.delivered = true;
                    } else {
                        active.control_prompt = None;
                    }
                }
                if claim.completion.send(verdict).is_err() {
                    if let OutboundPurpose::ControlPrompt { id, nonce } = &claim.purpose
                        && let Some(active) = s.active.get_mut(id)
                        && active.control_prompt.as_ref().is_some_and(|approval| {
                            approval.nonce == *nonce
                                && Arc::ptr_eq(&approval.handoff, &claim.handoff)
                        })
                    {
                        active.control_prompt = None;
                    }
                    if rejected_create
                        && let OutboundPurpose::AgentDraft { id, .. } = &claim.purpose
                        && let Some(draft) = s.active.get_mut(id).and_then(|a| a.draft.as_mut())
                    {
                        // The caller never acquired the definite outcome; no
                        // ordinary fallback may consume this receipt now.
                        draft.pending = None;
                    }
                    return Ok(SubmissionOutcome::Unknown);
                }
                Ok(verdict)
            })
            .await
    }

    async fn release_invisible_draft_create(
        &self,
        id: &str,
        handoff: &Arc<OutboundHandoff>,
        cancel: &Option<CancellationToken>,
    ) -> bool {
        let id = id.to_owned();
        let handoff = handoff.clone();
        let cancel = cancel.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let allowed = !cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                    && s.active
                        .get(&id)
                        .is_some_and(|a| a.bound && s.gate.check_chat(a.captured).is_ok());
                if !allowed {
                    return Ok(false);
                }
                let Some(active) = s.active.get_mut(&id) else {
                    return Ok(false);
                };
                if !active.sent {
                    // Queue admission never reserved a create. Record the
                    // one attempted preview so only the ordinary final may
                    // use this receipt; do not accept repeat draft requests.
                    if active.draft.is_some() || !handoff.is_unoffered() { return Ok(false); }
                    active.draft = Some(ActiveDraft { cancel, revision: 0, pending: None, confirmed: None, answer_preview_started: false, edits_blocked: false, closed: true });
                    return Ok(true);
                }
                let safe = active.draft.as_ref().is_some_and(|draft| {
                    draft.revision == 0 && draft.confirmed.is_none()
                        && draft.pending.as_ref().is_some_and(|pending| pending.action == AccountDraftAction::Create
                            && Arc::ptr_eq(&pending.handoff, &handoff))
                        && !draft.cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                        // Closed + exact retained physically claimed create
                        // is exclusively a definitive correlated rejection
                        // actually sent to this caller. Unknown drops proof.
                        && (handoff.is_unoffered() || (draft.closed && handoff.is_claimed()))
                });
                if safe {
                    active.release_invisible_draft();
                }
                Ok(safe)
            })
            .await
            .unwrap_or(false)
    }

    async fn mutate_draft(&self, recipient: &str, id: &str, mutation: DraftMutation) -> Result<()> {
        ensure!(
            recipient == self.owner_chat_id.to_string() && self.supports_draft_updates(),
            "account draft route denied"
        );
        let id = id.to_owned();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let outbound = self.outgoing_tx.clone();
        let (completion, receipt) = oneshot::channel();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let allowed = s
                    .active
                    .get(&id)
                    .is_some_and(|a| a.bound && a.sent && s.gate.check_chat(a.captured).is_ok());
                ensure!(allowed, "account draft authority denied");
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account draft receipt absent"))?;
                let draft = active
                    .draft
                    .as_mut()
                    .ok_or_else(|| anyhow::Error::msg("account draft absent"))?;
                draft.retire_unoffered();
                ensure!(
                    !draft.closed && draft.pending.is_none(),
                    "account draft unavailable"
                );
                let confirmed = draft
                    .confirmed
                    .as_ref()
                    .ok_or_else(|| anyhow::Error::msg("account draft delivery unconfirmed"))?;
                let finalize = matches!(&mutation, DraftMutation::Finalize(_));
                let preview = matches!(&mutation, DraftMutation::Preview(_));
                if matches!(&mutation, DraftMutation::Lifecycle(_)) && draft.answer_preview_started
                {
                    return Ok(None);
                }
                let (text, action, cancel) = match mutation {
                    DraftMutation::Cancel => (
                        String::new(),
                        AccountDraftAction::Delete {
                            message_id: confirmed.message_id,
                        },
                        None,
                    ),
                    DraftMutation::Lifecycle(text)
                    | DraftMutation::Preview(text)
                    | DraftMutation::Finalize(text) => {
                        ensure!(
                            !draft
                                .cancel
                                .as_ref()
                                .is_some_and(CancellationToken::is_cancelled),
                            "account draft cancelled"
                        );
                        ensure!(
                            !text.trim().is_empty() && text.len() <= MAX_ACCOUNT_TEXT_BYTES,
                            "account draft text denied"
                        );
                        // Even a coalesced answer preview ends lifecycle chrome.
                        // Its text may coincide with a localized status, so
                        // last_text alone cannot distinguish the two phases.
                        if preview {
                            draft.answer_preview_started = true;
                        }
                        if text == confirmed.last_text {
                            if finalize {
                                draft.closed = true;
                            }
                            return Ok(None);
                        }
                        ensure!(!draft.edits_blocked, "account draft editing unavailable");
                        if !finalize && confirmed.last_update.elapsed() < DRAFT_PREVIEW_INTERVAL {
                            return Ok(None);
                        }
                        (
                            text,
                            AccountDraftAction::Edit {
                                message_id: confirmed.message_id,
                                finalize,
                            },
                            draft.cancel.clone(),
                        )
                    }
                };
                let revision = draft
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| anyhow::Error::msg("account draft revision exhausted"))?;
                let deadline = active.deadline.min(Instant::now() + COMMAND_TIMEOUT);
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff.clone(),
                        purpose: OutboundPurpose::AgentDraft {
                            id,
                            revision,
                            action,
                        },
                        captured: active.captured,
                        text,
                        media: None,
                        permission: None,
                        voice_config: None,
                        cancel: cancel.clone(),
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account outbound queue full"))?;
                draft.revision = revision;
                draft.pending = Some(PendingDraftAction {
                    action,
                    handoff: offer_handoff,
                });
                active.claimed = false;
                active.handed_off = false;
                Ok(Some(cancel))
            })
            .await;
        match enqueued {
            Ok(Some(cancel)) => {
                self.wait_outbound(receipt, cancel, handoff, COMMAND_TIMEOUT)
                    .await
            }
            Ok(None) => Ok(()),
            Err(error) => {
                if !handoff.retire_unoffered(true) {
                    self.worker.stop.cancel();
                    anyhow::bail!("account draft outcome unknown");
                }
                Err(error)
            }
        }
    }

    fn outbound_receipt(&self, message: &SendMessage, allow_trusted_text: bool) -> Result<String> {
        if !message.attachments.is_empty() {
            ensure!(
                crate::util::media_caption(&message.content).is_some(),
                "account document caption must be nonempty and at most 1024 UTF-16 units"
            );
        }
        let document_allowed = message.attachments.is_empty()
            || (!message.inline_attachments
                && message.suppress_voice
                && matches!(message.attachments.as_slice(), [document] if valid_outbound_document(document)));
        ensure!(
            (message.recipient == self.owner_chat_id.to_string()
                || (allow_trusted_text && !message.force_voice && message.attachments.is_empty()))
                && document_allowed
                && (message.thread_ts.is_none()
                    || (allow_trusted_text
                        && zeroclaw_config::schema::TrustedGroupScope::parse_account(
                            &message.recipient
                        )
                        .is_some()))
                && message.subject.is_none()
                && message.routed_peer.is_none()
                && message.merged_in_reply_to.is_empty()
                && !message.error_notice
                && (!message.force_voice
                    || (self.voice_tts.is_some()
                        && message.attachments.is_empty()
                        && !message.suppress_voice))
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

    async fn prepare_outbound_voice(
        &self,
        id: &str,
        text: &str,
        cancel: Option<CancellationToken>,
        manager: &TtsManager,
        fence: &VoiceConfigFence,
    ) -> Result<(Authority, u64, CancellationToken, OutboundMedia)> {
        ensure!(fence.current(), "account voice configuration changed");
        ensure!(
            crate::util::voice_reply_skip_reason(text).is_none()
                && text.chars().count() <= manager.max_text_length(),
            "account voice text denied"
        );
        let id = id.to_owned();
        let cancellation = cancel.clone();
        let reserve_fence = fence.clone();
        let (captured, revision, deadline, lifetime) = self
            .worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                ensure!(
                    !cancellation
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                        && reserve_fence.current()
                        && s.voice_allowed
                        && s.active.get(&id).is_some_and(|a| a.bound
                            && a.trusted_peer.is_none()
                            && a.reply_unspent()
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
                Ok((
                    active.captured,
                    s.voice_permission_revision,
                    active.deadline,
                    lifetime,
                ))
            })
            .await?;
        ensure!(
            fence.current()
                && !lifetime.is_cancelled()
                && !cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
            "account voice configuration or receipt changed before synthesis"
        );
        let data = tokio::select! { biased;
            _ = self.worker.stop.cancelled() => Err(anyhow::Error::msg("account voice stopped")),
            _ = lifetime.cancelled() => Err(anyhow::Error::msg("account voice permission revoked")),
            _ = async { if let Some(cancel) = cancel.as_ref() { cancel.cancelled().await; } else { std::future::pending::<()>().await; } } => Err(anyhow::Error::msg("account voice cancelled")),
            result = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), manager.synthesize_opus(text)) =>
                result.ok().and_then(|r| r.ok()).ok_or_else(|| anyhow::Error::msg("account voice synthesis unavailable")),
        }?;
        ensure!(
            fence.current()
                && !lifetime.is_cancelled()
                && !cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
            "account voice configuration or receipt changed"
        );
        let duration_secs = outbound_voice_duration(&data)
            .ok_or_else(|| anyhow::Error::msg("account voice output is not bounded mono Opus"))?;
        Ok((
            captured,
            revision,
            lifetime,
            OutboundMedia::VoiceNote {
                data,
                duration_secs,
            },
        ))
    }

    async fn send_final_bound(
        &self,
        message: &SendMessage,
        voice: Option<(Arc<TtsManager>, VoiceConfigFence)>,
        sticker: Option<(StickerSelection, FinalStickerPolicy)>,
        cancel: Option<CancellationToken>,
    ) -> Result<()> {
        let id = self.outbound_receipt(message, sticker.is_none())?;
        let recipient = message.recipient.clone();
        let thread_ts = message.thread_ts.clone();
        let text = message.content.clone();
        let (reservation, media, voice_config) = if let Some((selection, policy_current)) = sticker
        {
            (
                None,
                Some(OutboundMedia::Sticker {
                    selection,
                    policy_current,
                }),
                None,
            )
        } else if let Some((manager, fence)) = voice {
            let (captured, revision, lifetime, media) = self
                .prepare_outbound_voice(&id, &text, cancel.clone(), &manager, &fence)
                .await?;
            (
                Some((captured, revision, lifetime)),
                Some(media),
                Some(fence),
            )
        } else {
            (
                None,
                message
                    .attachments
                    .first()
                    .cloned()
                    .map(OutboundMedia::Document),
                None,
            )
        };
        let timeout = if media.is_some() {
            MEDIA_SEND_TIMEOUT
        } else if zeroclaw_config::schema::TrustedGroupScope::parse_account(&recipient).is_some() {
            Duration::from_secs(10)
        } else {
            COMMAND_TIMEOUT
        };
        let (completion, receipt) = oneshot::channel();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let outbound = self.outgoing_tx.clone();
        let cancel_before = cancel.clone();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                ensure!(
                    !cancel_before
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                        && voice_config.as_ref().is_none_or(VoiceConfigFence::current),
                    "account send cancelled or configuration changed"
                );
                let allowed = s.active.get(&id).is_some_and(|a| {
                    a.bound
                        && a.original.reply_target == recipient
                        && a.original.thread_ts == thread_ts
                        && a.trusted_peer.as_ref().is_none_or(|peer| {
                            peer.current() && media.is_none() && voice_config.is_none()
                        })
                        && s.gate.check_chat(a.captured).is_ok()
                        && match reservation.as_ref() {
                            None => a.reply_unspent(),
                            Some((captured, _, lifetime)) => {
                                a.sent
                                    && !a.claimed
                                    && !a.handed_off
                                    && a.captured == *captured
                                    && a.voice_preparation.is_some()
                                    && !lifetime.is_cancelled()
                            }
                        }
                });
                let permission = match media.as_ref().map(OutboundMedia::kind) {
                    None => None,
                    Some(OutboundMediaKind::Document) => {
                        Some(MediaPermission::Document(s.document_permission_revision))
                    }
                    Some(OutboundMediaKind::Sticker) => {
                        Some(MediaPermission::Sticker(s.sticker_permission_revision))
                    }
                    Some(OutboundMediaKind::VoiceNote) => Some(MediaPermission::Voice(
                        reservation
                            .as_ref()
                            .ok_or_else(|| anyhow::Error::msg("account voice reservation absent"))?
                            .1,
                    )),
                };
                ensure!(
                    allowed
                        && s.check_media_permission(permission)
                        && media
                            .as_ref()
                            .and_then(OutboundMedia::sticker_policy)
                            .is_none_or(|current| current()),
                    "account send authority denied"
                );
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                active.sent = true;
                let captured = active.captured;
                let deadline = active.deadline.min(
                    Instant::now()
                        .checked_add(timeout)
                        .ok_or_else(|| anyhow::Error::msg("account outbound deadline overflow"))?,
                );
                // Commit under the same serialized authority check. Native worker
                // must additionally gate its actual claim before an external write.
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff,
                        purpose: OutboundPurpose::AgentFinal(id),
                        captured,
                        text,
                        media,
                        permission,
                        voice_config,
                        cancel: cancel_before,
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account outbound queue full"))?;
                Ok(())
            })
            .await;
        if let Err(error) = enqueued {
            if !handoff.retire_unoffered(true) {
                self.worker.stop.cancel();
                anyhow::bail!("account send outcome unknown");
            }
            return Err(error);
        }
        self.wait_outbound(receipt, cancel, handoff, timeout).await
    }

    async fn enqueue_control_prompt(
        &self,
        origin: ControlOrigin,
        nonce: String,
        text: String,
        pending: PendingControl,
        caller_deadline: Option<Instant>,
        cancel: CancellationToken,
    ) -> Result<Instant> {
        let (completion, delivered) = oneshot::channel();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let offer_cancel = cancel.clone();
        let outbound = self.outgoing_tx.clone();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                let now = Instant::now();
                s.expire(now);
                ensure!(
                    !s.active.values().any(|active| active
                        .control_prompt
                        .as_ref()
                        .is_some_and(|prompt| prompt.nonce == nonce)),
                    "account control nonce collision"
                );
                let route = s
                    .route
                    .clone()
                    .ok_or_else(|| anyhow::Error::msg("account route absent"))?;
                let id = origin
                    .receipt_id()
                    .ok_or_else(|| anyhow::Error::msg("account control receipt absent"))?
                    .to_owned();
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account control receipt absent"))?;
                ensure!(
                    active.control_eligible()
                        && origin.matches(active, &route, &s.enrollment, &s.alias)
                        && s.gate.check_chat(active.captured).is_ok()
                        && s.selective_grant
                            .as_ref()
                            .is_some_and(|grant| grant.authority == active.captured
                                && !grant.stop.is_cancelled())
                        && active.control_prompt.is_none()
                        && !offer_cancel.is_cancelled()
                        && !pending.is_closed(),
                    "account control authority denied"
                );
                let deadline =
                    caller_deadline.map_or(active.deadline, |caller| active.deadline.min(caller));
                ensure!(now < deadline, "account control deadline expired");
                let purpose = OutboundPurpose::ControlPrompt {
                    id,
                    nonce: nonce.clone(),
                };
                let prompt = ActiveControlPrompt {
                    nonce,
                    route,
                    pending,
                    deadline,
                    cancel: offer_cancel.clone(),
                    handoff: offer_handoff.clone(),
                    delivered: false,
                };
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff,
                        purpose,
                        captured: active.captured,
                        text,
                        media: None,
                        permission: None,
                        voice_config: None,
                        cancel: Some(offer_cancel),
                        deadline: deadline.min(now + COMMAND_TIMEOUT),
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account control outbound queue full"))?;
                active.control_prompt = Some(prompt);
                Ok(deadline)
            })
            .await;
        let deadline = match enqueued {
            Ok(deadline) => deadline,
            Err(error) => {
                if !handoff.retire_unoffered(true) {
                    self.worker.stop.cancel();
                }
                return Err(error);
            }
        };
        self.wait_outbound(
            delivered,
            Some(cancel),
            handoff,
            COMMAND_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())),
        )
        .await?;
        Ok(deadline)
    }

    async fn wait_outbound(
        &self,
        receipt: oneshot::Receiver<SubmissionOutcome>,
        cancel: Option<CancellationToken>,
        handoff: Arc<OutboundHandoff>,
        timeout: Duration,
    ) -> Result<()> {
        let result = tokio::select! {biased;
            _=self.worker.stop.cancelled()=>None,
            _=async{if let Some(c)=cancel.as_ref(){c.cancelled().await;}else{std::future::pending::<()>().await;}}=>None,
            receipt=tokio::time::timeout(timeout,receipt)=>receipt.ok().and_then(|r|r.ok()),
        };
        match result {
            Some(SubmissionOutcome::Delivered) => Ok(()),
            Some(SubmissionOutcome::Rejected) => Err(anyhow::Error::msg("account send rejected")),
            _ if handoff.retire_unoffered(true) => {
                Err(anyhow::Error::msg("account send not offered"))
            }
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
    /// Recheck exact read authority before decoding the correlated raw native
    /// reply. This runs off the native receive lane, never blocks PCM cadence.
    pub async fn native_media_read_current(
        &self,
        epoch: NativeIdentityEpoch,
        claim: &ClaimedDeferredMedia,
    ) -> Result<bool> {
        if claim.cancelled_or_expired() {
            return Ok(false);
        }
        let key = claim.key.clone();
        let current = self
            .worker
            .call_before_native_handoff(move |s| Ok(s.media_current(&key, epoch, MediaStage::Read)))
            .await?;
        Ok(current && !self.worker.stop.is_cancelled() && !claim.cancelled_or_expired())
    }
    pub async fn complete_native_media(
        &self,
        epoch: NativeIdentityEpoch,
        claim: ClaimedDeferredMedia,
        data: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            !self.worker.stop.is_cancelled() && !claim.cancelled_or_expired(),
            "account media cancelled"
        );
        let attachment = claim.key.descriptor.attachment(data)?;
        let key = claim.key.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.advance_media(&key, epoch, MediaStage::Read, MediaStage::Done)
            })
            .await?;
        ensure!(
            !self.worker.stop.is_cancelled() && !claim.cancelled_or_expired(),
            "account media cancelled"
        );
        claim
            .completion
            .send(attachment)
            .map_err(|_| anyhow::Error::msg("account media receiver lost"))
    }
    async fn materialize_media_members(
        &self,
        msg: &ChannelMessage,
        cancel: CancellationToken,
        allow_album: bool,
    ) -> Result<(Vec<MediaAttachment>, CancellationToken)> {
        ensure!(!cancel.is_cancelled(), "account media cancelled");
        let msg = msg.clone();
        let cancel_key = cancel.clone();
        let (keys, lifetime) = self
            .worker
            .call_before_native_handoff(move |s| {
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
                        && a.trusted_peer
                            .as_ref()
                            .is_none_or(TrustedPeerProof::current)
                        && s.gate.check_chat(a.captured).is_ok(),
                    "account media receipt denied"
                );
                let m = a
                    .media
                    .as_mut()
                    .ok_or_else(|| anyhow::Error::msg("account media descriptor absent"))?;
                ensure!(
                    !m.members.is_empty()
                        && (allow_album || m.members.len() == 1)
                        && m.members
                            .iter()
                            .all(|member| member.stage == MediaStage::Ready),
                    "account media already consumed or unsupported"
                );
                let deadline = a.deadline.min(now + MEDIA_TIMEOUT);
                let lifetime = m.lifetime.clone();
                let keys = m
                    .members
                    .iter_mut()
                    .map(|member| {
                        member.stage = MediaStage::Queued;
                        MediaKey {
                            id: msg.id.clone(),
                            member_id: member.message_id,
                            captured: a.captured,
                            descriptor: member.descriptor,
                            deadline,
                            cancel: cancel_key.clone(),
                            lifetime: lifetime.clone(),
                        }
                    })
                    .collect::<Vec<_>>();
                Ok((keys, lifetime))
            })
            .await?;
        let batch = keys.len() > 1;
        let mut attachments = Vec::with_capacity(keys.len());
        for key in keys {
            let result = async {
                ensure!(!self.worker.stop.is_cancelled() && !key.expired(), "account media reservation revoked");
                let deadline = key.deadline;
                let (completion, rx) = oneshot::channel();
                self.media_tx.try_send(DeferredMediaOffer { key, completion })
                    .map_err(|_| anyhow::Error::msg("account media queue unavailable"))?;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => anyhow::bail!("account media cancelled"),
                    _ = lifetime.cancelled() => anyhow::bail!("account media revoked"),
                    _ = self.worker.stop.cancelled() => anyhow::bail!("account media actor closed"),
                    result = tokio::time::timeout_at(deadline.into(), rx) =>
                        result.ok().and_then(|r| r.ok()).ok_or_else(|| anyhow::Error::msg("account media unavailable")),
                }
            }.await;
            match result {
                Ok(attachment) => attachments.push(attachment),
                Err(error) => {
                    if batch {
                        lifetime.cancel();
                    }
                    return Err(error);
                }
            }
        }
        Ok((attachments, lifetime))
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
        && a.thread_ts == b.thread_ts
        && a.explicitly_addressed == b.explicitly_addressed
        && a.conversation_scope == b.conversation_scope
        && (a.conversation_scope != ChannelConversationScope::ReplyTarget
            || a.platform_sender_id == b.platform_sender_id)
        && a.channel == b.channel
        && a.timestamp == b.timestamp
        && a.channel_alias == b.channel_alias
}
fn original_matches(a: &ChannelMessage, b: &ChannelMessage) -> bool {
    projection_matches(a, b)
        && a.platform_sender_id == b.platform_sender_id
        && a.content == b.content
        && b.interruption_scope_id.is_none()
        && b.attachments.is_empty()
        && b.subject.is_none()
        && b.internal_sop_event.is_none()
        && !b.passive_context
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
    fn supports_runtime_model_switch(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        KIND
    }
    fn requires_individual_ingress(&self) -> bool {
        true
    }

    fn capability_declaration(
        &self,
    ) -> Option<zeroclaw_api::channel::ChannelCapabilityDeclaration> {
        use zeroclaw_api::channel::{CapabilityImplementation::*, ChannelCapabilityDeclaration};
        Some(ChannelCapabilityDeclaration {
            native_poll: Unsupported,
            outbound_text: Implemented,
            final_text_reply: Implemented,
            free_form_ask: Unsupported,
            draft_updates: Implemented,
            explicit_reaction_add: Implemented,
            reaction_remove: Unsupported,
            outbound_attachments: Unsupported,
            final_reply_attachment: Implemented,
            final_reply_sticker: Implemented,
            bound_text_question: Implemented,
            turn_approval: Implemented,
            sop_approval: Implemented,
            typing_indicator: Implemented,
            automatic_ack: Unsupported,
        })
    }

    /// TDLib permits native polls in private chats only with bots or Saved
    /// Messages; this adapter verifies a distinct ordinary private human.
    async fn native_poll_readiness(
        &self,
        recipient: &str,
    ) -> Option<ConversationCapabilityReadiness> {
        use ConversationCapabilityReadiness::{Blocked, Unknown};
        if recipient != self.owner_chat_id.to_string() {
            return Some(Blocked);
        }
        Some(
            self.worker
                .call_before_native_handoff(|state| {
                    Ok(if state.gate.capture().is_ok() {
                        Blocked
                    } else {
                        Unknown
                    })
                })
                .await
                .unwrap_or(Unknown),
        )
    }
    fn uses_cancel_token(&self) -> bool {
        true
    }
    fn set_cancel_token(&self, token: CancellationToken) {
        if let Ok(mut slot) = self.listener_cancel.lock() {
            *slot = Some(token);
        }
    }
    fn supports_free_form_ask(&self) -> bool {
        false
    }

    async fn request_choice(&self, _: &str, _: &[String], _: Duration) -> Result<Option<String>> {
        anyhow::bail!("Telegram Account requires a bound owner text question")
    }

    async fn request_bound_text_answer(
        &self,
        question: &str,
        choices: &[String],
        timeout: Duration,
    ) -> Result<AskOutcome> {
        use zeroclaw_api::tool::{TelegramPollOrigin, ToolExecutionContext};
        let ingress = zeroclaw_api::current_turn_ingress()
            .ok_or_else(|| anyhow::Error::msg("account question requires current ingress"))?;
        let execution = ToolExecutionContext::current().ok_or_else(|| {
            anyhow::Error::msg("account question requires tool execution context")
        })?;
        let agent = execution
            .agent_alias()
            .ok_or_else(|| anyhow::Error::msg("account question requires effective agent"))?;
        let cancel = execution
            .cancellation_token()
            .cloned()
            .ok_or_else(|| anyhow::Error::msg("account question requires turn cancellation"))?;
        let Some(TelegramPollOrigin::Exact {
            kind,
            channel,
            recipient,
        }) = execution.telegram_poll_origin()
        else {
            anyhow::bail!("account question route unavailable");
        };
        ensure!(
            kind == KIND
                && channel == &format!("{KIND}.{}", self.alias)
                && recipient == &self.owner_chat_id.to_string(),
            "account question route denied"
        );
        // Clamp before adding to Instant; the actor additionally clamps to
        // the remaining lifetime of the original active receipt.
        let caller_deadline = Instant::now() + timeout.min(TTL);
        let nonce = format!("{QUESTION_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let mut text = format!("Question [{nonce}]\n{question}");
        ensure!(
            !question.trim().is_empty() && control_preview_valid(question),
            "account question preview denied"
        );
        for (index, choice) in choices.iter().enumerate() {
            ensure!(
                !choice.trim().is_empty() && control_preview_valid(choice),
                "account question choice denied"
            );
            use std::fmt::Write as _;
            write!(text, "\n{}. {choice}", index + 1)?;
            ensure!(
                control_preview_valid(&text),
                "account question preview too long"
            );
        }
        if !choices.is_empty() {
            text.push_str(&format!("\nReply: {nonce} choose N"));
        }
        text.push_str(&format!(
            "\nFree text: {nonce} answer <text>\nDismiss: {nonce} dismiss"
        ));
        ensure!(
            control_preview_valid(&text),
            "account question preview denied"
        );
        let (sender, result) = oneshot::channel();
        let origin = ControlOrigin::Question {
            ingress,
            agent: agent.to_owned(),
            recipient: recipient.clone(),
        };
        let pending = PendingControl::Question(PendingQuestion {
            choices: choices.to_vec(),
            sender,
        });
        let deadline = self
            .enqueue_control_prompt(
                origin,
                nonce,
                text,
                pending,
                Some(caller_deadline),
                cancel.clone(),
            )
            .await?;
        tokio::select! { biased;
            _ = cancel.cancelled() => anyhow::bail!("account question cancelled"),
            _ = self.worker.stop.cancelled() => anyhow::bail!("account question transport closed"),
            response = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
                let response = result.await;
                if Instant::now() >= deadline {
                    // The actor may retire the slot before the waiting task
                    // observes its deadline. Do not misreport that as a
                    // transport error or return a late buffered answer.
                    std::future::pending().await
                } else {
                    response
                }
            }) => Ok(response??),
        }
    }

    async fn request_bound_text_approval(
        &self,
        receipt: &ChannelMessage,
        recipient: &str,
        agent: &str,
        history: &str,
        request: &ChannelApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<Option<AttributedApprovalResponse>> {
        // Cost override is a separate budget authority, not a tool decision.
        if request.tool_name == "cost_limit_override"
            || request.thread_ts.is_some()
            || (request.strict_session_prompt_approval
                && (request.raw_arguments.is_some() || request.arguments_summary.is_empty()))
        {
            return Ok(None);
        }
        let fail = |source| {
            Some(AttributedApprovalResponse::from_runtime(
                ChannelApprovalResponse::Deny,
                source,
            ))
        };
        if recipient != self.owner_chat_id.to_string() || receipt.reply_target != recipient {
            return Ok(fail(ApprovalSource::Unavailable));
        }
        let nonce = format!("{APPROVAL_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let text = crate::util::build_yesno_approval_prompt_with_actions(
            &nonce,
            &request.tool_name,
            &request.arguments_summary,
            request.position_counter(),
            false,
        );
        // Never split or trim approval previews.
        if text.encode_utf16().count() > 4096
            || text.len() > MAX_ACCOUNT_TEXT_BYTES
            || !control_preview_chars_valid(&request.tool_name)
            || !control_preview_chars_valid(&request.arguments_summary)
        {
            return Ok(fail(ApprovalSource::Unavailable));
        }
        let (decision, result) = oneshot::channel();
        let pending = PendingControl::Approval(crate::util::PendingApproval {
            destination: recipient.to_owned(),
            tool_name: request.tool_name.clone(),
            offered_actions: Some(vec![
                ChannelApprovalResponse::Approve,
                ChannelApprovalResponse::Deny,
            ]),
            strict_session_prompt_approval: request.strict_session_prompt_approval,
            sender: decision,
        });
        let origin = ControlOrigin::Approval {
            receipt: Box::new(receipt.clone()),
            route: (agent.to_owned(), history.to_owned()),
        };
        let deadline = match self
            .enqueue_control_prompt(origin, nonce, text, pending, None, cancel.clone())
            .await
        {
            Ok(deadline) => deadline,
            Err(_) => return Ok(fail(ApprovalSource::Unreachable)),
        };
        let response = tokio::select! { biased;
            _ = cancel.cancelled() => fail(ApprovalSource::Unreachable),
            _ = self.worker.stop.cancelled() => fail(ApprovalSource::Unreachable),
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => fail(ApprovalSource::TimedOut),
            result = result => match result {
                Ok(response) => Some(AttributedApprovalResponse::operator(response)),
                Err(_) => fail(ApprovalSource::Unreachable),
            },
        };
        Ok(response)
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
                let admitted = match match (&p.trusted_peer, &p.media) {
                    (Some(peer), None) => s.gate.admit_trusted_text(
                        p.captured,
                        &p.meta,
                        unix_now()?,
                        msg.content.clone(),
                        peer,
                    ),
                    (None, Some(PendingMedia::Album { album_id, members })) => {
                        let metas: Vec<_> = members.iter().map(|(meta, _)| *meta).collect();
                        s.gate.admit_album(
                            p.captured,
                            *album_id,
                            &metas,
                            unix_now()?,
                            msg.content.clone(),
                        )
                    }
                    (None, _) => {
                        s.gate
                            .admit_text(p.captured, &p.meta, unix_now()?, msg.content.clone())
                    }
                    (Some(_), Some(_)) => Err(Denied::WrongPeer),
                } {
                    Ok(a) => a,
                    Err(Denied::StoreUnknown) => {
                        s.clear_captures();
                        return Err(anyhow::Error::msg("account admission unknown"));
                    }
                    Err(_) => return Ok(false),
                };
                let trusted_lifetime = if p.trusted_peer.is_some() {
                    Some(
                        s.selective_grant
                            .as_ref()
                            .ok_or_else(|| anyhow::Error::msg("account text grant absent"))?
                            .stop
                            .child_token(),
                    )
                } else {
                    None
                };
                let mut original = p.original;
                original.content.clear();
                s.active.insert(
                    msg.id,
                    Active {
                        trusted_peer: p.trusted_peer,
                        trusted_lifetime,
                        control_prompt: None,
                        draft: None,
                        media: p.media.map(|media| media.into_active(p.meta.message_id)),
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
                        voice_preparation: None,
                    },
                );
                Ok(true)
            })
            .await
    }
    async fn resolve_protected_sop_gate(
        &self,
        msg: &ChannelMessage,
        agent: &str,
        effect: Box<dyn FnOnce() -> Result<()> + Send>,
    ) -> Result<()> {
        let mut words = msg.content.split_whitespace();
        ensure!(
            matches!((words.next(), words.next(), words.next()),
                (Some(choice), Some(_), None)
                    if zeroclaw_api::channel::GateChoiceKind::from_id(choice)
                        .is_some_and(|kind| !kind.collects_text())
            ),
            "account SOP gate control text required"
        );
        let msg = msg.clone();
        let agent = agent.to_owned();
        self.worker
            .call(move |s| {
                s.expire(Instant::now());
                let active = s
                    .active
                    .get(&msg.id)
                    .context("account gate receipt absent")?;
                ensure!(
                    !active.bound
                        && active.media.is_none()
                        && !active.claimed
                        && projection_matches(&active.original, &msg)
                        && active.original.platform_sender_id == msg.platform_sender_id
                        && s.route.as_ref().is_some_and(|(owner, _)| owner == &agent)
                        && s.proactive_current(active.captured, s.chat_consent_revision),
                    "account gate authority denied"
                );
                let active = s
                    .active
                    .get_mut(&msg.id)
                    .context("account gate receipt absent")?;
                let admitted = active
                    .admitted
                    .take()
                    .context("account gate already consumed")?;
                active.claimed = true;
                let text = s
                    .gate
                    .bind_text(admitted)
                    .map_err(|_| anyhow::Error::msg("account gate authority stale"))?;
                ensure!(text == msg.content, "account gate content changed");
                // The actor serializes this synchronous effect against consent
                // revocation and identity changes. No detached readiness verdict.
                effect()
            })
            .await
    }

    async fn inbound_authority_current(&self, msg: &ChannelMessage) -> Result<bool> {
        let msg = msg.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                Ok(s.active.get(&msg.id).is_some_and(|a| {
                    !a.bound
                        && projection_matches(&a.original, &msg)
                        && a.trusted_peer
                            .as_ref()
                            .is_none_or(TrustedPeerProof::current)
                        && s.gate.check_chat(a.captured).is_ok()
                }))
            })
            .await
    }
    async fn inbound_media_status(&self, msg: &ChannelMessage) -> DeferredMediaStatus {
        let msg = msg.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let Some(a) = s.active.get(&msg.id) else {
                    return Ok(DeferredMediaStatus::Blocked);
                };
                if !a.bound
                    || !projection_matches(&a.original, &msg)
                    || a.trusted_peer.as_ref().is_some_and(|peer| !peer.current())
                    || s.gate.check_chat(a.captured).is_err()
                {
                    return Ok(DeferredMediaStatus::Blocked);
                }
                Ok(match &a.media {
                    None => DeferredMediaStatus::None,
                    Some(m)
                        if !a.sent
                            && !m.members.is_empty()
                            && (m
                                .members
                                .iter()
                                .all(|member| member.stage == MediaStage::Ready)
                                || m.members
                                    .iter()
                                    .all(|member| member.stage == MediaStage::Done)) =>
                    {
                        let descriptor = m.members[0].descriptor;
                        DeferredMediaStatus::Ready {
                            kind: descriptor.kind(),
                            duration_secs: descriptor.duration_secs,
                        }
                    }
                    Some(_) => DeferredMediaStatus::Blocked,
                })
            })
            .await
            .unwrap_or(DeferredMediaStatus::Blocked)
    }

    async fn inbound_text_lifetime(
        &self,
        msg: &ChannelMessage,
    ) -> Result<Option<CancellationToken>> {
        let msg = msg.clone();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let active = s
                    .active
                    .get(&msg.id)
                    .ok_or_else(|| anyhow::Error::msg("account receipt absent"))?;
                ensure!(
                    active.bound
                        && projection_matches(&active.original, &msg)
                        && s.gate.check_chat(active.captured).is_ok()
                        && active
                            .trusted_peer
                            .as_ref()
                            .is_none_or(TrustedPeerProof::current),
                    "account inbound text authority denied"
                );
                Ok(active.trusted_lifetime.clone())
            })
            .await
    }

    async fn materialize_inbound_media(
        &self,
        msg: &ChannelMessage,
        cancel: CancellationToken,
    ) -> Result<(MediaAttachment, CancellationToken)> {
        let (mut attachments, lifetime) =
            self.materialize_media_members(msg, cancel, false).await?;
        Ok((
            attachments
                .pop()
                .ok_or_else(|| anyhow::Error::msg("account media absent"))?,
            lifetime,
        ))
    }

    async fn materialize_inbound_media_batch(
        &self,
        msg: &ChannelMessage,
        cancel: CancellationToken,
    ) -> Result<(Vec<MediaAttachment>, CancellationToken)> {
        self.materialize_media_members(msg, cancel, true).await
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
                let expected_route = s.route.as_ref().is_some_and(|owner_route| {
                    if let Some(peer) = &a.trusted_peer {
                        peer.current()
                            && owner_route.0 == route.0
                            && crate::orchestrator::conversation_history_key(&a.original) == route.1
                    } else {
                        owner_route == &route
                    }
                });
                ensure!(
                    expected_route && projection_matches(&a.original, &msg),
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
                        && active.trusted_peer.is_none()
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
    async fn send_protected_sop_gate_notice(
        &self,
        agent: &str,
        recipient: &str,
        notice: &str,
        authority: ProtectedSopGateHandoff,
    ) -> Result<()> {
        ensure!(
            notice.len() <= 4096 && notice.encode_utf16().count() <= 4096,
            "account gate notice too long"
        );
        self.send_owner_text(
            Some(agent),
            &SendMessage::new(notice, recipient).suppress_voice(),
            Some(authority),
        )
        .await
    }

    async fn send(&self, message: &SendMessage) -> Result<()> {
        self.send_owner_text(None, message, None).await
    }
    async fn send_from_agent(&self, agent: &str, message: &SendMessage) -> Result<()> {
        self.send_owner_text(Some(agent), message, None).await
    }
    fn supports_outbound_send(&self) -> bool {
        !self.worker.stop.is_cancelled() && *self.worker.proactive_ready.borrow()
    }
    fn supports_draft_updates(&self) -> bool {
        // Only the explicit presentation mode enables previews. An actual
        // media/voice request is checked for this receipt before creation.
        self.stream_mode == StreamMode::Partial
    }
    fn draft_previews_require_unhooked_outbound(&self) -> bool {
        true
    }
    fn draft_requires_text_only(&self) -> bool {
        true
    }

    async fn draft_update_readiness(
        &self,
        message: &SendMessage,
    ) -> ConversationCapabilityReadiness {
        use ConversationCapabilityReadiness as R;
        if self.stream_mode != StreamMode::Partial {
            return R::Unsupported;
        }
        if !self.supports_draft_updates() || message.force_voice || !message.attachments.is_empty()
        {
            return R::Blocked;
        }
        let Ok(id) = self.outbound_receipt(message, false) else {
            return R::Blocked;
        };
        if message
            .cancellation_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return R::Blocked;
        }
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let Some(active) = s.active.get(&id) else {
                    return Ok(R::Unknown);
                };
                Ok(
                    if active.bound
                        && active.trusted_peer.is_none()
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

    async fn send_draft(&self, message: &SendMessage) -> Result<Option<String>> {
        if !self.supports_draft_updates() {
            return Ok(None);
        }
        ensure!(
            !message.force_voice
                && message.attachments.is_empty()
                && !message.content.trim().is_empty(),
            "account draft requires text-only reply"
        );
        let id = self.outbound_receipt(message, false)?;
        let handle = id.clone();
        // The dispatcher immediately emits Received/Planning, while a newly
        // confirmed draft is rate-limited. Show the first status in the
        // canonical placeholder itself rather than adding an early edit.
        let is_placeholder = message.content == zeroclaw_runtime::agent::loop_::DRAFT_PLACEHOLDER;
        let text = if is_placeholder {
            crate::util::localized_lifecycle_progress(ProgressEvent::Received)
        } else {
            message.content.clone()
        };
        let cancel = message.cancellation_token.clone();
        let cancel_before = cancel.clone();
        let handoff = Arc::new(OutboundHandoff::default());
        let offer_handoff = handoff.clone();
        let outbound = self.outgoing_tx.clone();
        let (completion, receipt) = oneshot::channel();
        let enqueued = self
            .worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                ensure!(
                    !cancel_before
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled),
                    "account draft cancelled"
                );
                let allowed = s.active.get(&id).is_some_and(|a| {
                    a.bound
                        && a.trusted_peer.is_none()
                        && !a.sent
                        && a.draft.is_none()
                        && s.gate.check_chat(a.captured).is_ok()
                });
                ensure!(allowed, "account draft authority denied");
                let active = s
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::Error::msg("account draft receipt absent"))?;
                let action = AccountDraftAction::Create;
                let revision = 0;
                let deadline = active.deadline.min(Instant::now() + COMMAND_TIMEOUT);
                outbound
                    .try_send(OutboundText {
                        handoff: offer_handoff.clone(),
                        purpose: OutboundPurpose::AgentDraft {
                            id,
                            revision,
                            action,
                        },
                        captured: active.captured,
                        text,
                        media: None,
                        permission: None,
                        voice_config: None,
                        cancel: cancel_before.clone(),
                        deadline,
                        completion,
                    })
                    .map_err(|_| anyhow::Error::msg("account outbound queue full"))?;
                // Consume the existing one-shot final receipt before the actor
                // can claim the queued create. Generic final fallback cannot post
                // another message even if the create result later becomes unknown.
                active.sent = true;
                active.draft = Some(ActiveDraft {
                    cancel: cancel_before,
                    revision,
                    pending: Some(PendingDraftAction {
                        action,
                        handoff: offer_handoff,
                    }),
                    confirmed: None,
                    answer_preview_started: !is_placeholder,
                    edits_blocked: false,
                    closed: false,
                });
                Ok(())
            })
            .await;
        if let Err(error) = enqueued {
            if !handoff.retire_unoffered(true) {
                self.worker.stop.cancel();
                anyhow::bail!("account draft outcome unknown");
            }
            if self
                .release_invisible_draft_create(&handle, &handoff, &cancel)
                .await
            {
                return Ok(None);
            }
            return Err(error);
        }
        match self
            .wait_outbound(receipt, cancel.clone(), handoff.clone(), COMMAND_TIMEOUT)
            .await
        {
            Ok(()) => Ok(Some(handle)),
            Err(error) => {
                if self
                    .release_invisible_draft_create(&handle, &handoff, &cancel)
                    .await
                {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        }
    }

    async fn update_draft(&self, recipient: &str, draft_id: &str, text: &str) -> Result<()> {
        self.mutate_draft(recipient, draft_id, DraftMutation::Preview(text.to_owned()))
            .await
    }
    // Raw tool status remains the trait's no-op. Only typed lifecycle
    // events rendered from the trusted Fluent catalog can reach a draft.
    async fn update_draft_lifecycle(
        &self,
        recipient: &str,
        draft_id: &str,
        event: ProgressEvent,
    ) -> Result<()> {
        if !self.supports_draft_updates() {
            return Ok(());
        }
        self.mutate_draft(
            recipient,
            draft_id,
            DraftMutation::Lifecycle(crate::util::localized_lifecycle_progress(event)),
        )
        .await
    }
    async fn finalize_draft(
        &self,
        recipient: &str,
        draft_id: &str,
        text: &str,
        _suppress_voice: bool,
    ) -> Result<()> {
        self.mutate_draft(
            recipient,
            draft_id,
            DraftMutation::Finalize(text.to_owned()),
        )
        .await
        .map_err(|_| {
            zeroclaw_api::channel::FinalizeUndelivered {
                reason: "account draft finalization not confirmed".into(),
            }
            .into()
        })
    }
    async fn finalize_draft_with_modality(
        &self,
        recipient: &str,
        draft_id: &str,
        text: &str,
        suppress_voice: bool,
        force_voice: bool,
    ) -> Result<()> {
        if force_voice && !suppress_voice {
            return Err(zeroclaw_api::channel::FinalizeUndelivered {
                reason: "account draft can only be finalized as text".into(),
            }
            .into());
        }
        self.finalize_draft(recipient, draft_id, text, suppress_voice)
            .await
    }
    async fn cancel_draft(&self, recipient: &str, draft_id: &str) -> Result<()> {
        self.mutate_draft(recipient, draft_id, DraftMutation::Cancel)
            .await
    }

    fn final_reply_attachment_max_bytes(&self) -> Option<u64> {
        Some(MAX_OUTBOUND_MEDIA_BYTES)
    }
    fn final_reply_attachment_caption_limit(&self) -> Option<usize> {
        Some(crate::util::MAX_MEDIA_CAPTION_CHARS)
    }
    fn final_reply_attachment_valid(&self, attachment: &MediaAttachment) -> bool {
        valid_outbound_document(attachment)
    }
    async fn final_reply_attachment_readiness(
        &self,
        recipient: &str,
        receipt: &str,
    ) -> ConversationCapabilityReadiness {
        if recipient != self.owner_chat_id.to_string() {
            return ConversationCapabilityReadiness::Blocked;
        }
        self.final_reply_content_readiness(recipient, receipt)
            .await
            .0
    }

    async fn final_reply_content_readiness(
        &self,
        recipient: &str,
        receipt: &str,
    ) -> (
        ConversationCapabilityReadiness,
        ConversationCapabilityReadiness,
    ) {
        use ConversationCapabilityReadiness as R;
        if recipient != self.owner_chat_id.to_string() {
            return (R::Blocked, R::Blocked);
        }
        let receipt = receipt.to_owned();
        self.worker
            .call_before_native_handoff(move |s| {
                s.expire(Instant::now());
                let Some(a) = s.active.get(&receipt) else {
                    return Ok((R::Unknown, R::Unknown));
                };
                if !a.bound
                    || a.trusted_peer.is_some()
                    || !a.reply_unspent()
                    || s.gate.check_chat(a.captured).is_err()
                {
                    return Ok((R::Blocked, R::Blocked));
                }
                let readiness = |permission| match permission {
                    Some(true) => R::Available,
                    Some(false) => R::Blocked,
                    None => R::Unknown,
                };
                Ok((
                    readiness(s.document_permission),
                    readiness(s.sticker_permission),
                ))
            })
            .await
            .unwrap_or((R::Unknown, R::Unknown))
    }
    /// Only shared runtime final response may consume the one-shot receipt.
    /// Progress, system notices and error routes must not consume it.
    async fn send_final(&self, message: &SendMessage) -> Result<()> {
        if !message.force_voice {
            return self
                .send_final_bound(message, None, None, message.cancellation_token.clone())
                .await;
        }
        // Resolve once from the current owner-owned configuration. The
        // revision is checked at every later custody boundary.
        let (manager, fence) = self
            .voice_tts
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("account voice TTS unavailable"))?
            .resolve(&self.alias)?;
        let cancel = message
            .cancellation_token
            .as_ref()
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        let delivery = self.send_final_bound(
            message,
            Some((manager, fence.clone())),
            None,
            Some(cancel.clone()),
        );
        tokio::pin!(delivery);
        tokio::select! { biased;
            _ = fence.live.changed_since(fence.revision) => {
                // Never drop a submitted send without resolving its existing
                // custody. Only this reply's child is cancelled.
                cancel.cancel();
                let _ = delivery.await;
                anyhow::bail!("account voice configuration changed");
            }
            result = &mut delivery => result,
        }
    }

    fn supports_final_sticker_search(&self) -> bool {
        true
    }

    async fn final_reply_sticker_readiness(
        &self,
        recipient: &str,
        receipt: &str,
    ) -> ConversationCapabilityReadiness {
        self.final_reply_content_readiness(recipient, receipt)
            .await
            .1
    }

    async fn send_final_sticker(
        &self,
        message: &SendMessage,
        selection: StickerSelection,
        policy_current: FinalStickerPolicy,
    ) -> Result<()> {
        ensure!(
            message.content == selection.emoji()
                && message.suppress_voice
                && !message.force_voice
                && message.attachments.is_empty()
                && policy_current(),
            "account sticker reply denied"
        );
        self.send_final_bound(
            message,
            None,
            Some((selection, policy_current)),
            message.cancellation_token.clone(),
        )
        .await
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
        enrolled_with_tts(db, None).await
    }

    async fn enrolled_with_tts(
        db: PathBuf,
        voice_tts: Option<(String, zeroclaw_config::live::LiveConfigHandle)>,
    ) -> (
        Arc<TelegramAccountChannel>,
        async_mpsc::Receiver<OutboundText>,
        NativeIdentityEpoch,
    ) {
        enrolled_with_tts_and_stream_mode(db, voice_tts, StreamMode::Off).await
    }

    async fn enrolled_with_tts_and_stream_mode(
        db: PathBuf,
        voice_tts: Option<(String, zeroclaw_config::live::LiveConfigHandle)>,
        stream_mode: StreamMode,
    ) -> (
        Arc<TelegramAccountChannel>,
        async_mpsc::Receiver<OutboundText>,
        NativeIdentityEpoch,
    ) {
        let (channel, outbound) = TelegramAccountChannel::open_with_tts_and_stream_mode(
            "private".into(),
            ENROLLMENT,
            db,
            voice_tts,
            stream_mode,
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
            chat_id: ChatId::new(42).unwrap(),
            sender_id: 42,
            message_id: 7,
            sent_at_secs: now,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body,
        };
        (receipt, update)
    }

    async fn admitted_text(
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
        (msg, listener)
    }

    async fn bound_text(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
    ) -> (ChannelMessage, tokio::task::JoinHandle<Result<()>>) {
        let (msg, listener) = admitted_text(channel, epoch).await;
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
        assert!(DeferredMediaDescriptor::voice_note(7, 128, 128, 2, "audio/wav").is_err());
        let m4a = include_bytes!("testdata/silent.m4a");
        let descriptor = DeferredMediaDescriptor::voice_note(
            7,
            m4a.len() as i64,
            m4a.len() as i64,
            1,
            "audio/mp4",
        )
        .unwrap();
        assert!(
            descriptor
                .attachment(b"ID3\x04\0\0\0\0\0\0".to_vec())
                .is_err()
        );
        let mp3 = DeferredMediaDescriptor::audio_file(
            7,
            m4a.len() as i64,
            m4a.len() as i64,
            1,
            "audio/mpeg",
        )
        .unwrap();
        assert!(mp3.attachment(m4a.to_vec()).is_err());
        assert!(DeferredMediaDescriptor::audio_file(7, 128, 128, 1, "video/mp4").is_err());
        assert!(DeferredMediaDescriptor::audio_file(8, 128, 128, 301, "audio/mpeg").is_err());
        assert!(DeferredMediaDescriptor::audio_file(8, 128, 3_000_000, 2, "audio/mpeg").is_err());
    }

    #[test]
    fn document_descriptor_validates_bounded_text_and_pdf_bytes() {
        let doc = DeferredMediaDescriptor::document(7, 128, 128, "text/markdown").unwrap();
        assert_eq!(doc.kind(), DeferredMediaKind::Document);
        let attachment = doc.attachment(b"# heading\nvalid\ttext".to_vec()).unwrap();
        assert_eq!(attachment.file_name, "attachment.txt");
        assert_eq!(attachment.mime_type.as_deref(), Some("text/plain"));
        for data in [vec![], vec![0xff], vec![0], vec![0x1b], vec![b'x'; 129]] {
            assert!(doc.attachment(data).is_err());
        }
        for (mime, name, bytes) in [
            (
                "text/csv",
                "attachment.csv",
                b"name,value\nexample,42".as_slice(),
            ),
            (
                "application/json",
                "attachment.json",
                br#"{"value":42}"#.as_slice(),
            ),
            (
                "application/pdf",
                "attachment.pdf",
                include_bytes!("../../../tests/fixtures/test_document.pdf").as_slice(),
            ),
        ] {
            let size = bytes.len() as i64;
            let descriptor = DeferredMediaDescriptor::document(7, size, size, mime).unwrap();
            let attachment = descriptor.attachment(bytes.to_vec()).unwrap();
            assert_eq!(attachment.file_name, name);
            assert_eq!(attachment.mime_type.as_deref(), Some(mime));
            assert_eq!(attachment.data, bytes);
            assert!(descriptor.attachment(vec![0]).is_err());
        }
        let pdf = DeferredMediaDescriptor::document(7, 128, 128, "application/pdf").unwrap();
        assert!(pdf.attachment(b"not a PDF".to_vec()).is_err());
        assert!(pdf.attachment(vec![0; 129]).is_err());
        assert!(doc.attachment(b"%PDF-1.7\n".to_vec()).is_err());
        assert!(
            DeferredMediaDescriptor::document(7, 128, 128, "application/octet-stream").is_err()
        );
        assert!(DeferredMediaDescriptor::document(7, 128, 3_000_000, "text/plain").is_err());
    }

    #[tokio::test]
    async fn photo_materialization_requires_exact_bound_receipt_and_revocation_retires_it() {
        for (revoke, call, timeout_read) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, true, true),
        ] {
            use zeroclaw_api::channel::DeferredMediaStatus;
            let dir = private_test_dir();
            let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
            if call {
                let voice = channel.prepare_native_voice_consent().await.unwrap();
                channel.grant_native_voice_consent(voice).await.unwrap();
                let cutoff = unix_now().unwrap();
                tokio::time::timeout(Duration::from_secs(3), async {
                    while unix_now().unwrap() <= cutoff {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            }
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
            if timeout_read {
                channel.authorize_media_read(epoch, &claim).await.unwrap();
            }
            let mut active_lease = None;
            if call {
                let observed = channel.begin_native_call_observation(epoch).await.unwrap();
                assert!(
                    channel
                        .record_native_incoming_call(observed, 42, 19, -31)
                        .await
                        .unwrap()
                );
                let offer = channel
                    .prepare_native_incoming_call()
                    .await
                    .unwrap()
                    .unwrap();
                channel.accept_native_incoming_call(offer).await.unwrap();
                let lease = channel
                    .take_native_incoming_call(epoch)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    !claim.cancelled_or_expired(),
                    "pre-call receipt remains owned by its ordinary turn"
                );
                if timeout_read {
                    active_lease = Some(lease);
                } else {
                    channel.stop_native_call(lease.authority()).await.unwrap();
                }
                assert!(!claim.cancelled_or_expired());
            }
            if revoke {
                channel.revoke_native_chat_consent().await.unwrap();
                assert!(channel.authorize_media_read(epoch, &claim).await.is_err());
                assert!(work.await.is_err());
            } else {
                if !timeout_read {
                    channel.authorize_media_read(epoch, &claim).await.unwrap();
                }
                if call {
                    // Real parked actor: the pre-projection authority future
                    // yields instead of blocking the polling/native owner.
                    let (entered_tx, entered_rx) = oneshot::channel();
                    let (release_tx, release_rx) = mpsc::sync_channel(1);
                    assert!(
                        channel
                            .worker
                            .tx
                            .try_send(Box::new(move |_| {
                                let _ = entered_tx.send(());
                                let _ = release_rx.recv();
                            }))
                            .is_ok()
                    );
                    entered_rx.await.unwrap();
                    let check = channel.native_media_read_current(epoch, &claim);
                    tokio::pin!(check);
                    assert!(matches!(
                        std::future::poll_fn(|cx| Poll::Ready(check.as_mut().poll(cx))).await,
                        Poll::Pending
                    ));
                    if timeout_read {
                        assert!(check.await.is_err());
                        release_tx.send(()).unwrap();
                        let lease = active_lease.as_ref().unwrap();
                        assert!(lease.check_current(epoch).is_ok());
                        assert!(!channel.native_transport_is_sealed());
                    } else {
                        release_tx.send(()).unwrap();
                        assert!(check.await.unwrap());
                    }
                }
                if timeout_read {
                    drop(claim);
                    assert!(work.await.is_err());
                    let lease = active_lease.take().unwrap();
                    assert!(lease.check_current(epoch).is_ok());
                    channel.stop_native_call(lease.authority()).await.unwrap();
                    assert!(!channel.native_transport_is_sealed());
                    channel.close().await.unwrap();
                    listener.abort();
                    continue;
                }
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
                enrolled(dir.path().join(format!("enabled-{revoke}.sqlite"))).await;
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
    async fn ordinary_account_poll_readiness_is_exact_known_block_or_unknown() {
        use zeroclaw_api::channel::{
            ConversationCapabilityReadiness::{Blocked, Unknown},
            PollRequest,
        };
        use zeroclaw_api::tool::{TelegramPollOrigin, Tool, ToolExecutionContext};
        use zeroclaw_config::policy::SecurityPolicy;
        use zeroclaw_tools::{channel_capabilities::ChannelCapabilitiesTool, poll::PollTool};
        let dir = private_test_dir();
        let (channel, mut outbound, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let adapter: Arc<dyn Channel> = channel.clone();
        let map = Arc::new(parking_lot::RwLock::new(std::collections::HashMap::from([
            ("telegram_account.private".to_owned(), adapter),
        ])));
        let security = Arc::new(SecurityPolicy::default());
        let discovery = ChannelCapabilitiesTool::new(security.clone(), map.clone());
        let context = ToolExecutionContext::default().with_telegram_poll_origin(Some(
            TelegramPollOrigin::exact("telegram_account", "private", "42"),
        ));
        let report = discovery
            .execute_with_context(serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(report.success);
        crate::channel_capability_contract::assert_discovery_report(
            report.output.data().unwrap(),
            true,
            "blocked",
        );
        assert!(!channel.supports_outbound_send());
        assert!(!channel.supports_free_form_ask());
        let paced = crate::paced_channel::PacedChannel::wrap(
            channel.clone(),
            &zeroclaw_config::schema::TelegramConfig {
                reply_min_interval_secs: 1,
                reply_queue_depth_max: 4,
                ..Default::default()
            },
        );
        assert!(!paced.supports_outbound_send());
        assert!(!paced.supports_free_form_ask());
        assert_eq!(
            paced.capability_declaration(),
            channel.capability_declaration()
        );
        let poll = PollTool::new(security, map);
        let result = poll
            .execute_with_context(
                serde_json::json!({"question":"Choose","options":["A","B"]}),
                &context,
            )
            .await
            .unwrap();
        assert!(!result.success);
        assert_eq!(channel.native_poll_readiness("42").await, Some(Blocked));
        assert_eq!(channel.native_poll_readiness("99").await, Some(Blocked));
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
        // A read-only readiness probe must fail Unknown without sealing
        // the native actor when it cannot acquire the serialized state.
        let release = park_worker_for_timeout(&channel).await;
        let readiness = channel.native_poll_readiness("42").await;
        release.send(()).unwrap();
        assert_eq!(readiness, Some(Unknown));
        assert!(!channel.native_transport_is_sealed());
        assert_eq!(channel.native_poll_readiness("42").await, Some(Blocked));
        assert!(outbound.try_recv().is_err());
        // Revoked Chat is still known ineligible; stale native identity is
        // different evidence. No other recipient becomes available.
        channel.revoke_native_chat_consent().await.unwrap();
        assert_eq!(channel.native_poll_readiness("42").await, Some(Blocked));
        channel.invalidate_identity().await.unwrap();
        let report = discovery
            .execute_with_context(serde_json::json!({}), &context)
            .await
            .unwrap();
        assert!(report.success);
        crate::channel_capability_contract::assert_discovery_report(
            report.output.data().unwrap(),
            true,
            "unknown",
        );
        assert_eq!(channel.native_poll_readiness("42").await, Some(Unknown));
        assert_eq!(channel.native_poll_readiness("99").await, Some(Blocked));
        assert!(outbound.try_recv().is_err());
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
    async fn account_partial_streaming_uses_one_confirmed_server_id_and_exact_receipt() {
        use ConversationCapabilityReadiness as R;
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled_with_tts_and_stream_mode(
            dir.path().join("receipts.sqlite"),
            None,
            StreamMode::Partial,
        )
        .await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let initial = SendMessage::reply_to(&msg, "...");
        assert_eq!(channel.draft_update_readiness(&initial).await, R::Available);
        let mut forged = initial.clone();
        forged.in_reply_to = Some("another receipt".into());
        assert_ne!(channel.draft_update_readiness(&forged).await, R::Available);
        assert_ne!(
            channel
                .draft_update_readiness(&initial.clone().force_voice())
                .await,
            R::Available
        );
        let (draft, ()) = tokio::join!(channel.send_draft(&initial), async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            assert_eq!(claim.draft_action(), Some(AccountDraftAction::Create));
            assert_eq!(
                claim.text(),
                zeroclaw_runtime::i18n::get_required_cli_string(
                    "channel-runtime-progress-received"
                )
            );
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            claim.begin_native_handoff().unwrap();
            assert_eq!(
                channel
                    .complete_native_claim_with_server_id(
                        epoch,
                        claim,
                        SubmissionOutcome::Delivered,
                        Some(456)
                    )
                    .await
                    .unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        let draft = draft.unwrap().unwrap();
        assert_eq!(draft, msg.id);
        assert!(channel.send_draft(&initial).await.is_err());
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
                .update_draft("42", "456", "raw server id")
                .await
                .is_err()
        );
        assert!(
            channel
                .update_draft_lifecycle("99", &draft, ProgressEvent::RunningTool)
                .await
                .is_err()
        );
        assert!(
            channel
                .update_draft_lifecycle("42", "456", ProgressEvent::RunningTool)
                .await
                .is_err()
        );
        channel
            .update_draft("42", &draft, "too soon")
            .await
            .unwrap();
        assert!(outbound.try_recv().is_err());
        // Finalization bypasses preview throttling but may only edit the confirmed ID.
        let (finalized, ()) = tokio::join!(
            channel.finalize_draft("42", &draft, "final answer", false),
            async {
                let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                assert_eq!(
                    claim.draft_action(),
                    Some(AccountDraftAction::Edit {
                        message_id: 456,
                        finalize: true
                    })
                );
                assert_eq!(claim.text(), "final answer");
                channel.validate_native_claim(epoch, &claim).await.unwrap();
                claim.begin_native_handoff().unwrap();
                assert_eq!(
                    channel
                        .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Delivered
                );
            }
        );
        finalized.unwrap();
        assert!(
            channel
                .update_draft("42", &draft, "late edit")
                .await
                .is_err()
        );
        assert!(channel.cancel_draft("42", &draft).await.is_err());
        let _ = channel
            .update_draft_lifecycle("42", &draft, ProgressEvent::FinalizingResponse)
            .await;
        assert!(outbound.try_recv().is_err());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_draft_proven_no_visible_create_releases_one_final_only() {
        use ConversationCapabilityReadiness as R;
        for (offered, unknown, cancelled) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (false, false, true),
        ] {
            let dir = private_test_dir();
            let (channel, mut outbound, epoch) = enrolled_with_tts_and_stream_mode(
                dir.path().join("receipts.sqlite"),
                None,
                StreamMode::Partial,
            )
            .await;
            let (msg, listener) = bound_text(&channel, epoch).await;
            let cancel = CancellationToken::new();
            let placeholder = SendMessage::reply_to(&msg, "...").with_cancellation(cancel.clone());
            let (draft, ()) = tokio::join!(channel.send_draft(&placeholder), async {
                let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                assert_eq!(claim.draft_action(), Some(AccountDraftAction::Create));
                if offered {
                    channel.validate_native_claim(epoch, &claim).await.unwrap();
                    claim.begin_native_handoff().unwrap();
                }
                if cancelled {
                    cancel.cancel();
                }
                let outcome = if unknown {
                    SubmissionOutcome::Unknown
                } else {
                    SubmissionOutcome::Rejected
                };
                assert_eq!(
                    channel
                        .complete_native_claim(epoch, claim, outcome)
                        .await
                        .unwrap(),
                    outcome
                );
            });
            let response = SendMessage::reply_to(&msg, "ordinary final");
            if unknown || cancelled {
                assert!(draft.is_err());
                assert!(channel.send_final(&response).await.is_err());
                assert_eq!(channel.native_transport_is_sealed(), unknown);
            } else {
                assert!(draft.unwrap().is_none());
                assert!(!channel.native_transport_is_sealed());
                assert_ne!(
                    channel.draft_update_readiness(&placeholder).await,
                    R::Available
                );
                assert!(channel.send_draft(&placeholder).await.is_err());
                let (finalized, ()) = tokio::join!(channel.send_final(&response), async {
                    let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                    assert_eq!(claim.draft_action(), None);
                    channel.validate_native_claim(epoch, &claim).await.unwrap();
                    claim.begin_native_handoff().unwrap();
                    channel
                        .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                        .await
                        .unwrap();
                });
                finalized.unwrap();
                assert!(channel.send_final(&response).await.is_err());
            }
            assert!(outbound.try_recv().is_err());
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn account_draft_permanent_delete_retires_only_confirmed_target_before_ffi() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled_with_tts_and_stream_mode(
            dir.path().join("receipts.sqlite"),
            None,
            StreamMode::Partial,
        )
        .await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let placeholder = SendMessage::reply_to(&msg, "...");
        let (draft, ()) = tokio::join!(channel.send_draft(&placeholder), async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            claim.begin_native_handoff().unwrap();
            channel
                .complete_native_claim_with_server_id(
                    epoch,
                    claim,
                    SubmissionOutcome::Delivered,
                    Some(456),
                )
                .await
                .unwrap();
        });
        let draft = draft.unwrap().unwrap();
        let (finalized, ()) = tokio::join!(
            channel.finalize_draft("42", &draft, "final answer", false),
            async {
                let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                channel
                    .retire_deleted_native_messages(epoch, 41, vec![456])
                    .await
                    .unwrap();
                channel
                    .retire_deleted_native_messages(epoch, 42, vec![457])
                    .await
                    .unwrap();
                channel.validate_native_claim(epoch, &claim).await.unwrap();
                channel
                    .retire_deleted_native_messages(epoch, 42, vec![456])
                    .await
                    .unwrap();
                assert!(claim.begin_native_handoff().is_err());
                assert_eq!(
                    channel
                        .complete_native_claim(epoch, claim, SubmissionOutcome::Rejected)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Rejected
                );
            }
        );
        assert!(
            finalized
                .unwrap_err()
                .downcast_ref::<zeroclaw_api::channel::FinalizeUndelivered>()
                .is_some()
        );
        assert!(!channel.native_transport_is_sealed());
        assert!(
            channel
                .send_final(&SendMessage::reply_to(&msg, "must not recreate"))
                .await
                .is_err()
        );
        assert!(outbound.try_recv().is_err());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_partial_streaming_remains_off_or_unavailable_for_final_media_routes() {
        use ConversationCapabilityReadiness as R;
        for mode in [StreamMode::Off, StreamMode::Partial] {
            let dir = private_test_dir();
            let (channel, mut outbound, epoch) =
                enrolled_with_tts_and_stream_mode(dir.path().join("receipts.sqlite"), None, mode)
                    .await;
            let (msg, listener) = bound_text(&channel, epoch).await;
            let response = SendMessage::reply_to(&msg, "...");
            if mode == StreamMode::Off {
                assert_eq!(
                    channel.draft_update_readiness(&response).await,
                    R::Unsupported
                );
                assert!(channel.send_draft(&response).await.unwrap().is_none());
            } else {
                assert_eq!(
                    channel.draft_update_readiness(&response).await,
                    R::Available
                );
                let voice = response.clone().force_voice();
                assert_eq!(channel.draft_update_readiness(&voice).await, R::Blocked);
                assert!(channel.send_draft(&voice).await.is_err());
            }
            assert!(outbound.try_recv().is_err());
            // Readiness denial must not consume the one ordinary final receipt.
            let (finalized, ()) = tokio::join!(channel.send_final(&response), async {
                let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
                assert_eq!(claim.draft_action(), None);
                channel.validate_native_claim(epoch, &claim).await.unwrap();
                claim.begin_native_handoff().unwrap();
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap();
            });
            finalized.unwrap();
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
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
        for (authorized, offered) in [(false, false), (true, false), (true, true)] {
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
            if authorized {
                channel.validate_native_claim(epoch, &claim).await.unwrap();
                assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            }
            if offered {
                claim.begin_native_handoff().unwrap();
            }
            channel.revoke_native_chat_consent().await.unwrap();
            grant(&channel).await;
            assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            assert!(claim.begin_native_handoff().is_err());
            assert_eq!(
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap(),
                if offered {
                    SubmissionOutcome::Unknown
                } else {
                    SubmissionOutcome::Rejected
                }
            );
            assert!(waiter.await.is_err());
            assert_eq!(channel.native_transport_is_sealed(), offered);
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn account_outbound_timeout_distinguishes_unoffered_from_unknown() {
        for offered in [false, true] {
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
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            if offered {
                claim.begin_native_handoff().unwrap();
            }
            let err = waiter.await.unwrap_err();
            assert_eq!(channel.native_transport_is_sealed(), offered);
            assert_eq!(
                err.to_string(),
                if offered {
                    "account send outcome unknown"
                } else {
                    "account send not offered"
                }
            );
            assert!(claim.begin_native_handoff().is_err());
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn account_postclaim_revocation_before_ffi_is_unoffered_unless_timeout_won() {
        for timeout_won in [false, true] {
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
            channel.validate_native_claim(epoch, &claim).await.unwrap();

            // Model scheduling between the irreversible marker CAS and the
            // last local revocation check, before invoking any native RPC.
            let (entered_tx, entered_rx) = oneshot::channel();
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let native = std::thread::spawn(move || {
                let result = claim.begin_native_handoff_with(|| {
                    let _ = entered_tx.send(());
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                });
                assert!(result.is_err());
                (claim, result)
            });
            tokio::time::timeout(COMMAND_TIMEOUT, entered_rx)
                .await
                .unwrap()
                .unwrap();
            channel.revoke_native_chat_consent().await.unwrap();
            if timeout_won {
                assert_eq!(
                    waiter.as_mut().await.unwrap_err().to_string(),
                    "account send outcome unknown"
                );
            }
            release_tx.send(()).unwrap();
            let (claim, _) = native.join().unwrap();
            assert!(claim.begin_native_handoff().is_err());
            if timeout_won {
                assert!(channel.native_transport_is_sealed());
            } else {
                assert_eq!(
                    channel
                        .complete_native_claim(epoch, claim, SubmissionOutcome::Unknown)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Rejected
                );
                assert!(waiter.await.is_err());
                assert!(!channel.native_transport_is_sealed());
            }
            channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    // Occupy the actual actor without filling its queue, so the tested
    // command is accepted but cannot start before its real deadline.
    async fn park_worker_for_timeout(channel: &TelegramAccountChannel) -> SyncSender<()> {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        assert!(
            channel
                .worker
                .tx
                .try_send(Box::new(move |_| {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(5));
                }))
                .is_ok()
        );
        tokio::time::timeout(COMMAND_TIMEOUT, entered_rx)
            .await
            .unwrap()
            .unwrap();
        release_tx
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn account_ordinary_dispatcher_timeout_preserves_active_voice_lease() {
        use ConversationCapabilityReadiness as R;
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        // Establish Voice alongside the ordinary Chat receipt before
        // exercising the unrelated dispatcher timeout.
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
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
        assert!(channel.admit_inbound(&msg).await.unwrap());
        assert!(channel.inbound_authority_current(&msg).await.unwrap());
        channel
            .update_native_document_permission(epoch, Some(true))
            .await
            .unwrap();
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observation, 42, 19, -31)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();

        // The exact ordinary receipt was admitted before call occupancy;
        // a parked pre-hook recheck does not own or close that voice lease.
        let release = park_worker_for_timeout(&channel).await;
        let current = channel.inbound_authority_current(&msg).await;
        release.send(()).unwrap();
        assert!(current.is_err());
        assert!(lease.check_current(epoch).is_ok());
        assert!(!channel.native_transport_is_sealed());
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
        assert_eq!(
            channel
                .final_reply_attachment_readiness("42", &msg.id)
                .await,
            R::Available
        );

        // The other three actual dispatcher boundaries see the same
        // still-authorized bound ordinary receipt. No physical media is
        // offered until the actor acknowledges the local reservation.
        let release = park_worker_for_timeout(&channel).await;
        let (status, readiness, materialized) = tokio::join!(
            channel.inbound_media_status(&msg),
            channel.final_reply_attachment_readiness("42", &msg.id),
            channel.materialize_inbound_media(&msg, CancellationToken::new()),
        );
        release.send(()).unwrap();
        assert_eq!(status, DeferredMediaStatus::Blocked);
        assert_eq!(readiness, R::Unknown);
        assert!(materialized.is_err());
        assert!(lease.check_current(epoch).is_ok());
        assert!(!channel.native_transport_is_sealed());
        // Serialized barrier proves the timed-out reservation cannot enqueue
        // a late offer when the parked actor resumes.
        channel.prepare_native_chat_consent().await.unwrap();
        assert!(offers.try_recv().is_err());
        assert!(outbound.try_recv().is_err());
        channel.stop_native_call(lease.authority()).await.unwrap();
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn voice_switch_preserves_ordinary_chat_and_retires_old_call_authority() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let chat = channel.prepare_native_chat_consent().await.unwrap();
        channel
            .grant_native_chat_consent_with_proactive(chat, true)
            .await
            .unwrap();
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        let (tx, mut inbound) = async_mpsc::channel(1);
        let worker = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
        let (receipt, update) = capture(&channel, epoch, "fixture".into());
        channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let msg = tokio::time::timeout(COMMAND_TIMEOUT, inbound.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();
        channel.start_typing("42").await.unwrap();

        // Capture the next ordinary receive before the Voice provider is
        // switched. It must not be rejected as a pre-grant message afterward.
        let date = unix_now().unwrap();
        let worker = channel.clone();
        let pending = std::thread::spawn(move || {
            let window = worker.begin_selective_receive_for(epoch)?;
            worker.capture_selective_receive(window, 8, date)
        })
        .join()
        .unwrap()
        .unwrap();
        let stale_observation = channel.begin_native_call_observation(epoch).await.unwrap();
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .admit_native_incoming_call(observation, 42, 19, -31)
                .await
                .unwrap()
        );
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();

        // This proactive send has already passed the local enqueue boundary
        // when the provider switch revokes the previous Voice permission.
        let proactive = SendMessage::new("proactive fixture", "42");
        let mut sending = Box::pin(channel.send_from_agent("agent", &proactive));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(sending.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let proactive_offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();

        channel.revoke_native_voice_consent().await.unwrap();
        assert!(lease.cancellation().is_cancelled());
        assert!(
            channel
                .check_native_call(epoch, lease.authority())
                .await
                .is_err()
        );
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        assert!(channel.supports_outbound_send());
        assert_eq!(
            channel.claim_native_typing(epoch).await.unwrap(),
            Some(true)
        );
        let proactive_claim = channel
            .claim_outbound_for(epoch, proactive_offer)
            .await
            .unwrap();
        channel
            .validate_native_claim(epoch, &proactive_claim)
            .await
            .unwrap();
        proactive_claim.begin_native_handoff().unwrap();
        assert_eq!(
            channel
                .complete_native_claim(epoch, proactive_claim, SubmissionOutcome::Delivered)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        sending.await.unwrap();

        channel
            .submit_selective_text(
                pending,
                TextUpdate {
                    chat_id: ChatId::new(42).unwrap(),
                    sender_id: 42,
                    message_id: 8,
                    sent_at_secs: date,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: "captured before Voice switch".into(),
                },
            )
            .await
            .unwrap();
        let pending_msg = tokio::time::timeout(COMMAND_TIMEOUT, inbound.recv())
            .await
            .unwrap()
            .unwrap();

        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(stale_observation, 42, 20, -32)
                .await
                .is_err()
        );
        assert!(channel.admit_inbound(&pending_msg).await.unwrap());
        channel.stop_typing("42").await.unwrap();
        assert_eq!(
            channel.claim_native_typing(epoch).await.unwrap(),
            Some(false)
        );

        let reply = SendMessage::reply_to(&msg, "ordinary response");
        let (sent, ()) = tokio::join!(channel.send_final(&reply), async {
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            assert_eq!(claim.text(), "ordinary response");
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            claim.begin_native_handoff().unwrap();
            assert_eq!(
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        sent.unwrap();
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn identity_invalidation_retires_authorized_chat_handoff_and_allows_idempotent_revocation()
     {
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
        channel.validate_native_claim(epoch, &claim).await.unwrap();
        channel.invalidate_identity().await.unwrap();
        assert!(claim.begin_native_handoff().is_err());
        channel.revoke_native_voice_consent().await.unwrap();
        channel.revoke_native_chat_consent().await.unwrap();
        assert!(!channel.native_transport_is_sealed());
        assert_eq!(
            channel
                .complete_native_claim(epoch, claim, SubmissionOutcome::Rejected)
                .await
                .unwrap(),
            SubmissionOutcome::Rejected
        );
        assert!(waiter.await.is_err());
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
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || worker.begin_selective_receive_for(epoch).map(|_| ()))
                .join()
                .unwrap()
                .is_err()
        );
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn explicit_voice_revoke_can_refresh_ticket_only_for_same_identity_epoch() {
        let dir = private_test_dir();
        let (channel, _, _) = enrolled(dir.path().join("receipts.sqlite")).await;
        let ticket = channel.prepare_native_voice_consent().await.unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(
            channel
                .native_voice_consent_ticket_current(&ticket)
                .await
                .is_err()
        );
        let refreshed = channel.prepare_native_voice_consent().await.unwrap();
        assert!(ticket.same_voice_identity_epoch(&refreshed));
        channel.invalidate_identity().await.unwrap();
        let new = channel.begin_authorization().await.unwrap();
        channel
            .verify_native_identity(
                new,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let replacement = channel.prepare_native_voice_consent().await.unwrap();
        assert!(!refreshed.same_voice_identity_epoch(&replacement));
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn passive_voice_consent_presentation_timeout_preserves_admitted_chat() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = admitted_text(&channel, epoch).await;
        assert!(channel.inbound_authority_current(&msg).await.unwrap());
        let presentation = channel.prepare_native_voice_consent().await.unwrap();
        // Dashboard status prepares and validates read-only presentations.
        // A genuine occupied actor must not seal its unrelated Chat transport.
        let release = park_worker_for_timeout(&channel).await;
        let (prepared, checked) = tokio::join!(
            channel.prepare_native_voice_consent(),
            channel.native_voice_consent_ticket_current(&presentation),
        );
        release.send(()).unwrap();
        assert!(prepared.is_err());
        assert!(checked.is_err());
        assert!(!channel.native_transport_is_sealed());
        assert!(channel.inbound_authority_current(&msg).await.unwrap());
        channel
            .native_voice_consent_ticket_current(&presentation)
            .await
            .unwrap();
        channel
            .inbound_runtime_bound(&msg, "agent", "history")
            .await
            .unwrap();
        assert!(!channel.inbound_authority_current(&msg).await.unwrap());
        channel.inbound_returned(&msg).await.unwrap();
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn final_content_readiness_recovers_after_occupied_actor() {
        use ConversationCapabilityReadiness as R;
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        channel
            .update_native_chat_media_permissions(epoch, Some(true), Some(true), None, None)
            .await
            .unwrap();
        let release = park_worker_for_timeout(&channel).await;
        assert_eq!(
            channel.final_reply_content_readiness("42", &msg.id).await,
            (R::Unknown, R::Unknown)
        );
        assert!(!channel.native_transport_is_sealed());
        release.send(()).unwrap();
        assert_eq!(
            channel.final_reply_content_readiness("42", &msg.id).await,
            (R::Available, R::Available)
        );
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_initial_outbound_enqueue_timeout_retires_without_sealing() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let response = SendMessage::reply_to(&msg, "response");
        let release = park_worker_for_timeout(&channel).await;
        assert!(channel.send_final(&response).await.is_err());
        assert!(!channel.native_transport_is_sealed());
        release.send(()).unwrap();
        // Serialized actor barrier: the timed out command could not have
        // enqueued its native offer after being released.
        channel.prepare_native_chat_consent().await.unwrap();
        assert!(matches!(
            outbound.try_recv(),
            Err(async_mpsc::error::TryRecvError::Empty)
        ));
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_unstarted_voice_preparation_timeout_never_synthesizes_or_seals() {
        use zeroclaw_config::schema::{
            AliasedAgentConfig, Config, OpenAITtsProviderConfig, TtsProviderConfig,
        };
        let server = wiremock::MockServer::start().await;
        let mut config = Config::default();
        config.tts.enabled = true;
        config.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                tts_provider: "openai.fixture".into(),
                ..Default::default()
            },
        );
        config.providers.tts.openai.insert(
            "fixture".into(),
            OpenAITtsProviderConfig {
                base: TtsProviderConfig {
                    api_key: Some("fixture-key".into()),
                    model: Some("fixture-model".into()),
                    uri: Some(format!("{}/v1/audio/speech", server.uri())),
                    response_format: Some("opus".into()),
                    ..Default::default()
                },
            },
        );
        let dir = private_test_dir();
        config
            .agents
            .get_mut("agent")
            .unwrap()
            .channels
            .push("telegram_account.private".into());
        config.channels.telegram_account.insert(
            "private".into(),
            zeroclaw_config::schema::TelegramAccountConfig {
                enabled: true,
                account_generation: ENROLLMENT.account_generation,
                self_id: ENROLLMENT.self_id,
                api_id: 1,
                native_library: dir
                    .path()
                    .join("native-fixture")
                    .to_string_lossy()
                    .into_owned(),
                state_directory: dir.path().to_string_lossy().into_owned(),
                web_vault: Some(zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into()),
                ..Default::default()
            },
        );
        crate::orchestrator::bind_verified_telegram_account_peer(
            &mut config,
            "private",
            ENROLLMENT.owner_id,
        )
        .unwrap();
        let live = zeroclaw_config::live::LiveConfig::new(config);
        let (channel, mut outbound, epoch) = enrolled_with_tts(
            dir.path().join("receipts.sqlite"),
            Some(("agent".into(), live.handle())),
        )
        .await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        channel
            .update_native_voice_permissions(epoch, Some(true), Some(false))
            .await
            .unwrap();
        let response = SendMessage::reply_to(
            &msg,
            "This verified owner reply is long enough for the configured speech provider.",
        )
        .force_voice();
        let release = park_worker_for_timeout(&channel).await;
        let result = channel.send_final(&response).await;
        release.send(()).unwrap();
        assert!(result.is_err());
        assert!(!channel.native_transport_is_sealed());
        channel.prepare_native_chat_consent().await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
        assert!(matches!(
            outbound.try_recv(),
            Err(async_mpsc::error::TryRecvError::Empty)
        ));
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn account_live_text_never_routes_reserved_controls_to_provider() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (lease, permit, _) = accepted_live_receive_permit(&channel, epoch).await;
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let date = unix_now().unwrap();
        let worker = channel.clone();
        let (approval, question, ordinary) = std::thread::spawn(move || {
            let window = permit.begin_receive(epoch).unwrap();
            let approval = worker.capture_selective_receive(window, 19, date).unwrap();
            let window = permit.begin_receive(epoch).unwrap();
            let question = worker.capture_selective_receive(window, 20, date).unwrap();
            let window = permit.begin_receive(epoch).unwrap();
            let ordinary = worker.capture_selective_receive(window, 21, date).unwrap();
            (approval, question, ordinary)
        })
        .join()
        .unwrap();
        for (receipt, key, body, expected) in [
            (approval, 19, "zc-approval-retired yes", false),
            (question, 20, "ZC-QUESTION-retired answer text", false),
            (ordinary, 21, "ordinary owner text", true),
        ] {
            let update = TextUpdate {
                chat_id: ChatId::from_private(42).unwrap(),
                sender_id: 42,
                message_id: key,
                sent_at_secs: date,
                ordinary_private_human: true,
                safe_unforwarded_non_ephemeral: true,
                body: body.into(),
            };
            assert_eq!(
                matches!(
                    channel
                        .claim_live_user_text(lease.authority(), Box::new(receipt), update)
                        .await
                        .unwrap(),
                    LiveUserTextClaim::Claimed(_)
                ),
                expected
            );
        }
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn account_unstarted_live_notice_timeout_leaves_receipt_unclaimed() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (lease, permit, _) = accepted_live_receive_permit(&channel, epoch).await;
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let date = unix_now().unwrap();
        let worker = channel.clone();
        let (permit, receipt) = std::thread::spawn(move || {
            let window = permit.begin_receive(epoch).unwrap();
            let receipt = worker.capture_selective_receive(window, 19, date).unwrap();
            (permit, receipt)
        })
        .join()
        .unwrap();
        let release = park_worker_for_timeout(&channel).await;
        assert!(
            channel
                .send_live_input_notice(LiveInputNotice::unsupported(receipt))
                .await
                .is_err()
        );
        assert!(!channel.native_transport_is_sealed());
        release.send(()).unwrap();
        channel.prepare_native_chat_consent().await.unwrap();
        assert!(matches!(
            outbound.try_recv(),
            Err(async_mpsc::error::TryRecvError::Empty)
        ));
        // A naturally repeated delivery of the same exact native metadata
        // can still claim its durable key; the skipped notice never wrote it.
        let worker = channel.clone();
        let receipt = std::thread::spawn(move || {
            let window = permit.begin_receive(epoch).unwrap();
            worker.capture_selective_receive(window, 19, date).unwrap()
        })
        .join()
        .unwrap();
        let update = TextUpdate {
            chat_id: ChatId::new(42).unwrap(),
            sender_id: 42,
            message_id: 19,
            sent_at_secs: date,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body: "repeated native delivery".into(),
        };
        assert!(matches!(
            channel
                .claim_live_user_text(lease.authority(), Box::new(receipt), update)
                .await
                .unwrap(),
            LiveUserTextClaim::Claimed(_)
        ));
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn late_approval_completion_cannot_clear_newer_pending_prompt() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (msg, listener) = bound_text(&channel, epoch).await;
        let request = ChannelApprovalRequest {
            tool_name: "shell".into(),
            arguments_summary: "pwd".into(),
            raw_arguments: None,
            position: None,
            thread_ts: None,
            strict_session_prompt_approval: false,
        };
        let cancel = CancellationToken::new();
        let mut old = Box::pin(channel.request_bound_text_approval(
            &msg,
            "42",
            "agent",
            "history",
            &request,
            cancel.clone(),
        ));
        assert!(matches!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(
                old.as_mut(),
                cx
            )))
            .await,
            std::task::Poll::Pending
        ));
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
        channel.validate_native_claim(epoch, &claim).await.unwrap();
        claim.begin_native_handoff().unwrap();

        // A caller-owned deadline can drop the waiting future before the
        // native owner reports terminal delivery. The original turn receipt
        // remains current, and another request may already be queued.
        drop(old);
        let mut next = Box::pin(
            channel.request_bound_text_approval(&msg, "42", "agent", "history", &request, cancel),
        );
        assert!(matches!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(
                next.as_mut(),
                cx
            )))
            .await,
            std::task::Poll::Pending
        ));
        let next_offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let OutboundPurpose::ControlPrompt { id, nonce } = &next_offer.purpose else {
            panic!("expected queued approval");
        };
        let (id, nonce, handoff) = (id.clone(), nonce.clone(), next_offer.handoff.clone());

        assert_eq!(
            channel
                .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                .await
                .unwrap(),
            SubmissionOutcome::Unknown
        );
        let current = channel
            .worker
            .call(move |s| {
                Ok(s.active
                    .get(&id)
                    .and_then(|active| active.control_prompt.as_ref())
                    .is_some_and(|approval| {
                        approval.nonce == nonce && Arc::ptr_eq(&approval.handoff, &handoff)
                    }))
            })
            .await
            .unwrap();
        assert!(
            current,
            "old completion must not clear the newer pending prompt"
        );

        // The sole native owner seals on Unknown; do not claim or replay the
        // newer offer. The pending caller sees a runtime denial, not a grant.
        channel.seal_native_transport();
        let response = next.await.unwrap().unwrap();
        assert_eq!(response.response, ChannelApprovalResponse::Deny);
        assert_ne!(response.source, ApprovalSource::Operator);
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_preoffer_actor_timeout_leaves_native_transport_available() {
        for before_claim in [true, false] {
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
            let (offer, claim) = if before_claim {
                (Some(offer), None)
            } else {
                (
                    None,
                    Some(channel.claim_outbound_for(epoch, offer).await.unwrap()),
                )
            };
            // Park the actual actor, not the external native owner. Its
            // preparation reply times out before the sole native handoff.
            let release_tx = park_worker_for_timeout(&channel).await;
            if let Some(offer) = offer {
                assert!(channel.claim_outbound_for(epoch, offer).await.is_err());
            }
            if let Some(claim) = claim {
                assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
                assert!(claim.begin_native_handoff().is_err());
                assert_eq!(
                    channel
                        .complete_native_claim(epoch, claim, SubmissionOutcome::Unknown)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Rejected
                );
            }
            assert!(!channel.native_transport_is_sealed());
            release_tx.send(()).unwrap();
            assert!(waiter.await.is_err());
            // No stale side effect and the same current Chat authority still
            // answers another actual actor command.
            channel.prepare_native_chat_consent().await.unwrap();
            assert!(!channel.native_transport_is_sealed());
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

    #[tokio::test]
    async fn account_incoming_call_requires_voice_and_exact_fresh_owner_offer() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        let chat_ticket = channel.prepare_native_chat_consent().await.unwrap();
        assert!(
            channel
                .grant_native_voice_consent(chat_ticket)
                .await
                .is_err()
        );
        let stale = channel.prepare_native_voice_consent().await.unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(channel.grant_native_voice_consent(stale).await.is_err());
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();

        for (peer, local, unique) in [(43, 7, -9), (42, 0, -9), (42, 7, 0)] {
            let obs = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                channel
                    .record_native_incoming_call(obs, peer, local, unique)
                    .await
                    .is_err()
            );
        }
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(obs, 42, 7, -9)
                .await
                .is_err()
        );
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(obs, 42, 7, -9)
                .await
                .unwrap()
        );
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            !channel
                .record_native_incoming_call(obs, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        let duplicate = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        assert!(
            channel
                .take_native_incoming_call(epoch)
                .await
                .unwrap()
                .is_none()
        );
        channel.accept_native_incoming_call(offer).await.unwrap();
        assert!(
            channel
                .accept_native_incoming_call(duplicate)
                .await
                .is_err()
        );
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.call_id(), 7);
        assert_eq!(lease.unique_id(), -9);
        assert!(
            channel
                .take_native_incoming_call(epoch)
                .await
                .unwrap()
                .is_none()
        );
        channel
            .check_native_call(epoch, lease.authority())
            .await
            .unwrap();
        let worker = channel.clone();
        let authority = lease.authority();
        std::thread::spawn(move || worker.check_native_call_now(epoch, authority))
            .join()
            .unwrap()
            .unwrap();

        // Explicit review is reachable during an already accepted call.
        // A busy actor cannot present another offer; losing this read-only
        // response must not close the unrelated active call.
        let release = park_worker_for_timeout(&channel).await;
        assert!(channel.prepare_native_incoming_call().await.is_err());
        assert!(!channel.native_transport_is_sealed());
        assert!(!lease.cancellation().is_cancelled());
        release.send(()).unwrap();
        assert!(
            channel
                .prepare_native_incoming_call()
                .await
                .unwrap()
                .is_none()
        );
        channel
            .check_native_call(epoch, lease.authority())
            .await
            .unwrap();

        channel.revoke_native_voice_consent().await.unwrap();
        assert!(lease.cancellation().is_cancelled());
        assert!(
            channel
                .check_native_call(epoch, lease.authority())
                .await
                .is_err()
        );
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || worker.begin_selective_receive_for(epoch).map(|_| ()))
                .join()
                .unwrap()
                .is_ok()
        );
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    async fn recap_call(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
        local: i32,
        unique: i64,
        id: &str,
    ) -> (NativeCallAuthority, TranscriptPermit) {
        use crate::speech_to_speech::voice_transcript::{TranscriptRole, TranscriptUpdate};
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .admit_native_incoming_call(observation, 42, local, unique)
                .await
                .unwrap()
        );
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        let authority = lease.authority();
        let worker = channel.clone();
        let capture = std::thread::spawn(move || {
            worker
                .claim_native_voice_media_now(&lease)
                .unwrap()
                .unwrap()
        })
        .join()
        .unwrap();
        capture.begin(id);
        capture.ready();
        capture.observe(
            TranscriptRole::Caller,
            "fixture observed speech",
            TranscriptUpdate::FinalSnapshot,
        );
        (authority, capture)
    }

    #[cfg(feature = "channel-speech-to-speech")]
    fn recap_route(proof: Arc<AtomicBool>) -> AutoSummaryRoute {
        let live =
            zeroclaw_config::live::LiveConfig::new(zeroclaw_config::schema::Config::default());
        AutoSummaryRoute {
            provider_ref: "custom.summary".into(),
            model: "fixture".into(),
            consent_nonce: "fixture-recap".into(),
            revision: live.handle().revision(),
            current: Arc::new(move || proof.load(Ordering::Acquire)),
            codex_account: None,
        }
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn automatic_recap_joins_exact_terminal_and_seal_once_without_viewer_or_fake_input() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let proof = Arc::new(AtomicBool::new(true));
        channel
            .set_auto_summary(Some(recap_route(proof.clone())))
            .await
            .unwrap();
        let mut completed = channel.take_auto_summary_receiver().unwrap();
        assert!(channel.take_auto_summary_receiver().is_err());
        let (first_id, first) = recap_call(&channel, epoch, 7, -9, "first-recap").await;
        channel
            .confirm_native_call_terminal(first_id)
            .await
            .unwrap();
        assert!(completed.try_recv().is_err());
        channel.stop_native_call(first_id).await.unwrap();
        first.finish();
        let first_claim = tokio::time::timeout(COMMAND_TIMEOUT, completed.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first_claim.snapshot().call_id, "first-recap");
        let status = channel.voice_transcript_status().await.unwrap();
        assert!(!status.enabled && status.last.is_none());
        channel
            .confirm_native_call_terminal(first_id)
            .await
            .unwrap();
        first.finish();
        assert!(completed.try_recv().is_err());

        // A later viewed call does not cancel the already admitted first claim.
        channel.set_voice_transcript_enabled(true).await.unwrap();
        let (second_id, second) = recap_call(&channel, epoch, 8, -10, "second-recap").await;
        assert!(!channel.native_recap_provider_ended(second_id));
        second.mark_graceful_end();
        assert!(channel.native_recap_provider_ended(second_id));
        second.finish();
        assert!(completed.try_recv().is_err());
        assert!(
            channel
                .claim_voice_summary(
                    "second-recap".into(),
                    "custom.summary".into(),
                    "fixture".into()
                )
                .await
                .is_err()
        );
        channel.stop_native_call(second_id).await.unwrap();
        channel
            .confirm_native_call_terminal(second_id)
            .await
            .unwrap();
        let second_claim = tokio::time::timeout(COMMAND_TIMEOUT, completed.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second_claim.snapshot().call_id, "second-recap");
        assert!(first_claim.current());
        assert!(
            channel
                .claim_voice_summary(
                    "second-recap".into(),
                    "custom.summary".into(),
                    "fixture".into()
                )
                .await
                .is_err()
        );
        channel.set_voice_transcript_enabled(false).await.unwrap();
        assert!(first_claim.current() && second_claim.current());
        assert!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .is_none()
        );

        // Same native receipt/handoff as a normal exact outbound text;
        // no inbound activity or original-message reply is fabricated.
        let mut send =
            Box::pin(channel.send_auto_summary(first_claim, "literal recap **text**".into()));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
        assert!(claim.is_auto_summary());
        assert_eq!(claim.chat_id().get(), 42);
        assert_eq!(claim.notice_reply_to(), None);
        assert_eq!(claim.text(), "literal recap **text**");
        channel.validate_native_claim(epoch, &claim).await.unwrap();
        claim.begin_native_handoff().unwrap();
        assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
        assert_eq!(
            channel
                .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        assert_eq!(send.await.unwrap(), "literal recap **text**");
        assert!(second_claim.current());

        // An uncertain stop never becomes a recap, even if a late terminal arrives.
        let (third_id, third) = recap_call(&channel, epoch, 9, -11, "aborted-recap").await;
        channel.abort_native_call_recap(third_id);
        channel.stop_native_call(third_id).await.unwrap();
        third.finish();
        channel
            .confirm_native_call_terminal(third_id)
            .await
            .unwrap();
        assert!(completed.try_recv().is_err());
        channel.set_auto_summary(None).await.unwrap();
        assert!(second_claim.cancellation().is_cancelled());
        assert!(
            channel
                .send_auto_summary(second_claim, "stale recap".into())
                .await
                .is_err()
        );
        assert!(outbound.try_recv().is_err());
        channel.close().await.unwrap();
    }

    #[cfg(all(
        feature = "channel-telegram-account",
        feature = "channel-speech-to-speech"
    ))]
    #[tokio::test]
    async fn recap_worker_generates_and_persists_only_confirmed_native_delivery() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        use zeroclaw_config::schema::{Config, WireApi};
        use zeroclaw_infra::session_backend::SessionBackend;
        let dir = private_test_dir();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id":"fixture","object":"chat.completion","created":0,"model":"recap-model",
                "choices":[{"index":0,"message":{"role":"assistant","content":"Delivered call recap"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}
            }))).expect(2).mount(&server).await;
        let mut config = Config::default();
        config.cost.enabled = false;
        config.data_dir = dir.path().to_path_buf();
        config
            .agents
            .entry("agent".into())
            .or_default()
            .summary_provider = zeroclaw_config::providers::ModelProviderRef::new("openai.summary");
        let model = &mut config
            .providers
            .models
            .openai
            .entry("summary".into())
            .or_default()
            .base;
        model.model = Some("recap-model".into());
        model.uri = Some(server.uri());
        model.api_key = Some("fixture-key".into());
        model.wire_api = Some(WireApi::ChatCompletions);
        let history = dir.path().join("history");
        std::fs::create_dir_all(&history).unwrap();
        let backend: Arc<dyn SessionBackend> =
            Arc::new(zeroclaw_infra::session_store::SessionStore::new(&history).unwrap());
        backend
            .append_exchange(
                "history",
                &[
                    zeroclaw_api::model_provider::ChatMessage::user("ordinary chat"),
                    zeroclaw_api::model_provider::ChatMessage::assistant("ordinary reply"),
                ],
            )
            .unwrap();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let cancel = CancellationToken::new();
        // Keep the live configuration publisher alive, as the real daemon does.
        let (_live, revision, worker) = crate::orchestrator::spawn_recap_worker_fixture(
            channel.clone(),
            config,
            backend.clone(),
            channel.take_auto_summary_receiver().unwrap(),
            cancel.clone(),
        );
        channel
            .set_auto_summary(Some(AutoSummaryRoute {
                provider_ref: "openai.summary".into(),
                model: "recap-model".into(),
                consent_nonce: "fixture".into(),
                revision,
                current: Arc::new(|| true),
                codex_account: None,
            }))
            .await
            .unwrap();
        for (id, unique, verdict) in [
            (7, -9, SubmissionOutcome::Delivered),
            (8, -10, SubmissionOutcome::Rejected),
        ] {
            let (call, capture) =
                recap_call(&channel, epoch, id, unique, &format!("recap-{id}")).await;
            channel.stop_native_call(call).await.unwrap();
            capture.finish();
            channel.confirm_native_call_terminal(call).await.unwrap();
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            assert_eq!(claim.chat_id().get(), 42);
            assert_eq!(claim.text(), "Delivered call recap");
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            claim.begin_native_handoff().unwrap();
            channel
                .complete_native_claim(epoch, claim, verdict)
                .await
                .unwrap();
        }
        // The same worker cannot append the rejected result, retry or
        // synthesize a user turn. Drain the real generation before reading.
        cancel.cancel();
        tokio::time::timeout(COMMAND_TIMEOUT, worker)
            .await
            .unwrap()
            .unwrap();
        let turns = backend.load("history");
        assert_eq!(turns.len(), 3);
        assert_eq!(
            (&*turns[0].role, &*turns[0].content),
            ("user", "ordinary chat")
        );
        assert_eq!(
            (&*turns[1].role, &*turns[1].content),
            ("assistant", "ordinary reply")
        );
        assert_eq!(
            (&*turns[2].role, &*turns[2].content),
            ("assistant", "Delivered call recap")
        );
        assert!(outbound.try_recv().is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn automatic_recap_rechecks_protected_proof_before_native_handoff() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let proof = Arc::new(AtomicBool::new(true));
        channel
            .set_auto_summary(Some(recap_route(proof.clone())))
            .await
            .unwrap();
        let mut completed = channel.take_auto_summary_receiver().unwrap();
        let (id, capture) = recap_call(&channel, epoch, 7, -9, "receipt-recap").await;
        channel.confirm_native_call_terminal(id).await.unwrap();
        channel.stop_native_call(id).await.unwrap();
        capture.finish();
        let recap = tokio::time::timeout(COMMAND_TIMEOUT, completed.recv())
            .await
            .unwrap()
            .unwrap();
        let mut send =
            Box::pin(channel.send_auto_summary(recap, "not offered after revocation".into()));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
        channel.validate_native_claim(epoch, &claim).await.unwrap();
        proof.store(false, Ordering::Release);
        assert!(claim.begin_native_handoff().is_err());
        assert!(
            channel
                .complete_native_claim(epoch, claim, SubmissionOutcome::Rejected)
                .await
                .unwrap()
                != SubmissionOutcome::Delivered
        );
        assert!(send.await.is_err());
        assert!(outbound.try_recv().is_err());
        let _ = channel.close().await;
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn native_transcript_retention_is_exact_to_actor_consent_revision() {
        use crate::speech_to_speech::voice_transcript::{TranscriptRole, TranscriptUpdate};
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        assert!(channel.set_voice_transcript_enabled(true).await.is_err());
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observation, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        let release = park_worker_for_timeout(&channel).await;
        assert!(channel.set_voice_transcript_enabled(true).await.is_err());
        assert!(!channel.native_transport_is_sealed());
        assert!(!lease.cancellation().is_cancelled());
        release.send(()).unwrap();
        assert!(!channel.voice_transcript_status().await.unwrap().enabled);
        let capture_status = channel.voice_transcript_capture_status().await.unwrap();
        assert!(!capture_status.enabled);
        assert!(capture_status.last_call_id.is_none());
        channel.set_voice_transcript_enabled(true).await.unwrap();
        let capture_status = channel.voice_transcript_capture_status().await.unwrap();
        assert!(capture_status.enabled);
        assert!(capture_status.last_call_id.is_none());
        let authority = lease.authority();
        let worker = channel.clone();
        let capture = std::thread::spawn(move || {
            worker
                .claim_native_voice_media_now(&lease)
                .unwrap()
                .unwrap()
        })
        .join()
        .unwrap();
        capture.begin("first-call");
        capture.ready();
        capture.observe(
            TranscriptRole::Caller,
            "one observed utterance",
            TranscriptUpdate::FinalSnapshot,
        );
        channel.stop_native_call(authority).await.unwrap();
        capture.observe(
            TranscriptRole::Assistant,
            "late after stop",
            TranscriptUpdate::FinalSnapshot,
        );
        capture.finish();
        let capture_status = channel.voice_transcript_capture_status().await.unwrap();
        assert!(capture_status.enabled);
        assert_eq!(capture_status.last_call_id.as_deref(), Some("first-call"));
        assert_eq!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .unwrap()
                .turns
                .len(),
            1
        );
        assert_eq!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .unwrap()
                .turns[0]
                .text,
            "one observed utterance"
        );

        let claim = channel
            .claim_voice_summary(
                "first-call".into(),
                "custom.summary".into(),
                "fixture".into(),
            )
            .await
            .unwrap();
        assert!(
            channel
                .claim_voice_summary(
                    "first-call".into(),
                    "custom.summary".into(),
                    "fixture".into()
                )
                .await
                .is_err()
        );
        let cancelled = claim.cancellation();

        // Direct actor revocation is not a web-controller operation.
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(cancelled.is_cancelled());
        assert!(
            channel
                .complete_voice_summary(claim, "stale summary".into())
                .await
                .is_err()
        );
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let capture_status = channel.voice_transcript_capture_status().await.unwrap();
        assert!(!capture_status.enabled);
        assert!(capture_status.last_call_id.is_none());
        assert!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .is_none()
        );
        channel.set_voice_transcript_enabled(true).await.unwrap();
        capture.finish();
        assert!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .is_none()
        );
        // A different verification epoch invalidates the previous opt-in.
        channel.invalidate_identity().await.unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        channel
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
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(
            channel
                .voice_transcript_status()
                .await
                .unwrap()
                .last
                .is_none()
        );
        assert!(
            channel
                .worker
                .transcript
                .permit(CancellationToken::new())
                .is_none()
        );
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    async fn accepted_live_receive_permit(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
    ) -> (NativeCallLease, NativeLiveReceivePermit, CancellationToken) {
        accepted_live_receive_permit_for(channel, epoch, 7, -9).await
    }

    #[cfg(feature = "channel-speech-to-speech")]
    async fn accepted_live_receive_permit_for(
        channel: &Arc<TelegramAccountChannel>,
        epoch: NativeIdentityEpoch,
        call_id: i32,
        unique_id: i64,
    ) -> (NativeCallLease, NativeLiveReceivePermit, CancellationToken) {
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observation, 42, call_id, unique_id)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        let media_stop = lease.cancellation().child_token();
        let worker = channel.clone();
        std::thread::spawn(move || {
            let _ = worker.claim_native_voice_media_now(&lease).unwrap();
            let permit = worker
                .prepare_live_receive_permit(&lease, media_stop.clone())
                .unwrap()
                .unwrap();
            (lease, permit, media_stop)
        })
        .join()
        .unwrap()
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn active_native_lease_check_never_waits_for_actor_and_rejects_old_generation() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (first, _, _) = accepted_live_receive_permit(&channel, epoch).await;
        let release = park_worker_for_timeout(&channel).await;
        // Current committed call remains locally checkable while the actor is
        // genuinely unavailable; no new acceptance or secret projection.
        assert!(first.check_current(epoch).is_ok());
        release.send(()).unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(first.check_current(epoch).is_err());

        let (replacement, _, _) = accepted_live_receive_permit_for(&channel, epoch, 8, -10).await;
        assert_ne!(first.generation(), replacement.generation());
        assert!(first.check_current(epoch).is_err());
        assert!(replacement.check_current(epoch).is_ok());

        // Sealing a parked actor must invalidate its exact lease immediately,
        // even before OwnerGate Drop gets a chance to cancel the call.
        let release = park_worker_for_timeout(&channel).await;
        channel.seal_native_transport();
        assert!(replacement.check_current(epoch).is_err());
        release.send(()).unwrap();
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn live_input_notice_claims_exact_receipt_without_dispatcher_and_hands_off_once() {
        let dir = private_test_dir();
        let (channel, mut outbound, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (lease, permit, _) = accepted_live_receive_permit(&channel, epoch).await;
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let worker = channel.clone();
        let (unsupported, unsupported_media, duplicate, claimed_receipt, claimed_update) =
            std::thread::spawn(move || {
                let date = unix_now().unwrap();
                let capture = |id| {
                    let window = permit.begin_receive(epoch).unwrap();
                    worker.capture_selective_receive(window, id, date).unwrap()
                };
                let unsupported = capture(19);
                let unsupported_media = capture(21);
                let duplicate = capture(19);
                let claimed = capture(20);
                let update = TextUpdate {
                    chat_id: ChatId::new(42).unwrap(),
                    sender_id: 42,
                    message_id: 20,
                    sent_at_secs: date,
                    ordinary_private_human: true,
                    safe_unforwarded_non_ephemeral: true,
                    body: "user text must not become a notice".into(),
                };
                (unsupported, unsupported_media, duplicate, claimed, update)
            })
            .join()
            .unwrap();
        let LiveUserTextClaim::Claimed(claimed) = channel
            .claim_live_user_text(lease.authority(), Box::new(claimed_receipt), claimed_update)
            .await
            .unwrap()
        else {
            panic!("expected claimed input")
        };
        // A call ending does not authorize a second model turn. Current Chat
        // still permits the exact local input outcome to be reported.
        channel.stop_native_call(lease.authority()).await.unwrap();
        let notices = [
            (
                LiveInputNotice::unsupported(unsupported),
                19,
                "channel-telegram-account-live-input-unsupported",
            ),
            (
                LiveInputNotice::claimed(claimed.notice, LiveNoticeKind::Unknown),
                20,
                "channel-telegram-account-live-input-delivery-unknown",
            ),
            (
                LiveInputNotice::unsupported_media(unsupported_media),
                21,
                "channel-telegram-account-live-input-unsupported-media",
            ),
        ];
        for (notice, original_id, expected_key) in notices {
            let mut waiter = Box::pin(channel.send_live_input_notice(notice));
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            let offer = tokio::time::timeout(COMMAND_TIMEOUT, outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = channel.claim_outbound_for(epoch, offer).await.unwrap();
            assert_eq!(claim.chat_id().get(), 42);
            assert_eq!(claim.notice_reply_to(), Some(original_id));
            assert_eq!(
                claim.text(),
                zeroclaw_i18n::get_required_cli_string(expected_key)
            );
            assert!(!claim.text().contains("user text must not become a notice"));
            channel.validate_native_claim(epoch, &claim).await.unwrap();
            claim.begin_native_handoff().unwrap();
            assert!(channel.validate_native_claim(epoch, &claim).await.is_err());
            assert_eq!(
                channel
                    .complete_native_claim(epoch, claim, SubmissionOutcome::Delivered)
                    .await
                    .unwrap(),
                SubmissionOutcome::Delivered
            );
            waiter.await.unwrap();
        }
        assert!(
            channel
                .send_live_input_notice(LiveInputNotice::unsupported(duplicate))
                .await
                .is_err()
        );
        assert!(outbound.try_recv().is_err());
        let (tx, mut rx) = async_mpsc::channel(1);
        let worker = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
        assert!(rx.try_recv().is_err());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn live_receive_permit_captures_without_waiting_for_actor_and_revokes_exact_call() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let (lease, permit, _) = accepted_live_receive_permit(&channel, epoch).await;
        let cancellation = lease.cancellation();
        let cutoff = unix_now().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while unix_now().unwrap() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        // Simulate an actor busy with another operation: the native receive
        // boundary must not enqueue or wait for an actor round-trip.
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        assert!(
            channel
                .worker
                .tx
                .try_send(Box::new(move |_| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(3));
                }))
                .is_ok()
        );
        started_rx.await.unwrap();
        let worker = channel.clone();
        let (done_tx, done_rx) = oneshot::channel();
        let capture_thread = std::thread::spawn(move || {
            let now = unix_now().unwrap();
            let capture = permit
                .begin_receive(epoch)
                .and_then(|window| worker.capture_selective_receive(window, 19, now));
            let stale = permit.begin_receive(epoch);
            let _ = done_tx.send((permit, capture, stale));
        });
        let result = tokio::time::timeout(Duration::from_secs(1), done_rx).await;
        let _ = release_tx.try_send(());
        capture_thread.join().unwrap();
        let (permit, captured, stale) = result.expect("native receive waited for actor").unwrap();
        let receipt = captured.unwrap();
        assert!(receipt.check_projection_deadline().is_ok());
        let stale = stale.unwrap();

        channel.revoke_native_chat_consent().await.unwrap();
        assert!(cancellation.is_cancelled());
        assert!(receipt.check_projection_deadline().is_err());
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || {
                assert!(permit.begin_receive(epoch).is_err());
                worker.capture_selective_receive(stale, 20, unix_now().unwrap())
            })
            .join()
            .unwrap()
            .is_err()
        );
        // A subsequent voice-only call retains Voice permission but cannot
        // mint any typed receive permit even when media has been claimed.
        let observation = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observation, 42, 8, -10)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        let token = lease.authority();
        let worker = channel.clone();
        let lease = std::thread::spawn(move || {
            let _ = worker.claim_native_voice_media_now(&lease).unwrap();
            assert!(
                worker
                    .prepare_live_receive_permit(&lease, lease.cancellation())
                    .unwrap()
                    .is_none()
            );
            lease
        })
        .join()
        .unwrap();
        assert!(!lease.cancellation().is_cancelled());
        channel.check_native_call(epoch, token).await.unwrap();
        channel.close().await.unwrap();
    }

    #[cfg(feature = "channel-speech-to-speech")]
    #[tokio::test]
    async fn quiet_live_receive_clock_rollback_revokes_call_before_busy_actor_can_close() {
        for at_capture in [false, true] {
            let dir = private_test_dir();
            let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
            let (lease, permit, media_stop) = accepted_live_receive_permit(&channel, epoch).await;
            let call_stop = lease.cancellation();
            let actor_stop = channel.worker.stop.clone();
            let base = unix_now().unwrap();

            // Park the actual actor; a clock fault on the native thread must
            // immediately close the media/provider owner, not wait for gate Drop.
            let (started_tx, started_rx) = oneshot::channel();
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            assert!(
                channel
                    .worker
                    .tx
                    .try_send(Box::new(move |_| {
                        let _ = started_tx.send(());
                        let _ = release_rx.recv_timeout(Duration::from_secs(3));
                    }))
                    .is_ok()
            );
            started_rx.await.unwrap();
            let (done_tx, done_rx) = oneshot::channel();
            let worker = channel.clone();
            let capture_thread = std::thread::spawn(move || {
                // A quiet ten-minute call observes time on each pre-poll window
                // even without an incoming text; then simulate a five-minute rollback.
                let first = permit
                    .begin_receive_with_clock(epoch, || Ok(base + 600))
                    .unwrap();
                let rejected = if at_capture {
                    // Capture samples the actual wall time, now behind the
                    // simulated quiet-call high-water. The same fail-close
                    // must run before any receipt can reach the body projector.
                    worker.capture_selective_receive(first, 20, base).is_err()
                } else {
                    permit
                        .begin_receive_with_clock(epoch, || Ok(base + 300))
                        .is_err()
                };
                let _ = done_tx.send((
                    rejected,
                    call_stop.is_cancelled(),
                    media_stop.is_cancelled(),
                    actor_stop.is_cancelled(),
                ));
            });
            let result = tokio::time::timeout(Duration::from_secs(1), done_rx).await;
            let _ = release_tx.try_send(());
            capture_thread.join().unwrap();
            assert_eq!(
                result.expect("rollback waited for actor").unwrap(),
                (true, true, true, true)
            );
            channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn account_voice_consent_independent_and_stale_call_cannot_stop_replacement() {
        let dir = private_test_dir();
        let (channel, _, epoch) = enrolled(dir.path().join("receipts.sqlite")).await;
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(obs, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let first = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(obs, 42, 8, -10)
                .await
                .is_err()
        );
        channel.revoke_native_chat_consent().await.unwrap();
        assert!(first.cancellation().is_cancelled());
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || worker.begin_selective_receive_for(epoch).map(|_| ()))
                .join()
                .unwrap()
                .is_err()
        );

        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            !channel
                .record_native_incoming_call(obs, 42, 7, -9)
                .await
                .unwrap()
        );
        let obs = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(obs, 42, 9, -11)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let second = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();
        assert!(second.generation() > first.generation());
        channel.stop_native_call(first.authority()).await.unwrap();
        assert!(!second.cancellation().is_cancelled());
        channel
            .check_native_call(epoch, second.authority())
            .await
            .unwrap();
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(second.cancellation().is_cancelled());
        grant(&channel).await;
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_outgoing_idle_poll_before_owner_route_binding_is_inert() {
        let dir = private_test_dir();
        let (channel, _) = TelegramAccountChannel::open(
            "private".into(),
            ENROLLMENT,
            dir.path().join("receipts.sqlite"),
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
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        assert!(channel.prepare_native_outgoing_call().await.is_err());
        assert!(
            channel
                .take_native_outgoing_call(epoch)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!channel.native_transport_is_sealed());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn account_outgoing_call_reserves_before_create_and_binds_only_once() {
        let dir = private_test_dir();
        let (channel, _, identity) = enrolled(dir.path().join("receipts.sqlite")).await;
        assert!(channel.prepare_native_outgoing_call().await.is_err());
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        // A prepared local ticket excludes incoming offers; neither has native I/O yet.
        let declined = channel.prepare_native_outgoing_call().await.unwrap();
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 91, -19)
                .await
                .is_err()
        );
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
        // A definitive native refusal before a local ID is assigned can stop
        // the unbound reservation without losing the owner grant or text actor.
        let refused = channel.prepare_native_outgoing_call().await.unwrap();
        channel.approve_native_outgoing_call(refused).await.unwrap();
        let refused = channel
            .take_native_outgoing_call(identity)
            .await
            .unwrap()
            .unwrap();
        let refused_generation = refused.lease.generation();
        channel.stop_native_call(refused.authority()).await.unwrap();
        assert!(refused.cancellation().is_cancelled());
        assert!(!channel.native_transport_is_sealed());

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
        let expected_generation = create.lease.generation();
        assert!(expected_generation > refused_generation);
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
        assert_eq!(bound.generation(), expected_generation);
        assert_eq!((bound.call_id(), bound.unique_id()), (7, -9));
        assert!(channel.check_native_call(identity, old).await.is_err());
        assert!(
            channel
                .check_native_call(identity, bound.authority())
                .await
                .is_ok()
        );
        assert!(!cancel.is_cancelled());
        assert!(bound.check_current(identity).is_ok());
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(cancel.is_cancelled() && bound.cancellation().is_cancelled());
        assert!(bound.check_current(identity).is_err());
        assert!(
            channel
                .check_native_call(identity, bound.authority())
                .await
                .is_err()
        );
        channel.close().await.unwrap();
    }
}
