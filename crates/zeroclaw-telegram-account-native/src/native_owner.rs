//! Sole native receive owner. No full update decoding or arbitrary RPC.
use super::{
    authenticated_bootstrap::AuthenticatedNative,
    id,
    identity::{
        ChatMeta, UserMeta, VoicePrivacyMeta,
        updates::{IdentityEvent, authorization_kind, classify},
    },
    selective::capture_projected_text,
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
    api::{
        functions::{Close, CreatePrivateChat, GetMe, GetUser, GetUserFullInfo},
        types::{Chat, Message, Ok as TdOk, User, UserFullInfo},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::{runtime::Handle, sync::mpsc};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, IdentityTicket, NativeIdentityEpoch, OutboundMediaKind, OutboundText,
    SelectiveTextReceipt, SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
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
                self.voice_permission = None;
            } else {
                self.document_permission = meta.document_permission();
                self.voice_permission = meta.voice_note_permission();
            }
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
            if reply.kind() == "error"
                && matches!(reply.decode(&pending), Err(Error::Server { .. }))
                && self.submission.reject_initial_media()
            {
                return;
            }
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

enum Decision {
    Noop,
    Closed,
    Revoke,
    ChatMediaPermissions(Option<bool>, Option<bool>),
    VoicePrivacy(Option<bool>),
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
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
    voice_permission: Option<bool>,
    voice_restriction: Option<bool>,
    voice_privacy_query: Option<(Pending<UserFullInfo>, Instant)>,
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<NativeSend>,
    unresolved_upload: Option<tempfile::TempDir>,
    next_sending_id: i32,
    retired_temp: BTreeSet<i64>,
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
        let mut owner = Self {
            native,
            client,
            channel,
            enrolled,
            runtime,
            verification: None,
            verified: None,
            voice_permission: None,
            voice_restriction: None,
            voice_privacy_query: None,
            closed: false,
            outbound,
            send: None,
            unresolved_upload: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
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
            document_permission: None,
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
            self.verified = Some(
                self.runtime.block_on(
                    self.channel
                        .verify_native_identity_with_document_permission(
                            batch.ticket,
                            VerifiedIdentity {
                                self_id: self.enrolled.self_id,
                                owner_id: self.enrolled.owner_id,
                                owner_chat_id: self.enrolled.owner_chat_id,
                                ordinary_private: true,
                            },
                            batch.document_permission,
                        ),
                )?,
            );
            self.voice_permission = batch.voice_permission;
            // Optional evidence is never a basic text startup dependency.
            if self.channel.outbound_voice_notes_enabled()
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

    fn finish_send(&mut self, unknown: bool) -> Result<SubmissionOutcome> {
        let mut send = self
            .send
            .take()
            .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
        // Park before any native or actor operation can unwind. Only the
        // owner's verified terminal or closure can release an in-flight file.
        self.unresolved_upload = send.submission.take_upload_dir();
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
        if matches!(
            &verdict,
            Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
        ) {
            self.unresolved_upload.take();
        } else {
            // Unknown or unwind may still be reading until verified close.
            self.channel.seal_native_transport();
        }
        verdict
    }

    fn lose_authority(&mut self) -> Result<()> {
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
        if self.send.is_some() {
            let _ = self.finish_send(true);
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
        if submission.media_kind().is_some()
            && submission.outcome() == Some(SubmissionOutcome::Rejected)
        {
            let verdict = self
                .runtime
                .block_on(submission.reject_before_handoff(&self.channel, epoch))?;
            if verdict != SubmissionOutcome::Rejected {
                self.channel.seal_native_transport();
            }
            return Ok(Some(PollOutcome::SendFinished(verdict)));
        }
        // Local fixed-mode parsing creates no network receipt. The exact
        // actor authority is still rechecked before the sole SendMessage.
        submission.apply_telegram_formatting(|html| self.native.parse_telegram_html(html).ok());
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
            || send.submission.cancelled_or_expired()
        {
            if send.submission.media_kind().is_some() {
                let send = self
                    .send
                    .take()
                    .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
                let verdict = self
                    .runtime
                    .block_on(send.submission.reject_before_handoff(&self.channel, epoch))?;
                if verdict != SubmissionOutcome::Rejected {
                    self.channel.seal_native_transport();
                }
                return Ok(Some(PollOutcome::SendFinished(verdict)));
            }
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
            .voice_privacy_query
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
            && let Some((pending, _)) = self.voice_privacy_query.take()
        {
            self.native.retire(pending);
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
        let voice_query = &mut self.voice_privacy_query;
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
                        IdentityEvent::ChatMediaPermissions(document, voice) => {
                            Ok(Decision::ChatMediaPermissions(document, voice))
                        }
                        IdentityEvent::VoicePrivacy(restricted) => {
                            Ok(Decision::VoicePrivacy(restricted))
                        }
                        IdentityEvent::AuthLost | IdentityEvent::Revoke => Ok(Decision::Revoke),
                        IdentityEvent::Other if update.kind() == "updateNewMessage" => {
                            let Some(window) = window else {
                                return Ok(Decision::TextDenied);
                            };
                            Ok(
                                match capture_projected_text(
                                    channel, window, client, actual, &update,
                                ) {
                                    Ok((receipt, text)) => Decision::Text(receipt, text),
                                    Err(_) => Decision::TextDenied,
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
        let decision = match after_receive(event, || self.start_next_send())? {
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
            Decision::ChatMediaPermissions(document, voice) => {
                if let Some(batch) = self.verification.as_mut()
                    && batch.chat_requested
                {
                    // No ordering between the pending snapshot and update.
                    batch.permission_changed_while_reading = true;
                    batch.document_permission = None;
                    batch.voice_permission = None;
                }
                if let Some(epoch) = self.verified {
                    self.runtime.block_on(
                        self.channel
                            .update_native_document_permission(epoch, document),
                    )?;
                    self.voice_permission = voice;
                    self.runtime
                        .block_on(self.channel.update_native_voice_permissions(
                            epoch,
                            self.voice_permission,
                            self.voice_restriction,
                        ))?;
                    let denied = match self
                        .send
                        .as_ref()
                        .and_then(|send| send.submission.media_kind())
                    {
                        Some(OutboundMediaKind::Document) => document != Some(true),
                        Some(OutboundMediaKind::VoiceNote) => {
                            voice != Some(true) || self.voice_restriction != Some(false)
                        }
                        None => false,
                    };
                    if denied {
                        return Ok(PollOutcome::SendFinished(self.finish_send(true)?));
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
                        && self
                            .send
                            .as_ref()
                            .and_then(|send| send.submission.media_kind())
                            == Some(OutboundMediaKind::VoiceNote)
                    {
                        return Ok(PollOutcome::SendFinished(self.finish_send(true)?));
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
        if let Some(send) = self.send.as_mut()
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
mod scheduling_tests {
    use super::*;
    use std::{cell::Cell, collections::VecDeque};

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
