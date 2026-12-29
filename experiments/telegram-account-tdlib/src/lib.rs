//! Offline consumer of the exact generated official TDLib schema.
//!
//! These reducers operate on synthetic materialized typed fixtures. They must
//! not be wired to Native::receive for live account data: the wrapper needs
//! selective metadata projection before content materialization. An actual
//! transport must own exact client/receipt and receive-time authority.
use anyhow::{Result, anyhow, ensure};
use std::collections::BTreeMap;
use tdlib_native::{
    Int53, Int64,
    api::{
        functions::SendMessage,
        types::{
            AuthorizationState, Chat, ChatPermissions, ChatType, FormattedText,
            InputMessageContent, LinkPreviewOptions, Message, MessageContent, MessageSendOptions,
            MessageSender, MessageSendingState, Update, User, UserType,
        },
    },
};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, ClaimedOutboundText, MAX_ACCOUNT_EVENT_AGE_SECS, MAX_ACCOUNT_TEXT_BYTES,
    SubmissionOutcome, TextUpdate, VerifiedIdentity,
};

fn id(value: u64) -> Result<Int53> {
    let value = i64::try_from(value)?;
    ensure!(value > 0, "invalid positive TDLib ID");
    Int53::new(value).ok_or_else(|| anyhow!("TDLib ID out of range"))
}

