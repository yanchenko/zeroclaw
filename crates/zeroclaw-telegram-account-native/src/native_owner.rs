//! Sole native receive owner. No full update decoding or arbitrary RPC.
use super::{
    authenticated_bootstrap::AuthenticatedNative,
    id,
    identity::{
        ChatMeta, UserMeta,
        updates::{IdentityEvent, authorization_kind, classify},
    },
    selective::{ProjectedInbound, capture_projected_message},
    send_meta::{DeleteMeta, MessageMeta, TerminalMeta},
    submission::PreparedSend,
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
            CancelDownloadFile, Close, DownloadFile, GetChat, GetMe, GetUser, ReadFilePart,
        },
        types::{Chat, Data, File, Message, Ok as TdOk, User},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::{runtime::Handle, sync::mpsc};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, ClaimedDeferredMedia, DeferredMediaDescriptor, DeferredMediaOffer,
    IdentityTicket, NativeIdentityEpoch, OutboundText, SelectiveMediaReceipt, SelectiveTextReceipt,
    SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};

const IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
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
        }
        // Unrelated replies do not change any proof.
        Ok(())
    }
}

struct NativeSend {
    pending: Option<Pending<Message>>,
    submission: PreparedSend,
    epoch: NativeIdentityEpoch,
}
impl NativeSend {
    fn reply(&mut self, reply: ProjectedReply<'_>, retired: &BTreeSet<i64>) {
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
            self.submission.unknown();
            return;
        }
        match reply.project::<_, MessageMeta>(&pending) {
            Ok(meta) if !retired.contains(&meta.id.get()) => {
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
        retired: &BTreeSet<i64>,
    ) -> std::result::Result<(), Error> {
        match update.kind() {
            "updateMessageSendSucceeded" | "updateMessageSendFailed" => {
                let meta = update.project::<TerminalMeta>()?;
                if !retired.contains(&meta.old_message_id.get()) {
                    self.submission.observe_terminal_meta(meta);
                }
            }
            "updateDeleteMessages" => {
                let mut meta = update.project::<DeleteMeta>()?;
                meta.message_ids.retain(|id| !retired.contains(&id.get()));
                self.submission.observe_delete_meta(meta);
            }
            _ => {}
        }
        Ok(())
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
enum Decision {
    Noop,
    Closed,
    Revoke,
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
    Media(SelectiveMediaReceipt, DeferredMediaDescriptor, String),
    DeletedMedia(u64, Vec<u64>),
    MediaDownloaded(Option<usize>),
    MediaData(Option<Vec<u8>>),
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

pub(super) struct NativeOwner {
    native: Native,
    client: ClientId,
    channel: Arc<TelegramAccountChannel>,
    enrolled: AccountEnrollment,
    runtime: Handle,
    verification: Option<Verification>,
    verified: Option<NativeIdentityEpoch>,
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<NativeSend>,
    next_sending_id: i32,
    retired_temp: BTreeSet<i64>,
    media_offers: mpsc::Receiver<DeferredMediaOffer>,
    media: Option<NativeMedia>,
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
            closed: false,
            outbound,
            send: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
            media_offers,
            media: None,
        };
        if let Err(error) = owner.begin_verification() {
            owner.shutdown();
            return Err(error);
        }
        Ok(owner)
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
            // Only after exact self/owner checks. No username inference or
            // automatic lookup creates a new enrolled chat.
            batch.chat = Some(self.native.send(
                self.client,
                &GetChat {
                    chat_id: id(self.enrolled.owner_chat_id)?,
                },
            )?);
            batch.chat_requested = true;
        }
        if batch.ready() {
            let batch = self
                .verification
                .take()
                .ok_or_else(|| anyhow::Error::msg("account verification absent"))?;
            self.verified = Some(self.runtime.block_on(self.channel.verify_native_identity(
                batch.ticket,
                VerifiedIdentity {
                    self_id: self.enrolled.self_id,
                    owner_id: self.enrolled.owner_id,
                    owner_chat_id: self.enrolled.owner_chat_id,
                    ordinary_private: true,
                },
            ))?);
        }
        Ok(())
    }

    fn finish_send(&mut self, unknown: bool) -> Result<SubmissionOutcome> {
        let mut send = self
            .send
            .take()
            .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
        if let Some(pending) = send.pending.take() {
            self.native.retire(pending);
        }
        if let Some(temp) = send.submission.temp_id()
            && (self.retired_temp.len() >= RETIRED_TEMP_CAPACITY || !self.retired_temp.insert(temp))
        {
            send.submission.unknown();
        }
        if unknown {
            send.submission.unknown();
        }
        let verdict = self
            .runtime
            .block_on(send.submission.complete_native(&self.channel, send.epoch));
        if !matches!(
            &verdict,
            Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
        ) {
            self.channel.seal_native_transport();
        }
        verdict
    }

    fn lose_authority(&mut self) -> Result<()> {
        self.verified = None;
        // Invalidation is serialized with receipt claims. Failure seals the
        // old authority instead of leaving the previous grant eligible.
        let result = self.runtime.block_on(self.channel.invalidate_identity());
        if result.is_err() {
            self.channel.seal_native_transport();
        }
        if let Some(batch) = self.verification.take() {
            batch.retire(&mut self.native);
        }
        if self.send.is_some() {
            let _ = self.finish_send(true);
        }
        if let Some(media) = self.media.take() {
            media.retire(&mut self.native, self.client);
        }
        result
    }

    fn start_next_send(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.closed {
            return Ok(None);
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
        let Ok(claim) = self
            .runtime
            .block_on(self.channel.claim_outbound_for(epoch, offer))
        else {
            return Ok(None);
        };
        self.next_sending_id = self
            .next_sending_id
            .checked_add(1)
            .ok_or_else(|| anyhow::Error::msg("native sending ID exhausted"))?;
        let mut submission = PreparedSend::new(self.enrolled, claim, self.next_sending_id)?;
        let request = submission
            .take_request()
            .ok_or_else(|| anyhow::Error::msg("native send request absent"))?;
        // Store the exact claim before checking FFI handoff. If the check
        // fails or the FFI call is ambiguous, retire with Unknown, never retry.
        self.send = Some(NativeSend {
            pending: None,
            submission,
            epoch,
        });
        let send = self
            .send
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
        if self
            .runtime
            .block_on(send.submission.authorize_handoff(&self.channel, epoch))
            .is_err()
        {
            return Ok(Some(PollOutcome::SendFinished(self.finish_send(true)?)));
        }
        match self.native.send(self.client, &request) {
            Ok(pending) => {
                send.pending = Some(pending);
                Ok(Some(PollOutcome::Progress))
            }
            Err(_) => Ok(Some(PollOutcome::SendFinished(self.finish_send(true)?))),
        }
    }

    // Start requests only after a genuinely idle native poll; revocations
    // already queued by TDLib take precedence over external I/O.
    fn progress_media(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_some() || self.closed {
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
    fn on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if let Some(outcome) = self.start_next_send()? {
            return Ok(Some(outcome));
        }
        self.progress_media()
    }

    pub(super) fn poll_once(&mut self) -> Result<PollOutcome> {
        ensure!(
            Handle::try_current().is_err(),
            "native receive requires dedicated thread"
        );
        if self.closed {
            return Ok(PollOutcome::Closed);
        }
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        if self
            .send
            .as_ref()
            .is_some_and(|send| send.submission.cancelled_or_expired())
        {
            return Ok(PollOutcome::SendFinished(self.finish_send(true)?));
        }
        if self
            .verification
            .as_ref()
            .is_some_and(|batch| Instant::now() >= batch.deadline)
        {
            anyhow::bail!("account identity verification expired");
        }
        if self
            .media
            .as_ref()
            .is_some_and(|m| m.claim.cancelled_or_expired())
            && let Some(media) = self.media.take()
        {
            media.retire(&mut self.native, self.client);
        }
        // Capture before every native poll, never after seeing a buffered text.
        // Even with no grant, keep receiving identity/authorization metadata.
        let window = self
            .verified
            .and_then(|epoch| self.channel.begin_selective_receive_for(epoch).ok());
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        let client = self.client;
        let enrolled = self.enrolled;
        let channel = &self.channel;
        let verification = &mut self.verification;
        let active_send = &mut self.send;
        let active_media = &mut self.media;
        let retired = &self.retired_temp;
        let event = self.native.receive_projected(RECEIVE_TIMEOUT_MS, |event| {
            match event {
                ProjectedEvent::Update {
                    client: actual,
                    update,
                } if actual == client => {
                    match classify(&update, enrolled)? {
                        // AuthenticatedNative already consumed exact Ready. A
                        // redundant Ready does not recreate authorization/consent.
                        IdentityEvent::Ready | IdentityEvent::Unchanged => Ok(Decision::Noop),
                        IdentityEvent::Closed => Ok(Decision::Closed),
                        IdentityEvent::AuthLost | IdentityEvent::Revoke => Ok(Decision::Revoke),
                        IdentityEvent::Other if update.kind() == "updateNewMessage" => {
                            let Some(window) = window else {
                                return Ok(Decision::TextDenied);
                            };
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
                                    Err(_) => Decision::TextDenied,
                                },
                            )
                        }
                        IdentityEvent::Other => {
                            if let Some(send) = active_send.as_mut() {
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
                                    return Ok(Decision::DeletedMedia(chat_id, ids));
                                }
                            }
                            Ok(Decision::Noop)
                        }
                    }
                }
                ProjectedEvent::Reply(reply) => {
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
                                let bytes = if channel
                                    .native_media_read_current(media.epoch, &media.claim)
                                    .unwrap_or(false)
                                {
                                    reply.project::<_, Data>(pending).ok().and_then(
                                        |Data::Data { data }| {
                                            (data.0.len() == *size).then_some(data.0)
                                        },
                                    )
                                } else {
                                    None
                                };
                                return Ok(Decision::MediaData(bytes));
                            }
                            _ => {}
                        }
                    }
                    if let Some(send) = active_send.as_mut() {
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
            AfterReceive::Outcome(outcome) => return Ok(outcome),
            AfterReceive::Event(decision) => decision,
        };
        match decision {
            Decision::Closed => {
                self.closed = true;
                self.lose_authority()?;
                return Ok(PollOutcome::Closed);
            }
            Decision::Revoke => {
                self.lose_authority()?;
                anyhow::bail!("native account identity or authorization lost");
            }
            Decision::Text(receipt, text) => {
                // A current actor grant and exact capture are rechecked again.
                // Ordinary rejection is not a transport retry.
                let _ = self
                    .runtime
                    .block_on(self.channel.submit_selective_text(receipt, text));
            }
            Decision::Media(receipt, descriptor, caption) => {
                let _ = self.runtime.block_on(
                    self.channel
                        .submit_selective_media(receipt, descriptor, caption),
                );
            }
            Decision::DeletedMedia(chat_id, ids) => {
                if let Some(epoch) = self.verified {
                    self.runtime.block_on(
                        self.channel
                            .retire_deleted_native_media(epoch, chat_id, ids),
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
            Decision::MediaData(bytes) => {
                if let Some(media) = self.media.take() {
                    if let Some(data) = bytes {
                        let _ = self.runtime.block_on(self.channel.complete_native_media(
                            media.epoch,
                            media.claim,
                            data,
                        ));
                    } else {
                        media.retire(&mut self.native, self.client);
                    }
                }
            }
            Decision::Noop | Decision::TextDenied => {}
        }
        self.progress_verification()?;
        if self
            .send
            .as_ref()
            .and_then(|send| send.submission.outcome())
            .is_some()
        {
            return Ok(PollOutcome::SendFinished(self.finish_send(false)?));
        }
        ensure!(
            !self.channel.native_transport_is_sealed(),
            "native account actor sealed"
        );
        Ok(PollOutcome::Progress)
    }

    pub(super) fn shutdown(mut self) -> ShutdownStatus {
        let _ = self.lose_authority();
        self.channel.seal_native_transport();
        if self.closed {
            ShutdownStatus::AlreadyClosed
        } else {
            close_exact_native(&mut self.native, self.client)
        }
    }
}

impl Drop for NativeOwner {
    fn drop(&mut self) {
        self.channel.seal_native_transport();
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
