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
};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tdlib_native::{
    api::{
        functions::{
            AddMessageReaction, Close, GetChat, GetMe, GetMessage, GetUser, SendChatAction,
        },
        types::{Chat, ChatAction, Message, Ok as TdOk, ReactionType, User},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply, ProjectedUpdate},
};
use tokio::{runtime::Handle, sync::mpsc};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, IdentityTicket, NativeIdentityEpoch, NativeReactionOffer, OutboundText,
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

enum Decision {
    Noop,
    Closed,
    Revoke,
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
    closed: bool,
    outbound: mpsc::Receiver<OutboundText>,
    send: Option<NativeSend>,
    reactions: mpsc::Receiver<NativeReactionOffer>,
    reaction: Option<NativeReaction>,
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
        let reactions = match runtime.block_on(channel.take_native_reaction_receiver()) {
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
            reactions,
            reaction: None,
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
        self.finish_reaction(false);
        result
    }

    fn on_idle(&mut self) -> Result<Option<PollOutcome>> {
        if let Some(outcome) = self.start_next_send()? {
            return Ok(Some(outcome));
        }
        if self.progress_reaction()? {
            return Ok(Some(PollOutcome::Progress));
        }
        self.send_pending_typing()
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
        let reaction = &mut self.reaction;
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
                                match capture_projected_text(
                                    channel, window, client, actual, &update,
                                ) {
                                    Ok((receipt, text)) => Decision::Text(receipt, text),
                                    Err(_) => Decision::TextDenied,
                                },
                            )
                        }
                        IdentityEvent::Other => {
                            if let Some(reaction) = reaction.as_mut() {
                                reaction.observe_update(&update);
                            }
                            if let Some(send) = active_send.as_mut() {
                                send.update(&update, retired)?;
                            }
                            Ok(Decision::Noop)
                        }
                    }
                }
                ProjectedEvent::Reply(reply) => {
                    if let Some(reaction) = reaction.as_mut().filter(|r| r.matches(&reply)) {
                        reaction.reply(reply, enrolled);
                    } else if let Some(send) = active_send.as_mut() {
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
            Decision::Noop | Decision::TextDenied => {}
        }
        self.progress_verification()?;
        if let Some(ReactionStage::Finished(delivered)) = self.reaction.as_ref().map(|r| &r.stage) {
            self.finish_reaction(*delivered);
        }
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
