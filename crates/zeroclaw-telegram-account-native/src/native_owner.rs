//! Sole native receive owner. No full update decoding or arbitrary RPC.
use super::{
    authenticated_bootstrap::AuthenticatedNative,
    group_read::{GroupQueue, GroupRead, GroupReply, group_kind_update},
    id,
    identity::{
        ChatMeta, UserMeta, VoicePrivacyMeta,
        updates::{IdentityEvent, authorization_kind, classify, trusted_peer_restriction},
    },
    selective::{GroupHeader, PhotoAlbumCollector, ProjectedInbound, capture_projected_message},
    send_meta::{DeleteMeta, MessageMeta, TerminalMeta},
    submission::{PreparedSend, StickerLookup, StickerSearchMeta, StickerSetMeta},
    voice_call::{CallEvent, VoiceEngineFactory, VoiceTransport},
};
use anyhow::{Result, ensure};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeSet, VecDeque},
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tdlib_native::{
    Int53,
    api::{
        functions::{
            AddMessageReaction, CancelDownloadFile, Close, CreatePrivateChat, DownloadFile, GetMe,
            GetMessage, GetUser, GetUserFullInfo, ReadFilePart, SendChatAction,
        },
        types::{
            Chat, ChatAction, Data, File, Message, MessageProperties, Ok as TdOk, ReactionType,
            StickerSet, Stickers, User, UserFullInfo,
        },
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply, ProjectedUpdate},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use zeroclaw_channels::telegram_account::{
    AccountDraftAction, AccountEnrollment, AccountGroupKind, ChatId, ClaimedDeferredMedia,
    DeferredMediaDescriptor, DeferredMediaOffer, IdentityTicket, NativeIdentityEpoch,
    NativeReactionOffer, NativeTrustedGroupTicket, NativeTrustedPeerTicket, OutboundMediaKind,
    OutboundText, PhotoAlbumMember, SelectiveMediaReceipt, SelectiveTextReceipt, SubmissionOutcome,
    TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};

#[cfg(feature = "native-calls")]
use super::{
    selective::{LiveProjectedInput, capture_projected_live_input},
    voice_call::NativeInputRoute,
};
#[cfg(feature = "native-calls")]
use zeroclaw_channels::{
    speech_to_speech::native_account_route::LiveTextDelivery, telegram_account::LiveInputNotice,
};

const IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
const RECEIVE_TIMEOUT_MS: u16 = 50;
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const RETIRED_TEMP_CAPACITY: usize = 1024;

fn verification_chat_request(enrolled: AccountEnrollment) -> Result<CreatePrivateChat> {
    Ok(CreatePrivateChat {
        user_id: id(enrolled.owner_id)?,
        force: false,
    })
}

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
pub(super) enum PollOutcome {
    Idle,
    Progress,
    Closed,
    SendFinished(SubmissionOutcome),
}

struct Verification {
    ticket: IdentityTicket,
    deadline: Instant,
    me: Option<Pending<User>>,
    owner: Option<Pending<User>>,
    chat: Option<Pending<Chat>>,
    chat_requested: bool,
    document_permission: Option<bool>,
    sticker_permission: Option<bool>,
    voice_permission: Option<bool>,
    permission_changed_while_reading: bool,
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
    }
    fn ready_for_chat(&self) -> bool {
        !self.chat_requested && self.me.is_none() && self.owner.is_none()
    }
    fn ready(&self) -> bool {
        self.chat_requested && self.chat.is_none() && self.me.is_none() && self.owner.is_none()
    }

    fn reply(
        &mut self,
        reply: ProjectedReply<'_>,
        enrolled: AccountEnrollment,
    ) -> std::result::Result<(), Error> {
        if Instant::now() >= self.deadline {
            return Err(Error::InvalidResponse);
        }
        if self
            .me
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let pending = self.me.take().ok_or(Error::UnexpectedResponse)?;
            if !matches!(reply.kind(), "user" | "error") {
                return Err(Error::InvalidResponse);
            }
            let meta = reply.project::<_, UserMeta>(&pending)?;
            meta.check(enrolled.self_id)
                .map_err(|_| Error::InvalidResponse)?;
        } else if self
            .owner
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let pending = self.owner.take().ok_or(Error::UnexpectedResponse)?;
            if !matches!(reply.kind(), "user" | "error") {
                return Err(Error::InvalidResponse);
            }
            let meta = reply.project::<_, UserMeta>(&pending)?;
            meta.check(enrolled.owner_id)
                .map_err(|_| Error::InvalidResponse)?;
        } else if self
            .chat
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let pending = self.chat.take().ok_or(Error::UnexpectedResponse)?;
            if !matches!(reply.kind(), "chat" | "error") {
                return Err(Error::InvalidResponse);
            }
            let meta = reply.project::<_, ChatMeta>(&pending)?;
            meta.check(enrolled).map_err(|_| Error::InvalidResponse)?;
            if self.permission_changed_while_reading {
                self.document_permission = None;
                self.sticker_permission = None;
                self.voice_permission = None;
            } else {
                self.document_permission = meta.document_permission();
                self.sticker_permission = meta.sticker_permission();
                self.voice_permission = meta.voice_note_permission();
            }
        }
        // Unrelated replies do not change any proof.
        Ok(())
    }
}

// Read only the metadata necessary for the requested add; message content,
// reaction types and other users' identities are never materialized.
#[derive(serde::Deserialize)]
struct ReactionSelection {
    id: tdlib_native::Int53,
    chat_id: tdlib_native::Int53,
    sender_id: ReactionSender,
    is_outgoing: bool,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    interaction_info: Option<ReactionInteraction>,
}
#[derive(serde::Deserialize)]
struct ReactionSender {
    #[serde(rename = "@type")]
    kind: String,
    user_id: tdlib_native::Int53,
}
#[derive(serde::Deserialize)]
struct ReactionInteraction {
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    reactions: Option<ReactionList>,
}
#[derive(serde::Deserialize)]
struct ReactionList {
    are_tags: bool,
    reactions: Vec<ChosenReaction>,
}
#[derive(serde::Deserialize)]
struct ChosenReaction {
    is_chosen: bool,
}
impl ReactionSelection {
    fn permits_add(&self, enrollment: AccountEnrollment, native_message_id: u64) -> bool {
        u64::try_from(self.id.get()).ok() == Some(native_message_id)
            && u64::try_from(self.chat_id.get()).ok() == Some(enrollment.owner_chat_id)
            && self.sender_id.kind == "messageSenderUser"
            && u64::try_from(self.sender_id.user_id.get()).ok() == Some(enrollment.owner_id)
            && !self.is_outgoing
            && self
                .interaction_info
                .as_ref()
                .and_then(|info| info.reactions.as_ref())
                .is_none_or(|list| !list.are_tags && !list.reactions.iter().any(|r| r.is_chosen))
    }
}
fn explicit_reaction_request(
    chat_id: u64,
    message_id: u64,
    emoji: &str,
) -> Result<AddMessageReaction> {
    Ok(AddMessageReaction {
        chat_id: id(chat_id)?,
        message_id: id(message_id)?,
        reaction_type: Some(Box::new(ReactionType::ReactionTypeEmoji {
            emoji: emoji.to_owned(),
        })),
        is_big: false,
        update_recent_reactions: false,
    })
}

enum ReactionStage {
    Reading(Pending<Message>),
    Ready,
    Writing(Pending<TdOk>),
    Finished(bool),
}
#[derive(serde::Deserialize)]
struct ReactionInteractionUpdate {
    chat_id: tdlib_native::Int53,
    message_id: tdlib_native::Int53,
}
impl ReactionInteractionUpdate {
    fn matches(&self, target: (u64, u64)) -> bool {
        u64::try_from(self.chat_id.get()).ok() == Some(target.0)
            && u64::try_from(self.message_id.get()).ok() == Some(target.1)
    }
}
struct NativeReaction {
    offer: NativeReactionOffer,
    epoch: NativeIdentityEpoch,
    stage: ReactionStage,
    selection_invalidated: bool,
}
impl NativeReaction {
    fn observe_update(&mut self, update: &ProjectedUpdate<'_>) {
        if matches!(self.stage, ReactionStage::Reading(_) | ReactionStage::Ready)
            && update.kind() == "updateMessageInteractionInfo"
            && update
                .project::<ReactionInteractionUpdate>()
                .map_or(true, |meta| meta.matches(self.offer.target()))
        {
            // An observed intervening interaction invalidates the pre-state.
            // Do not retry; concurrent manual clients cannot be CAS-protected.
            self.selection_invalidated = true;
        }
    }
    fn matches(&self, reply: &ProjectedReply<'_>) -> bool {
        match &self.stage {
            ReactionStage::Reading(pending) => reply.matches(pending),
            ReactionStage::Writing(pending) => reply.matches(pending),
            _ => false,
        }
    }
    fn reply(&mut self, reply: ProjectedReply<'_>, enrolled: AccountEnrollment) {
        if !self.matches(&reply) {
            return;
        }
        self.stage = match std::mem::replace(&mut self.stage, ReactionStage::Finished(false)) {
            ReactionStage::Reading(pending) if reply.kind() == "message" => {
                if reply
                    .project::<_, ReactionSelection>(&pending)
                    .is_ok_and(|selection| selection.permits_add(enrolled, self.offer.target().1))
                {
                    ReactionStage::Ready
                } else {
                    ReactionStage::Finished(false)
                }
            }
            ReactionStage::Writing(pending) if reply.kind() == "ok" => {
                ReactionStage::Finished(matches!(reply.decode(&pending), Ok(TdOk::Ok)))
            }
            _ => ReactionStage::Finished(false),
        };
    }
}

/// Read-only message properties and sticker discovery share the existing
/// single native outbound lane with the ensuing irreversible write.
enum NativeSendStage {
    Properties(Pending<MessageProperties>),
    StickerSet(Pending<StickerSet>),
    StickerSearch(Pending<Stickers>),
    Ready,
    Edit(Pending<Message>),
    Delete(Pending<TdOk>),
}
#[derive(serde::Deserialize)]
struct DraftProperties {
    can_be_edited: bool,
    can_be_deleted_for_all_users: bool,
}

