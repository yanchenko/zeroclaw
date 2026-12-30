//! One separately owned native receive loop, without loading/authentication.
use super::{
    PreparedSend, capture_projected_text, format_owner_content, id,
    identity::{
        ChatMeta, UserMeta, VoicePrivacyMeta,
        updates::{IdentityEvent, authorization_kind, classify},
    },
    owner_text_content,
    selective::{
        capture_projected_media, deferred_media_kind, exact_owner_message, inbound_debug_reason,
    },
    send_meta::{DeleteMeta, MessageMeta, TerminalMeta},
    voice_call::{CallEvent, VoiceEngineFactory, VoiceTransport},
};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tdlib_native::{
    Int53,
    api::{
        functions::{
            CancelDownloadFile, Close, DeleteMessages, DownloadFile, EditMessageText, GetChat,
            GetMe, GetMessageProperties, GetUser, GetUserFullInfo, ReadFilePart, SearchPublicChat,
            SendChatAction,
        },
        types::{
            Chat, ChatAction, Data, File, InputMessageContent, Message, MessageProperties,
            Ok as TdOk, User, UserFullInfo,
        },
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::{runtime::Handle, sync::mpsc};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, AccountOutboundAction, ClaimedDeferredMedia, ClaimedOutboundText,
    DeferredMediaDescriptor, DeferredMediaOffer, IdentityTicket, NativeIdentityEpoch,
    OutboundMediaKind, OutboundText, SelectiveMediaReceipt, SelectiveReceiveWindow,
    SelectiveTextReceipt, SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};

const IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
const IDENTITY_RETRY_DELAY: Duration = Duration::from_secs(1);
const IDENTITY_MAX_ATTEMPTS: u8 = 3;
const RECEIVE_TIMEOUT_MS: u16 = 50;
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const RETIRED_TEMP_CAPACITY: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownStatus {
    /// Both exact Close response and authorizationStateClosed observed.
    Verified,
    /// Client had already reported Closed before a Close request was needed.
    AlreadyClosed,
    /// No proof of graceful shutdown; no retry.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Idle,
    Progress,
    IdentityVerified,
    IdentityRevoked,
    Closed,
    TextDenied,
    TextSubmitted,
    NativeSendStarted,
    NativeSendFinished(SubmissionOutcome),
}

// Local diagnostic deliberately contains only fixed operation/reason labels
// and numeric TDLib error codes. Never include response bodies or IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdentityCheck {
    GetMe,
    GetUser,
    GetChat,
    SearchPublicChat,
    RelevantUpdate,
    Batch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdentityFailureReason {
    ServerCode(i32),
    UnexpectedReply,
    MalformedMetadata,
    MetadataMismatch,
    Timeout,
    AuthorizationLost,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IdentityFailure {
    check: IdentityCheck,
    reason: IdentityFailureReason,
}
impl IdentityFailure {
    fn retryable(self) -> bool {
        matches!(
            self.reason,
            IdentityFailureReason::Timeout | IdentityFailureReason::ServerCode(500..=599)
        ) || matches!(self.check, IdentityCheck::GetUser | IdentityCheck::GetChat)
            && matches!(self.reason, IdentityFailureReason::ServerCode(400 | 404))
    }
}
fn verify_reply<R, P: serde::de::DeserializeOwned>(
    reply: ProjectedReply<'_>,
    pending: &Pending<R>,
    check: IdentityCheck,
    expected: &str,
    validate: impl FnOnce(&P) -> Result<()>,
) -> std::result::Result<P, IdentityFailure> {
    let failure = |reason| IdentityFailure { check, reason };
    if reply.kind() != expected && reply.kind() != "error" {
        return Err(failure(IdentityFailureReason::UnexpectedReply));
    }
    let meta = reply.project::<R, P>(pending).map_err(|error| {
        failure(match error {
            Error::Server { code } => IdentityFailureReason::ServerCode(code),
            _ => IdentityFailureReason::MalformedMetadata,
        })
    })?;
    validate(&meta).map_err(|_| failure(IdentityFailureReason::MetadataMismatch))?;
    Ok(meta)
}

struct Verification {
    ticket: IdentityTicket,
    deadline: Instant,
    me: Option<Pending<User>>,
    owner: Option<Pending<User>>,
    chat: Option<Pending<Chat>>,
    lookup: Option<Pending<Chat>>,
    owner_username: Option<String>,
    chat_requested: bool,
    lookup_ok: bool,
    me_ok: bool,
    owner_ok: bool,
    chat_ok: bool,
    document_permission: Option<bool>,
    voice_note_permission: Option<bool>,
}
impl Verification {
    fn retire(self, native: &mut Native) {
        if let Some(pending) = self.me {
            native.retire(pending);
        }
        if let Some(pending) = self.owner {
            native.retire(pending);
        }
        if let Some(pending) = self.chat {
            native.retire(pending);
        }
        if let Some(pending) = self.lookup {
            native.retire(pending);
        }
    }
    fn ready(&self) -> bool {
        self.me_ok && self.owner_ok && self.chat_ok
    }
    fn timeout_failure(&self) -> IdentityFailure {
        let check = if self.me.is_some() {
            IdentityCheck::GetMe
        } else if self.owner.is_some() {
            IdentityCheck::GetUser
        } else if self.chat.is_some() {
            IdentityCheck::GetChat
        } else if self.lookup.is_some() {
            IdentityCheck::SearchPublicChat
        } else {
            IdentityCheck::Batch
        };
        IdentityFailure {
            check,
            reason: IdentityFailureReason::Timeout,
        }
    }

    fn reply(
        &mut self,
        reply: ProjectedReply<'_>,
        enrollment: AccountEnrollment,
    ) -> std::result::Result<(), IdentityFailure> {
        if Instant::now() >= self.deadline {
            return Err(self.timeout_failure());
        }
        if self
            .me
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
            && let Some(pending) = self.me.take()
        {
            verify_reply::<_, UserMeta>(reply, &pending, IdentityCheck::GetMe, "user", |meta| {
                meta.check(enrollment.self_id)
            })?;
            self.me_ok = true;
            return Ok(());
        }
        if self
            .owner
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
            && let Some(pending) = self.owner.take()
        {
            let owner = verify_reply::<_, UserMeta>(
                reply,
                &pending,
                IdentityCheck::GetUser,
                "user",
                |meta| meta.check(enrollment.owner_id),
            )?;
            self.owner_username = owner.primary_username();
            self.owner_ok = true;
            return Ok(());
        }
        if self
            .chat
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
            && let Some(pending) = self.chat.take()
        {
            let chat = verify_reply::<_, ChatMeta>(
                reply,
                &pending,
                IdentityCheck::GetChat,
                "chat",
                |meta| meta.check(enrollment),
            )?;
            self.document_permission = chat.document_permission();
            self.voice_note_permission = chat.voice_note_permission();
            self.chat_ok = true;
            return Ok(());
        }
        if self
            .lookup
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
            && let Some(pending) = self.lookup.take()
        {
            verify_reply::<_, ChatMeta>(
                reply,
                &pending,
                IdentityCheck::SearchPublicChat,
                "chat",
                |meta| meta.check(enrollment),
            )?;
            self.lookup_ok = true;
        }
        // An unrelated reply proves nothing and does not wake a retry.
        Ok(())
    }
}

struct NativeSend {
    pending: Option<Pending<Message>>,
    submission: PreparedSend,
    epoch: NativeIdentityEpoch,
}
impl NativeSend {
    fn reply(&mut self, reply: ProjectedReply<'_>, retired: &BTreeSet<i64>) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if reply.kind() != "message" {
            // A server error reply is not proof of final delivery; do not
            // materialize its body or attempt another send.
            self.submission.unknown();
            return true;
        }
        match reply.project::<_, MessageMeta>(&pending) {
            Ok(meta) if !retired.contains(&meta.id.get()) => {
                if self.submission.bind_local_meta(meta).is_err() {
                    self.submission.unknown();
                }
            }
            _ => self.submission.unknown(),
        }
        true
    }
    fn update(
        &mut self,
        update: &tdlib_native::native::ProjectedUpdate<'_>,
        retired: &BTreeSet<i64>,
    ) -> std::result::Result<bool, Error> {
        match update.kind() {
            "updateMessageSendSucceeded" | "updateMessageSendFailed" => {
                let meta = update.project::<TerminalMeta>()?;
                if !retired.contains(&meta.old_message_id.get()) {
                    self.submission.observe_terminal_meta(meta);
                }
                Ok(true)
            }
            "updateDeleteMessages" => {
                let mut meta = update.project::<DeleteMeta>()?;
                meta.message_ids.retain(|id| !retired.contains(&id.get()));
                self.submission.observe_delete_meta(meta);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// Mutations operate only on the server-confirmed message from the same
/// receipt. The properties probe is local TDLib metadata; after its response
/// the actual write still waits for an idle receive and fresh actor authority.
enum DraftMutationPhase {
    Properties(Pending<MessageProperties>),
    Ready,
    Edit(Pending<Message>),
    Delete(Pending<TdOk>),
    Done(SubmissionOutcome),
}
struct NativeDraftMutation {
    claim: ClaimedOutboundText,
    epoch: NativeIdentityEpoch,
    message_id: Int53,
    phase: DraftMutationPhase,
    observed_delete: bool,
    write_attempted: bool,
}
#[derive(serde::Deserialize)]
struct DraftProperties {
    can_be_edited: bool,
    can_be_deleted_for_all_users: bool,
}
impl DraftProperties {
    fn permits(&self, action: AccountOutboundAction) -> bool {
        match action {
            AccountOutboundAction::Edit { .. } => self.can_be_edited,
            AccountOutboundAction::Delete { .. } => self.can_be_deleted_for_all_users,
            AccountOutboundAction::Create | AccountOutboundAction::CreateDraft => false,
        }
    }
}
fn edit_draft_request(
    chat_id: Int53,
    message_id: Int53,
    content: Option<Box<InputMessageContent>>,
) -> EditMessageText {
    EditMessageText {
        chat_id,
        message_id,
        reply_markup: None,
        input_message_content: content,
    }
}
fn delete_draft_request(chat_id: Int53, message_id: Int53) -> DeleteMessages {
    DeleteMessages {
        chat_id,
        message_ids: vec![message_id],
        revoke: true,
    }
}
fn edit_draft_reply(
    expected: Int53,
    enrollment: AccountEnrollment,
    response: std::result::Result<MessageMeta, Error>,
) -> SubmissionOutcome {
    match response {
        Ok(m) if m.id == expected && m.outgoing(enrollment) && m.succeeded() => {
            SubmissionOutcome::Delivered
        }
        Err(Error::Server { .. }) => SubmissionOutcome::Rejected,
        _ => SubmissionOutcome::Unknown,
    }
}
fn delete_draft_reply(response: std::result::Result<TdOk, Error>) -> SubmissionOutcome {
    match response {
        Ok(TdOk::Ok) => SubmissionOutcome::Delivered,
        Err(Error::Server { .. }) => SubmissionOutcome::Rejected,
        _ => SubmissionOutcome::Unknown,
    }
}
impl NativeDraftMutation {
    fn reply(&mut self, reply: ProjectedReply<'_>, enrollment: AccountEnrollment) -> bool {
        self.phase = match &self.phase {
            DraftMutationPhase::Properties(pending) if reply.matches(pending) => {
                let allowed = reply.kind() == "messageProperties"
                    && reply
                        .project::<_, DraftProperties>(pending)
                        .is_ok_and(|p| p.permits(self.claim.action));
                if allowed {
                    DraftMutationPhase::Ready
                } else {
                    DraftMutationPhase::Done(SubmissionOutcome::Rejected)
                }
            }
            DraftMutationPhase::Edit(pending) if reply.matches(pending) => {
                DraftMutationPhase::Done(edit_draft_reply(
                    self.message_id,
                    enrollment,
                    reply.project::<_, MessageMeta>(pending),
                ))
            }
            DraftMutationPhase::Delete(pending) if reply.matches(pending) => {
                DraftMutationPhase::Done(delete_draft_reply(reply.project::<_, TdOk>(pending)))
            }
            _ => return false,
        };
        true
    }
    fn outcome(&self) -> Option<SubmissionOutcome> {
        if self.observed_delete {
            return Some(match self.phase {
                DraftMutationPhase::Properties(_) | DraftMutationPhase::Ready => {
                    SubmissionOutcome::Rejected
                }
                _ => SubmissionOutcome::Unknown,
            });
        }
        match self.phase {
            DraftMutationPhase::Done(outcome) => Some(outcome),
            _ => None,
        }
    }
    fn retire(&mut self, native: &mut Native) {
        match std::mem::replace(
            &mut self.phase,
            DraftMutationPhase::Done(SubmissionOutcome::Unknown),
        ) {
            DraftMutationPhase::Properties(p) => native.retire(p),
            DraftMutationPhase::Edit(p) => native.retire(p),
            DraftMutationPhase::Delete(p) => native.retire(p),
            _ => {}
        }
    }
}
enum NativeOutbound {
    Create(NativeSend),
    Draft(NativeDraftMutation),
}
impl NativeOutbound {
    fn cancelled_or_expired(&self) -> bool {
        match self {
            Self::Create(send) => send.submission.claim.cancelled_or_expired(),
            Self::Draft(draft) => draft.claim.cancelled_or_expired(),
        }
    }
    fn outcome(&self) -> Option<SubmissionOutcome> {
        match self {
            Self::Create(send) => send.submission.outcome(),
            Self::Draft(draft) => draft.outcome(),
        }
    }
    fn reply(
        &mut self,
        reply: ProjectedReply<'_>,
        retired: &BTreeSet<i64>,
        enrollment: AccountEnrollment,
    ) {
        match self {
            Self::Create(send) => {
                send.reply(reply, retired);
            }
            Self::Draft(draft) => {
                draft.reply(reply, enrollment);
            }
        }
    }
    fn update(
        &mut self,
        update: &tdlib_native::native::ProjectedUpdate<'_>,
        retired: &BTreeSet<i64>,
    ) -> std::result::Result<bool, Error> {
        match self {
            Self::Create(send) => send.update(update, retired),
            Self::Draft(draft) if update.kind() == "updateDeleteMessages" => {
                let deleted = update.project::<DeleteMeta>()?;
                // The expected deletion's own update may precede its exact Ok
                // response; never infer completion from this update alone.
                if !matches!(draft.phase, DraftMutationPhase::Delete(_))
                    && id(draft.claim.chat_id).ok() == Some(deleted.chat_id)
                    && deleted.message_ids.contains(&draft.message_id)
                {
                    draft.observed_delete = true;
                }
                Ok(true)
            }
            Self::Draft(_) => Ok(false),
        }
    }
}

#[derive(serde::Deserialize)]
struct DownloadedFile {
    id: i32,
    size: Int53,
    local: DownloadedLocal,
}
impl DownloadedFile {
    fn exact_size(&self, d: DeferredMediaDescriptor) -> Option<usize> {
        (self.id == d.file_id()
            && self.local.is_downloading_completed
            && self.size.get() > 0
            && self.size.get() as u64 <= d.download_limit())
        .then_some(self.size.get() as usize)
    }
}
#[cfg(test)]
#[test]
fn voice_note_download_requires_exact_completed_bounded_file() {
    let d = DeferredMediaDescriptor::voice_note(7, 128, 128, 1, "audio/ogg").unwrap();
    let mut f = DownloadedFile {
        id: 7,
        size: Int53::new(128).unwrap(),
        local: DownloadedLocal {
            is_downloading_completed: true,
        },
    };
    assert_eq!(f.exact_size(d), Some(128));
    f.id = 8;
    assert_eq!(f.exact_size(d), None);
    f.id = 7;
    f.local.is_downloading_completed = false;
    assert_eq!(f.exact_size(d), None);
    f.local.is_downloading_completed = true;
    f.size = Int53::new(129).unwrap();
    assert_eq!(f.exact_size(d), None);
}
#[derive(serde::Deserialize)]
struct DownloadedLocal {
    is_downloading_completed: bool,
}
enum DeferredMediaPhase {
    Download(Pending<File>),
    Ready(usize),
    Read(Pending<Data>, usize),
}
struct NativeDeferredMedia {
    claim: ClaimedDeferredMedia,
    epoch: NativeIdentityEpoch,
    phase: DeferredMediaPhase,
}
impl NativeDeferredMedia {
    fn retire(self, native: &mut Native, client: ClientId) {
        match self.phase {
            DeferredMediaPhase::Download(pending) => {
                native.retire(pending);
                if let Ok(p) = native.send(
                    client,
                    &CancelDownloadFile {
                        file_id: self.claim.descriptor().file_id(),
                        only_if_pending: false,
                    },
                ) {
                    native.retire(p);
                }
            }
            DeferredMediaPhase::Read(pending, _) => native.retire(pending),
            DeferredMediaPhase::Ready(_) => {}
        }
    }
}

enum Decision {
    Noop,
    Ready,
    AuthLost,
    Closed,
    Revoke,
    ChatMediaPermissions(Option<bool>, Option<bool>),
    VoicePrivacy(Option<bool>),
    VerificationFailed(IdentityFailure),
    ProbeChat,
    WarmedChat,
    Verified,
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
    Media(SelectiveMediaReceipt, DeferredMediaDescriptor, String),
    DeferredMediaData(Option<Vec<u8>>),
    Voice(CallEvent),
}

/// A native send may start only after an actual idle receive. The timeout/no
/// event observation does not guarantee that a subsequently arriving revoke
/// cannot race the already authorized FFI handoff.
enum AfterReceive<T> {
    Event(T),
    Outcome(PollOutcome),
}
fn after_receive<T>(
    event: Option<T>,
    on_idle: impl FnOnce() -> Result<Option<PollOutcome>>,
) -> Result<AfterReceive<T>> {
    match event {
        Some(event) => Ok(AfterReceive::Event(event)),
        None => Ok(AfterReceive::Outcome(
            on_idle()?.unwrap_or(PollOutcome::Idle),
        )),
    }
}

fn typing_request(enrollment: AccountEnrollment, typing: bool) -> Result<SendChatAction> {
    Ok(SendChatAction {
        chat_id: id(enrollment.owner_chat_id)?,
        topic_id: None,
        business_connection_id: String::new(),
        action: typing.then(|| Box::new(ChatAction::ChatActionTyping)),
    })
}

/// Owns one native instance and its exact client. Construct and drive this
/// on the dedicated thread that created Native (which is !Send/!Sync).
/// The supplied runtime must be actively driven by the host independently.
/// No library loading, login, account creation, or live invocation is part
/// of this experiment; the eventual host owns those responsibilities.
pub struct NativeOwner {
    native: Native,
    client: ClientId,
    channel: Arc<TelegramAccountChannel>,
    enrollment: AccountEnrollment,
    runtime: Handle,
    verification: Option<Verification>,
    // An optional exact private owner full-info query, never blocks text.
    voice_privacy_query: Option<(Pending<UserFullInfo>, Instant)>,
    verified: Option<NativeIdentityEpoch>,
    ready_latched: bool,
    verification_attempts: u8,
    identity_warmup_attempted: bool,
    identity_retry_at: Option<Instant>,
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<NativeOutbound>,
    // A post-handoff ambiguous upload must retain its local snapshot until
    // this sealed native owner shuts down. There can be at most one.
    _unresolved_upload: Option<tempfile::TempDir>,
    next_sending_id: i32,
    retired_temp: BTreeSet<i64>,
    send_sealed: bool,
    voice: Option<VoiceTransport>,
    media_offers: mpsc::Receiver<DeferredMediaOffer>,
    deferred_media: Option<NativeDeferredMedia>,
}
impl NativeOwner {
    pub fn new(
        mut native: Native,
        client: ClientId,
        channel: Arc<TelegramAccountChannel>,
        enrollment: AccountEnrollment,
        runtime: Handle,
        outbound: mpsc::Receiver<OutboundText>,
    ) -> Result<Self> {
        ensure!(
            Handle::try_current().is_err(),
            "account native owner requires dedicated thread"
        );
        ensure!(
            native.client_count() == 1,
            "account native owner requires one client"
        );
        let validated = super::OwnerProjection::new(enrollment)
            .and_then(|_| runtime.block_on(channel.check_transport_enrollment(enrollment)))
            .and_then(|_| runtime.block_on(channel.invalidate_identity()));
        if let Err(error) = validated {
            channel.seal_native_transport();
            let _ = close_exact_native(&mut native, client);
            return Err(error);
        }
        let media_offers = match runtime.block_on(channel.take_native_media_receiver()) {
            Ok(rx) => rx,
            Err(error) => {
                channel.seal_native_transport();
                let _ = close_exact_native(&mut native, client);
                return Err(error);
            }
        };
        Ok(Self {
            native,
            client,
            channel,
            enrollment,
            runtime,
            verification: None,
            voice_privacy_query: None,
            verified: None,
            ready_latched: false,
            verification_attempts: 0,
            identity_warmup_attempted: false,
            identity_retry_at: None,
            closed: false,
            outbound,
            send: None,
            _unresolved_upload: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
            send_sealed: false,
            voice: None,
            media_offers,
            deferred_media: None,
        })
    }

    /// Consume exact bootstrap Ready, then start existing identity verification
    /// before any ordinary receive. Ready alone never grants consent.
    pub(super) fn from_authenticated(
        authenticated: super::authenticated_bootstrap::AuthenticatedNative,
        channel: Arc<TelegramAccountChannel>,
        enrollment: AccountEnrollment,
        runtime: Handle,
        outbound: mpsc::Receiver<OutboundText>,
    ) -> Result<Self> {
        let (native, client) = authenticated.into_parts();
        let mut owner = Self::new(native, client, channel, enrollment, runtime, outbound)?;
        owner.ready_latched = true;
        if let Err(error) = owner.begin_verification() {
            let _ = owner.shutdown();
            return Err(error);
        }
        Ok(owner)
    }

    /// Trusted host configures a real media engine before incoming call
    /// observation. Without it no call offer or AcceptCall is issued.
    pub fn with_voice_factory(mut self, factory: VoiceEngineFactory) -> Self {
        self.voice = Some(VoiceTransport::new(factory));
        self
    }
    fn revoke(&mut self) -> Result<()> {
        self.verified = None;
        if let Some((pending, _)) = self.voice_privacy_query.take() {
            self.native.retire(pending);
        }
        if let Some(note) = self.deferred_media.take() {
            note.retire(&mut self.native, self.client);
        }
        if let Some(verification) = self.verification.take() {
            verification.retire(&mut self.native);
        }
        let invalidated = self.runtime.block_on(self.channel.invalidate_identity());
        if invalidated.is_err() {
            self.channel.seal_native_transport();
        }
        if let Some(voice) = self.voice.as_mut() {
            voice.stop(&mut self.native, &self.channel, &self.runtime, false)?;
        }
        // Invalidating first guarantees the old claim cannot be completed as
        // delivered. finish_send retires its exact receipt and reports Unknown.
        if self.send.is_some() {
            self.finish_send(SubmissionOutcome::Unknown)?;
        }
        invalidated
    }

    fn begin_verification(&mut self) -> Result<()> {
        self.identity_retry_at = None;
        self.revoke()?;
        ensure!(
            self.ready_latched && self.verification_attempts < IDENTITY_MAX_ATTEMPTS,
            "account identity verification retry unavailable"
        );
        self.verification_attempts += 1;
        let ticket = self.runtime.block_on(self.channel.begin_authorization())?;
        let deadline = Instant::now()
            .checked_add(IDENTITY_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("account identity deadline overflow"))?;
        self.verification = Some(Verification {
            ticket,
            deadline,
            me: None,
            owner: None,
            chat: None,
            lookup: None,
            owner_username: None,
            chat_requested: false,
            lookup_ok: false,
            me_ok: false,
            owner_ok: false,
            chat_ok: false,
            document_permission: None,
            voice_note_permission: None,
        });
        let result = (|| -> Result<()> {
            let v = self
                .verification
                .as_mut()
                .ok_or_else(|| anyhow::Error::msg("account verification absent"))?;
            v.me = Some(self.native.send(self.client, &GetMe {})?);
            v.owner = Some(self.native.send(
                self.client,
                &GetUser {
                    user_id: id(self.enrollment.owner_id)?,
                },
            )?);
            Ok(())
        })();
        if result.is_err() {
            self.revoke()?;
        }
        result
    }

    fn finish_send(&mut self, requested: SubmissionOutcome) -> Result<SubmissionOutcome> {
        let send = self
            .send
            .take()
            .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
        let mut upload_dir = None;
        let outcome = match send {
            NativeOutbound::Create(mut send) => {
                upload_dir = send.submission.take_upload_dir();
                if let Some(pending) = send.pending.take() {
                    self.native.retire(pending);
                }
                if let Some(temp) = send.submission.temp_id
                    && (self.retired_temp.len() >= RETIRED_TEMP_CAPACITY
                        || !self.retired_temp.insert(temp))
                {
                    self.send_sealed = true;
                }
                if requested == SubmissionOutcome::Unknown {
                    send.submission.outcome = Some(SubmissionOutcome::Unknown);
                }
                self.runtime
                    .block_on(send.submission.complete_native(&self.channel, send.epoch))
            }
            NativeOutbound::Draft(mut draft) => {
                draft.retire(&mut self.native);
                if !draft.write_attempted {
                    self.runtime
                        .block_on(self.channel.reject_native_draft_unsubmitted(draft.claim))
                } else {
                    self.runtime.block_on(self.channel.complete_native_claim(
                        draft.epoch,
                        draft.claim,
                        requested,
                    ))
                }
            }
        };
        let verdict = match outcome {
            Ok(verdict) => verdict,
            Err(error) => {
                self._unresolved_upload = upload_dir;
                self.send_sealed = true;
                self.channel.seal_native_transport();
                return Err(error);
            }
        };
        if verdict == SubmissionOutcome::Unknown && upload_dir.is_some() {
            self._unresolved_upload = upload_dir;
        }
        if verdict == SubmissionOutcome::Unknown || self.send_sealed {
            self.send_sealed = true;
            self.channel.seal_native_transport();
        }
        Ok(verdict)
    }

    fn verification_failed(&mut self, failure: IdentityFailure) -> Result<PollOutcome> {
        // Cache warmup only after exact self and owner checks have succeeded.
        // The username is not new authority; the lookup result must match the
        // already enrolled private chat and a fresh full batch must still pass.
        if failure.check == IdentityCheck::GetChat
            && matches!(failure.reason, IdentityFailureReason::ServerCode(400 | 404))
            && self.ready_latched
            && !self.send_sealed
            && !self.identity_warmup_attempted
            && self.verification_attempts < IDENTITY_MAX_ATTEMPTS
            && let Some(batch) = self.verification.as_mut()
            && batch.me_ok
            && batch.owner_ok
            && let Some(username) = batch.owner_username.take()
        {
            self.identity_warmup_attempted = true;
            batch.lookup = Some(
                self.native
                    .send(self.client, &SearchPublicChat { username })?,
            );
            batch.deadline = Instant::now() + IDENTITY_TIMEOUT;
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Start),
                "Telegram identity verification: targeted owner chat cache warmup"
            );
            return Ok(PollOutcome::Progress);
        }
        self.revoke()?;
        let retry = self.ready_latched
            && !self.send_sealed
            && self.verification_attempts < IDENTITY_MAX_ATTEMPTS
            && failure.retryable();
        let (reason, server_code) = match failure.reason {
            IdentityFailureReason::ServerCode(code) => ("server_code", Some(code)),
            IdentityFailureReason::UnexpectedReply => ("unexpected_reply", None),
            IdentityFailureReason::MalformedMetadata => ("malformed_metadata", None),
            IdentityFailureReason::MetadataMismatch => ("metadata_mismatch", None),
            IdentityFailureReason::Timeout => ("timeout", None),
            IdentityFailureReason::AuthorizationLost => ("authorization_lost", None),
        };
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Validate)
                .with_outcome(::zeroclaw_log::EventOutcome::Failure)
                .with_attrs(serde_json::json!({
                    "operation": format!("{:?}", failure.check),
                    "reason": reason,
                    "server_code": server_code,
                    "attempt": self.verification_attempts,
                    "retry": retry,
                })),
            "Telegram identity verification failed"
        );
        if retry {
            self.identity_retry_at = Some(
                Instant::now()
                    .checked_add(IDENTITY_RETRY_DELAY)
                    .ok_or_else(|| {
                        anyhow::Error::msg("account identity retry deadline overflow")
                    })?,
            );
            Ok(PollOutcome::IdentityRevoked)
        } else {
            self.identity_retry_at = None;
            Err(anyhow::Error::msg(format!(
                "Telegram identity verification failed: {:?} {:?}",
                failure.check, failure.reason
            )))
        }
    }

    /// At most one outbound command following an idle receive. Never start
    /// a handoff after an observed event while more native updates may wait.
    fn on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if self
            .identity_retry_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.begin_verification()?;
            return Ok(Some(PollOutcome::Progress));
        }
        if self.send.is_none()
            && let Some(voice) = self.voice.as_mut()
        {
            voice.progress(
                &mut self.native,
                self.client,
                self.verified,
                &self.channel,
                &self.runtime,
                true,
            )?;
            if voice.occupied() {
                return Ok(None);
            }
        }
        if let Some(outcome) = self.progress_draft_mutation()? {
            return Ok(Some(outcome));
        }
        if let Some(outcome) = self.start_next_send()? {
            return Ok(Some(outcome));
        }
        if let Some(outcome) = self.progress_deferred_media()? {
            return Ok(Some(outcome));
        }
        self.send_pending_typing()
    }

    fn progress_deferred_media(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.closed || self.send_sealed {
            return Ok(None);
        }
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        if let Some(mut note) = self.deferred_media.take() {
            if note.claim.cancelled_or_expired() {
                note.retire(&mut self.native, self.client);
                return Ok(Some(PollOutcome::Progress));
            }
            if let DeferredMediaPhase::Ready(size) = note.phase {
                if self
                    .runtime
                    .block_on(self.channel.authorize_media_read(epoch, &note.claim))
                    .is_err()
                {
                    return Ok(Some(PollOutcome::Progress));
                }
                if note.claim.cancelled_or_expired() {
                    return Ok(Some(PollOutcome::Progress));
                }
                let request = ReadFilePart {
                    file_id: note.claim.descriptor().file_id(),
                    offset: Int53::new(0).expect("constant Int53"),
                    count: Int53::new(size as i64)
                        .ok_or_else(|| anyhow::Error::msg("account voice size denied"))?,
                };
                if let Ok(pending) = self.native.send(self.client, &request) {
                    note.phase = DeferredMediaPhase::Read(pending, size);
                    self.deferred_media = Some(note);
                }
                return Ok(Some(PollOutcome::Progress));
            }
            self.deferred_media = Some(note);
            return Ok(None);
        }
        let Ok(offer) = self.media_offers.try_recv() else {
            return Ok(None);
        };
        let Ok(claim) = self
            .runtime
            .block_on(self.channel.claim_native_media(epoch, offer))
        else {
            return Ok(Some(PollOutcome::Progress));
        };
        if self
            .runtime
            .block_on(self.channel.authorize_media_download(epoch, &claim))
            .is_err()
        {
            return Ok(Some(PollOutcome::Progress));
        }
        if claim.cancelled_or_expired() {
            return Ok(Some(PollOutcome::Progress));
        }
        let d = claim.descriptor();
        let request = DownloadFile {
            file_id: d.file_id(),
            priority: 16,
            offset: Int53::new(0).expect("constant Int53"),
            limit: Int53::new(d.download_limit() as i64)
                .ok_or_else(|| anyhow::Error::msg("account voice size denied"))?,
            synchronous: true,
        };
        if let Ok(pending) = self.native.send(self.client, &request) {
            self.deferred_media = Some(NativeDeferredMedia {
                claim,
                epoch,
                phase: DeferredMediaPhase::Download(pending),
            });
        }
        Ok(Some(PollOutcome::Progress))
    }

    fn send_pending_typing(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.send_sealed || self.closed {
            return Ok(None);
        }
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        if let Ok(Some(typing)) = self
            .runtime
            .block_on(self.channel.claim_native_typing(epoch))
        {
            let request = typing_request(self.enrollment, typing)?;
            // Activity is ephemeral and best-effort. Never retry or report
            // delivery from local acceptance; retire the exact reply ticket.
            if let Ok(pending) = self.native.send(self.client, &request) {
                self.native.retire(pending);
            }
            return Ok(Some(PollOutcome::Progress));
        }
        Ok(None)
    }
    fn progress_active_voice(&mut self) -> Result<()> {
        if let Some(voice) = self.voice.as_mut()
            && voice.occupied()
        {
            voice.progress(
                &mut self.native,
                self.client,
                self.verified,
                &self.channel,
                &self.runtime,
                false,
            )?;
        }
        Ok(())
    }
    fn start_next_send(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.send_sealed || self.closed {
            return Ok(None);
        }
        if self.retired_temp.len() >= RETIRED_TEMP_CAPACITY {
            self.send_sealed = true;
            self.channel.seal_native_transport();
            return Ok(None);
        }
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        let offer = match self.outbound.try_recv() {
            Ok(offer) => offer,
            Err(mpsc::error::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.send_sealed = true;
                self.channel.seal_native_transport();
                return Ok(None);
            }
        };
        let claim = match self
            .runtime
            .block_on(self.channel.claim_outbound_for(epoch, offer))
        {
            Ok(claim) => claim,
            Err(_) => return Ok(None),
        };
        let message_id = match claim.action {
            AccountOutboundAction::Create | AccountOutboundAction::CreateDraft => None,
            AccountOutboundAction::Edit { message_id, .. }
            | AccountOutboundAction::Delete { message_id, .. } => Some(message_id),
        };
        if let Some(message_id) = message_id {
            let Some(message_id) = Int53::new(message_id).filter(|value| value.get() > 0) else {
                claim.complete(SubmissionOutcome::Unknown);
                self.send_sealed = true;
                self.channel.seal_native_transport();
                return Err(anyhow::Error::msg("native draft message ID invalid"));
            };
            let request = GetMessageProperties {
                chat_id: id(self.enrollment.owner_chat_id)?,
                message_id,
            };
            let phase = match self.native.send(self.client, &request) {
                Ok(pending) => DraftMutationPhase::Properties(pending),
                Err(_) => DraftMutationPhase::Done(SubmissionOutcome::Rejected),
            };
            self.send = Some(NativeOutbound::Draft(NativeDraftMutation {
                claim,
                epoch,
                message_id,
                phase,
                observed_delete: false,
                write_attempted: false,
            }));
            if let Some(outcome) = self.send.as_ref().and_then(NativeOutbound::outcome) {
                return Ok(Some(PollOutcome::NativeSendFinished(
                    self.finish_send(outcome)?,
                )));
            }
            return Ok(Some(PollOutcome::NativeSendStarted));
        }
        let Some(sending_id) = self.next_sending_id.checked_add(1) else {
            claim.complete(SubmissionOutcome::Unknown);
            self.send_sealed = true;
            self.channel.seal_native_transport();
            return Err(anyhow::Error::msg("native sending ID exhausted"));
        };
        self.next_sending_id = sending_id;
        let mut submission = match PreparedSend::new(self.enrollment, claim, sending_id) {
            Ok(submission) => submission,
            Err(error) => {
                self.send_sealed = true;
                self.channel.seal_native_transport();
                return Err(error);
            }
        };
        submission.apply_telegram_formatting(|html| self.native.parse_telegram_html(html).ok());
        let Some(request) = submission.take_request() else {
            self.send_sealed = true;
            self.channel.seal_native_transport();
            return Err(anyhow::Error::msg("native send request absent"));
        };
        if self
            .runtime
            .block_on(submission.authorize_handoff(&self.channel, epoch))
            .is_err()
        {
            if submission.claim.action == AccountOutboundAction::CreateDraft {
                let outcome = self.runtime.block_on(
                    self.channel
                        .reject_native_draft_unsubmitted(submission.claim),
                )?;
                return Ok(Some(PollOutcome::NativeSendFinished(outcome)));
            }
            // No native write occurred. Release any private upload snapshot
            // now: the request never reached TDLib. A cancelled/invalid claim
            // cannot be replayed; a closed waiter is Unknown locally.
            drop(submission.take_upload_dir());
            self.send = Some(NativeOutbound::Create(NativeSend {
                pending: None,
                submission,
                epoch,
            }));
            self.finish_send(SubmissionOutcome::Unknown)?;
            return Ok(None);
        }
        match self.native.send(self.client, &request) {
            Ok(pending) => {
                self.send = Some(NativeOutbound::Create(NativeSend {
                    pending: Some(pending),
                    submission,
                    epoch,
                }));
                Ok(Some(PollOutcome::NativeSendStarted))
            }
            Err(error) => {
                // The caller cannot safely retry any ambiguous native result.
                self.send = Some(NativeOutbound::Create(NativeSend {
                    pending: None,
                    submission,
                    epoch,
                }));
                self.finish_send(SubmissionOutcome::Unknown)?;
                Err(error.into())
            }
        }
    }

    fn progress_draft_mutation(&mut self) -> Result<Option<PollOutcome>> {
        let Some(NativeOutbound::Draft(draft)) = self.send.as_mut() else {
            return Ok(None);
        };
        if !matches!(draft.phase, DraftMutationPhase::Ready) {
            return Ok(None);
        }
        // Prepare formatting locally before the single native mutation
        // handoff. The actor checks exact current identity/grant and receipt.
        let content = if matches!(draft.claim.action, AccountOutboundAction::Edit { .. }) {
            let mut content = owner_text_content(std::mem::take(&mut draft.claim.text));
            format_owner_content(&mut content, |html| {
                self.native.parse_telegram_html(html).ok()
            });
            Some(Box::new(content))
        } else {
            None
        };
        if self
            .runtime
            .block_on(
                self.channel
                    .validate_native_claim(draft.epoch, &draft.claim),
            )
            .is_err()
        {
            return Ok(Some(PollOutcome::NativeSendFinished(
                self.finish_send(SubmissionOutcome::Unknown)?,
            )));
        }
        let chat_id = id(self.enrollment.owner_chat_id)?;
        draft.write_attempted = true;
        draft.phase = match draft.claim.action {
            AccountOutboundAction::Edit { .. } => match self.native.send(
                self.client,
                &edit_draft_request(chat_id, draft.message_id, content),
            ) {
                Ok(pending) => DraftMutationPhase::Edit(pending),
                Err(_) => DraftMutationPhase::Done(SubmissionOutcome::Unknown),
            },
            AccountOutboundAction::Delete { .. } => match self.native.send(
                self.client,
                &delete_draft_request(chat_id, draft.message_id),
            ) {
                Ok(pending) => DraftMutationPhase::Delete(pending),
                Err(_) => DraftMutationPhase::Done(SubmissionOutcome::Unknown),
            },
            AccountOutboundAction::Create | AccountOutboundAction::CreateDraft => {
                DraftMutationPhase::Done(SubmissionOutcome::Unknown)
            }
        };
        if let Some(outcome) = draft.outcome() {
            return Ok(Some(PollOutcome::NativeSendFinished(
                self.finish_send(outcome)?,
            )));
        }
        Ok(Some(PollOutcome::Progress))
    }

    /// One bounded receive and at most one native outbound handoff. No retry,
    /// replay or auto-grant.
    /// Read-only identity queries are submitted once on a fresh Ready transition.
    /// Outer receive errors invalidate all authority for this sole client
    /// before returning; valid but disallowed text is an inner decision.
    pub fn poll_once(&mut self) -> Result<PollOutcome> {
        let _channel_span = ::zeroclaw_log::attribution_span!(self.channel.as_ref()).entered();
        ensure!(
            Handle::try_current().is_err(),
            "account native owner requires dedicated thread"
        );
        if self.closed {
            return Ok(PollOutcome::Closed);
        }
        if self
            .deferred_media
            .as_ref()
            .is_some_and(|n| n.claim.cancelled_or_expired())
            && let Some(note) = self.deferred_media.take()
        {
            note.retire(&mut self.native, self.client);
        }

        if let Some(voice) = self.voice.as_mut() {
            voice.check_lifecycle(&mut self.native, &self.channel, &self.runtime)?;
        }
        if self
            .send
            .as_ref()
            .is_some_and(NativeOutbound::cancelled_or_expired)
        {
            let outcome = self.finish_send(SubmissionOutcome::Unknown)?;
            return Ok(PollOutcome::NativeSendFinished(outcome));
        }
        if let Some(v) = self.verification.as_ref()
            && Instant::now() >= v.deadline
        {
            let failure = v.timeout_failure();
            return self.verification_failed(failure);
        }
        if self
            .voice_privacy_query
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
            && let Some((pending, _)) = self.voice_privacy_query.take()
        {
            self.native.retire(pending);
        }
        // No post-poll capture of an old update. Even without consent, keep
        // polling identity/lifecycle metadata so revocation cannot be missed.
        let voice_occupied = self.voice.as_ref().is_some_and(VoiceTransport::occupied);
        let window_result = if voice_occupied {
            None
        } else {
            self.verified
                .map(|identity| self.channel.begin_selective_receive_for(identity))
        };
        let window_reason = match &window_result {
            Some(Err(error)) => inbound_debug_reason(error),
            Some(Ok(_)) => "available",
            None if voice_occupied => "voice_occupied",
            None => "identity_unavailable",
        };
        let window = window_result.and_then(Result::ok);
        let observed_call = if self.voice.as_ref().is_some_and(VoiceTransport::wants_offer) {
            self.verified.and_then(|identity| {
                self.runtime
                    .block_on(self.channel.begin_native_call_observation(identity))
                    .ok()
            })
        } else {
            None
        };
        let client = self.client;
        let enrollment = self.enrollment;
        let channel = &self.channel;
        let identity = self.verified;
        let verified = identity.is_some();
        let timeout = self
            .voice
            .as_ref()
            .map_or(RECEIVE_TIMEOUT_MS, VoiceTransport::poll_interval_ms);
        let voice = &mut self.voice;
        let verification = &mut self.verification;
        let voice_privacy_query = &mut self.voice_privacy_query;
        let active_send = &mut self.send;
        let active_note = &mut self.deferred_media;
        let retired = &self.retired_temp;
        let decision = self.native.receive_projected(
            timeout,
            |event| -> std::result::Result<Decision, Error> {
                match event {
                    ProjectedEvent::Update {
                        client: actual,
                        update,
                    } if actual == client => {
                        if let Some(voice) = voice.as_mut()
                            && matches!(update.kind(), "updateCall" | "updateNewCallSignalingData")
                        {
                            return Ok(
                                match voice.update(
                                    actual,
                                    client,
                                    &update,
                                    enrollment,
                                    identity,
                                    observed_call,
                                    channel,
                                )? {
                                    Some(event) => Decision::Voice(event),
                                    None => Decision::Noop,
                                },
                            );
                        }
                        let debug_owner = exact_owner_message(&update, enrollment);
                        if debug_owner {
                            ::zeroclaw_log::record!(
                                DEBUG,
                                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Inbound)
                                    .with_attrs(serde_json::json!({"window": window_reason})),
                                "Telegram inbound owner message"
                            );
                        }
                        match classify(&update, enrollment)? {
                            IdentityEvent::Ready => Ok(Decision::Ready),
                            IdentityEvent::AuthLost => Ok(Decision::AuthLost),
                            IdentityEvent::Closed => Ok(Decision::Closed),
                            IdentityEvent::Revoke => Ok(Decision::Revoke),
                            IdentityEvent::Unchanged => Ok(Decision::Noop),
                            IdentityEvent::ChatMediaPermissions(document, voice_note) => {
                                Ok(Decision::ChatMediaPermissions(document, voice_note))
                            }
                            IdentityEvent::VoicePrivacy(restricted) => {
                                Ok(Decision::VoicePrivacy(restricted))
                            }
                            IdentityEvent::Other
                                if verified
                                    && !voice_occupied
                                    && update.kind() == "updateNewMessage" =>
                            {
                                // Application policy denial is not an outer parse
                                // failure. The structural wrapper guard already ran.
                                let Some(window): Option<SelectiveReceiveWindow> = window else {
                                    return Ok(Decision::TextDenied);
                                };
                                if let Some(kind) = deferred_media_kind(&update) {
                                    return Ok(match capture_projected_media(channel, window, client, actual, &update, kind) {
                                        Ok((receipt, descriptor, caption)) => Decision::Media(receipt, descriptor, caption),
                                        Err(_) => Decision::TextDenied,
                                    });
                                }
                                Ok(
                                    match capture_projected_text(
                                        channel, window, client, actual, &update,
                                    ) {
                                        Ok((receipt, update)) => {
                                            if debug_owner {
                                                ::zeroclaw_log::record!(
                                                    DEBUG,
                                                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Validate)
                                                        .with_outcome(::zeroclaw_log::EventOutcome::Success),
                                                    "Telegram inbound owner message receipt and body accepted"
                                                );
                                            }
                                            Decision::Text(receipt, update)
                                        }
                                        Err(error) => {
                                            if debug_owner {
                                                ::zeroclaw_log::record!(
                                                    DEBUG,
                                                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Reject)
                                                        .with_attrs(serde_json::json!({"reason": inbound_debug_reason(&error)})),
                                                    "Telegram inbound owner message denied"
                                                );
                                            }
                                            Decision::TextDenied
                                        },
                                    },
                                )
                            }
                            IdentityEvent::Other => {
                                if let Some(send) = active_send.as_mut() {
                                    send.update(&update, retired)?;
                                }
                                Ok(Decision::Noop)
                            }
                        }
                    }
                    ProjectedEvent::Reply(reply) => {
                        if let Some(voice) = voice.as_mut()
                            && voice.matches_reply(&reply)
                        {
                            return Ok(match voice.reply(reply) {
                                Some(event) => Decision::Voice(event),
                                None => Decision::Noop,
                            });
                        }
                        if let Some(note) = active_note.as_mut() {
                            match &note.phase {
                                DeferredMediaPhase::Download(pending) if reply.matches(pending) => {
                                    let d = note.claim.descriptor();
                                    let size = (reply.kind() == "file")
                                        .then(|| reply.project::<_, DownloadedFile>(pending).ok())
                                        .flatten().and_then(|file| file.exact_size(d));
                                    if let Some(size) = size {
                                        note.phase = DeferredMediaPhase::Ready(size);
                                        return Ok(Decision::Noop);
                                    }
                                    return Ok(Decision::DeferredMediaData(None));
                                }
                                DeferredMediaPhase::Read(pending, size) if reply.matches(pending) => {
                                    let bytes = if channel.native_media_read_current(note.epoch, &note.claim).unwrap_or(false) {
                                        reply.project::<_, Data>(pending).ok().and_then(|Data::Data { data }|
                                            (data.0.len() == *size).then_some(data.0))
                                    } else { None };
                                    return Ok(Decision::DeferredMediaData(bytes));
                                }
                                _ => {}
                            }
                        }
                        if voice_privacy_query.as_ref().is_some_and(|(pending, _)| reply.matches(pending))
                            && let Some((pending, deadline)) = voice_privacy_query.take() {
                            let restricted = if Instant::now() < deadline && reply.kind() == "userFullInfo" {
                                reply.project::<_, VoicePrivacyMeta>(&pending).ok().and_then(|meta| meta.restricted())
                            } else { None };
                            return Ok(Decision::VoicePrivacy(restricted));
                        }
                        if let Some(send) = active_send.as_mut() {
                            // Verification batch and active send never overlap.
                            send.reply(reply, retired, enrollment);
                            return Ok(Decision::Noop);
                        }
                        if let Some(batch) = verification.as_mut() {
                            if let Err(failure) = batch.reply(reply, enrollment) {
                                return Ok(Decision::VerificationFailed(failure));
                            }
                            if batch.lookup_ok {
                                return Ok(Decision::WarmedChat);
                            }
                            if batch.ready() {
                                return Ok(Decision::Verified);
                            }
                            if batch.me_ok && batch.owner_ok && !batch.chat_requested {
                                return Ok(Decision::ProbeChat);
                            }
                        }
                        Ok(Decision::Noop)
                    }
                    _ => Ok(Decision::Noop),
                }
            },
        );
        let event = match decision {
            Ok(event) => event,
            Err(error) => {
                self.revoke()?;
                return Err(error.into());
            }
        };
        let decision = match after_receive(event, || self.on_idle())? {
            AfterReceive::Event(decision) => decision,
            AfterReceive::Outcome(outcome) => return Ok(outcome),
        };
        match decision {
            Decision::Noop => {
                self.progress_active_voice()?;
                if let Some(outcome) = self.send.as_ref().and_then(NativeOutbound::outcome) {
                    return Ok(PollOutcome::NativeSendFinished(self.finish_send(outcome)?));
                }
                Ok(PollOutcome::Progress)
            }
            Decision::Voice(event) => {
                if let Some(voice) = self.voice.as_mut() {
                    voice.handle(event, &mut self.native, &self.channel, &self.runtime)?;
                }
                self.progress_active_voice()?;
                Ok(PollOutcome::Progress)
            }
            Decision::TextDenied => Ok(PollOutcome::TextDenied),
            Decision::Ready => {
                if !self.ready_latched && !self.send_sealed {
                    self.ready_latched = true;
                    self.verification_attempts = 0;
                    self.identity_warmup_attempted = false;
                    self.begin_verification()?;
                }
                Ok(PollOutcome::Progress)
            }
            Decision::AuthLost => {
                self.ready_latched = false;
                if self.verification.is_some() || self.identity_retry_at.is_some() {
                    return self.verification_failed(IdentityFailure {
                        check: IdentityCheck::Batch,
                        reason: IdentityFailureReason::AuthorizationLost,
                    });
                }
                self.identity_retry_at = None;
                self.revoke()?;
                Ok(PollOutcome::IdentityRevoked)
            }
            Decision::Closed => {
                self.closed = true;
                self.ready_latched = false;
                self.identity_retry_at = None;
                self.revoke()?;
                Ok(PollOutcome::Closed)
            }
            Decision::Revoke => {
                if self.verified.is_none()
                    && (self.verification.is_some() || self.identity_retry_at.is_some())
                {
                    return self.verification_failed(IdentityFailure {
                        check: IdentityCheck::RelevantUpdate,
                        reason: IdentityFailureReason::MetadataMismatch,
                    });
                }
                self.identity_retry_at = None;
                self.revoke()?;
                Ok(PollOutcome::IdentityRevoked)
            }
            Decision::ChatMediaPermissions(document, voice_note) => {
                if let Some(batch) = self.verification.as_mut() {
                    batch.document_permission = document;
                    batch.voice_note_permission = voice_note;
                }
                if let Some(epoch) = self.verified {
                    let voice_allowed = match self.runtime.block_on(
                        self.channel
                            .update_native_chat_media_permissions(epoch, document, voice_note),
                    ) {
                        Ok(allowed) => allowed,
                        Err(error) => {
                            self.revoke()?;
                            return Err(error);
                        }
                    };
                    if self.send.as_ref().is_some_and(|send| {
                        matches!(send, NativeOutbound::Create(send)
                        if match send.submission.media_kind() {
                            Some(OutboundMediaKind::Document) => document != Some(true),
                            Some(OutboundMediaKind::VoiceNote) => !voice_allowed,
                            None => false,
                        })
                    }) {
                        return Ok(PollOutcome::NativeSendFinished(
                            self.finish_send(SubmissionOutcome::Unknown)?,
                        ));
                    }
                }
                Ok(PollOutcome::Progress)
            }
            Decision::VoicePrivacy(restricted) => {
                // A scoped update wins over an older local full-info query.
                if let Some((pending, _)) = self.voice_privacy_query.take() {
                    self.native.retire(pending);
                }
                if let Some(epoch) = self.verified {
                    let voice_allowed = match self.runtime.block_on(
                        self.channel
                            .update_native_voice_note_restriction(epoch, restricted),
                    ) {
                        Ok(allowed) => allowed,
                        Err(error) => {
                            self.revoke()?;
                            return Err(error);
                        }
                    };
                    if !voice_allowed
                        && self.send.as_ref().is_some_and(|send| {
                            matches!(send, NativeOutbound::Create(send)
                        if send.submission.media_kind() == Some(OutboundMediaKind::VoiceNote))
                        })
                    {
                        return Ok(PollOutcome::NativeSendFinished(
                            self.finish_send(SubmissionOutcome::Unknown)?,
                        ));
                    }
                }
                Ok(PollOutcome::Progress)
            }
            Decision::VerificationFailed(failure) => self.verification_failed(failure),
            Decision::ProbeChat => {
                let batch = self
                    .verification
                    .as_mut()
                    .ok_or_else(|| anyhow::Error::msg("identity verification absent"))?;
                batch.chat_requested = true;
                batch.chat = Some(self.native.send(
                    self.client,
                    &GetChat {
                        chat_id: id(self.enrollment.owner_chat_id)?,
                    },
                )?);
                Ok(PollOutcome::Progress)
            }
            Decision::WarmedChat => {
                ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Validate)
                        .with_outcome(::zeroclaw_log::EventOutcome::Success),
                    "Telegram identity verification: owner chat cache warmup matched, rechecking"
                );
                self.begin_verification()?;
                Ok(PollOutcome::Progress)
            }
            Decision::Verified => {
                let batch = self
                    .verification
                    .take()
                    .ok_or_else(|| anyhow::Error::msg("identity verification absent"))?;
                if Instant::now() >= batch.deadline || !batch.ready() {
                    let failure = batch.timeout_failure();
                    batch.retire(&mut self.native);
                    return self.verification_failed(failure);
                }
                let enrollment = self.enrollment;
                let result = self.runtime.block_on(self.channel.verify_native_identity(
                    batch.ticket,
                    VerifiedIdentity {
                        self_id: enrollment.self_id,
                        owner_id: enrollment.owner_id,
                        owner_chat_id: enrollment.owner_chat_id,
                        ordinary_private: true,
                        document_permission: batch.document_permission,
                        voice_note_permission: batch.voice_note_permission,
                    },
                ));
                match result {
                    Ok(epoch) => {
                        self.verified = Some(epoch);
                        // Optional privacy evidence for a separately enabled voice
                        // reply. The basic text identity is already verified.
                        if self.channel.outbound_voice_notes_enabled()
                            && let Some(deadline) = Instant::now().checked_add(IDENTITY_TIMEOUT)
                            && let Ok(pending) = self.native.send(
                                self.client,
                                &GetUserFullInfo {
                                    user_id: id(self.enrollment.owner_id)?,
                                },
                            )
                        {
                            self.voice_privacy_query = Some((pending, deadline));
                        }
                    }
                    Err(error) => {
                        self.revoke()?;
                        return Err(error);
                    }
                }
                // Explicit local set_consent is still required for text.
                Ok(PollOutcome::IdentityVerified)
            }
            Decision::Media(receipt, descriptor, caption) => Ok(
                match self.runtime.block_on(
                    self.channel
                        .submit_selective_media(receipt, descriptor, caption),
                ) {
                    Ok(()) => PollOutcome::TextSubmitted,
                    Err(_) => PollOutcome::TextDenied,
                },
            ),
            Decision::DeferredMediaData(data) => {
                if let Some(note) = self.deferred_media.take()
                    && let Some(data) = data
                {
                    let _ = self.runtime.block_on(
                        self.channel
                            .complete_native_media(note.epoch, note.claim, data),
                    );
                }
                Ok(PollOutcome::Progress)
            }
            Decision::Text(receipt, update) => Ok(
                match self
                    .runtime
                    .block_on(self.channel.submit_selective_text(receipt, update))
                {
                    Ok(()) => {
                        ::zeroclaw_log::record!(
                            DEBUG,
                            ::zeroclaw_log::Event::new(
                                module_path!(),
                                ::zeroclaw_log::Action::Dispatch
                            )
                            .with_outcome(::zeroclaw_log::EventOutcome::Success),
                            "Telegram inbound owner message admitted to queue"
                        );
                        PollOutcome::TextSubmitted
                    }
                    Err(error) => {
                        ::zeroclaw_log::record!(
                            DEBUG,
                            ::zeroclaw_log::Event::new(
                                module_path!(),
                                ::zeroclaw_log::Action::Reject
                            )
                            .with_attrs(
                                serde_json::json!({"reason": inbound_debug_reason(&error)})
                            ),
                            "Telegram inbound owner message queue admission denied"
                        );
                        PollOutcome::TextDenied
                    }
                },
            ),
        }
    }
    /// Consume the sole owner, stop user handoff, seal actor authority, then
    /// submit Close once and require both exact observations within a bound.
    /// No auth/content decoding or native retry during shutdown.
    pub fn shutdown(mut self) -> ShutdownStatus {
        self.send_sealed = true;
        self.verified = None;
        if Handle::try_current().is_ok() {
            self.channel.seal_native_transport();
            return ShutdownStatus::Unknown;
        }
        if let Some(note) = self.deferred_media.take() {
            note.retire(&mut self.native, self.client);
        }
        if let Some(batch) = self.verification.take() {
            batch.retire(&mut self.native);
        }
        if let Some((pending, _)) = self.voice_privacy_query.take() {
            self.native.retire(pending);
        }
        if let Some(voice) = self.voice.as_mut() {
            voice.shutdown(&mut self.native, &self.channel, &self.runtime);
        }
        if self.send.is_some() {
            // Completion may already be unavailable after dispatcher teardown;
            // Unknown never authorizes retry. Still attempt native Close.
            let _ = self.finish_send(SubmissionOutcome::Unknown);
        }
        self.channel.seal_native_transport();
        if self.closed {
            return ShutdownStatus::AlreadyClosed;
        }
        close_exact_native(&mut self.native, self.client)
    }
}
pub(super) fn close_exact_native(native: &mut Native, client_id: ClientId) -> ShutdownStatus {
    let Some(deadline) = Instant::now().checked_add(SHUTDOWN_TIMEOUT) else {
        return ShutdownStatus::Unknown;
    };
    let mut close = match native.send(client_id, &Close {}) {
        Ok(pending) => Some(pending),
        Err(_) => return ShutdownStatus::Unknown,
    };
    let mut tracker = ShutdownTracker::default();
    while Instant::now() < deadline && !tracker.complete() {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        let timeout = u16::try_from(remaining.min(u128::from(RECEIVE_TIMEOUT_MS))).unwrap_or(0);
        let result = native.receive_projected(timeout, |event| {
            match event {
                ProjectedEvent::Reply(reply)
                    if close.as_ref().is_some_and(|pending| reply.matches(pending)) =>
                {
                    let Some(pending) = close.take() else {
                        return Err(Error::UnexpectedResponse);
                    };
                    if reply.kind() != "ok" {
                        return Err(Error::InvalidResponse);
                    }
                    match reply.decode(&pending)? {
                        TdOk::Ok => tracker.reply_ok(),
                    }
                }
                ProjectedEvent::Update { client, update }
                    if client == client_id
                        && update.kind() == "updateAuthorizationState"
                        && authorization_kind(&update)? == "authorizationStateClosed" =>
                {
                    tracker.closed();
                }
                _ => {}
            }
            Ok(())
        });
        if result.is_err() {
            break;
        }
    }
    if let Some(pending) = close.take() {
        native.retire(pending);
    }
    if tracker.complete() && Instant::now() < deadline && native.client_count() == 0 {
        ShutdownStatus::Verified
    } else {
        ShutdownStatus::Unknown
    }
}

