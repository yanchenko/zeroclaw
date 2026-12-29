//! One separately owned native receive loop, without loading/authentication.
use super::{
    capture_projected_text, id,
    identity::{
        ChatMeta, UserMeta,
        updates::{IdentityEvent, classify},
    },
};
use anyhow::{Result, anyhow, ensure};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tdlib_native::{
    api::{
        functions::{GetChat, GetMe, GetUser},
        types::{Chat, User},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent, ProjectedReply},
};
use tokio::runtime::Handle;
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, IdentityTicket, NativeIdentityEpoch, SelectiveReceiveWindow,
    SelectiveTextReceipt, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};

const IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
const RECEIVE_TIMEOUT_MS: u16 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Idle,
    Progress,
    IdentityVerified,
    IdentityRevoked,
    Closed,
    TextDenied,
    TextSubmitted,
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
        // The old, pinned reply API consumes the key. Never take a pending
        // from its slot unless exact client+serial correlation succeeds.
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
                    .project::<_, UserMeta>(pending)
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
                    .project::<_, UserMeta>(pending)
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
                    .project::<_, ChatMeta>(pending)
                    .is_ok_and(|meta| meta.check(enrollment).is_ok());
            return self.chat_ok;
        }
        // No unrelated reply is evidence for this verification.
        true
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
}
impl NativeOwner {
    pub fn new(
        native: Native,
        client: ClientId,
        channel: Arc<TelegramAccountChannel>,
        enrollment: AccountEnrollment,
        runtime: Handle,
    ) -> Result<Self> {
        ensure!(
            Handle::try_current().is_err(),
            "account native owner requires dedicated thread"
        );
        ensure!(
            native.client_count() == 1,
            "account native owner requires one client"
        );
        super::OwnerProjection::new(enrollment)?;
        runtime.block_on(channel.check_transport_enrollment(enrollment))?;
        runtime.block_on(channel.invalidate_identity())?;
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
        })
    }

    fn revoke(&mut self) -> Result<()> {
        self.verified = None;
        if let Some(verification) = self.verification.take() {
            verification.retire(&mut self.native);
        }
        if let Err(error) = self.runtime.block_on(self.channel.invalidate_identity()) {
            self.channel.seal_native_transport();
            return Err(error);
        }
        Ok(())
    }

    fn begin_verification(&mut self) -> Result<()> {
        self.revoke()?;
        let ticket = self.runtime.block_on(self.channel.begin_authorization())?;
        let deadline = Instant::now()
            .checked_add(IDENTITY_TIMEOUT)
            .ok_or_else(|| anyhow!("account identity deadline overflow"))?;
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
                .ok_or_else(|| anyhow!("account verification absent"))?;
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

    /// One bounded receive. No retry, replay, auto-grant or native message send.
    /// Only read-only identity queries are submitted on a fresh Ready transition.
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
        let window = self
            .verified
            .and_then(|identity| self.channel.begin_selective_receive_for(identity).ok());
        let client = self.client;
        let enrollment = self.enrollment;
        let channel = &self.channel;
        let verified = self.verified.is_some();
        let verification = &mut self.verification;
        let decision = self.native.receive_projected(
            RECEIVE_TIMEOUT_MS,
            |event| -> std::result::Result<Decision, Error> {
                match event {
                    ProjectedEvent::Update {
                        client: actual,
                        update,
                    } if actual == client => {
                        match classify(&update, enrollment)? {
                            IdentityEvent::Ready => Ok(Decision::Ready),
                            IdentityEvent::AuthLost => Ok(Decision::AuthLost),
                            IdentityEvent::Closed => Ok(Decision::Closed),
                            IdentityEvent::Revoke => Ok(Decision::Revoke),
                            IdentityEvent::Unchanged => Ok(Decision::Noop),
                            IdentityEvent::Other
                                if verified && update.kind() == "updateNewMessage" =>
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
                            IdentityEvent::Other => Ok(Decision::Noop),
                        }
                    }
                    ProjectedEvent::Reply(reply) => {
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
        let decision = match decision {
            Ok(Some(decision)) => decision,
            Ok(None) => return Ok(PollOutcome::Idle),
            Err(error) => {
                self.revoke()?;
                return Err(error.into());
            }
        };
        match decision {
            Decision::Noop => Ok(PollOutcome::Progress),
            Decision::TextDenied => Ok(PollOutcome::TextDenied),
            Decision::Ready => {
                if !self.ready_latched {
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
                    .ok_or_else(|| anyhow!("identity verification absent"))?;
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
}
impl Drop for NativeOwner {
    fn drop(&mut self) {
        // Dropping an owner never leaves actor authority active. Native
        // close/shutdown remains a distinct host lifecycle obligation.
        self.channel.seal_native_transport();
    }
}