struct NativeSend {
    pending: Option<Pending<Message>>,
    stage: Option<NativeSendStage>,
    submission: PreparedSend,
    epoch: NativeIdentityEpoch,
}
impl NativeSend {
    fn reply(&mut self, reply: ProjectedReply<'_>, retired: &BTreeSet<(i64, i64)>) {
        if let Some(phase) = self.stage.take() {
            self.stage = match phase {
                NativeSendStage::Properties(pending) if reply.matches(&pending) => {
                    let properties = (reply.kind() == "messageProperties")
                        .then(|| reply.project::<_, DraftProperties>(&pending).ok())
                        .flatten();
                    if self.submission.accept_draft_properties(
                        properties.as_ref().is_some_and(|p| p.can_be_edited),
                        properties
                            .as_ref()
                            .is_some_and(|p| p.can_be_deleted_for_all_users),
                    ) {
                        Some(NativeSendStage::Ready)
                    } else {
                        None
                    }
                }
                NativeSendStage::StickerSet(pending) if reply.matches(&pending) => {
                    let set = (reply.kind() == "stickerSet")
                        .then(|| reply.project::<_, StickerSetMeta>(&pending).ok())
                        .flatten();
                    self.submission
                        .accept_sticker_set(set)
                        .then_some(NativeSendStage::Ready)
                }
                NativeSendStage::StickerSearch(pending) if reply.matches(&pending) => {
                    let result = (reply.kind() == "stickers")
                        .then(|| reply.project::<_, StickerSearchMeta>(&pending).ok())
                        .flatten();
                    self.submission
                        .accept_sticker_search(result)
                        .then_some(NativeSendStage::Ready)
                }
                NativeSendStage::Edit(pending) if reply.matches(&pending) => {
                    self.submission
                        .draft_edit_result(reply.project::<_, MessageMeta>(&pending));
                    None
                }
                NativeSendStage::Delete(pending) if reply.matches(&pending) => {
                    self.submission.draft_delete_result(reply.decode(&pending));
                    None
                }
                other => Some(other),
            };
            return;
        }
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        if reply.kind() != "message" {
            if reply.kind() == "error"
                && matches!(reply.decode(&pending), Err(Error::Server { .. }))
                && self.submission.reject_initial_native_rejection()
            {
                return;
            }
            self.submission.unknown();
            return;
        }
        match reply.project::<_, MessageMeta>(&pending) {
            Ok(meta) if !retired.contains(&(meta.chat_id.get(), meta.id.get())) => {
                if self.submission.bind_local_meta(meta).is_err() {
                    self.submission.unknown();
                }
            }
            _ => self.submission.unknown(),
        }
    }
    fn update(
        &mut self,
        update: &tdlib_native::native::ProjectedUpdate<'_>,
        retired: &BTreeSet<(i64, i64)>,
    ) -> std::result::Result<(), Error> {
        match update.kind() {
            "updateMessageSendSucceeded" | "updateMessageSendFailed" => {
                let meta = update.project::<TerminalMeta>()?;
                if !retired.contains(&(meta.message.chat_id.get(), meta.old_message_id.get())) {
                    self.submission.observe_terminal_meta(meta);
                }
            }
            "updateDeleteMessages" => {
                let mut meta = update.project::<DeleteMeta>()?;
                if self.submission.matches_draft_deletion(&meta) {
                    match &self.stage {
                        Some(NativeSendStage::Properties(_) | NativeSendStage::Ready) => {
                            self.submission.reject_draft_before_write()
                        }
                        Some(NativeSendStage::Edit(_)) => self.submission.unknown(),
                        // A successful DeleteMessages commonly produces this
                        // update before its own exact Ok; await that reply.
                        Some(
                            NativeSendStage::Delete(_)
                            | NativeSendStage::StickerSet(_)
                            | NativeSendStage::StickerSearch(_),
                        )
                        | None => {}
                    }
                }
                let chat_id = meta.chat_id.get();
                meta.message_ids
                    .retain(|id| !retired.contains(&(chat_id, id.get())));
                self.submission.observe_delete_meta(meta);
            }
            _ => {}
        }
        Ok(())
    }
}

// One owner-scoped task can prepare or complete the exact outbound command.
// Its result is polled without waiting on the dedicated native media thread.
struct OwnerTask<T> {
    result: oneshot::Receiver<T>,
    task: Option<JoinHandle<()>>,
}
impl<T: Send + 'static> OwnerTask<T> {
    fn spawn(runtime: &Handle, work: impl Future<Output = T> + Send + 'static) -> Self {
        let (tx, result) = oneshot::channel();
        let _enter = runtime.enter();
        let task = ::zeroclaw_spawn::spawn!(level = DEBUG, async move {
            let _ = tx.send(work.await);
        });
        Self {
            result,
            task: Some(task),
        }
    }

    fn try_take(&mut self) -> Result<Option<T>> {
        match self.result.try_recv() {
            Ok(result) => {
                drop(self.task.take());
                Ok(Some(result))
            }
            Err(oneshot::error::TryRecvError::Empty) => Ok(None),
            Err(oneshot::error::TryRecvError::Closed) => {
                anyhow::bail!("native account outbound task ended without result")
            }
        }
    }
}
impl<T> Drop for OwnerTask<T> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

enum SendPhase {
    Preparing {
        epoch: NativeIdentityEpoch,
        task: OwnerTask<Result<Option<PreparedSend>>>,
    },
    Native(Box<NativeSend>),
    Completing(OwnerTask<Result<SubmissionOutcome>>),
}

pub(super) async fn prepare_send(
    channel: Arc<TelegramAccountChannel>,
    enrolled: AccountEnrollment,
    epoch: NativeIdentityEpoch,
    offer: OutboundText,
    sending_id: i32,
) -> Result<Option<PreparedSend>> {
    let Ok(claim) = channel.claim_outbound_for(epoch, offer).await else {
        return Ok(None);
    };
    let submission = PreparedSend::new(enrolled, claim, sending_id)?;
    if submission.outcome() == Some(SubmissionOutcome::Rejected) {
        submission.reject_before_handoff(&channel, epoch).await?;
        return Ok(None);
    }
    if submission.draft_target().is_some()
        || submission.group_anchor().is_some()
        || submission.sticker_lookup().is_some()
    {
        // Read preparation evidence first. The exact current actor authorization
        // must happen after the correlated response, not before it.
        return Ok(Some(submission));
    }
    if submission.authorize_handoff(&channel, epoch).await.is_err() {
        // No native handoff has occurred: retire the exact command, never
        // retry or mistake actor authorization for an external offer.
        submission.complete_native(&channel, epoch).await?;
        return Ok(None);
    }
    Ok(Some(submission))
}

#[cfg(feature = "native-calls")]
const LIVE_OUTCOME_CAPACITY: usize = 16;

#[cfg(feature = "native-calls")]
enum LiveOutcome {
    Provider(oneshot::Receiver<LiveTextDelivery>),
    Notice(Box<LiveInputNotice>),
}

#[cfg(feature = "native-calls")]
struct LiveOutcomeLane {
    tx: mpsc::Sender<LiveOutcome>,
    // Lives for the native owner, not for one call. Dropping the owner
    // cancels the lane and its structured children.
    _task: OwnerTask<()>,
}
#[cfg(feature = "native-calls")]
impl LiveOutcomeLane {
    fn new(runtime: &Handle, channel: Arc<TelegramAccountChannel>) -> Self {
        let (tx, rx) = mpsc::channel(LIVE_OUTCOME_CAPACITY);
        let task = OwnerTask::spawn(runtime, drive_live_outcomes(channel, rx));
        Self { tx, _task: task }
    }

    fn reserve(&self) -> Option<mpsc::OwnedPermit<LiveOutcome>> {
        self.tx.clone().try_reserve_owned().ok()
    }
}

#[cfg(feature = "native-calls")]
fn report_live_outcome_unavailable(reason: &'static str) {
    ::zeroclaw_log::record!(
        WARN,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(serde_json::json!({"reason": reason})),
        "Telegram live input outcome unavailable"
    );
}

#[cfg(feature = "native-calls")]
async fn drive_live_outcomes(
    channel: Arc<TelegramAccountChannel>,
    mut rx: mpsc::Receiver<LiveOutcome>,
) {
    let mut inflight = tokio::task::JoinSet::new();
    let mut closed = false;
    // Both the queue and the active receipt waits are bounded. A pending
    // pre-Ready provider write cannot block a later explicit local refusal.
    while !closed || !inflight.is_empty() {
        tokio::select! {
            biased;
            result = inflight.join_next(), if !inflight.is_empty() => {
                if result.is_some_and(|result| result.is_err()) {
                    report_live_outcome_unavailable("outcome_task_failed");
                }
            }
            outcome = rx.recv(), if !closed && inflight.len() < LIVE_OUTCOME_CAPACITY => {
                match outcome {
                    Some(outcome) => {
                        let channel = channel.clone();
                        inflight.spawn(async move {
                            let notice = match outcome {
                                LiveOutcome::Provider(result) => match result.await {
                                    Ok(delivery) => delivery.into_notice(),
                                    Err(_) => {
                                        report_live_outcome_unavailable("provider_receipt_absent");
                                        None
                                    }
                                },
                                LiveOutcome::Notice(notice) => Some(*notice),
                            };
                            if let Some(notice) = notice
                                && channel.send_live_input_notice(notice).await.is_err()
                            {
                                // No automatic replay or raw body/error logs.
                                report_live_outcome_unavailable("local_notice_not_confirmed");
                            }
                        });
                    }
                    None => closed = true,
                }
            }
        }
    }
}