impl Drop for NativeOwner {
    fn drop(&mut self) {
        // Dropping an owner never leaves actor authority active. Native
        // close/shutdown remains a distinct host lifecycle obligation.
        self.channel.seal_native_transport();
    }
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    use std::{cell::Cell, collections::VecDeque};

    #[test]
    fn queued_unrelated_event_then_revocation_precedes_any_outbound_handoff() {
        // Exercise the actual receive-to-handoff dispatcher with a fake
        // ordered receive stream, without constructing native ClientId or
        // loading TDLib. Identity classification and actor checks have
        // their own fixtures.
        let granted = Cell::new(true);
        let calls = Cell::new(0);
        let mut received = VecDeque::from([Some(Decision::Noop), Some(Decision::Revoke), None]);
        while let Some(event) = received.pop_front() {
            match after_receive(event, || {
                calls.set(calls.get() + 1);
                Ok(granted.get().then_some(PollOutcome::NativeSendStarted))
            })
            .unwrap()
            {
                AfterReceive::Event(Decision::Noop) => assert_eq!(calls.get(), 0),
                AfterReceive::Event(Decision::Revoke) => {
                    assert_eq!(calls.get(), 0);
                    granted.set(false);
                }
                AfterReceive::Outcome(PollOutcome::Idle) => {
                    assert!(!granted.get());
                    assert_eq!(calls.get(), 1);
                }
                _ => panic!("outbound handoff preceded queued revocation"),
            }
        }
        // A genuinely idle receive with a current grant can make progress.
        granted.set(true);
        assert!(matches!(
            after_receive(None::<Decision>, || Ok(granted
                .get()
                .then_some(PollOutcome::NativeSendStarted))),
            Ok(AfterReceive::Outcome(PollOutcome::NativeSendStarted))
        ));
    }
}

