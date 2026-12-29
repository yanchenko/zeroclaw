//! Test-only compiler for a deliberately fabricated authorized group.
//! No production grant, durable state, queue, native runtime or transport.
use serde::{Deserialize, de::IgnoredAny};
use std::collections::HashSet;
use tdlib_native::{
    Int53, Int64,
    api::{
        functions::SendMessage,
        types::{
            FormattedText, InputMessageContent, InputPollOption, InputPollType, MessageSendOptions,
        },
    },
};
use zeroclaw_api::channel::{NativePollReadiness, PollRequest, PollVoteReply};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    OrdinaryPrivate,
    OrdinaryGroup,
    Unsupported,
}

/// Synthetic host-owned evidence. A future worker must project exact-client
/// GetMe/GetChat/GetBasicGroup or GetSupergroup/GetOption facts and explicit
/// scoped operator authorization. No model argument can create these facts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GroupFacts {
    pub alias: &'static str,
    pub chat: i64,
    pub self_user: i64,
    pub account_generation: u64,
    pub auth_epoch: u64,
    pub revision: u64,
    pub ready: bool,
    pub schema_matches: bool,
    pub explicit_fixture_group: bool,
    pub ordinary_member: bool,
    pub scope: Scope,
    pub basic_messages: bool,
    pub polls: bool,
    pub safe_chat: bool,
    pub max_answers: usize,
    pub expires_at: u64,
}
impl GroupFacts {
    fn permits(&self, alias: &str, chat: i64, now: u64) -> bool {
        self.ready
            && self.schema_matches
            && self.explicit_fixture_group
            && self.ordinary_member
            && self.basic_messages
            && self.polls
            && self.safe_chat
            && self.scope == Scope::OrdinaryGroup
            && !self.alias.is_empty()
            && self.alias == alias
            && self.chat == chat
            && self.chat < 0
            && Int53::new(self.chat).is_some()
            && self.self_user > 0
            && Int53::new(self.self_user).is_some()
            && self.account_generation != 0
            && self.auth_epoch != 0
            && self.revision != 0
            && self.max_answers >= 2
            && now < self.expires_at
    }
}

/// TDLib explicitly denies ordinary human private polls. Blocked, not
/// Unsupported which could allow a generic text fallback. Fixture only.
pub(super) fn owner_only_readiness() -> NativePollReadiness {
    NativePollReadiness::Blocked
}

/// Move-only synthetic permit from trusted fixture state, not PollRequest.
pub(super) struct FixturePermit(GroupFacts);
pub(super) fn fixture_permit(
    facts: &GroupFacts,
    host_alias: &str,
    host_chat: i64,
    now: u64,
) -> Result<FixturePermit> {
    if facts.permits(host_alias, host_chat, now) {
        Ok(FixturePermit(*facts))
    } else {
        Err("fixture poll authority denied")
    }
}
fn recheck(snapshot: GroupFacts, current: &GroupFacts, now: u64) -> Result<()> {
    if snapshot == *current && current.permits(snapshot.alias, snapshot.chat, now) {
        Ok(())
    } else {
        Err("fixture poll authority no longer current")
    }
}
fn plain(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.encode_utf16().count() <= max
}
fn formatted(text: String) -> Box<FormattedText> {
    Box::new(FormattedText::FormattedText {
        text,
        entities: vec![],
    })
}

pub(super) struct PreparedPoll {
    snapshot: GroupFacts,
    request: SendMessage,
}
impl PreparedPoll {
    /// Consume the prepared request under current synthetic authority.
    pub fn into_request(self, current: &GroupFacts, now: u64) -> Result<SendMessage> {
        recheck(self.snapshot, current, now)?;
        Ok(self.request)
    }
}

pub(super) fn compile(
    permit: FixturePermit,
    current: &GroupFacts,
    poll: &PollRequest,
    sending_id: i32,
    now: u64,
) -> Result<PreparedPoll> {
    compile_with_native_duration(permit, current, poll, sending_id, None, now)
}

/// PollRequest has no native duration. Do not infer one from a tool's
/// interactive/text fallback timeout. Reject explicit native duration until
/// the semantic contract supports it (not a new model argument).
pub(super) fn compile_with_native_duration(
    permit: FixturePermit,
    current: &GroupFacts,
    poll: &PollRequest,
    sending_id: i32,
    native_duration: Option<u32>,
    now: u64,
) -> Result<PreparedPoll> {
    let snapshot = permit.0;
    recheck(snapshot, current, now)?;
    let count = poll.options.len();
    let selectable =
        usize::try_from(poll.selectable_count).map_err(|_| "unsupported selectable count")?;
    if poll.recipient != snapshot.chat.to_string()
        || sending_id <= 0
        || native_duration.is_some()
        || poll.vote_reply != PollVoteReply::Ignore
        || !plain(&poll.question, 255)
        || !(2..=10.min(snapshot.max_answers)).contains(&count)
        || (selectable != 1 && selectable != count)
    {
        return Err("fixture unsupported poll");
    }
    let mut distinct = HashSet::new();
    if !poll
        .options
        .iter()
        .all(|text| plain(text, 100) && distinct.insert(text.trim()))
    {
        return Err("fixture unsupported poll option");
    }
    let zero = Int53::new(0).ok_or("fixture invalid zero")?;
    let request = SendMessage {
        chat_id: Int53::new(snapshot.chat).ok_or("fixture invalid group")?,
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
        input_message_content: Some(Box::new(InputMessageContent::InputMessagePoll {
            question: Some(formatted(poll.question.clone())),
            options: poll
                .options
                .iter()
                .map(|text| {
                    Some(Box::new(InputPollOption::InputPollOption {
                        text: Some(formatted(text.clone())),
                        media: None,
                    }))
                })
                .collect(),
            description: None,
            media: None,
            is_anonymous: true,
            allows_multiple_answers: selectable > 1,
            allows_revoting: false,
            members_only: false,
            country_codes: vec![],
            shuffle_options: false,
            hide_results_until_closes: false,
            r#type: Some(Box::new(InputPollType::InputPollTypeRegular {
                allow_adding_options: false,
            })),
            open_period: 0,
            close_date: 0,
            is_closed: false,
        })),
    };
    Ok(PreparedPoll { snapshot, request })
}