#[derive(serde::Deserialize)]
struct DownloadedFile {
    id: i32,
    size: Int53,
    local: DownloadedLocal,
}
#[derive(serde::Deserialize)]
struct DownloadedLocal {
    is_downloading_completed: bool,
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
fn photo_download_requires_exact_completed_bounded_file() {
    let descriptor = DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap();
    let mut file = DownloadedFile {
        id: 7,
        size: Int53::new(128).unwrap(),
        local: DownloadedLocal {
            is_downloading_completed: true,
        },
    };
    assert_eq!(file.exact_size(descriptor), Some(128));
    file.id = 8;
    assert_eq!(file.exact_size(descriptor), None);
    file.id = 7;
    file.local.is_downloading_completed = false;
    assert_eq!(file.exact_size(descriptor), None);
    file.local.is_downloading_completed = true;
    file.size = Int53::new(129).unwrap();
    assert_eq!(file.exact_size(descriptor), None);
}
enum MediaPhase {
    Download(Pending<File>),
    Ready(usize),
    Read(Pending<Data>, usize),
}
struct NativeMedia {
    claim: ClaimedDeferredMedia,
    epoch: NativeIdentityEpoch,
    phase: MediaPhase,
}
impl NativeMedia {
    fn retire(self, native: &mut Native, client: ClientId) {
        match self.phase {
            MediaPhase::Download(pending) => {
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
            MediaPhase::Read(pending, _) => native.retire(pending),
            MediaPhase::Ready(_) => {}
        }
    }
}
enum TrustedPeerRequest {
    User(Pending<User>),
    Chat(Pending<Chat>),
}

struct TrustedPeerRead {
    ticket: NativeTrustedPeerTicket,
    request: TrustedPeerRequest,
    deadline: Instant,
}

impl TrustedPeerRead {
    fn retire(self, native: &mut Native) {
        match self.request {
            TrustedPeerRequest::User(pending) => native.retire(pending),
            TrustedPeerRequest::Chat(pending) => native.retire(pending),
        }
    }
}

enum Decision {
    GroupCandidate(NativeTrustedGroupTicket, GroupHeader),
    GroupProgress,
    GroupDenied,
    GroupText(SelectiveTextReceipt, TextUpdate),
    GroupRetired(ChatId),
    GroupDeleted(ChatId, Vec<u64>),
    GroupKindChanged(AccountGroupKind, Option<bool>, bool),
    TrustedPeerRead(bool),
    TrustedPeerRetired(u64),
    Noop,
    Closed,
    Revoke,
    ChatMediaPermissions(Option<bool>, Option<bool>, Option<bool>),
    VoicePrivacy(Option<bool>),
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
    #[cfg(feature = "native-calls")]
    LiveText(
        mpsc::OwnedPermit<LiveOutcome>,
        Box<SelectiveTextReceipt>,
        TextUpdate,
    ),
    #[cfg(feature = "native-calls")]
    LiveNotice(mpsc::OwnedPermit<LiveOutcome>, LiveInputNotice),
    Voice(CallEvent),
    Media(SelectiveMediaReceipt, DeferredMediaDescriptor, String),
    AlbumPhoto(PhotoAlbumMember),
    DeletedMessages(u64, Vec<u64>),
    MediaDownloaded(Option<usize>),
    MediaData(Option<(Box<RawValue>, usize)>),
}

/// One outbound handoff can begin only after an actual idle receive, not
/// merely after decoding an unrelated event while revocation may be queued.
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

fn group_restrictive_chat(update: &ProjectedUpdate<'_>, self_id: u64) -> Result<Option<ChatId>> {
    #[derive(serde::Deserialize)]
    struct Scope {
        chat_id: Int53,
    }
    #[derive(serde::Deserialize)]
    struct Permissions {
        can_send_basic_messages: bool,
    }
    #[derive(serde::Deserialize)]
    struct PermissionUpdate {
        permissions: Permissions,
    }
    #[derive(serde::Deserialize)]
    struct Protected {
        has_protected_content: bool,
    }
    #[derive(serde::Deserialize)]
    struct AutoDelete {
        message_auto_delete_time: i32,
    }
    #[derive(serde::Deserialize)]
    struct Spam {
        is_marked_as_spam: bool,
    }
    #[derive(serde::Deserialize)]
    struct Block {
        block_list: Option<serde::de::IgnoredAny>,
    }
    #[derive(serde::Deserialize)]
    struct Sender {
        #[serde(rename = "@type")]
        kind: String,
        user_id: Option<Int53>,
    }
    #[derive(serde::Deserialize)]
    struct SenderUpdate {
        message_sender_id: Option<Sender>,
    }

    if !matches!(
        update.kind(),
        "updateChatPermissions"
            | "updateChatHasProtectedContent"
            | "updateChatMessageAutoDeleteTime"
            | "updateChatBlockList"
            | "updateChatIsMarkedAsSpam"
            | "updateChatMessageSender"
    ) {
        return Ok(None);
    }
    let scope: Scope = update.project()?;
    let Some(chat_id) = ChatId::new(scope.chat_id.get()).filter(|id| id.get() < 0) else {
        return Ok(None);
    };
    let restricted = match update.kind() {
        "updateChatPermissions" => update
            .project::<PermissionUpdate>()
            .map_or(true, |event| !event.permissions.can_send_basic_messages),
        "updateChatHasProtectedContent" => update
            .project::<Protected>()
            .map_or(true, |event| event.has_protected_content),
        "updateChatMessageAutoDeleteTime" => update
            .project::<AutoDelete>()
            .map_or(true, |event| event.message_auto_delete_time != 0),
        "updateChatBlockList" => update
            .project::<Block>()
            .map_or(true, |event| event.block_list.is_some()),
        "updateChatIsMarkedAsSpam" => update
            .project::<Spam>()
            .map_or(true, |event| event.is_marked_as_spam),
        "updateChatMessageSender" => update.project::<SenderUpdate>().map_or(true, |event| {
            event.message_sender_id.is_some_and(|sender| {
                sender.kind != "messageSenderUser" || sender.user_id != id(self_id).ok()
            })
        }),
        _ => false,
    };
    Ok(restricted.then_some(chat_id))
}

fn typing_request(enrollment: AccountEnrollment, typing: bool) -> Result<SendChatAction> {
    Ok(SendChatAction {
        chat_id: id(enrollment.owner_chat_id)?,
        topic_id: None,
        business_connection_id: String::new(),
        action: typing.then(|| Box::new(ChatAction::ChatActionTyping)),
    })
}

pub(super) struct NativeOwner {
    native: Native,
    client: ClientId,
    channel: Arc<TelegramAccountChannel>,
    enrolled: AccountEnrollment,
    runtime: Handle,
    verification: Option<Verification>,
    verified: Option<NativeIdentityEpoch>,
    trusted_peer_queue: VecDeque<NativeTrustedPeerTicket>,
    trusted_peer_read: Option<TrustedPeerRead>,
    group_read: Option<GroupRead>,
    group_queue: GroupQueue,
    known_trusted_peers: BTreeSet<u64>,
    voice_permission: Option<bool>,
    voice_restriction: Option<bool>,
    voice_privacy_query: Option<(Pending<UserFullInfo>, Instant)>,
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<SendPhase>,
    reactions: mpsc::Receiver<NativeReactionOffer>,
    reaction: Option<NativeReaction>,
    unresolved_upload: Option<tempfile::TempDir>,
    next_sending_id: i32,
    retired_temp: BTreeSet<(i64, i64)>,
    voice: Option<VoiceTransport>,
    #[cfg(feature = "native-calls")]
    live_outcomes: Option<LiveOutcomeLane>,
    #[cfg(feature = "native-calls")]
    live_outcome_saturated: bool,
    media_offers: mpsc::Receiver<DeferredMediaOffer>,
    media: Option<NativeMedia>,
    media_completion: Option<OwnerTask<Result<()>>>,
    photo_albums: PhotoAlbumCollector,
}
impl NativeOwner {
    pub(super) fn from_authenticated(
        authenticated: AuthenticatedNative,
        channel: Arc<TelegramAccountChannel>,
        enrolled: AccountEnrollment,
        runtime: Handle,
        outbound: mpsc::Receiver<OutboundText>,
    ) -> Result<Self> {
        let (mut native, client) = authenticated.into_parts();
        let validated = (|| -> Result<()> {
            ensure!(
                Handle::try_current().is_err(),
                "account native owner requires dedicated thread"
            );
            ensure!(
                native.client_count() == 1,
                "account native owner requires one client"
            );
            runtime.block_on(channel.check_transport_enrollment(enrolled))?;
            Ok(())
        })();
        if let Err(error) = validated {
            channel.seal_native_transport();
            let _ = close_exact_native(&mut native, client);
            return Err(error);
        }
        let reactions = match runtime.block_on(channel.take_native_reaction_receiver()) {
            Ok(receiver) => receiver,
            Err(error) => {
                channel.seal_native_transport();
                let _ = close_exact_native(&mut native, client);
                return Err(error);
            }
        };
        let media_offers = match runtime.block_on(channel.take_native_media_receiver()) {
            Ok(receiver) => receiver,
            Err(error) => {
                channel.seal_native_transport();
                let _ = close_exact_native(&mut native, client);
                return Err(error);
            }
        };
        let mut owner = Self {
            native,
            client,
            channel,
            enrolled,
            runtime,
            verification: None,
            verified: None,
            trusted_peer_queue: VecDeque::new(),
            trusted_peer_read: None,
            group_read: None,
            group_queue: GroupQueue::default(),
            known_trusted_peers: BTreeSet::new(),
            voice_permission: None,
            voice_restriction: None,
            voice_privacy_query: None,
            closed: false,
            outbound,
            send: None,
            reactions,
            reaction: None,
            unresolved_upload: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
            voice: None,
            #[cfg(feature = "native-calls")]
            live_outcomes: None,
            #[cfg(feature = "native-calls")]
            live_outcome_saturated: false,
            media_offers,
            media: None,
            media_completion: None,
            photo_albums: PhotoAlbumCollector::default(),
        };
        if let Err(error) = owner.begin_verification() {
            owner.shutdown();
            return Err(error);
        }
        Ok(owner)
    }

    pub(super) fn with_voice_factory(mut self, factory: VoiceEngineFactory) -> Self {
        #[cfg(feature = "native-calls")]
        if factory.has_registered_input() {
            self.live_outcomes = Some(LiveOutcomeLane::new(&self.runtime, self.channel.clone()));
        }
        self.voice = Some(VoiceTransport::new(factory));
        self
    }