/// Stateless projection of enrollment configuration (the actual Channel worker
/// remains sole owner of current authorization, grants and durable admission).
pub struct OwnerProjection {
    enrolled: AccountEnrollment,
}
impl OwnerProjection {
    pub fn new(enrolled: AccountEnrollment) -> Result<Self> {
        ensure!(
            enrolled.account_generation != 0 && enrolled.self_id != enrolled.owner_id,
            "invalid account enrollment"
        );
        id(enrolled.self_id)?;
        id(enrolled.owner_id)?;
        id(enrolled.owner_chat_id)?;
        Ok(Self { enrolled })
    }
    /// A real adapter must additionally consume exact same-client one-use
    /// getMe/getUser/getChat receipts and current Ready epoch. This function
    /// does not itself verify the origin of a synthetic generated object.
    pub fn identity(
        &self,
        auth: &AuthorizationState,
        me: &User,
        owner: &User,
        chat: &Chat,
    ) -> Result<VerifiedIdentity> {
        ensure!(
            matches!(auth, AuthorizationState::AuthorizationStateReady),
            "account not Ready"
        );
        fn ordinary(user: &User, expected: Int53) -> bool {
            let User::User {
                id,
                r#type,
                have_access,
                restriction_info,
                paid_message_star_count,
                is_support,
                ..
            } = user;
            *id == expected
                && *have_access
                && !is_support
                && restriction_info.is_none()
                && paid_message_star_count.get() == 0
                && matches!(r#type.as_deref(), Some(UserType::UserTypeRegular))
        }
        ensure!(
            ordinary(me, id(self.enrolled.self_id)?)
                && ordinary(owner, id(self.enrolled.owner_id)?),
            "account user denied"
        );
        let expected_owner = id(self.enrolled.owner_id)?;
        let Chat::Chat {
            id: chat_id,
            r#type,
            has_protected_content,
            message_auto_delete_time,
            block_list,
            permissions,
            business_bot_manage_bar,
            ..
        } = chat;
        ensure!(
            *chat_id == id(self.enrolled.owner_chat_id)?
                && matches!(r#type.as_deref(),Some(ChatType::ChatTypePrivate{user_id}) if *user_id==expected_owner)
                && !has_protected_content
                && *message_auto_delete_time == 0
                && block_list.is_none()
                && business_bot_manage_bar.is_none()
                && matches!(
                    permissions.as_deref(),
                    Some(ChatPermissions::ChatPermissions {
                        can_send_basic_messages: true,
                        ..
                    })
                ),
            "account private chat denied"
        );
        Ok(VerifiedIdentity {
            self_id: self.enrolled.self_id,
            owner_id: self.enrolled.owner_id,
            owner_chat_id: self.enrolled.owner_chat_id,
            ordinary_private: true,
        })
    }

    /// Only ordinary newMessage text, no history, edits, media, bots,
    /// ephemeral, suggested/paid, forwarded/imported or protected content.
    /// Current account capture and durable receipt are checked again by
    /// TelegramAccountChannel::submit_text; that token is not created here.
    pub fn text(&self, update: Update, now_secs: u64) -> Result<TextUpdate> {
        let Update::UpdateNewMessage {
            message: Some(message),
        } = update
        else {
            return Err(anyhow!("account update unsupported"));
        };
        let Message::Message {
            id: message_id,
            sender_id,
            receiver_id,
            chat_id,
            sending_state,
            scheduling_state,
            is_outgoing,
            is_from_offline,
            can_be_saved,
            has_timestamped_media,
            is_channel_post,
            is_paid_star_suggested_post,
            is_paid_gram_suggested_post,
            date,
            edit_date,
            forward_info,
            import_info,
            suggested_post_info,
            reply_to,
            topic_id,
            self_destruct_type,
            self_destruct_in,
            auto_delete_in,
            via_bot_user_id,
            guest_bot_caller_id,
            sender_business_bot_user_id,
            paid_message_star_count,
            media_album_id,
            restriction_info,
            content,
            ephemeral_content,
            reply_markup,
            ephemeral_message_id,
            ..
        } = *message;
        let owner = id(self.enrolled.owner_id)?;
        ensure!(
            chat_id == id(self.enrolled.owner_chat_id)?
                && matches!(sender_id.as_deref(),Some(MessageSender::MessageSenderUser{user_id}) if *user_id==owner),
            "account wrong peer"
        );
        ensure!(
            message_id.get() > 0
                && date > 0
                && edit_date == 0
                && receiver_id.is_none()
                && sending_state.is_none()
                && scheduling_state.is_none()
                && !is_outgoing
                && !is_from_offline
                && can_be_saved
                && !has_timestamped_media
                && !is_channel_post
                && !is_paid_star_suggested_post
                && !is_paid_gram_suggested_post
                && forward_info.is_none()
                && import_info.is_none()
                && suggested_post_info.is_none()
                && reply_to.is_none()
                && topic_id.is_none()
                && self_destruct_type.is_none()
                && self_destruct_in == 0.0
                && auto_delete_in == 0.0
                && via_bot_user_id.get() == 0
                && guest_bot_caller_id.is_none()
                && sender_business_bot_user_id.get() == 0
                && paid_message_star_count.get() == 0
                && media_album_id.0 == 0
                && restriction_info.is_none()
                && ephemeral_content.is_none()
                && reply_markup.is_none()
                && ephemeral_message_id == 0,
            "account message metadata denied"
        );
        let sent_at_secs = u64::try_from(date)?;
        ensure!(
            sent_at_secs <= now_secs && now_secs - sent_at_secs <= MAX_ACCOUNT_EVENT_AGE_SECS,
            "account message stale"
        );
        let Some(content) = content else {
            return Err(anyhow!("account content absent"));
        };
        let MessageContent::MessageText {
            text: Some(text),
            link_preview: None,
            link_preview_options: None,
        } = *content
        else {
            return Err(anyhow!("account text content unsupported"));
        };
        let FormattedText::FormattedText {
            text: body,
            entities,
        } = *text;
        ensure!(
            entities.is_empty() && !body.trim().is_empty() && body.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account plain text denied"
        );
        Ok(TextUpdate {
            chat_id: self.enrolled.owner_chat_id,
            sender_id: self.enrolled.owner_id,
            message_id: u64::try_from(message_id.get())?,
            sent_at_secs,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Terminal {
    Success(i64),
    Rejected,
    Unknown,
}
impl From<Terminal> for SubmissionOutcome {
    fn from(value: Terminal) -> Self {
        match value {
            Terminal::Success(_) => Self::Delivered,
            Terminal::Rejected => Self::Rejected,
            Terminal::Unknown => Self::Unknown,
        }
    }
}
const EARLY_CAPACITY: usize = 8;

/// Move-only one native submission attempt. The actual native owner must
/// submit the generated request exactly once and route only same-client
/// correlated local response/updates into this reducer. A deadline, revocation
/// or ambiguous failure completes Unknown, never initiates another request.
pub struct PreparedSend {
    owner: AccountEnrollment,
    claim: ClaimedOutboundText,
    request: Option<SendMessage>,
    sending_id: i32,
    temp_id: Option<i64>,
    early: BTreeMap<i64, Terminal>,
    outcome: Option<SubmissionOutcome>,
}
impl PreparedSend {
    pub fn new(
        owner: AccountEnrollment,
        mut claim: ClaimedOutboundText,
        sending_id: i32,
    ) -> Result<Self> {
        OwnerProjection::new(owner)?;
        ensure!(
            claim.chat_id == owner.owner_chat_id
                && sending_id > 0
                && !claim.text.trim().is_empty()
                && claim.text.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account claimed send denied"
        );
        let zero = Int53::new(0).ok_or_else(|| anyhow!("invalid zero TDLib ID"))?;
        let request = SendMessage {
            chat_id: id(owner.owner_chat_id)?,
            topic_id: None,
            reply_to: None,
            options: Some(Box::new(MessageSendOptions::MessageSendOptions {
                suggested_post_info: None,
                disable_notification: false,
                from_background: false,
                protect_content: false,
                allow_paid_broadcast: false,
                paid_message_star_count: zero,
                update_order_of_installed_sticker_sets: false,
                scheduling_state: None,
                effect_id: Int64(0),
                sending_id,
                only_preview: false,
            })),
            reply_markup: None,
            input_message_content: Some(Box::new(InputMessageContent::InputMessageText {
                text: Some(Box::new(FormattedText::FormattedText {
                    text: std::mem::take(&mut claim.text),
                    entities: vec![],
                })),
                link_preview_options: Some(Box::new(LinkPreviewOptions::LinkPreviewOptions {
                    is_disabled: true,
                    url: String::new(),
                    force_small_media: false,
                    force_large_media: false,
                    show_above_text: false,
                })),
                clear_draft: false,
            })),
        };
        Ok(Self {
            owner,
            claim,
            request: Some(request),
            sending_id,
            temp_id: None,
            early: BTreeMap::new(),
            outcome: None,
        })
    }
    pub fn take_request(&mut self) -> Option<SendMessage> {
        if self.outcome.is_some() {
            None
        } else {
            self.request.take()
        }
    }
    fn matching_outgoing(&self, message: &Message) -> bool {
        let Message::Message {
            id: message_id,
            chat_id,
            sender_id,
            is_outgoing,
            scheduling_state,
            ..
        } = message;
        message_id.get() > 0
            && Some(*chat_id) == id(self.owner.owner_chat_id).ok()
            && matches!(sender_id.as_deref(),Some(MessageSender::MessageSenderUser{user_id}) if Some(*user_id)==id(self.owner.self_id).ok())
            && *is_outgoing
            && scheduling_state.is_none()
    }
    /// Both request receipt and local pending sending_id must match. Local
    /// pending/quick acknowledgement is never server success.
    pub fn bind_local(&mut self, message: Message) -> Result<()> {
        ensure!(
            self.request.is_none() && self.temp_id.is_none() && self.outcome.is_none(),
            "account local response state denied"
        );
        let Message::Message {
            id: message_id,
            sending_state,
            ..
        } = &message;
        if !self.matching_outgoing(&message)
            || !matches!(sending_state.as_deref(),Some(MessageSendingState::MessageSendingStatePending{sending_id}) if *sending_id==self.sending_id)
        {
            self.unknown();
            return Err(anyhow!("account local pending response denied"));
        }
        let temp = message_id.get();
        self.temp_id = Some(temp);
        if let Some(terminal) = self.early.remove(&temp) {
            self.outcome = Some(terminal.into());
        }
        self.early.clear();
        Ok(())
    }
    fn unknown(&mut self) {
        if self.outcome.is_none() {
            self.outcome = Some(SubmissionOutcome::Unknown);
        }
        self.early.clear();
    }
    fn observe_terminal(&mut self, old: i64, terminal: Terminal) {
        if old <= 0 || self.outcome.is_some() {
            return;
        }
        if let Some(temp) = self.temp_id {
            if old == temp {
                self.outcome = Some(terminal.into());
            }
            return;
        }
        // A bounded early map stores only normalized identifiers and verdicts,
        // not raw messages. Contradictory early results fail closed.
        if let Some(previous) = self.early.get_mut(&old) {
            if *previous != terminal {
                *previous = Terminal::Unknown;
            }
        } else if self.early.len() >= EARLY_CAPACITY {
            self.unknown();
        } else {
            self.early.insert(old, terminal);
        }
    }
    /// Called only with an observed update from this exact native client.
    /// Wrong peer/temp updates do not settle. Once terminal, later events do
    /// not change the verdict. The native worker owns deadlines and no retry.
    pub fn observe(&mut self, update: Update) {
        if self.request.is_some() || self.outcome.is_some() {
            return;
        }
        match update {
            Update::UpdateMessageSendSucceeded {
                message: Some(message),
                old_message_id,
            } => {
                let Message::Message {
                    id: final_id,
                    chat_id,
                    sending_state,
                    ..
                } = message.as_ref();
                if chat_id.get() != i64::try_from(self.owner.owner_chat_id).unwrap_or(0) {
                    return;
                }
                let terminal = if self.matching_outgoing(&message)
                    && sending_state.is_none()
                    && final_id.get() != old_message_id.get()
                {
                    Terminal::Success(final_id.get())
                } else {
                    Terminal::Unknown
                };
                self.observe_terminal(old_message_id.get(), terminal);
            }
            Update::UpdateMessageSendFailed {
                message: Some(message),
                old_message_id,
                error,
            } => {
                let Message::Message {
                    chat_id,
                    sending_state,
                    ..
                } = message.as_ref();
                if chat_id.get() != i64::try_from(self.owner.owner_chat_id).unwrap_or(0) {
                    return;
                }
                if self.matching_outgoing(&message)
                    && error.is_some()
                    && matches!(
                        sending_state.as_deref(),
                        Some(MessageSendingState::MessageSendingStateFailed { error: Some(_), .. })
                    )
                {
                    self.observe_terminal(old_message_id.get(), Terminal::Rejected);
                }
            }
            Update::UpdateDeleteMessages {
                chat_id,
                message_ids,
                ..
            } => {
                if chat_id.get() != i64::try_from(self.owner.owner_chat_id).unwrap_or(0) {
                    return;
                }
                if message_ids.len() > 64 {
                    self.unknown();
                    return;
                }
                for old in message_ids {
                    self.observe_terminal(old.get(), Terminal::Unknown);
                }
            }
            // Quick acknowledgement, unrelated/malformed frames, ordinary
            // updates: not terminal delivery proof. Timeout stays Unknown.
            _ => {}
        }
    }
    pub fn outcome(&self) -> Option<SubmissionOutcome> {
        self.outcome
    }
    pub fn complete(self) {
        self.claim
            .complete(self.outcome.unwrap_or(SubmissionOutcome::Unknown));
    }
}
