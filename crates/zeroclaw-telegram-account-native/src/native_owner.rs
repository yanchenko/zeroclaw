//! Sole native receive owner. No full update decoding or arbitrary RPC.
use super::{
    authenticated_bootstrap::AuthenticatedNative,
    id,
    identity::{
        ChatMeta, UserMeta,
        updates::{IdentityEvent, authorization_kind, classify},
    },
    selective::capture_projected_text,
    send_meta::{DeleteMeta, MessageMeta, TerminalMeta},
    submission::PreparedSend,
    voice_call::{CallEvent, VoiceEngineFactory, VoiceTransport},
};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tdlib_native::{
    api::{
        functions::{Close, GetChat, GetMe, GetUser},
        types::{Chat, Message, Ok as TdOk, User},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, IdentityTicket, NativeIdentityEpoch, OutboundText, SelectiveTextReceipt,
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
    if submission.authorize_handoff(&channel, epoch).await.is_err() {
        // No native handoff has occurred: retire the exact command, never
        // retry or mistake actor authorization for an external offer.
        submission.complete_native(&channel, epoch).await?;
        return Ok(None);
    }
    Ok(Some(submission))
}

enum Decision {
    Noop,
    Closed,
    Revoke,
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
    Voice(CallEvent),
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
    send: Option<SendPhase>,
    next_sending_id: i32,
    retired_temp: BTreeSet<i64>,
    voice: Option<VoiceTransport>,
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
            closed: false,
            outbound,
            send: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
            voice: None,
        };
        if let Err(error) = owner.begin_verification() {
            owner.shutdown();
            return Err(error);
        }
        Ok(owner)
    }

    pub(super) fn with_voice_factory(mut self, factory: VoiceEngineFactory) -> Self {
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

    fn retire_send(
        &mut self,
        mut send: NativeSend,
        unknown: bool,
    ) -> (PreparedSend, NativeIdentityEpoch) {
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
        if !matches!(
            &verdict,
            Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
        ) {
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
                if !matches!(
                    verdict,
                    Ok(SubmissionOutcome::Delivered | SubmissionOutcome::Rejected)
                ) {
                    self.channel.seal_native_transport();
                }
            }
            Some(SendPhase::Completing(mut task)) => {
                // An actual physical completion that is not confirmed must
                // never leave the lost native owner usable or retryable.
                if !matches!(
                    task.try_take(),
                    Ok(Some(Ok(
                        SubmissionOutcome::Delivered | SubmissionOutcome::Rejected
                    )))
                ) {
                    self.channel.seal_native_transport();
                }
            }
            Some(SendPhase::Preparing { .. }) | None => {}
        }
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
        self.retire_send_on_shutdown();
        let voice_result = if let Some(voice) = self.voice.as_mut() {
            voice.stop(&mut self.native, &self.channel, &self.runtime, self.closed)
        } else {
            Ok(())
        };
        result.and(voice_result)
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
                let request = submission
                    .take_request()
                    .ok_or_else(|| anyhow::Error::msg("native send request absent"))?;
                let mut send = NativeSend {
                    pending: None,
                    submission,
                    epoch,
                };
                // This still runs only after a genuine idle receive. The
                // actor proof cannot bypass an already queued revocation.
                if send.submission.begin_native_handoff().is_err() {
                    self.begin_completion(send, true);
                    return Ok(Some(PollOutcome::Progress));
                }
                match self.native.send(self.client, &request) {
                    Ok(pending) => {
                        send.pending = Some(pending);
                        self.send = Some(SendPhase::Native(Box::new(send)));
                    }
                    Err(_) => self.begin_completion(send, true),
                }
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
        if let Some(outcome) = self.progress_send_on_idle()? {
            return Ok(Some(outcome));
        }
        Ok(self
            .voice
            .as_ref()
            .is_some_and(VoiceTransport::occupied)
            .then_some(PollOutcome::Progress))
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
        // Capture before every native poll, never after seeing a buffered text.
        // Even with no grant, keep receiving identity/authorization metadata.
        let voice_occupied = self.voice.as_ref().is_some_and(VoiceTransport::occupied);
        let window = if voice_occupied {
            None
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
        let active_send = &mut self.send;
        let retired = &self.retired_temp;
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
                                match capture_projected_text(
                                    channel, window, client, actual, &update,
                                ) {
                                    Ok((receipt, text)) => Decision::Text(receipt, text),
                                    Err(_) => Decision::TextDenied,
                                },
                            )
                        }
                        IdentityEvent::Other => {
                            if let Some(SendPhase::Native(send)) = active_send.as_mut() {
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
                    if let Some(SendPhase::Native(send)) = active_send.as_mut() {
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
            Decision::Voice(event) => {
                if let Some(voice) = self.voice.as_mut() {
                    voice.handle(event, &mut self.native, &self.channel, &self.runtime)?;
                }
            }
            Decision::Noop | Decision::TextDenied => {}
        }
        self.progress_active_voice()?;
        self.progress_verification()?;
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