    fn begin_verification(&mut self) -> Result<()> {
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
            chat_requested: false,
            document_permission: None,
            sticker_permission: None,
            voice_permission: None,
            permission_changed_while_reading: false,
        });
        let batch = self
            .verification
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("account verification absent"))?;
        batch.me = Some(self.native.send(self.client, &GetMe {})?);
        batch.owner = Some(self.native.send(
            self.client,
            &GetUser {
                user_id: id(self.enrolled.owner_id)?,
            },
        )?);
        Ok(())
    }

    fn progress_verification(&mut self) -> Result<()> {
        let Some(batch) = self.verification.as_mut() else {
            return Ok(());
        };
        ensure!(
            Instant::now() < batch.deadline,
            "account identity verification expired"
        );
        if batch.ready_for_chat() {
            // Rehydrate the known private chat after exact self/owner checks.
            // Offline getChat can fail before TDLib has materialized the chat.
            batch.chat = Some(
                self.native
                    .send(self.client, &verification_chat_request(self.enrolled)?)?,
            );
            batch.chat_requested = true;
        }
        if batch.ready() {
            let batch = self
                .verification
                .take()
                .ok_or_else(|| anyhow::Error::msg("account verification absent"))?;
            self.verified = Some(self.runtime.block_on(
                self.channel.verify_native_identity_with_media_permissions(
                    batch.ticket,
                    VerifiedIdentity {
                        self_id: self.enrolled.self_id,
                        owner_id: self.enrolled.owner_id,
                        owner_chat_id: self.enrolled.owner_chat_id,
                        ordinary_private: true,
                    },
                    batch.document_permission,
                    batch.sticker_permission,
                ),
            )?);
            if let Some(epoch) = self.verified
                && let Ok(tickets) = self
                    .runtime
                    .block_on(self.channel.begin_native_trusted_peer_verification(epoch))
            {
                self.known_trusted_peers = tickets
                    .iter()
                    .map(NativeTrustedPeerTicket::user_id)
                    .collect();
                self.trusted_peer_queue = tickets.into();
            }
            self.voice_permission = batch.voice_permission;
            // Optional evidence is never a basic text startup dependency.
            if self.channel.tracks_voice_note_permission()
                && let Some(deadline) = Instant::now().checked_add(IDENTITY_TIMEOUT)
                && let Ok(pending) = self.native.send(
                    self.client,
                    &GetUserFullInfo {
                        user_id: id(self.enrolled.owner_id)?,
                    },
                )
            {
                self.voice_privacy_query = Some((pending, deadline));
            }
        }
        Ok(())
    }

    fn retire_trusted_peer(&mut self, user_id: u64) {
        self.known_trusted_peers.remove(&user_id);
        self.trusted_peer_queue
            .retain(|ticket| ticket.user_id() != user_id);
        if self
            .trusted_peer_read
            .as_ref()
            .is_some_and(|read| read.ticket.user_id() == user_id)
            && let Some(read) = self.trusted_peer_read.take()
        {
            read.retire(&mut self.native);
        }
        if let Some(epoch) = self.verified {
            // If actor retirement cannot be serialized, fail closed for the
            // native host rather than risk retaining a stale extra proof.
            if self
                .runtime
                .block_on(self.channel.retire_native_trusted_peer(epoch, user_id))
                .is_err()
            {
                self.channel.seal_native_transport();
            }
        }
    }

    fn progress_trusted_peer_reads(&mut self) -> Result<()> {
        if let Some(read) = &self.trusted_peer_read
            && (Instant::now() >= read.deadline || !read.ticket.current())
        {
            self.retire_trusted_peer(read.ticket.user_id());
        }
        if self.trusted_peer_read.is_some()
            || self.voice.as_ref().is_some_and(VoiceTransport::occupied)
        {
            return Ok(());
        }
        if let Some(ticket) = self.trusted_peer_queue.pop_front() {
            let user_id = ticket.user_id();
            if ticket.current()
                && let Ok(pending) = self.native.send(
                    self.client,
                    &GetUser {
                        user_id: id(user_id)?,
                    },
                )
            {
                self.trusted_peer_read = Some(TrustedPeerRead {
                    ticket,
                    request: TrustedPeerRequest::User(pending),
                    deadline: Instant::now() + IDENTITY_TIMEOUT,
                });
            } else {
                self.retire_trusted_peer(user_id);
            }
        }
        Ok(())
    }

    fn finish_trusted_peer_read(&mut self, valid: bool) -> Result<()> {
        let Some(read) = self.trusted_peer_read.take() else {
            return Ok(());
        };
        let user_id = read.ticket.user_id();
        if !valid || !read.ticket.current() || Instant::now() >= read.deadline {
            read.retire(&mut self.native);
            self.retire_trusted_peer(user_id);
            return Ok(());
        }
        match read.request {
            TrustedPeerRequest::User(_) => {
                match self.native.send(
                    self.client,
                    &CreatePrivateChat {
                        user_id: id(user_id)?,
                        force: false,
                    },
                ) {
                    Ok(pending) => {
                        self.trusted_peer_read = Some(TrustedPeerRead {
                            ticket: read.ticket,
                            request: TrustedPeerRequest::Chat(pending),
                            deadline: read.deadline,
                        })
                    }
                    Err(_) => self.retire_trusted_peer(user_id),
                }
            }
            TrustedPeerRequest::Chat(_) => {
                if self
                    .runtime
                    .block_on(self.channel.verify_native_trusted_peer(
                        read.ticket,
                        user_id,
                        user_id,
                    ))
                    .is_err()
                {
                    self.retire_trusted_peer(user_id);
                }
            }
        }
        Ok(())
    }

    fn retire_send(
        &mut self,
        mut send: NativeSend,
        unknown: bool,
    ) -> (PreparedSend, NativeIdentityEpoch) {
        // Park before any native or actor operation can unwind. Only a
        // definitive terminal or verified native closure releases this file.
        self.unresolved_upload = send.submission.take_upload_dir();
        if let Some(pending) = send.pending.take() {
            self.native.retire(pending);
        }
        match send.stage.take() {
            Some(NativeSendStage::Properties(pending)) => self.native.retire(pending),
            Some(NativeSendStage::StickerSet(pending)) => self.native.retire(pending),
            Some(NativeSendStage::StickerSearch(pending)) => self.native.retire(pending),
            Some(NativeSendStage::Edit(pending)) => self.native.retire(pending),
            Some(NativeSendStage::Delete(pending)) => self.native.retire(pending),
            Some(NativeSendStage::Ready) | None => {}
        }
        if let Some(temp) = send.submission.temp_id()
            && (self.retired_temp.len() >= RETIRED_TEMP_CAPACITY || !self.retired_temp.insert(temp))
        {
            send.submission.unknown();
        }
        if unknown {
            send.submission.unknown();
        }
        (send.submission, send.epoch)
    }

    fn begin_completion(&mut self, send: NativeSend, unknown: bool) {
        let (submission, epoch) = self.retire_send(send, unknown);
        let channel = self.channel.clone();
        self.send = Some(SendPhase::Completing(OwnerTask::spawn(
            &self.runtime,
            async move { submission.complete_native(&channel, epoch).await },
        )));
    }

    fn poll_completion(&mut self) -> Result<Option<PollOutcome>> {
        let Some(SendPhase::Completing(task)) = self.send.as_mut() else {
            return Ok(None);
        };
        let verdict = match task.try_take() {
            Ok(None) => return Ok(None),
            Ok(Some(verdict)) => verdict,
            Err(error) => Err(error),
        };
        self.send = None;
        if matches!(
            &verdict,
            Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
        ) {
            self.unresolved_upload.take();
        } else {
            // Unknown or unwind may still be reading until verified close.
            self.channel.seal_native_transport();
        }
        verdict.map(|outcome| Some(PollOutcome::SendFinished(outcome)))
    }

    fn retire_send_on_shutdown(&mut self) {
        match self.send.take() {
            Some(SendPhase::Native(send)) => {
                let (submission, epoch) = self.retire_send(*send, true);
                let verdict = self
                    .runtime
                    .block_on(submission.complete_native(&self.channel, epoch));
                if matches!(
                    verdict,
                    Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
                ) {
                    self.unresolved_upload.take();
                } else {
                    self.channel.seal_native_transport();
                }
            }
            Some(SendPhase::Completing(mut task)) => {
                // An actual physical completion that is not confirmed must
                // never leave the lost native owner usable or retryable.
                if matches!(
                    task.try_take(),
                    Ok(Some(Ok(
                        SubmissionOutcome::Delivered | SubmissionOutcome::Rejected
                    )))
                ) {
                    self.unresolved_upload.take();
                } else {
                    self.channel.seal_native_transport();
                }
            }
            Some(SendPhase::Preparing { .. }) | None => {}
        }
    }

    fn lose_authority(&mut self) -> Result<()> {
        self.photo_albums.clear();
        self.verified = None;
        self.voice_permission = None;
        self.voice_restriction = None;
        if let Some((pending, _)) = self.voice_privacy_query.take() {
            self.native.retire(pending);
        }
        // Invalidation is serialized with receipt claims. Failure seals the
        // old authority instead of leaving the previous grant eligible.
        let result = self.runtime.block_on(self.channel.invalidate_identity());
        if result.is_err() {
            self.channel.seal_native_transport();
        }
        if let Some(batch) = self.verification.take() {
            batch.retire(&mut self.native);
        }
        self.trusted_peer_queue.clear();
        self.known_trusted_peers.clear();
        if let Some(read) = self.trusted_peer_read.take() {
            read.retire(&mut self.native);
        }
        self.group_queue.clear();
        self.retire_group_read();
        self.retire_send_on_shutdown();
        self.finish_reaction(false);
        self.media_completion = None;
        if let Some(media) = self.media.take() {
            media.retire(&mut self.native, self.client);
        }
        let voice_result = if let Some(voice) = self.voice.as_mut() {
            voice.stop(&mut self.native, &self.channel, &self.runtime, self.closed)
        } else {
            Ok(())
        };
        result.and(voice_result)
    }

    fn finish_reaction(&mut self, delivered: bool) {
        if let Some(reaction) = self.reaction.take() {
            match reaction.stage {
                ReactionStage::Reading(pending) => self.native.retire(pending),
                ReactionStage::Writing(pending) => self.native.retire(pending),
                _ => {}
            }
            self.runtime.block_on(self.channel.complete_native_reaction(
                reaction.epoch,
                reaction.offer,
                delivered,
            ));
        }
    }

    /// One requested reaction at a time, using the existing idle receive
    /// boundary. Both the metadata read and the irreversible add use the same
    /// receipt, deadline, identity and consent, with no retry or removal.
    fn progress_reaction(&mut self) -> Result<bool> {
        if let Some(reaction) = self.reaction.as_mut() {
            match reaction.stage {
                ReactionStage::Ready => {
                    if reaction.selection_invalidated
                        || self
                            .runtime
                            .block_on(
                                self.channel
                                    .authorize_native_reaction(reaction.epoch, &mut reaction.offer),
                            )
                            .is_err()
                    {
                        self.finish_reaction(false);
                    } else {
                        let (chat, message) = reaction.offer.target();
                        let request =
                            explicit_reaction_request(chat, message, reaction.offer.emoji())?;
                        if !reaction.offer.cancelled_or_expired()
                            && let Ok(pending) = self.native.send(self.client, &request)
                        {
                            reaction.stage = ReactionStage::Writing(pending);
                        } else {
                            self.finish_reaction(false);
                        }
                    }
                    return Ok(true);
                }
                ReactionStage::Finished(delivered) => {
                    self.finish_reaction(delivered);
                    return Ok(true);
                }
                _ => return Ok(false),
            }
        }
        let Some(epoch) = self.verified else {
            return Ok(false);
        };
        let Ok(offer) = self.reactions.try_recv() else {
            return Ok(false);
        };
        if self
            .runtime
            .block_on(self.channel.validate_native_reaction(epoch, &offer))
            .is_err()
        {
            return Ok(true);
        }
        let (chat_id, message_id) = offer.target();
        let request = GetMessage {
            chat_id: id(chat_id)?,
            message_id: id(message_id)?,
        };
        if !offer.cancelled_or_expired()
            && let Ok(pending) = self.native.send(self.client, &request)
        {
            self.reaction = Some(NativeReaction {
                offer,
                epoch,
                stage: ReactionStage::Reading(pending),
                selection_invalidated: false,
            });
        }
        Ok(true)
    }

    fn send_pending_typing(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.closed {
            return Ok(None);
        }
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        if let Ok(Some(typing)) = self
            .runtime
            .block_on(self.channel.claim_native_typing(epoch))
        {
            let request = typing_request(self.enrolled, typing)?;
            // Activity is ephemeral and best-effort. Never retry or report
            // delivery from local acceptance; retire the exact reply ticket.
            if let Ok(pending) = self.native.send(self.client, &request) {
                self.native.retire(pending);
            }
            return Ok(Some(PollOutcome::Progress));
        }
        Ok(None)
    }
    fn retire_group_read(&mut self) {
        let Some(read) = self.group_read.take() else {
            return;
        };
        if let Some((submission, epoch)) = read.retire(&mut self.native) {
            self.begin_completion(
                NativeSend {
                    pending: None,
                    stage: None,
                    submission,
                    epoch,
                },
                true,
            );
        }
    }

    fn progress_group_reads(&mut self) {
        if self.voice.as_ref().is_some_and(VoiceTransport::occupied) {
            self.group_queue.clear();
            self.retire_group_read();
            return;
        }
        self.group_queue.prune();
        let deny = self.group_read.as_mut().is_some_and(|read| {
            !read.current()
                || read
                    .progress(&mut self.native, self.client, self.enrolled.self_id)
                    .is_err()
        });
        if deny {
            self.retire_group_read();
        }
    }

    fn start_queued_group_on_idle(&mut self, preferred: bool) -> bool {
        if self.group_read.is_some()
            || self.send.is_some()
            || self.closed
            || self.voice.as_ref().is_some_and(VoiceTransport::occupied)
        {
            return false;
        }
        let candidate = if preferred {
            self.group_queue.pop_preferred()
        } else {
            self.group_queue.pop_current()
        };
        let Some(candidate) = candidate else {
            return false;
        };
        self.group_read = Some(candidate);
        self.progress_group_reads();
        true
    }

    fn progress_group_send_on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if !self.group_read.as_ref().is_some_and(GroupRead::ready) {
            return Ok(None);
        }
        if !self.group_read.as_ref().is_some_and(GroupRead::current) {
            self.retire_group_read();
            return Ok(Some(PollOutcome::Progress));
        }
        let read = self
            .group_read
            .take()
            .ok_or_else(|| anyhow::Error::msg("group send absent"))?;
        let (mut submission, epoch, anchor, membership_verified_at) = read.into_ready()?;
        if self
            .runtime
            .block_on(submission.authorize_handoff(&self.channel, epoch))
            .is_err()
        {
            self.begin_completion(
                NativeSend {
                    pending: None,
                    stage: None,
                    submission,
                    epoch,
                },
                true,
            );
            return Ok(Some(PollOutcome::Progress));
        }
        submission.apply_telegram_formatting(|html| self.native.parse_telegram_html(html).ok());
        let request = submission
            .take_request()
            .ok_or_else(|| anyhow::Error::msg("group request absent"))?;
        let send = NativeSend {
            pending: None,
            stage: None,
            submission,
            epoch,
        };
        if send
            .submission
            .begin_native_group_handoff(anchor, membership_verified_at)
            .is_err()
        {
            self.begin_completion(send, true);
            return Ok(Some(PollOutcome::Progress));
        }
        self.send = Some(SendPhase::Native(Box::new(send)));
        match self.native.send(self.client, &request) {
            Ok(pending) => {
                let Some(SendPhase::Native(send)) = self.send.as_mut() else {
                    anyhow::bail!("group send absent");
                };
                send.pending = Some(pending);
            }
            Err(_) => {
                let Some(SendPhase::Native(send)) = self.send.take() else {
                    anyhow::bail!("group send absent");
                };
                self.begin_completion(*send, true);
            }
        }
        Ok(Some(PollOutcome::Progress))
    }

    fn progress_send_on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if self.closed {
            return Ok(None);
        }
        if let Some(outcome) = self.poll_completion()? {
            return Ok(Some(outcome));
        }
        match self.send.take() {
            Some(SendPhase::Preparing { epoch, mut task }) => {
                let Some(prepared) = task.try_take()? else {
                    self.send = Some(SendPhase::Preparing { epoch, task });
                    return Ok(Some(PollOutcome::Progress));
                };
                let Some(mut submission) = prepared? else {
                    return Ok(Some(PollOutcome::Progress));
                };
                if submission.group_anchor().is_some() {
                    ensure!(
                        self.group_read.is_none(),
                        "group read already owns send lane"
                    );
                    self.group_read = Some(GroupRead::outgoing(submission, epoch)?);
                    self.progress_group_reads();
                    return Ok(Some(PollOutcome::Progress));
                }
                if let Some(request) = submission.sticker_lookup() {
                    let mut send = NativeSend {
                        pending: None,
                        stage: None,
                        submission,
                        epoch,
                    };
                    if send.submission.cancelled_or_expired() {
                        self.begin_completion(send, true);
                    } else {
                        let stage = match request {
                            StickerLookup::Named(request) => self
                                .native
                                .send(self.client, &request)
                                .map(NativeSendStage::StickerSet),
                            StickerLookup::Public(request) => self
                                .native
                                .send(self.client, &request)
                                .map(NativeSendStage::StickerSearch),
                        };
                        match stage {
                            Ok(stage) => {
                                send.stage = Some(stage);
                                self.send = Some(SendPhase::Native(Box::new(send)));
                            }
                            Err(_) => {
                                send.submission.reject_sticker_lookup();
                                self.begin_completion(send, false);
                            }
                        }
                    }
                    return Ok(Some(PollOutcome::Progress));
                }
                if submission.draft_target().is_some() {
                    let mut send = NativeSend {
                        pending: None,
                        stage: None,
                        submission,
                        epoch,
                    };
                    if !send.submission.draft_properties_checked() {
                        if send.submission.cancelled_or_expired() {
                            self.begin_completion(send, true);
                            return Ok(Some(PollOutcome::Progress));
                        }
                        match self
                            .native
                            .send(self.client, &send.submission.draft_properties_request()?)
                        {
                            Ok(pending) => {
                                send.stage = Some(NativeSendStage::Properties(pending));
                                self.send = Some(SendPhase::Native(Box::new(send)));
                            }
                            Err(_) => {
                                send.submission.reject_draft_before_write();
                                self.begin_completion(send, false);
                            }
                        }
                        return Ok(Some(PollOutcome::Progress));
                    }
                    // A correlated property response was followed by a fresh
                    // async actor authorization. Render locally, then cross
                    // the same irreversible physical handoff as every send.
                    enum Write {
                        Edit(tdlib_native::api::functions::EditMessageText),
                        Delete(tdlib_native::api::functions::DeleteMessages),
                    }
                    let write = match send.submission.draft_action() {
                        Some(AccountDraftAction::Edit { .. }) => {
                            Write::Edit(send.submission.draft_edit_request(|html| {
                                self.native.parse_telegram_html(html).ok()
                            })?)
                        }
                        Some(AccountDraftAction::Delete { .. }) => {
                            Write::Delete(send.submission.draft_delete_request()?)
                        }
                        _ => anyhow::bail!("native draft mutation absent"),
                    };
                    if send.submission.begin_native_handoff().is_err() {
                        self.begin_completion(send, true);
                        return Ok(Some(PollOutcome::Progress));
                    }
                    self.send = Some(SendPhase::Native(Box::new(send)));
                    let stage = match write {
                        Write::Edit(request) => self
                            .native
                            .send(self.client, &request)
                            .map(NativeSendStage::Edit),
                        Write::Delete(request) => self
                            .native
                            .send(self.client, &request)
                            .map(NativeSendStage::Delete),
                    };
                    match stage {
                        Ok(stage) => {
                            let Some(SendPhase::Native(send)) = self.send.as_mut() else {
                                anyhow::bail!("native draft mutation absent");
                            };
                            send.stage = Some(stage);
                        }
                        Err(_) => {
                            let Some(SendPhase::Native(send)) = self.send.take() else {
                                anyhow::bail!("native draft mutation absent");
                            };
                            self.begin_completion(*send, true);
                        }
                    }
                    return Ok(Some(PollOutcome::Progress));
                }
                // Local fixed-mode parsing has no network receipt. The exact actor
                // authority is still rechecked at the sole FFI handoff.
                submission
                    .apply_telegram_formatting(|html| self.native.parse_telegram_html(html).ok());
                let request = submission
                    .take_request()
                    .ok_or_else(|| anyhow::Error::msg("native send request absent"))?;
                let send = NativeSend {
                    pending: None,
                    stage: None,
                    submission,
                    epoch,
                };
                // This still runs only after a genuine idle receive. The
                // actor proof cannot bypass an already queued revocation.
                if send.submission.begin_native_handoff().is_err() {
                    self.begin_completion(send, true);
                    return Ok(Some(PollOutcome::Progress));
                }
                self.send = Some(SendPhase::Native(Box::new(send)));
                match self.native.send(self.client, &request) {
                    Ok(pending) => {
                        let Some(SendPhase::Native(send)) = self.send.as_mut() else {
                            anyhow::bail!("native send absent");
                        };
                        send.pending = Some(pending);
                    }
                    Err(_) => {
                        let Some(SendPhase::Native(send)) = self.send.take() else {
                            anyhow::bail!("native send absent");
                        };
                        self.begin_completion(*send, true);
                    }
                }
                return Ok(Some(PollOutcome::Progress));
            }
            Some(SendPhase::Native(send)) if matches!(send.stage, Some(NativeSendStage::Ready)) => {
                let NativeSend {
                    submission, epoch, ..
                } = *send;
                let channel = self.channel.clone();
                let task = OwnerTask::spawn(&self.runtime, async move {
                    if submission.authorize_handoff(&channel, epoch).await.is_err() {
                        submission.complete_native(&channel, epoch).await?;
                        return Ok(None);
                    }
                    Ok(Some(submission))
                });
                self.send = Some(SendPhase::Preparing { epoch, task });
                return Ok(Some(PollOutcome::Progress));
            }
            Some(phase) => {
                self.send = Some(phase);
                return Ok(None);
            }
            None => {}
        }
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        ensure!(
            self.retired_temp.len() < RETIRED_TEMP_CAPACITY,
            "native account send receipt quarantine exhausted"
        );
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        let offer = match self.outbound.try_recv() {
            Ok(offer) => offer,
            Err(mpsc::error::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                anyhow::bail!("native account outbound closed")
            }
        };
        self.next_sending_id = self
            .next_sending_id
            .checked_add(1)
            .ok_or_else(|| anyhow::Error::msg("native sending ID exhausted"))?;
        let task = OwnerTask::spawn(
            &self.runtime,
            prepare_send(
                self.channel.clone(),
                self.enrolled,
                epoch,
                offer,
                self.next_sending_id,
            ),
        );
        self.send = Some(SendPhase::Preparing { epoch, task });
        Ok(Some(PollOutcome::Progress))
    }

    fn flush_photo_albums(&mut self) {
        // A pending ordinary album cannot be reinterpreted as a live-call
        // attachment. If the owner moved to a live call, retire it.
        if self.voice.as_ref().is_some_and(VoiceTransport::has_active) {
            self.photo_albums.clear();
            return;
        }
        for members in self.photo_albums.take_ready(Instant::now()) {
            let _ = self
                .runtime
                .block_on(self.channel.submit_selective_photo_album(members));
        }
    }

    fn on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if let Some(voice) = self.voice.as_mut() {
            voice.progress(
                &mut self.native,
                self.client,
                self.verified,
                &self.channel,
                &self.runtime,
                true,
            )?;
        }
        if let Some(outcome) = self.progress_group_send_on_idle()? {
            return Ok(Some(outcome));
        }
        if self.group_read.is_some()
            && matches!(&self.send, None | Some(SendPhase::Preparing { .. }))
        {
            return Ok(Some(PollOutcome::Progress));
        }
        // Every completed group read releases the lane to the existing
        // ordinary idle work before another queued read starts. Conversely,
        // any progressed ordinary turn earns the next group slot when the
        // send lane becomes free.
        if self.start_queued_group_on_idle(true) {
            return Ok(Some(PollOutcome::Progress));
        }
        if let Some(outcome) = self.progress_send_on_idle()? {
            self.group_queue.note_ordinary_progress();
            return Ok(Some(outcome));
        }
        // Only live notices use the shared asynchronous send path during
        // an active call. Defer new ordinary media reads, reactions and
        // typing until the call closes. An already-authorized pre-call
        // download/read keeps its original exact receipt and deadline.
        if self.voice.as_ref().is_some_and(VoiceTransport::occupied) {
            return Ok(Some(PollOutcome::Progress));
        }
        if self.progress_reaction()? {
            self.group_queue.note_ordinary_progress();
            return Ok(Some(PollOutcome::Progress));
        }
        if let Some(outcome) = self.progress_media()? {
            self.group_queue.note_ordinary_progress();
            return Ok(Some(outcome));
        }
        if let Some(outcome) = self.send_pending_typing()? {
            self.group_queue.note_ordinary_progress();
            return Ok(Some(outcome));
        }
        if self.start_queued_group_on_idle(false) {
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

    // Start requests only after a genuinely idle native poll; revocations
    // already queued by TDLib take precedence over external I/O.
    fn progress_media(&mut self) -> Result<Option<PollOutcome>> {
        if self.media_completion.is_some() || self.send.is_some() || self.closed {
            return Ok(None);
        }
        let Some(epoch) = self.verified else {
            return Ok(None);
        };
        if let Some(mut media) = self.media.take() {
            if media.claim.cancelled_or_expired() {
                media.retire(&mut self.native, self.client);
                return Ok(Some(PollOutcome::Progress));
            }
            if let MediaPhase::Ready(size) = media.phase {
                if self
                    .runtime
                    .block_on(self.channel.authorize_media_read(epoch, &media.claim))
                    .is_err()
                    || media.claim.cancelled_or_expired()
                {
                    return Ok(Some(PollOutcome::Progress));
                }
                let request = ReadFilePart {
                    file_id: media.claim.descriptor().file_id(),
                    offset: Int53::new(0)
                        .ok_or_else(|| anyhow::Error::msg("account photo offset denied"))?,
                    count: Int53::new(size as i64)
                        .ok_or_else(|| anyhow::Error::msg("account photo size denied"))?,
                };
                if let Ok(pending) = self.native.send(self.client, &request) {
                    media.phase = MediaPhase::Read(pending, size);
                    self.media = Some(media);
                }
                return Ok(Some(PollOutcome::Progress));
            }
            self.media = Some(media);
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
            || claim.cancelled_or_expired()
        {
            return Ok(Some(PollOutcome::Progress));
        }
        let d = claim.descriptor();
        let request = DownloadFile {
            file_id: d.file_id(),
            priority: 16,
            offset: Int53::new(0)
                .ok_or_else(|| anyhow::Error::msg("account photo offset denied"))?,
            limit: Int53::new(d.download_limit() as i64)
                .ok_or_else(|| anyhow::Error::msg("account photo size denied"))?,
            synchronous: true,
        };
        if let Ok(pending) = self.native.send(self.client, &request) {
            self.media = Some(NativeMedia {
                claim,
                epoch,
                phase: MediaPhase::Download(pending),
            });
        }
        Ok(Some(PollOutcome::Progress))
    }

    pub(super) fn poll_once(&mut self) -> Result<PollOutcome> {
        ensure!(
            Handle::try_current().is_err(),
            "native receive requires dedicated thread"
        );
        if self.closed {
            return Ok(PollOutcome::Closed);
        }
        if self
            .reaction
            .as_ref()
            .is_some_and(|reaction| reaction.offer.cancelled_or_expired())
        {
            self.finish_reaction(false);
        }
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        if let Some(voice) = self.voice.as_mut() {
            voice.check_lifecycle(&mut self.native, &self.channel, &self.runtime)?;
        }
        if matches!(&self.send, Some(SendPhase::Native(send)) if send.submission.cancelled_or_expired())
        {
            let Some(SendPhase::Native(send)) = self.send.take() else {
                anyhow::bail!("native send absent");
            };
            self.begin_completion(*send, true);
        }
        if self
            .verification
            .as_ref()
            .is_some_and(|batch| Instant::now() >= batch.deadline)
        {
            anyhow::bail!("account identity verification expired");
        }
        if let Some(task) = self.media_completion.as_mut()
            && !matches!(task.try_take(), Ok(None))
        {
            // The owning ordinary dispatcher receives the result through
            // its exact claim's completion; failure is not retried.
            self.media_completion = None;
        }
        if self
            .media
            .as_ref()
            .is_some_and(|m| m.claim.cancelled_or_expired())
            && let Some(media) = self.media.take()
        {
            media.retire(&mut self.native, self.client);
        }
        if self
            .voice_privacy_query
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
            && let Some((pending, _)) = self.voice_privacy_query.take()
        {
            self.native.retire(pending);
        }
        self.progress_trusted_peer_reads()?;
        self.progress_group_reads();
        // Capture before every native poll, never after seeing a buffered text.
        // Even with no grant, keep receiving identity/authorization metadata.
        // Select the interlocutor, not the message format. Once the exact
        // local call ends, a remaining native closing handshake does not
        // route subsequent ordinary input into the retired live session.
        let voice_active = self.voice.as_ref().is_some_and(VoiceTransport::has_active);
        #[cfg(feature = "native-calls")]
        let live_input = self.voice.as_ref().and_then(VoiceTransport::input_route);
        #[cfg(feature = "native-calls")]
        let live_text_supported = live_input.map(NativeInputRoute::supports_text);
        let window = if voice_active {
            #[cfg(feature = "native-calls")]
            {
                self.verified.and_then(|identity| {
                    live_input.and_then(|route| route.begin_receive(identity).ok())
                })
            }
            #[cfg(not(feature = "native-calls"))]
            {
                None
            }
        } else {
            self.verified
                .and_then(|epoch| self.channel.begin_selective_receive_for(epoch).ok())
        };
        let observed_call = if self.voice.as_ref().is_some_and(VoiceTransport::wants_offer) {
            self.verified.and_then(|epoch| {
                self.runtime
                    .block_on(self.channel.begin_native_call_observation(epoch))
                    .ok()
            })
        } else {
            None
        };
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        let client = self.client;
        let enrolled = self.enrolled;
        let channel = &self.channel;
        let identity = self.verified;
        let timeout = self
            .voice
            .as_ref()
            .map_or(RECEIVE_TIMEOUT_MS, VoiceTransport::poll_interval_ms);
        let voice = &mut self.voice;
        let verification = &mut self.verification;
        let trusted_peer_read = &self.trusted_peer_read;
        let group_read = &mut self.group_read;
        let known_trusted_peers = &self.known_trusted_peers;
        let active_send = &mut self.send;
        let reaction = &mut self.reaction;
        let active_media = &mut self.media;
        let voice_query = &mut self.voice_privacy_query;
        let retired = &self.retired_temp;
        #[cfg(feature = "native-calls")]
        let outcomes = &self.live_outcomes;
        #[cfg(feature = "native-calls")]
        let saturated = &mut self.live_outcome_saturated;
        let event = self.native.receive_projected(timeout, |event| {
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
                                enrolled,
                                identity,
                                observed_call,
                                channel,
                            )? {
                                Some(event) => Decision::Voice(event),
                                None => Decision::Noop,
                            },
                        );
                    }
                    if !known_trusted_peers.is_empty()
                        && let Some(user_id) =
                            trusted_peer_restriction(&update, known_trusted_peers)?
                    {
                        return Ok(Decision::TrustedPeerRetired(user_id));
                    }
                    if update.kind() == "updateDeleteMessages" {
                        let meta = update.project::<DeleteMeta>()?;
                        if meta.is_permanent
                            && !meta.from_cache
                            && let Some(chat_id) =
                                ChatId::new(meta.chat_id.get()).filter(|id| id.get() < 0)
                        {
                            if let Some(SendPhase::Native(send)) = active_send.as_mut() {
                                send.update(&update, retired)?;
                            }
                            let ids = meta
                                .message_ids
                                .into_iter()
                                .filter_map(|id| u64::try_from(id.get()).ok())
                                .collect();
                            return Ok(Decision::GroupDeleted(chat_id, ids));
                        }
                    }
                    if let Some((kind, forum, denied)) =
                        group_kind_update(&update).map_err(|_| Error::InvalidResponse)?
                    {
                        return Ok(Decision::GroupKindChanged(kind, forum, denied));
                    }
                    if let Some(chat_id) = group_restrictive_chat(&update, enrolled.self_id)
                        .map_err(|_| Error::InvalidResponse)?
                    {
                        return Ok(Decision::GroupRetired(chat_id));
                    }
                    match classify(&update, enrolled)? {
                        // AuthenticatedNative already consumed exact Ready. A
                        // redundant Ready does not recreate authorization/consent.
                        IdentityEvent::Ready | IdentityEvent::Unchanged => Ok(Decision::Noop),
                        IdentityEvent::Closed => Ok(Decision::Closed),
                        IdentityEvent::ChatMediaPermissions(document, voice, sticker) => {
                            Ok(Decision::ChatMediaPermissions(document, voice, sticker))
                        }
                        IdentityEvent::VoicePrivacy(restricted) => {
                            Ok(Decision::VoicePrivacy(restricted))
                        }
                        IdentityEvent::AuthLost | IdentityEvent::Revoke => Ok(Decision::Revoke),
                        IdentityEvent::Other if update.kind() == "updateNewMessage" => {
                            let Some(window) = window else {
                                return Ok(Decision::TextDenied);
                            };
                            #[cfg(feature = "native-calls")]
                            if let Some(supported) = live_text_supported {
                                // Reserve exact outcome custody before any
                                // user body is projected. Hard saturation
                                // cannot silently create an untracked turn.
                                let Some(slot) =
                                    outcomes.as_ref().and_then(LiveOutcomeLane::reserve)
                                else {
                                    if !*saturated {
                                        report_live_outcome_unavailable("outcome_lane_saturated");
                                        *saturated = true;
                                    }
                                    return Ok(Decision::TextDenied);
                                };
                                *saturated = false;
                                return Ok(
                                    match capture_projected_live_input(
                                        channel, window, client, actual, &update, supported,
                                    ) {
                                        Ok(LiveProjectedInput::Text(receipt, text)) => {
                                            Decision::LiveText(slot, receipt, text)
                                        }
                                        Ok(LiveProjectedInput::Notice(notice)) => {
                                            Decision::LiveNotice(slot, notice)
                                        }
                                        Err(_) => Decision::TextDenied,
                                    },
                                );
                            }
                            if !voice_active {
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map_err(|_| Error::InvalidResponse)?
                                    .as_secs();
                                if let Ok(header) =
                                    GroupHeader::candidate(&update, enrolled.self_id, now)
                                {
                                    return Ok(
                                        match channel
                                            .begin_native_group_verification(window, header.anchor)
                                        {
                                            Ok(ticket) => Decision::GroupCandidate(ticket, header),
                                            Err(_) => Decision::TextDenied,
                                        },
                                    );
                                }
                            }
                            Ok(
                                match capture_projected_message(
                                    channel, window, client, actual, &update,
                                ) {
                                    Ok(ProjectedInbound::Text(receipt, text)) => {
                                        Decision::Text(receipt, text)
                                    }
                                    Ok(ProjectedInbound::Media(receipt, descriptor, caption)) => {
                                        Decision::Media(receipt, descriptor, caption)
                                    }
                                    Ok(ProjectedInbound::AlbumPhoto(member)) => {
                                        Decision::AlbumPhoto(member)
                                    }
                                    Err(_) => Decision::TextDenied,
                                },
                            )
                        }
                        IdentityEvent::Other => {
                            if let Some(reaction) = reaction.as_mut() {
                                reaction.observe_update(&update);
                            }
                            if let Some(SendPhase::Native(send)) = active_send.as_mut() {
                                send.update(&update, retired)?;
                            }
                            if update.kind() == "updateDeleteMessages" {
                                let meta = update.project::<DeleteMeta>()?;
                                if meta.is_permanent
                                    && !meta.from_cache
                                    && let Ok(chat_id) = u64::try_from(meta.chat_id.get())
                                {
                                    let ids = meta
                                        .message_ids
                                        .into_iter()
                                        .filter_map(|id| u64::try_from(id.get()).ok())
                                        .collect();
                                    return Ok(Decision::DeletedMessages(chat_id, ids));
                                }
                            }
                            Ok(Decision::Noop)
                        }
                    }
                }
                ProjectedEvent::Reply(reply) => {
                    if let Some(read) = group_read.as_mut().filter(|read| read.matches(&reply)) {
                        return Ok(match read.reply(reply, channel, enrolled.self_id) {
                            Ok(GroupReply::Progress) => Decision::GroupProgress,
                            Ok(GroupReply::Text(receipt, text)) => {
                                Decision::GroupText(*receipt, text)
                            }
                            Err(_) => Decision::GroupDenied,
                        });
                    }
                    if let Some(voice) = voice.as_mut()
                        && voice.matches_reply(&reply)
                    {
                        return Ok(match voice.reply(reply) {
                            Some(event) => Decision::Voice(event),
                            None => Decision::Noop,
                        });
                    }
                    if let Some(media) = active_media.as_ref() {
                        match &media.phase {
                            MediaPhase::Download(pending) if reply.matches(pending) => {
                                let size = if !media.claim.cancelled_or_expired()
                                    && reply.kind() == "file"
                                {
                                    reply
                                        .project::<_, DownloadedFile>(pending)
                                        .ok()
                                        .and_then(|file| file.exact_size(media.claim.descriptor()))
                                } else {
                                    None
                                };
                                return Ok(Decision::MediaDownloaded(size));
                            }
                            MediaPhase::Read(pending, size) if reply.matches(pending) => {
                                // Copy only the exact correlated raw JSON
                                // reply. TDLib bounds the wire buffer; allow
                                // encoded/escaped base64 plus envelope margin
                                // without decoding attachment bytes here.
                                let raw = if !media.claim.cancelled_or_expired()
                                    && reply.kind() == "data"
                                {
                                    reply
                                        .project::<_, Box<RawValue>>(pending)
                                        .ok()
                                        .filter(|raw| {
                                            raw.get().len()
                                                <= size.saturating_mul(8).saturating_add(4096)
                                        })
                                        .map(|raw| (raw, *size))
                                } else {
                                    None
                                };
                                return Ok(Decision::MediaData(raw));
                            }
                            _ => {}
                        }
                    }
                    if voice_query
                        .as_ref()
                        .is_some_and(|(pending, _)| reply.matches(pending))
                    {
                        let (pending, deadline) =
                            voice_query.take().ok_or(Error::UnexpectedResponse)?;
                        let restriction =
                            if Instant::now() < deadline && reply.kind() == "userFullInfo" {
                                reply
                                    .project::<_, VoicePrivacyMeta>(&pending)
                                    .ok()
                                    .and_then(|meta| meta.restriction())
                            } else {
                                None
                            };
                        return Ok(Decision::VoicePrivacy(restriction));
                    }
                    if let Some(read) = trusted_peer_read {
                        let user_id = read.ticket.user_id();
                        match &read.request {
                            TrustedPeerRequest::User(pending) if reply.matches(pending) => {
                                let valid = read.ticket.current()
                                    && reply.kind() == "user"
                                    && reply
                                        .project::<_, UserMeta>(pending)
                                        .is_ok_and(|meta| meta.check(user_id).is_ok());
                                return Ok(Decision::TrustedPeerRead(valid));
                            }
                            TrustedPeerRequest::Chat(pending) if reply.matches(pending) => {
                                let valid = read.ticket.current()
                                    && reply.kind() == "chat"
                                    && reply.project::<_, ChatMeta>(pending).is_ok_and(|meta| {
                                        meta.check_private(user_id, user_id).is_ok()
                                    });
                                return Ok(Decision::TrustedPeerRead(valid));
                            }
                            _ => {}
                        }
                    }
                    if let Some(reaction) = reaction.as_mut().filter(|r| r.matches(&reply)) {
                        reaction.reply(reply, enrolled);
                    } else if let Some(SendPhase::Native(send)) = active_send.as_mut() {
                        send.reply(reply, retired);
                    } else if let Some(batch) = verification.as_mut() {
                        batch.reply(reply, enrolled)?;
                    }
                    Ok(Decision::Noop)
                }
                _ => Ok(Decision::Noop),
            }
        })?;
        // Complete an observed send only under fresh actor authority. A
        // structural parse failure from the wrapper is never a policy denial.
        let decision = match after_receive(event, || self.on_idle())? {
            AfterReceive::Outcome(outcome) => {
                self.flush_photo_albums();
                return Ok(outcome);
            }
            AfterReceive::Event(decision) => decision,
        };
        match decision {
            Decision::GroupCandidate(ticket, header) => {
                self.group_queue.push(GroupRead::incoming(ticket, header));
                self.progress_group_reads();
            }
            Decision::GroupProgress => self.progress_group_reads(),
            Decision::GroupDenied => self.retire_group_read(),
            Decision::GroupText(receipt, text) => {
                self.group_read.take();
                let _ = self
                    .runtime
                    .block_on(self.channel.submit_selective_text(receipt, text));
            }
            Decision::GroupRetired(chat_id) => {
                self.group_queue
                    .retire_where(|read| read.chat_id() == chat_id);
                if self
                    .group_read
                    .as_ref()
                    .is_some_and(|read| read.chat_id() == chat_id)
                {
                    self.retire_group_read();
                }
                if let Some(epoch) = self.verified {
                    self.channel.retire_native_trusted_group(epoch, chat_id)?;
                }
            }
            Decision::GroupDeleted(chat_id, ids) => {
                self.group_queue.retire_where(|read| {
                    read.chat_id() == chat_id && ids.contains(&read.message_id())
                });
                if self.group_read.as_ref().is_some_and(|read| {
                    read.chat_id() == chat_id && ids.contains(&read.message_id())
                }) {
                    self.retire_group_read();
                }
                if let Some(epoch) = self.verified {
                    self.channel
                        .retire_deleted_group_messages(epoch, chat_id, ids)?;
                }
            }
            Decision::GroupKindChanged(kind, forum, denied) => {
                self.group_queue
                    .retire_where(|read| read.affected_by_group_update(kind, forum, denied));
                if self
                    .group_read
                    .as_mut()
                    .is_some_and(|read| read.affected_by_group_update(kind, forum, denied))
                {
                    self.retire_group_read();
                }
                if let Some(epoch) = self.verified {
                    self.channel
                        .retire_native_group_kind(epoch, kind, forum, denied)?;
                }
            }
            Decision::TrustedPeerRead(valid) => self.finish_trusted_peer_read(valid)?,
            Decision::TrustedPeerRetired(user_id) => self.retire_trusted_peer(user_id),
            Decision::Closed => {
                self.closed = true;
                self.lose_authority()?;
                return Ok(PollOutcome::Closed);
            }
            Decision::Revoke => {
                self.lose_authority()?;
                anyhow::bail!("native account identity or authorization lost");
            }
            Decision::ChatMediaPermissions(document, voice, sticker) => {
                if let Some(batch) = self.verification.as_mut()
                    && batch.chat_requested
                {
                    // No ordering between the pending snapshot and update.
                    batch.permission_changed_while_reading = true;
                    batch.document_permission = None;
                    batch.sticker_permission = None;
                    batch.voice_permission = None;
                }
                if let Some(epoch) = self.verified {
                    self.voice_permission = voice;
                    self.runtime
                        .block_on(self.channel.update_native_chat_media_permissions(
                            epoch,
                            document,
                            sticker,
                            voice,
                            self.voice_restriction,
                        ))?;
                    let denied = match self.send.as_ref().and_then(|phase| match phase {
                        SendPhase::Native(send) => send.submission.media_kind(),
                        _ => None,
                    }) {
                        Some(OutboundMediaKind::Document) => document != Some(true),
                        Some(OutboundMediaKind::Sticker) => sticker != Some(true),
                        Some(OutboundMediaKind::VoiceNote) => {
                            voice != Some(true) || self.voice_restriction != Some(false)
                        }
                        None => false,
                    };
                    if denied && let Some(SendPhase::Native(send)) = self.send.take() {
                        self.begin_completion(*send, true);
                    }
                }
            }
            Decision::VoicePrivacy(restricted) => {
                // A later scoped update supersedes any outstanding snapshot.
                if let Some((pending, _)) = self.voice_privacy_query.take() {
                    self.native.retire(pending);
                }
                if let Some(epoch) = self.verified {
                    self.voice_restriction = restricted;
                    self.runtime
                        .block_on(self.channel.update_native_voice_permissions(
                            epoch,
                            self.voice_permission,
                            self.voice_restriction,
                        ))?;
                    if (self.voice_permission != Some(true) || restricted != Some(false))
                        && matches!(self.send.as_ref(), Some(SendPhase::Native(send)) if send.submission.media_kind() == Some(OutboundMediaKind::VoiceNote))
                        && let Some(SendPhase::Native(send)) = self.send.take()
                    {
                        self.begin_completion(*send, true);
                    }
                }
            }
            Decision::Text(receipt, text) => {
                // A current actor grant and exact capture are rechecked again.
                // Ordinary rejection is not a transport retry.
                let _ = self
                    .runtime
                    .block_on(self.channel.submit_selective_text(receipt, text));
            }
            #[cfg(feature = "native-calls")]
            Decision::LiveText(slot, receipt, text) => {
                if let Some(NativeInputRoute::Text(ingress)) =
                    self.voice.as_ref().and_then(VoiceTransport::input_route)
                {
                    match ingress.offer(receipt, text) {
                        Ok(outcome) => drop(slot.send(LiveOutcome::Provider(outcome))),
                        Err(_) => report_live_outcome_unavailable("live_input_denied"),
                    }
                } else {
                    // Never retarget the old call's receipt to the ordinary
                    // agent or another provider generation.
                    drop(
                        slot.send(LiveOutcome::Notice(Box::new(LiveInputNotice::not_offered(
                            receipt,
                        )))),
                    );
                }
            }
            #[cfg(feature = "native-calls")]
            Decision::LiveNotice(slot, notice) => {
                drop(slot.send(LiveOutcome::Notice(Box::new(notice))));
            }
            Decision::Voice(event) => {
                if let Some(voice) = self.voice.as_mut() {
                    voice.handle(event, &mut self.native, &self.channel, &self.runtime)?;
                }
            }
            Decision::Media(receipt, descriptor, caption) => {
                let _ = self.runtime.block_on(
                    self.channel
                        .submit_selective_media(receipt, descriptor, caption),
                );
            }
            Decision::AlbumPhoto(member) => {
                // Receive may cross an album's settle deadline. Hand off due
                // groups under the current authority before admitting new bytes
                // into the bounded collector.
                self.flush_photo_albums();
                let _ = self.photo_albums.push(member, Instant::now());
            }
            Decision::DeletedMessages(chat_id, ids) => {
                if chat_id == self.enrolled.owner_chat_id {
                    self.photo_albums.retire_deleted(&ids);
                }
                if let Some(epoch) = self.verified {
                    self.runtime.block_on(
                        self.channel
                            .retire_deleted_native_messages(epoch, chat_id, ids),
                    )?;
                }
            }
            Decision::MediaDownloaded(size) => {
                if let Some(mut media) = self.media.take() {
                    if let Some(size) = size {
                        media.phase = MediaPhase::Ready(size);
                        self.media = Some(media);
                    } else {
                        media.retire(&mut self.native, self.client);
                    }
                }
            }
            Decision::MediaData(raw) => {
                if let Some(media) = self.media.take() {
                    if let Some((raw, size)) = raw {
                        let channel = self.channel.clone();
                        self.media_completion = Some(OwnerTask::spawn(&self.runtime, async move {
                            ensure!(
                                channel
                                    .native_media_read_current(media.epoch, &media.claim)
                                    .await?,
                                "account media read authority denied"
                            );
                            let Data::Data { data } = serde_json::from_str::<Data>(raw.get())
                                .map_err(|_| {
                                    anyhow::Error::msg("account native media malformed")
                                })?;
                            ensure!(data.0.len() == size, "account native media size denied");
                            channel
                                .complete_native_media(media.epoch, media.claim, data.0)
                                .await
                        }));
                    } else {
                        media.retire(&mut self.native, self.client);
                    }
                }
            }
            Decision::Noop | Decision::TextDenied => {}
        }
        self.progress_active_voice()?;
        self.progress_verification()?;
        self.flush_photo_albums();
        if !self.voice.as_ref().is_some_and(VoiceTransport::occupied)
            && let Some(ReactionStage::Finished(delivered)) =
                self.reaction.as_ref().map(|r| &r.stage)
        {
            self.finish_reaction(*delivered);
        }
        if matches!(&self.send, Some(SendPhase::Native(send)) if send.submission.outcome().is_some())
        {
            let Some(SendPhase::Native(send)) = self.send.take() else {
                anyhow::bail!("native send absent");
            };
            self.begin_completion(*send, false);
        }
        if let Some(outcome) = self.poll_completion()? {
            return Ok(outcome);
        }
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        Ok(PollOutcome::Progress)
    }

    pub(super) fn shutdown(mut self) -> ShutdownStatus {
        let _ = self.lose_authority();
        if let Some(voice) = self.voice.as_mut() {
            voice.shutdown(&mut self.native, &self.channel, &self.runtime);
        }
        self.channel.seal_native_transport();
        let status = if self.closed {
            ShutdownStatus::AlreadyClosed
        } else {
            close_exact_native(&mut self.native, self.client)
        };
        if status != ShutdownStatus::Unknown {
            // TDLib has stopped, so a previously ambiguous private local
            // snapshot can now safely be removed.
            self.unresolved_upload.take();
        }
        status
    }
}

