//! One separately owned native receive loop, without loading/authentication.
use super::{
    PreparedSend, capture_projected_text, id,
    identity::{
        ChatMeta, UserMeta,
        updates::{IdentityEvent, classify},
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
    api::{
        functions::{Close, GetChat, GetMe, GetUser},
        types::{Chat, Message, Ok as TdOk, User},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::{runtime::Handle, sync::mpsc};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, IdentityTicket, NativeIdentityEpoch, OutboundText, SelectiveReceiveWindow,
    SelectiveTextReceipt, SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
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

struct Verification {
    ticket: IdentityTicket,
    deadline: Instant,
    me: Option<Pending<User>>,
    owner: Option<Pending<User>>,
    chat: Option<Pending<Chat>>,
    me_ok: bool,
    owner_ok: bool,
    chat_ok: bool,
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
    fn ready(&self) -> bool {
        self.me_ok && self.owner_ok && self.chat_ok
    }
    fn reply(&mut self, reply: ProjectedReply<'_>, enrollment: AccountEnrollment) -> bool {
        // The pinned reply API borrows the key and consumes the reply.
        // Retire our local slot only after exact client+serial correlation.
        if Instant::now() >= self.deadline {
            return false;
        }
        if self
            .me
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let Some(pending) = self.me.take() else {
                return false;
            };
            self.me_ok = reply.kind() == "user"
                && reply
                    .project::<_, UserMeta>(&pending)
                    .is_ok_and(|meta| meta.check(enrollment.self_id).is_ok());
            return self.me_ok;
        }
        if self
            .owner
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let Some(pending) = self.owner.take() else {
                return false;
            };
            self.owner_ok = reply.kind() == "user"
                && reply
                    .project::<_, UserMeta>(&pending)
                    .is_ok_and(|meta| meta.check(enrollment.owner_id).is_ok());
            return self.owner_ok;
        }
        if self
            .chat
            .as_ref()
            .is_some_and(|pending| reply.matches(pending))
        {
            let Some(pending) = self.chat.take() else {
                return false;
            };
            self.chat_ok = reply.kind() == "chat"
                && reply
                    .project::<_, ChatMeta>(&pending)
                    .is_ok_and(|meta| meta.check(enrollment).is_ok());
            return self.chat_ok;
        }
        // No unrelated reply is evidence for this verification.
        true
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

enum Decision {
    Noop,
    Ready,
    AuthLost,
    Closed,
    Revoke,
    Verified,
    TextDenied,
    Text(SelectiveTextReceipt, TextUpdate),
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
    verified: Option<NativeIdentityEpoch>,
    ready_latched: bool,
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<NativeSend>,
    next_sending_id: i32,
    retired_temp: BTreeSet<i64>,
    send_sealed: bool,
    voice: Option<VoiceTransport>,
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
            let _ = close_exact_native(&mut native, client, enrollment);
            return Err(error);
        }
        Ok(Self {
            native,
            client,
            channel,
            enrollment,
            runtime,
            verification: None,
            verified: None,
            ready_latched: false,
            closed: false,
            outbound,
            send: None,
            next_sending_id: 0,
            retired_temp: BTreeSet::new(),
            send_sealed: false,
            voice: None,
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
        self.revoke()?;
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
            me_ok: false,
            owner_ok: false,
            chat_ok: false,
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
            v.chat = Some(self.native.send(
                self.client,
                &GetChat {
                    chat_id: id(self.enrollment.owner_chat_id)?,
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
        let mut send = self
            .send
            .take()
            .ok_or_else(|| anyhow::Error::msg("native send absent"))?;
        if let Some(pending) = send.pending.take() {
            self.native.retire(pending);
        }
        if let Some(temp) = send.submission.temp_id {
            if self.retired_temp.len() >= RETIRED_TEMP_CAPACITY || !self.retired_temp.insert(temp) {
                self.send_sealed = true;
            }
        }
        if requested == SubmissionOutcome::Unknown {
            send.submission.outcome = Some(SubmissionOutcome::Unknown);
        }
        let outcome = self
            .runtime
            .block_on(send.submission.complete_native(&self.channel, send.epoch));
        let verdict = match outcome {
            Ok(verdict) => verdict,
            Err(error) => {
                self.send_sealed = true;
                self.channel.seal_native_transport();
                return Err(error);
            }
        };
        if verdict == SubmissionOutcome::Unknown || self.send_sealed {
            self.send_sealed = true;
            self.channel.seal_native_transport();
        }
        Ok(verdict)
    }

    /// At most one outbound command following an idle receive. Never start
    /// a handoff after an observed event while more native updates may wait.
    fn on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if self.send.is_none() {
            if let Some(voice) = self.voice.as_mut() {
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
        }
        self.start_next_send()
    }
    fn progress_active_voice(&mut self) -> Result<()> {
        if let Some(voice) = self.voice.as_mut() {
            if voice.occupied() {
                voice.progress(
                    &mut self.native,
                    self.client,
                    self.verified,
                    &self.channel,
                    &self.runtime,
                    false,
                )?;
            }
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
            // No native write occurred. A cancelled/invalid claim cannot be
            // replayed. A closed waiter makes the result unknown locally.
            self.send = Some(NativeSend {
                pending: None,
                submission,
                epoch,
            });
            self.finish_send(SubmissionOutcome::Unknown)?;
            return Ok(None);
        }
        match self.native.send(self.client, &request) {
            Ok(pending) => {
                self.send = Some(NativeSend {
                    pending: Some(pending),
                    submission,
                    epoch,
                });
                Ok(Some(PollOutcome::NativeSendStarted))
            }
            Err(error) => {
                // The caller cannot safely retry any ambiguous native result.
                self.send = Some(NativeSend {
                    pending: None,
                    submission,
                    epoch,
                });
                self.finish_send(SubmissionOutcome::Unknown)?;
                Err(error.into())
            }
        }
    }

    /// One bounded receive and at most one native outbound handoff. No retry,
    /// replay or auto-grant.
    /// Read-only identity queries are submitted once on a fresh Ready transition.
    /// Outer receive errors invalidate all authority for this sole client
    /// before returning; valid but disallowed text is an inner decision.
    pub fn poll_once(&mut self) -> Result<PollOutcome> {
        ensure!(
            Handle::try_current().is_err(),
            "account native owner requires dedicated thread"
        );
        if self.closed {
            return Ok(PollOutcome::Closed);
        }
        if let Some(voice) = self.voice.as_mut() {
            voice.check_lifecycle(&mut self.native, &self.channel, &self.runtime)?;
        }
        if self
            .send
            .as_ref()
            .is_some_and(|send| send.submission.claim.cancelled_or_expired())
        {
            let outcome = self.finish_send(SubmissionOutcome::Unknown)?;
            return Ok(PollOutcome::NativeSendFinished(outcome));
        }
        if self
            .verification
            .as_ref()
            .is_some_and(|v| Instant::now() >= v.deadline)
        {
            self.revoke()?;
            return Ok(PollOutcome::IdentityRevoked);
        }
        // No post-poll capture of an old update. Even without consent, keep
        // polling identity/lifecycle metadata so revocation cannot be missed.
        let voice_occupied = self.voice.as_ref().is_some_and(VoiceTransport::occupied);
        let window = if voice_occupied {
            None
        } else {
            self.verified
                .and_then(|identity| self.channel.begin_selective_receive_for(identity).ok())
        };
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
        let active_send = &mut self.send;
        let retired = &self.retired_temp;
        let decision = self.native.receive_projected(
            timeout,
            |event| -> std::result::Result<Decision, Error> {
                match event {
                    ProjectedEvent::Update {
                        client: actual,
                        update,
                    } if actual == client => {
                        if let Some(voice) = voice.as_mut() {
                            if matches!(update.kind(), "updateCall" | "updateNewCallSignalingData")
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
                        }
                        match classify(&update, enrollment)? {
                            IdentityEvent::Ready => Ok(Decision::Ready),
                            IdentityEvent::AuthLost => Ok(Decision::AuthLost),
                            IdentityEvent::Closed => Ok(Decision::Closed),
                            IdentityEvent::Revoke => Ok(Decision::Revoke),
                            IdentityEvent::Unchanged => Ok(Decision::Noop),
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
                                Ok(
                                    match capture_projected_text(
                                        channel, window, client, actual, &update,
                                    ) {
                                        Ok((receipt, update)) => Decision::Text(receipt, update),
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
                        if let Some(voice) = voice.as_mut() {
                            if voice.matches_reply(&reply) {
                                return Ok(match voice.reply(reply) {
                                    Some(event) => Decision::Voice(event),
                                    None => Decision::Noop,
                                });
                            }
                        }
                        if let Some(send) = active_send.as_mut() {
                            // Verification batch and active send never overlap.
                            send.reply(reply, retired);
                            return Ok(Decision::Noop);
                        }
                        if let Some(batch) = verification.as_mut() {
                            if !batch.reply(reply, enrollment) {
                                return Ok(Decision::Revoke);
                            }
                            if batch.ready() {
                                return Ok(Decision::Verified);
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
                if let Some(outcome) = self
                    .send
                    .as_ref()
                    .and_then(|send| send.submission.outcome())
                {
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
                    self.begin_verification()?;
                }
                Ok(PollOutcome::Progress)
            }
            Decision::AuthLost => {
                self.ready_latched = false;
                self.revoke()?;
                Ok(PollOutcome::IdentityRevoked)
            }
            Decision::Closed => {
                self.closed = true;
                self.ready_latched = false;
                self.revoke()?;
                Ok(PollOutcome::Closed)
            }
            Decision::Revoke => {
                self.revoke()?;
                Ok(PollOutcome::IdentityRevoked)
            }
            Decision::Verified => {
                let batch = self
                    .verification
                    .take()
                    .ok_or_else(|| anyhow::Error::msg("identity verification absent"))?;
                if Instant::now() >= batch.deadline || !batch.ready() {
                    batch.retire(&mut self.native);
                    self.revoke()?;
                    return Ok(PollOutcome::IdentityRevoked);
                }
                let enrollment = self.enrollment;
                let result = self.runtime.block_on(self.channel.verify_native_identity(
                    batch.ticket,
                    VerifiedIdentity {
                        self_id: enrollment.self_id,
                        owner_id: enrollment.owner_id,
                        owner_chat_id: enrollment.owner_chat_id,
                        ordinary_private: true,
                    },
                ));
                match result {
                    Ok(epoch) => self.verified = Some(epoch),
                    Err(error) => {
                        self.revoke()?;
                        return Err(error);
                    }
                }
                // Explicit local set_consent is still required for text.
                Ok(PollOutcome::IdentityVerified)
            }
            Decision::Text(receipt, update) => Ok(
                if self
                    .runtime
                    .block_on(self.channel.submit_selective_text(receipt, update))
                    .is_ok()
                {
                    PollOutcome::TextSubmitted
                } else {
                    PollOutcome::TextDenied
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
        if let Some(batch) = self.verification.take() {
            batch.retire(&mut self.native);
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
        close_exact_native(&mut self.native, self.client, self.enrollment)
    }
}
pub(super) fn close_exact_native(
    native: &mut Native,
    client_id: ClientId,
    enrollment: AccountEnrollment,
) -> ShutdownStatus {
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
                    if client == client_id && update.kind() == "updateAuthorizationState" =>
                {
                    if classify(&update, enrollment)? == IdentityEvent::Closed {
                        tracker.closed();
                    }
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