#[derive(Default)]
struct ShutdownTracker {
    close_reply: bool,
    closed: bool,
}
impl ShutdownTracker {
    fn reply_ok(&mut self) {
        self.close_reply = true;
    }
    fn closed(&mut self) {
        self.closed = true;
    }
    fn complete(&self) -> bool {
        self.close_reply && self.closed
    }
}
#[cfg(test)]
mod shutdown_tests {
    use super::*;
    #[test]
    fn graceful_shutdown_requires_both_exact_observations_in_either_order() {
        for reply_first in [true, false] {
            let mut tracker = ShutdownTracker::default();
            assert!(!tracker.complete());
            if reply_first {
                tracker.reply_ok();
            } else {
                tracker.closed();
            }
            assert!(!tracker.complete());
            if reply_first {
                tracker.closed();
            } else {
                tracker.reply_ok();
            }
            assert!(tracker.complete());
        }
    }
}

#[cfg(test)]
#[test]
fn typing_request_uses_only_enrolled_chat_and_typed_activity() {
    let enrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    let start = serde_json::to_value(typing_request(enrollment, true).unwrap()).unwrap();
    let stop = serde_json::to_value(typing_request(enrollment, false).unwrap()).unwrap();
    assert_eq!(start["@type"], "sendChatAction");
    assert_eq!(start["chat_id"], 42);
    assert_eq!(start["action"]["@type"], "chatActionTyping");
    assert!(start["topic_id"].is_null());
    assert_eq!(start["business_connection_id"], "");
    assert_eq!(stop["@type"], "sendChatAction");
    assert_eq!(stop["chat_id"], 42);
    assert!(stop["action"].is_null());
}