impl Drop for NativeOwner {
    fn drop(&mut self) {
        self.channel.seal_native_transport();
        // The pinned library stays loaded and dropping Native is not a
        // verified TDLib Close. Preserve an unresolved 0700 snapshot rather
        // than deleting a file that a still-running SDK may be reading.
        if let Some(directory) = self.unresolved_upload.take() {
            let _ = directory.keep();
        }
        if let Some(SendPhase::Native(send)) = self.send.as_mut()
            && let Some(directory) = send.submission.take_upload_dir()
        {
            let _ = directory.keep();
        }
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
#[cfg(test)]
#[test]
fn explicit_reaction_projects_selection_and_never_claims_manual_emoji() {
    let enrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    let mut message = serde_json::json!({
        "@type": "message",
        "id": 7,
        "chat_id": 42,
        "sender_id": { "@type": "messageSenderUser", "user_id": 42 },
        "is_outgoing": false,
        "interaction_info": null,
        "content": {"@type": "messageText", "text": {"text": "ignored"}}
    });
    let permits = |value: &serde_json::Value| {
        serde_json::from_value::<ReactionSelection>(value.clone())
            .is_ok_and(|selection| selection.permits_add(enrollment, 7))
    };
    assert!(permits(&message));
    message["interaction_info"] = serde_json::json!({
        "reactions": {"are_tags": false, "reactions": [
            {"is_chosen": false, "type": {"@type": "reactionTypeEmoji", "emoji": "👍"}}
        ]}
    });
    // Another user's existing reaction is not owned by the logged-in user.
    assert!(permits(&message));
    message["interaction_info"]["reactions"]["reactions"][0]["is_chosen"] = serde_json::json!(true);
    assert!(!permits(&message));
    message["interaction_info"] = serde_json::Value::Null;
    message["id"] = serde_json::json!(8);
    assert!(!permits(&message));
    message["id"] = serde_json::json!(7);
    message.as_object_mut().unwrap().remove("interaction_info");
    assert!(!permits(&message));

    let update: ReactionInteractionUpdate = serde_json::from_value(serde_json::json!({
        "@type":"updateMessageInteractionInfo", "chat_id":42, "message_id":7,
        "interaction_info":{"reactions":null}
    }))
    .unwrap();
    assert!(update.matches((42, 7)));
    assert!(!update.matches((42, 8)));

    let wire = serde_json::to_value(explicit_reaction_request(42, 7, "👍").unwrap()).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "@type": "addMessageReaction", "chat_id": 42, "message_id": 7,
            "reaction_type": {"@type": "reactionTypeEmoji", "emoji": "👍"},
            "is_big": false, "update_recent_reactions": false
        })
    );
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
mod scheduling_tests {
    use super::*;
    use std::{cell::Cell, collections::VecDeque};