// Artificial receipt pair checks a messagePoll envelope and one successful
// correlation path. NOT PR15's pending reducer: no early update map, durable
// state, timers, queue, retry or native Pending. Real integration uses the
// existing PR15 owner and tdlib-native selective receive path, not this
// synthetic serde projection. No voter identities or poll question projected.
pub(super) struct FakeReceipt {
    snapshot: GroupFacts,
    client: i32,
    serial: u64,
    sending_id: i32,
}
impl FakeReceipt {
    pub fn fixture(facts: &GroupFacts, client: i32, serial: u64, sending_id: i32) -> Self {
        Self {
            snapshot: *facts,
            client,
            serial,
            sending_id,
        }
    }
}
#[derive(Deserialize)]
struct ReceiptMessage {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    chat_id: Int53,
    sender_id: SenderMeta,
    is_outgoing: bool,
    scheduling_state: Option<IgnoredAny>,
    sending_state: Option<SendingMeta>,
    content: ContentMeta,
}
#[derive(Deserialize)]
struct SenderMeta {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Int53,
}
#[derive(Deserialize)]
struct SendingMeta {
    #[serde(rename = "@type")]
    kind: String,
    sending_id: i32,
}
#[derive(Deserialize)]
struct ContentMeta {
    #[serde(rename = "@type")]
    kind: String,
    poll: PollMeta,
}
#[derive(Deserialize)]
struct PollMeta {
    id: Int64,
}
#[derive(Deserialize)]
struct LocalProjection {
    #[serde(rename = "@client_id")]
    client: i32,
    #[serde(rename = "@extra")]
    extra: String,
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    chat_id: Int53,
    sender_id: SenderMeta,
    is_outgoing: bool,
    scheduling_state: Option<IgnoredAny>,
    sending_state: Option<SendingMeta>,
    content: ContentMeta,
}
impl LocalProjection {
    fn into_message(self) -> ReceiptMessage {
        ReceiptMessage {
            kind: self.kind,
            id: self.id,
            chat_id: self.chat_id,
            sender_id: self.sender_id,
            is_outgoing: self.is_outgoing,
            scheduling_state: self.scheduling_state,
            sending_state: self.sending_state,
            content: self.content,
        }
    }
}
#[derive(Deserialize)]
struct TerminalProjection {
    #[serde(rename = "@client_id")]
    client: i32,
    #[serde(rename = "@type")]
    kind: String,
    old_message_id: Int53,
    message: ReceiptMessage,
}
fn outgoing(m: &ReceiptMessage, snapshot: GroupFacts) -> bool {
    m.kind == "message"
        && m.id.get() > 0
        && m.chat_id.get() == snapshot.chat
        && m.sender_id.kind == "messageSenderUser"
        && m.sender_id.user_id.get() == snapshot.self_user
        && m.is_outgoing
        && m.scheduling_state.is_none()
        && m.content.kind == "messagePoll"
        && m.content.poll.id.0 != 0
}

pub(super) struct LocalReceipt {
    expected: FakeReceipt,
    temporary_id: i64,
}
pub(super) fn bind_local(expected: FakeReceipt, wire: &str) -> Result<LocalReceipt> {
    let p: LocalProjection =
        serde_json::from_str(wire).map_err(|_| "fixture local response denied")?;
    if expected.client <= 0
        || expected.serial == 0
        || expected.sending_id <= 0
        || p.client != expected.client
        || p.extra != expected.serial.to_string()
    {
        return Err("fixture local response mismatch");
    }
    let message = p.into_message();
    if !outgoing(&message, expected.snapshot)
        || !message.sending_state.as_ref().is_some_and(|s| {
            s.kind == "messageSendingStatePending" && s.sending_id == expected.sending_id
        })
    {
        return Err("fixture local response mismatch");
    }
    Ok(LocalReceipt {
        expected,
        temporary_id: message.id.get(),
    })
}
impl LocalReceipt {
    pub fn delivered(&self) -> bool {
        false
    }
    /// Fixture only asserts successful terminal projection. Anything else is
    /// not success. Real ambiguity/failure/reordering belongs to PR15.
    pub fn finish(self, current: &GroupFacts, now: u64, wire: &str) -> Result<i64> {
        recheck(self.expected.snapshot, current, now)?;
        let p: TerminalProjection =
            serde_json::from_str(wire).map_err(|_| "fixture terminal denied")?;
        if p.kind != "updateMessageSendSucceeded"
            || p.client != self.expected.client
            || p.old_message_id.get() != self.temporary_id
            || !outgoing(&p.message, self.expected.snapshot)
            || p.message.id.get() == self.temporary_id
            || p.message.sending_state.is_some()
        {
            return Err("fixture terminal mismatch");
        }
        Ok(p.message.id.get())
    }
}