#[cfg(test)]
#[test]
fn draft_mutation_native_contract_checks_permissions_and_exact_reply_and_request() {
    let owner = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    let chat_id = id(owner.owner_chat_id).unwrap();
    let message_id = Int53::new(101).unwrap();
    let edit = AccountOutboundAction::Edit {
        message_id: 101,
        revision: 1,
    };
    let delete = AccountOutboundAction::Delete {
        message_id: 101,
        revision: 2,
    };
    assert!(
        DraftProperties {
            can_be_edited: true,
            can_be_deleted_for_all_users: false
        }
        .permits(edit)
    );
    assert!(
        !DraftProperties {
            can_be_edited: true,
            can_be_deleted_for_all_users: false
        }
        .permits(delete)
    );
    assert!(
        !DraftProperties {
            can_be_edited: false,
            can_be_deleted_for_all_users: true
        }
        .permits(edit)
    );
    assert!(
        DraftProperties {
            can_be_edited: false,
            can_be_deleted_for_all_users: true
        }
        .permits(delete)
    );
    let edit_wire = serde_json::to_value(edit_draft_request(
        chat_id,
        message_id,
        Some(Box::new(owner_text_content("response".into()))),
    ))
    .unwrap();
    assert_eq!(edit_wire["@type"], "editMessageText");
    assert_eq!(edit_wire["chat_id"], 42);
    assert_eq!(edit_wire["message_id"], 101);
    assert!(edit_wire["reply_markup"].is_null());
    assert_eq!(
        edit_wire["input_message_content"]["link_preview_options"]["is_disabled"],
        true
    );
    let delete_wire = serde_json::to_value(delete_draft_request(chat_id, message_id)).unwrap();
    assert_eq!(
        delete_wire,
        serde_json::json!({"@type":"deleteMessages", "chat_id":42, "message_ids":[101], "revoke":true})
    );
    let fixture = |chat: i64, message: i64, sender: i64| -> MessageMeta {
        serde_json::from_value(serde_json::json!({"@type":"message", "id":message,"chat_id":chat,"sender_id":{"@type":"messageSenderUser","user_id":sender},"is_outgoing":true,"scheduling_state":null,"sending_state":null,"paid_message_star_count":0})).unwrap()
    };
    assert_eq!(
        edit_draft_reply(message_id, owner, Ok(fixture(42, 101, 11))),
        SubmissionOutcome::Delivered
    );
    for wrong in [
        fixture(42, 100, 11),
        fixture(99, 101, 11),
        fixture(42, 101, 42),
    ] {
        assert_eq!(
            edit_draft_reply(message_id, owner, Ok(wrong)),
            SubmissionOutcome::Unknown
        );
    }
    assert_eq!(
        edit_draft_reply(message_id, owner, Err(Error::Server { code: 400 })),
        SubmissionOutcome::Rejected
    );
    assert_eq!(
        edit_draft_reply(message_id, owner, Err(Error::InvalidResponse)),
        SubmissionOutcome::Unknown
    );
    assert_eq!(
        delete_draft_reply(Ok(TdOk::Ok)),
        SubmissionOutcome::Delivered
    );
    assert_eq!(
        delete_draft_reply(Err(Error::Server { code: 400 })),
        SubmissionOutcome::Rejected
    );
    assert_eq!(
        delete_draft_reply(Err(Error::InvalidResponse)),
        SubmissionOutcome::Unknown
    );
}