    #[cfg(unix)]
    use crate::test_support::{Actor, ENROLLMENT};
    #[cfg(unix)]
    use std::{future::Future, task::Poll};
    #[cfg(unix)]
    use zeroclaw_api::channel::{Channel, SendMessage as ChannelSend};

    #[cfg(unix)]
    async fn wait_task<T: Send + 'static>(task: &mut OwnerTask<T>) -> T {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(result) = task.try_take().unwrap() {
                    return result;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owner_prepares_send_off_receive_lane_and_rechecks_revocation_on_idle() {
        let mut actor = Actor::open().await;
        let (msg, listener) = actor.bound_text().await;
        let response = ChannelSend::reply_to(&msg, "literal fixture");
        let mut waiter = Box::pin(actor.channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut task = OwnerTask::spawn(&Handle::current(), async move {
            gate.await.unwrap();
            prepare_send(channel, ENROLLMENT, epoch, offer, 1).await
        });
        // Receive owner never waits for pending actor work.
        assert!(task.try_take().unwrap().is_none());
        release.send(()).unwrap();
        let mut submission = wait_task(&mut task).await.unwrap().unwrap();
        assert!(submission.take_request().is_some());

        // A finished background authorization still cannot bypass an actual
        // queued update or a subsequent actor revocation before native I/O.
        assert!(matches!(
            after_receive(Some(Decision::Noop), || panic!("not idle")).unwrap(),
            AfterReceive::Event(Decision::Noop)
        ));
        assert!(matches!(
            after_receive(Some(Decision::Revoke), || panic!("not idle")).unwrap(),
            AfterReceive::Event(Decision::Revoke)
        ));
        actor.channel.revoke_native_chat_consent().await.unwrap();
        assert!(matches!(
            after_receive(None::<Decision>, || {
                assert!(submission.begin_native_handoff().is_err());
                Ok(None)
            })
            .unwrap(),
            AfterReceive::Outcome(PollOutcome::Idle)
        ));
        let channel = actor.channel.clone();
        let mut completing = OwnerTask::spawn(&Handle::current(), async move {
            submission.complete_native(&channel, epoch).await
        });
        assert_eq!(
            wait_task(&mut completing).await.unwrap(),
            SubmissionOutcome::Rejected
        );
        assert!(waiter.await.is_err());
        assert!(!actor.channel.native_transport_is_sealed());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn queued_addressed_groups_yield_to_actual_owner_final_before_next_read() {
        use crate::{selective::raw_fixture, test_support::now};
        use zeroclaw_config::schema::{Config, TelegramAccountConfig};
        let mut config = Config::default();
        config.agents.insert("agent".into(), Default::default());
        config.channels.telegram_account.insert(
            "private".into(),
            TelegramAccountConfig {
                trusted_groups: vec!["-100123:42".into()],
                ..Default::default()
            },
        );
        let mut actor = Actor::open_with_voice_config(&config).await;
        let (owner, listener) = actor.bound_text().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let mut queue = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let mut queue = GroupQueue::default();
                for message_id in [7, 8] {
                    let mut raw = raw_fixture(now());
                    raw["message"]["chat_id"] = (-100123i64).into();
                    raw["message"]["id"] = message_id.into();
                    raw["message"]["sender_id"]["user_id"] = 43.into();
                    raw["message"]["contains_unread_mention"] = true.into();
                    raw["message"]["topic_id"] = serde_json::json!({"@type":"messageTopicForum","forum_topic_id":42});
                    raw["message"]["content"]["text"] = serde_json::json!({
                        "@type":"formattedText","text":"@self hello",
                        "entities":[{"@type":"textEntity","offset":0,"length":5,"type":{"@type":"textEntityTypeMention"}}]
                    });
                    let header = GroupHeader::from_message(
                        serde_json::from_value(raw["message"].clone()).unwrap(), 11, now()
                    ).unwrap();
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    let ticket = channel.begin_native_group_verification(window, header.anchor).unwrap();
                    queue.push(GroupRead::incoming(ticket, header));
                }
                queue
            }
        }).join().unwrap();

        // On the genuine idle boundary after a group read, queued groups
        // have no preference yet. The existing owner offer gets its turn.
        assert!(queue.pop_preferred().is_none());
        let response = ChannelSend::reply_to(&owner, "private final");
        let mut waiter = Box::pin(channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let mut submission = prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
            .await
            .unwrap()
            .unwrap();
        queue.note_ordinary_progress();
        assert!(submission.group_anchor().is_none());
        let request = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert_eq!(request["chat_id"], 42);
        submission.begin_native_handoff().unwrap();
        let mut native = serde_json::json!({
            "@type":"message","id":123,"chat_id":42,
            "sender_id":{"@type":"messageSenderUser","user_id":11},
            "is_outgoing":true,"paid_message_star_count":0,
            "sending_state":{"@type":"messageSendingStatePending","sending_id":1}
        });
        submission
            .bind_local_meta(serde_json::from_value(native.clone()).unwrap())
            .unwrap();
        native["id"] = 124.into();
        native["sending_state"] = serde_json::Value::Null;
        submission.observe_terminal_meta(
            serde_json::from_value(serde_json::json!({
                "@type":"updateMessageSendSucceeded","old_message_id":123,"message":native
            }))
            .unwrap(),
        );
        assert_eq!(
            submission.complete_native(&channel, epoch).await.unwrap(),
            SubmissionOutcome::Delivered
        );
        waiter.await.unwrap();

        // Once that normal outbound turn has progressed and completed, one
        // queued candidate gets preference. The next boundary yields again.
        assert_eq!(queue.pop_preferred().unwrap().message_id(), 7);
        assert!(queue.pop_preferred().is_none());
        // There is no second outbound offer at this idle boundary.
        assert!(actor.outbound.try_recv().is_err());
        assert_eq!(queue.pop_current().unwrap().message_id(), 8);
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owner_drop_cancels_pending_preparation_without_external_offer() {
        let mut actor = Actor::open().await;
        let (msg, listener) = actor.bound_text().await;
        let response = ChannelSend::reply_to(&msg, "literal fixture");
        let mut waiter = Box::pin(actor.channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (entered, running) = tokio::sync::oneshot::channel();
        let task = OwnerTask::spawn(&Handle::current(), async move {
            let _ = entered.send(());
            std::future::pending::<()>().await;
            prepare_send(channel, ENROLLMENT, epoch, offer, 1).await
        });
        tokio::time::timeout(Duration::from_secs(2), running)
            .await
            .unwrap()
            .unwrap();
        drop(task);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), waiter)
                .await
                .unwrap()
                .is_err()
        );
        assert!(!actor.channel.native_transport_is_sealed());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(all(unix, feature = "native-calls"))]
    #[tokio::test]
    async fn pending_live_provider_receipt_does_not_block_local_notice_after_call_ends() {
        let mut actor = Actor::open().await;
        let notice = actor.unsupported_live_input().await;
        // This receipt is still pending, as an early provider write may be
        // while setup completes. The real notice from the previous call
        // should still reach the same existing native outbox.
        let (_pending, receipt) = oneshot::channel();
        let lane = LiveOutcomeLane::new(&Handle::current(), actor.channel.clone());
        drop(lane.reserve().unwrap().send(LiveOutcome::Provider(receipt)));
        drop(
            lane.reserve()
                .unwrap()
                .send(LiveOutcome::Notice(Box::new(notice))),
        );
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let mut submission = prepare_send(actor.channel.clone(), ENROLLMENT, actor.epoch, offer, 1)
            .await
            .unwrap()
            .unwrap();
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert_eq!(wire["chat_id"], 42);
        assert_eq!(wire["reply_to"]["message_id"], 19);
        assert!(
            wire["input_message_content"]["text"]["text"]
                .as_str()
                .unwrap()
                .contains("not sent")
        );
        // No actual external offer; retire the real typed native command.
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Rejected
        );
        assert!(!actor.channel.native_transport_is_sealed());
        drop(lane);
        actor.channel.close().await.unwrap();
    }

    #[test]
    fn startup_rehydrates_the_verified_existing_private_chat() {
        let enrolled = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let request = serde_json::to_value(verification_chat_request(enrolled).unwrap()).unwrap();
        assert_eq!(
            request,
            serde_json::json!({"@type":"createPrivateChat","user_id":42,"force":false})
        );
    }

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
                Ok(granted.get().then_some(PollOutcome::Progress))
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
                .then_some(PollOutcome::Progress))),
            Ok(AfterReceive::Outcome(PollOutcome::Progress))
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
