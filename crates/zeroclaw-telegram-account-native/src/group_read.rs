//! Bounded, correlated group verification on the existing native receive owner.
//! The initial update retains only metadata. No group body is projected until
//! current membership and exact address evidence have been checked.
use super::{
    id,
    identity::UserMeta,
    selective::{GroupHeader, GroupTextBody, MessageMeta},
    submission::PreparedSend,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::VecDeque,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tdlib_native::{
    Int53,
    api::{
        functions::{
            GetBasicGroup, GetChat, GetChatMember, GetMe, GetMessage, GetSupergroup, GetUser,
        },
        types::{BasicGroup, Chat, ChatMember, Message, MessageSender, Supergroup, User},
    },
    native::{ClientId, Native, Pending, ProjectedReply, ProjectedUpdate},
};
use zeroclaw_channels::telegram_account::{
    AccountGroupAnchor, AccountGroupKind as GroupKind, AccountGroupTopic, ChatId,
    NativeIdentityEpoch, NativeTrustedGroupTicket, SelectiveTextReceipt, TelegramAccountChannel,
    TextUpdate,
};

fn unix_now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

#[derive(Deserialize)]
struct GroupChatMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    #[serde(rename = "type")]
    chat_type: GroupTypeMeta,
    has_protected_content: bool,
    message_auto_delete_time: i32,
    is_marked_as_spam: bool,
    block_list: Option<IgnoredAny>,
    business_bot_manage_bar: Option<IgnoredAny>,
    message_sender_id: Option<MemberId>,
    permissions: BasicPermissions,
}
#[derive(Deserialize)]
struct GroupTypeMeta {
    #[serde(rename = "@type")]
    kind: String,
    basic_group_id: Option<Int53>,
    supergroup_id: Option<Int53>,
    is_channel: Option<bool>,
}
#[derive(Deserialize)]
struct BasicPermissions {
    #[serde(rename = "@type")]
    kind: String,
    can_send_basic_messages: bool,
}
impl GroupChatMeta {
    fn validate(&self, anchor: AccountGroupAnchor, self_id: u64) -> Result<GroupKind> {
        ensure!(
            self.kind == "chat"
                && self.id.get() == anchor.target.chat_id().get()
                && !self.has_protected_content
                && self.message_auto_delete_time == 0
                && !self.is_marked_as_spam
                && self.block_list.is_none()
                && self.business_bot_manage_bar.is_none()
                && self.permissions.kind == "chatPermissions"
                && self.permissions.can_send_basic_messages
                && self
                    .message_sender_id
                    .as_ref()
                    .is_none_or(|member| member.is_user(self_id)),
            "group chat denied"
        );
        match (
            self.chat_type.kind.as_str(),
            self.chat_type.basic_group_id,
            self.chat_type.supergroup_id,
            self.chat_type.is_channel,
        ) {
            ("chatTypeBasicGroup", Some(id), None, None)
                if id.get() > 0 && anchor.target.topic().is_none() =>
            {
                Ok(GroupKind::Basic(u64::try_from(id.get())?))
            }
            ("chatTypeSupergroup", None, Some(id), Some(false)) if id.get() > 0 => {
                Ok(GroupKind::Super(u64::try_from(id.get())?))
            }
            _ => anyhow::bail!("ordinary group type denied"),
        }
    }
}

#[derive(Deserialize)]
struct BasicGroupMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    is_active: bool,
    upgraded_to_supergroup_id: Int53,
    status: MemberStatus,
}

#[derive(Deserialize)]
struct SuperGroupMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    is_channel: bool,
    is_forum: bool,
    is_direct_messages_group: bool,
    is_administered_direct_messages_group: bool,
    restriction_info: Option<IgnoredAny>,
    status: MemberStatus,
}

#[derive(Deserialize)]
struct MemberId {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Option<Int53>,
}
impl MemberId {
    fn is_user(&self, user_id: u64) -> bool {
        self.kind == "messageSenderUser"
            && id(user_id).ok().is_some_and(|id| self.user_id == Some(id))
    }
}
#[derive(Deserialize)]
struct MemberMeta {
    #[serde(rename = "@type")]
    kind: String,
    member_id: MemberId,
    status: MemberStatus,
}
#[derive(Deserialize)]
struct MemberStatus {
    #[serde(rename = "@type")]
    kind: String,
    is_member: Option<bool>,
    is_anonymous: Option<bool>,
    member_until_date: Option<i32>,
    rights: Option<AdminRights>,
    permissions: Option<BasicPermissions>,
}
#[derive(Deserialize)]
struct AdminRights {
    #[serde(rename = "@type")]
    kind: String,
    is_anonymous: bool,
}
impl MemberStatus {
    fn active(&self, now: u64) -> bool {
        match self.kind.as_str() {
            "chatMemberStatusCreator" => {
                self.is_member == Some(true) && self.is_anonymous == Some(false)
            }
            "chatMemberStatusAdministrator" => self.rights.as_ref().is_some_and(|rights| {
                rights.kind == "chatAdministratorRights" && !rights.is_anonymous
            }),
            "chatMemberStatusMember" => self.member_until_date.is_some_and(|until| {
                until == 0 || u64::try_from(until).is_ok_and(|until| until > now)
            }),
            "chatMemberStatusRestricted" => {
                self.is_member == Some(true)
                    && self
                        .permissions
                        .as_ref()
                        .is_some_and(|p| p.kind == "chatPermissions" && p.can_send_basic_messages)
            }
            _ => false,
        }
    }
}
impl MemberMeta {
    fn valid(&self, user_id: u64, now: u64) -> bool {
        self.kind == "chatMember" && self.member_id.is_user(user_id) && self.status.active(now)
    }
}

/// These are ordinary-account group object updates, unlike bot-only
/// updateChatMember. Retire only exact verified group identities.
pub(super) fn group_kind_update(
    update: &ProjectedUpdate<'_>,
) -> Result<Option<(GroupKind, Option<bool>, bool)>> {
    match update.kind() {
        "updateBasicGroup" => {
            #[derive(Deserialize)]
            struct Envelope {
                basic_group: BasicGroupMeta,
            }
            let meta = update.project::<Envelope>()?.basic_group;
            Ok(Some((
                GroupKind::Basic(u64::try_from(meta.id.get())?),
                None,
                !meta.is_active
                    || meta.upgraded_to_supergroup_id.get() != 0
                    || !meta.status.active(unix_now()?),
            )))
        }
        "updateSupergroup" => {
            #[derive(Deserialize)]
            struct Envelope {
                supergroup: SuperGroupMeta,
            }
            let meta = update.project::<Envelope>()?.supergroup;
            Ok(Some((
                GroupKind::Super(u64::try_from(meta.id.get())?),
                Some(meta.is_forum),
                meta.is_channel
                    || meta.is_direct_messages_group
                    || meta.is_administered_direct_messages_group
                    || meta.restriction_info.is_some()
                    || !meta.status.active(unix_now()?),
            )))
        }
        _ => Ok(None),
    }
}

enum Purpose {
    Incoming {
        ticket: Option<NativeTrustedGroupTicket>,
        header: GroupHeader,
    },
    Outgoing {
        submission: PreparedSend,
        epoch: NativeIdentityEpoch,
    },
}
#[derive(Clone, Copy)]
enum Step {
    Chat,
    Group(GroupKind),
    SelfUser,
    SenderUser,
    Reply(u64),
    SelfMember,
    SenderMember,
    Body,
    Ready,
}
enum Request {
    Chat(Pending<Chat>),
    Basic(Pending<BasicGroup>),
    Super(Pending<Supergroup>),
    Me(Pending<User>),
    Sender(Pending<User>),
    Reply(Pending<Message>),
    SelfMember(Pending<ChatMember>),
    SenderMember(Pending<ChatMember>),
    Body(Pending<Message>),
}
impl Request {
    fn matches(&self, reply: &ProjectedReply<'_>) -> bool {
        match self {
            Self::Chat(p) => reply.matches(p),
            Self::Basic(p) => reply.matches(p),
            Self::Super(p) => reply.matches(p),
            Self::Me(p) | Self::Sender(p) => reply.matches(p),
            Self::Reply(p) | Self::Body(p) => reply.matches(p),
            Self::SelfMember(p) | Self::SenderMember(p) => reply.matches(p),
        }
    }
    fn retire(self, native: &mut Native) {
        match self {
            Self::Chat(p) => native.retire(p),
            Self::Basic(p) => native.retire(p),
            Self::Super(p) => native.retire(p),
            Self::Me(p) | Self::Sender(p) => native.retire(p),
            Self::Reply(p) | Self::Body(p) => native.retire(p),
            Self::SelfMember(p) | Self::SenderMember(p) => native.retire(p),
        }
    }
}

pub(super) enum GroupReply {
    Progress,
    Text(Box<SelectiveTextReceipt>, TextUpdate),
}

pub(super) struct GroupRead {
    purpose: Purpose,
    anchor: AccountGroupAnchor,
    group_kind: Option<GroupKind>,
    // Metadata-only evidence for a group whose object ID has not yet been
    // resolved. Never identify groups by arithmetic on signed chat IDs.
    blocked_kinds: Vec<GroupKind>,
    step: Step,
    pending: Option<Request>,
    self_names: Vec<String>,
    reply_verified: bool,
    verified_at: Option<Instant>,
}
impl GroupRead {
    pub(super) fn incoming(ticket: NativeTrustedGroupTicket, header: GroupHeader) -> Self {
        Self {
            anchor: ticket.anchor(),
            purpose: Purpose::Incoming {
                ticket: Some(ticket),
                header,
            },
            group_kind: None,
            blocked_kinds: Vec::new(),
            step: Step::Chat,
            pending: None,
            self_names: Vec::new(),
            reply_verified: false,
            verified_at: None,
        }
    }
    pub(super) fn outgoing(submission: PreparedSend, epoch: NativeIdentityEpoch) -> Result<Self> {
        let anchor = submission
            .group_anchor()
            .ok_or_else(|| anyhow::Error::msg("group claim absent"))?;
        Ok(Self {
            anchor,
            purpose: Purpose::Outgoing { submission, epoch },
            group_kind: None,
            blocked_kinds: Vec::new(),
            step: Step::Chat,
            pending: None,
            self_names: Vec::new(),
            reply_verified: false,
            verified_at: None,
        })
    }
    pub(super) fn chat_id(&self) -> ChatId {
        self.anchor.target.chat_id()
    }
    pub(super) fn affected_by_group_update(
        &mut self,
        kind: GroupKind,
        forum: Option<bool>,
        denied: bool,
    ) -> bool {
        let restrictive = denied
            || forum.is_some_and(|forum| {
                matches!(
                    self.anchor.target.topic(),
                    Some(AccountGroupTopic::Forum(_))
                ) != forum
            });
        if !restrictive {
            return false;
        }
        if let Some(actual) = self.group_kind {
            return actual == kind;
        }
        // This candidate may have been queued before GetChat. Remember
        // exact restrictive object identities until the correlated response
        // identifies its group; other groups' restrictions do not revoke it.
        if !self.blocked_kinds.contains(&kind) {
            if self.blocked_kinds.len() == 64 {
                return true;
            }
            self.blocked_kinds.push(kind);
        }
        false
    }
    pub(super) fn message_id(&self) -> u64 {
        self.anchor.message_id
    }
    pub(super) fn current(&self) -> bool {
        match &self.purpose {
            Purpose::Incoming { ticket, .. } => ticket
                .as_ref()
                .is_some_and(NativeTrustedGroupTicket::current),
            Purpose::Outgoing { submission, .. } => !submission.cancelled_or_expired(),
        }
    }
    pub(super) fn ready(&self) -> bool {
        matches!(self.step, Step::Ready)
    }
    pub(super) fn matches(&self, reply: &ProjectedReply<'_>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.matches(reply))
    }
    pub(super) fn retire(
        mut self,
        native: &mut Native,
    ) -> Option<(PreparedSend, NativeIdentityEpoch)> {
        if let Some(pending) = self.pending.take() {
            pending.retire(native);
        }
        match self.purpose {
            Purpose::Incoming { .. } => None,
            Purpose::Outgoing { submission, epoch } => Some((submission, epoch)),
        }
    }
    pub(super) fn into_ready(
        self,
    ) -> Result<(
        PreparedSend,
        NativeIdentityEpoch,
        AccountGroupAnchor,
        Instant,
    )> {
        ensure!(self.ready(), "group send verification incomplete");
        let Purpose::Outgoing { submission, epoch } = self.purpose else {
            anyhow::bail!("group send claim absent");
        };
        Ok((
            submission,
            epoch,
            self.anchor,
            self.verified_at
                .ok_or_else(|| anyhow::Error::msg("group membership absent"))?,
        ))
    }
    pub(super) fn progress(
        &mut self,
        native: &mut Native,
        client: ClientId,
        self_id: u64,
    ) -> Result<()> {
        if self.pending.is_some() || self.ready() {
            return Ok(());
        }
        ensure!(self.current(), "group verification expired");
        let chat_id = Int53::new(self.chat_id().get())
            .ok_or_else(|| anyhow::Error::msg("invalid group chat"))?;
        let member = |user_id| -> Result<GetChatMember> {
            Ok(GetChatMember {
                chat_id,
                member_id: Some(Box::new(MessageSender::MessageSenderUser {
                    user_id: id(user_id)?,
                })),
            })
        };
        let message = |message_id| -> Result<GetMessage> {
            Ok(GetMessage {
                chat_id,
                message_id: id(message_id)?,
            })
        };
        self.pending = Some(match self.step {
            Step::Chat => Request::Chat(native.send(client, &GetChat { chat_id })?),
            Step::Group(GroupKind::Basic(group_id)) => Request::Basic(native.send(
                client,
                &GetBasicGroup {
                    basic_group_id: id(group_id)?,
                },
            )?),
            Step::Group(GroupKind::Super(group_id)) => Request::Super(native.send(
                client,
                &GetSupergroup {
                    supergroup_id: id(group_id)?,
                },
            )?),
            Step::SelfUser => Request::Me(native.send(client, &GetMe {})?),
            Step::SenderUser => Request::Sender(native.send(
                client,
                &GetUser {
                    user_id: id(self.anchor.sender_id)?,
                },
            )?),
            Step::Reply(id) => Request::Reply(native.send(client, &message(id)?)?),
            Step::SelfMember => Request::SelfMember(native.send(client, &member(self_id)?)?),
            Step::SenderMember => {
                Request::SenderMember(native.send(client, &member(self.anchor.sender_id)?)?)
            }
            Step::Body => Request::Body(native.send(client, &message(self.anchor.message_id)?)?),
            Step::Ready => return Ok(()),
        });
        Ok(())
    }
    pub(super) fn reply(
        &mut self,
        reply: ProjectedReply<'_>,
        channel: &TelegramAccountChannel,
        self_id: u64,
    ) -> Result<GroupReply> {
        ensure!(
            self.current() && self.matches(&reply),
            "group verification reply denied"
        );
        let request = self
            .pending
            .take()
            .ok_or_else(|| anyhow::Error::msg("group request absent"))?;
        let now = unix_now()?;
        self.step = match request {
            Request::Chat(pending) => {
                let meta: GroupChatMeta = reply.project(&pending)?;
                let kind = meta.validate(self.anchor, self_id)?;
                ensure!(
                    !self.blocked_kinds.contains(&kind),
                    "group changed while candidate was queued"
                );
                if let Purpose::Outgoing { submission, .. } = &self.purpose {
                    ensure!(
                        submission.group_kind() == Some(kind),
                        "group identity changed"
                    );
                }
                self.group_kind = Some(kind);
                Step::Group(kind)
            }
            Request::Basic(pending) => {
                let meta: BasicGroupMeta = reply.project(&pending)?;
                ensure!(
                    meta.kind == "basicGroup"
                        && self.group_kind == Some(GroupKind::Basic(u64::try_from(meta.id.get())?))
                        && meta.is_active
                        && meta.upgraded_to_supergroup_id.get() == 0
                        && meta.status.active(now),
                    "basic group membership denied"
                );
                Step::SelfUser
            }
            Request::Super(pending) => {
                let meta: SuperGroupMeta = reply.project(&pending)?;
                let topic_compatible = match self.anchor.target.topic() {
                    Some(AccountGroupTopic::Forum(_)) => meta.is_forum,
                    Some(AccountGroupTopic::Thread(_)) | None => !meta.is_forum,
                };
                ensure!(
                    meta.kind == "supergroup"
                        && self.group_kind == Some(GroupKind::Super(u64::try_from(meta.id.get())?))
                        && !meta.is_channel
                        && !meta.is_direct_messages_group
                        && !meta.is_administered_direct_messages_group
                        && meta.restriction_info.is_none()
                        && topic_compatible
                        && meta.status.active(now),
                    "supergroup membership denied"
                );
                Step::SelfUser
            }
            Request::Me(pending) => {
                let user: UserMeta = reply.project(&pending)?;
                user.check(self_id)?;
                self.self_names = user.active_names();
                Step::SenderUser
            }
            Request::Sender(pending) => {
                let user: UserMeta = reply.project(&pending)?;
                user.check(self.anchor.sender_id)?;
                match &self.purpose {
                    Purpose::Incoming { header, .. } => {
                        header.reply_to.map_or(Step::SelfMember, Step::Reply)
                    }
                    Purpose::Outgoing { .. } => Step::SelfMember,
                }
            }
            Request::Reply(pending) => {
                let Purpose::Incoming { header, .. } = &self.purpose else {
                    anyhow::bail!("unexpected group reply");
                };
                self.reply_verified = reply
                    .project::<_, MessageMeta>(&pending)
                    .ok()
                    .is_some_and(|message| header.verify_reply(message, self_id).is_ok());
                ensure!(
                    self.reply_verified || header.has_mention_candidate(),
                    "group reply not addressed"
                );
                Step::SelfMember
            }
            Request::SelfMember(pending) => {
                let member: MemberMeta = reply.project(&pending)?;
                ensure!(member.valid(self_id, now), "self group membership denied");
                self.verified_at = Some(Instant::now());
                Step::SenderMember
            }
            Request::SenderMember(pending) => {
                let member: MemberMeta = reply.project(&pending)?;
                ensure!(
                    member.valid(self.anchor.sender_id, now),
                    "sender group membership denied"
                );
                match &self.purpose {
                    Purpose::Incoming { .. } => Step::Body,
                    Purpose::Outgoing { .. } => Step::Ready,
                }
            }
            Request::Body(pending) => {
                let Purpose::Incoming { ticket, header } = &mut self.purpose else {
                    anyhow::bail!("unexpected group body");
                };
                let verified_at = self
                    .verified_at
                    .ok_or_else(|| anyhow::Error::msg("group membership absent"))?;
                let projection = reply
                    .project_guarded::<_, MessageMeta, _, GroupTextBody>(&pending, |meta| {
                        if !header.reread(meta, self_id, now) {
                            return None;
                        }
                        channel
                            .finish_native_group_verification(
                                ticket.take()?,
                                self.group_kind?,
                                verified_at,
                            )
                            .ok()
                    })?
                    .ok_or_else(|| anyhow::Error::msg("group message changed or authority lost"))?;
                let (receipt, body) = projection;
                receipt.check_projection_deadline()?;
                let text = header.clone().into_text(
                    body.into_text(),
                    &self.self_names,
                    self.reply_verified,
                )?;
                return Ok(GroupReply::Text(Box::new(receipt), text));
            }
        };
        Ok(GroupReply::Progress)
    }
}

const GROUP_QUEUE_CAPACITY: usize = 8;

/// Bounded FIFO of only pre-poll, move-only header tickets. A queued
/// GroupRead has no native request or body until it owns the receive lane.
#[derive(Default)]
pub(super) struct GroupQueue {
    pending: VecDeque<GroupRead>,
    // Any normal idle work earns one queued group turn. Taking that turn
    // resets the preference, so the next boundary offers ordinary work
    // first. This is scheduling only, never a grant or a new receive lane.
    ordinary_progress: bool,
}

fn dropped_group_candidate(reason: &'static str) {
    ::zeroclaw_log::record!(
        WARN,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(serde_json::json!({"reason": reason})),
        "Telegram Account group candidate not admitted"
    );
}

impl GroupQueue {
    pub(super) fn push(&mut self, candidate: GroupRead) {
        self.prune();
        if !candidate.current() {
            dropped_group_candidate("expired_or_revoked");
        } else if self.pending.len() >= GROUP_QUEUE_CAPACITY {
            dropped_group_candidate("queue_full");
        } else {
            self.pending.push_back(candidate);
        }
    }

    pub(super) fn prune(&mut self) {
        self.pending.retain(|candidate| {
            let current = candidate.current();
            if !current {
                dropped_group_candidate("expired_or_revoked");
            }
            current
        });
    }

    pub(super) fn note_ordinary_progress(&mut self) {
        self.ordinary_progress = true;
    }

    /// Called at a genuine idle boundary only when no send or group read
    /// owns the lane. Existing ordinary idle work must have progressed first.
    pub(super) fn pop_preferred(&mut self) -> Option<GroupRead> {
        if self.ordinary_progress {
            self.pop_current()
        } else {
            None
        }
    }

    /// Called after an idle opportunity for existing ordinary work, when
    /// there was none (or it earned the next group turn).
    pub(super) fn pop_current(&mut self) -> Option<GroupRead> {
        self.prune();
        let candidate = self.pending.pop_front();
        if candidate.is_some() {
            self.ordinary_progress = false;
        }
        candidate
    }

    pub(super) fn retire_where(&mut self, mut denied: impl FnMut(&mut GroupRead) -> bool) {
        self.pending.retain_mut(|candidate| {
            let removed = denied(candidate);
            if removed {
                dropped_group_candidate("revoked");
            }
            !removed
        });
    }

    pub(super) fn clear(&mut self) {
        self.retire_where(|_| true);
        self.ordinary_progress = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_member_reply_requires_exact_user_current_membership_and_nonanonymous_status() {
        let member = |status: serde_json::Value| {
            serde_json::from_value::<MemberMeta>(serde_json::json!({
                "@type":"chatMember","member_id":{"@type":"messageSenderUser","user_id":43},
                "status": status,
            }))
            .unwrap()
        };
        let valid =
            member(serde_json::json!({"@type":"chatMemberStatusMember","member_until_date":101}));
        assert!(valid.valid(43, 100));
        assert!(!valid.valid(43, 101));
        assert!(!valid.valid(44, 100));
        for status in [
            serde_json::json!({"@type":"chatMemberStatusLeft"}),
            serde_json::json!({"@type":"chatMemberStatusBanned","banned_until_date":0}),
            serde_json::json!({"@type":"chatMemberStatusCreator","is_member":true,"is_anonymous":true}),
            serde_json::json!({"@type":"chatMemberStatusCreator","is_member":false,"is_anonymous":false}),
            serde_json::json!({"@type":"chatMemberStatusRestricted","is_member":false,
                "permissions":{"@type":"chatPermissions","can_send_basic_messages":true}}),
        ] {
            assert!(!member(status).valid(43, 100));
        }
        let unknown: MemberMeta = serde_json::from_value(serde_json::json!({
            "@type":"chatMember","member_id":{"@type":"messageSenderChat","chat_id":-100123},
            "status":{"@type":"chatMemberStatusMember","member_until_date":0},
        }))
        .unwrap();
        assert!(!unknown.valid(43, 100));
    }
}

#[cfg(all(test, unix))]
mod correlated_tests {
    use super::*;
    use crate::test_support::{Actor, now};
    use zeroclaw_api::channel::Channel;
    use zeroclaw_config::schema::{Config, TelegramAccountConfig};

    // A test-only native ABI fixture, with no network, login or Telegram
    // dependency. It returns fixed wire shapes to the actual TDLib wrapper,
    // whose private ClientId/Pending/ProjectedReply ownership cannot otherwise
    // be constructed by this crate. It never implements admission logic.
    const FAKE_ABI: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static char pending[32768];
static char delivered[32768];
static int update_index;
static const char *first_update = $FIRST;
static const char *denied_update = $DENIED;
static const char *stale_update = $STALE;
static const char *actual_message = $MESSAGE;
int td_create_client_id(void) { return 1; }
const char *td_execute(const char *request) {
    if (strstr(request, "\"version\"")) return "{\"@type\":\"optionValueString\",\"value\":\"$VERSION\"}";
    if (strstr(request, "\"commit_hash\"")) return "{\"@type\":\"optionValueString\",\"value\":\"$COMMIT\"}";
    return "{\"@type\":\"ok\"}";
}
void td_send(int client, const char *request) {
    const char *body = NULL;
    char user[512];
    unsigned long long serial;
    const char *extra = strstr(request, "\"@extra\":\"");
    if (client != 1 || pending[0] || !extra || sscanf(extra + 10, "%llu", &serial) != 1) abort();
    if (strstr(request, "\"@type\":\"getChat\"")) {
        if (!strstr(request, "\"chat_id\":-100123")) abort();
        body = "{\"@type\":\"chat\",\"id\":-100123,\"type\":{\"@type\":\"chatTypeSupergroup\",\"supergroup_id\":123,\"is_channel\":false},\"has_protected_content\":false,\"message_auto_delete_time\":0,\"is_marked_as_spam\":false,\"permissions\":{\"@type\":\"chatPermissions\",\"can_send_basic_messages\":true}}";
    } else if (strstr(request, "\"@type\":\"getSupergroup\"")) {
        if (!strstr(request, "\"supergroup_id\":123")) abort();
        body = "{\"@type\":\"supergroup\",\"id\":123,\"is_channel\":false,\"is_forum\":true,\"is_direct_messages_group\":false,\"is_administered_direct_messages_group\":false,\"status\":{\"@type\":\"chatMemberStatusMember\",\"member_until_date\":0}}";
    } else if (strstr(request, "\"@type\":\"getMe\"")) {
        body = "{\"@type\":\"user\",\"id\":11,\"type\":{\"@type\":\"userTypeRegular\"},\"have_access\":true,\"is_support\":false,\"paid_message_star_count\":0,\"usernames\":{\"active_usernames\":[\"self\"]}}";
    } else if (strstr(request, "\"@type\":\"getUser\"")) {
        int sender = strstr(request, "\"user_id\":43") ? 43 : strstr(request, "\"user_id\":44") ? 44 : 0;
        if (!sender) abort();
        snprintf(user, sizeof user, "{\"@type\":\"user\",\"id\":%d,\"type\":{\"@type\":\"userTypeRegular\"},\"have_access\":true,\"is_support\":false,\"paid_message_star_count\":0}", sender);
        body = user;
    } else if (strstr(request, "\"@type\":\"getChatMember\"")) {
        if (!strstr(request, "\"chat_id\":-100123")) abort();
        if (strstr(request, "\"user_id\":11")) {
            body = "{\"@type\":\"chatMember\",\"member_id\":{\"@type\":\"messageSenderUser\",\"user_id\":11},\"status\":{\"@type\":\"chatMemberStatusMember\",\"member_until_date\":0}}";
        } else if (strstr(request, "\"user_id\":43")) {
            body = "{\"@type\":\"chatMember\",\"member_id\":{\"@type\":\"messageSenderUser\",\"user_id\":43},\"status\":{\"@type\":\"chatMemberStatusMember\",\"member_until_date\":0}}";
        } else if (strstr(request, "\"user_id\":44")) {
            body = "{\"@type\":\"chatMember\",\"member_id\":{\"@type\":\"messageSenderUser\",\"user_id\":44},\"status\":{\"@type\":\"chatMemberStatusBanned\",\"banned_until_date\":0}}";
        }
    } else if (strstr(request, "\"@type\":\"getMessage\"")) {
        // A denied member must never cause a reread, even though its
        // initially projected text field has an invalid body type.
        if (!strstr(request, "\"chat_id\":-100123") || !strstr(request, "\"message_id\":7")) abort();
        body = actual_message;
    }
    if (!body) abort();
    int size = snprintf(pending, sizeof pending, "%.*s,\"@client_id\":1,\"@extra\":\"%llu\"}",
        (int)strlen(body) - 1, body, serial);
    if (size < 0 || size >= (int)sizeof pending) abort();
}
const char *td_receive(double timeout) {
    (void)timeout;
    if (update_index == 0) { update_index++; return first_update; }
    // Two addressed updates arrive while the first group candidate has an
    // outstanding correlated GetChat request, before its reply is delivered.
    if (pending[0] && update_index == 1) { update_index++; return denied_update; }
    if (pending[0] && update_index == 2) { update_index++; return stale_update; }
    if (pending[0]) {
        strcpy(delivered, pending);
        pending[0] = 0;
        return delivered;
    }
    return NULL;
}
"#;

    fn fixture_native(dir: &std::path::Path) -> Native {
        let mut first = crate::selective::raw_fixture(now());
        first["@client_id"] = 1.into();
        let message = &mut first["message"];
        message["chat_id"] = (-100123i64).into();
        message["sender_id"]["user_id"] = 43.into();
        message["contains_unread_mention"] = true.into();
        message["topic_id"] = serde_json::json!({"@type":"messageTopicForum","forum_topic_id":42});
        message["content"]["text"] = serde_json::json!({
            "@type":"formattedText","text":"@self hello",
            "entities":[{"@type":"textEntity","offset":0,"length":5,"type":{"@type":"textEntityTypeMention"}}]
        });
        let message = first["message"].clone();
        let mut denied = first.clone();
        denied["message"]["id"] = 8.into();
        denied["message"]["sender_id"]["user_id"] = 44.into();
        // Metadata-only capture must handle this without constructing a
        // String; membership denial means no content reread or dispatch.
        denied["message"]["content"]["text"]["text"] = serde_json::json!({"poison":true});
        let mut stale = first.clone();
        stale["message"]["id"] = 9.into();
        stale["message"]["content"]["text"]["text"] = serde_json::json!({"poison":true});
        let literal =
            |value: &serde_json::Value| serde_json::to_string(&value.to_string()).unwrap();
        let source = FAKE_ABI
            .replace("$FIRST", &literal(&first))
            .replace("$DENIED", &literal(&denied))
            .replace("$STALE", &literal(&stale))
            .replace("$MESSAGE", &literal(&message))
            .replace("$VERSION", tdlib_native::TD_VERSION)
            .replace("$COMMIT", tdlib_native::TD_COMMIT);
        let c = dir.join("group_fixture.c");
        let library = dir.join("group_fixture.so");
        std::fs::write(&c, source).unwrap();
        // The test compiles its own fixed ABI stub in hosted CI, not on
        // the user's machine and never against an external/real TDLib.
        let mut cc = std::process::Command::new("cc");
        if cfg!(target_os = "macos") {
            cc.arg("-dynamiclib");
        } else {
            cc.arg("-shared");
        }
        let output = cc
            .arg("-fPIC")
            .arg(&c)
            .arg("-o")
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture C compile: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        // SAFETY: the local library was just built from the fixed test-only
        // source supplied above and exposes exactly the trusted test ABI.
        unsafe { Native::load(&library) }.unwrap()
    }

    #[tokio::test]
    async fn correlated_group_read_admits_addressed_member_and_never_rereads_denied_body() {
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
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (result, mut queue) = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let dir = tempfile::tempdir().unwrap();
                let mut native = fixture_native(dir.path());
                let client = native.create_client().unwrap();
                let capture = |native: &mut Native, expected_id, expected_sender| {
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    let (ticket, header) = native
                        .receive_projected(0, |event| {
                            let tdlib_native::native::ProjectedEvent::Update {
                                client: actual,
                                update,
                            } = event
                            else {
                                panic!("expected group update");
                            };
                            assert!(actual == client);
                            let header = GroupHeader::candidate(&update, 11, now()).unwrap();
                            assert_eq!(header.anchor.sender_id, expected_sender);
                            assert_eq!(header.anchor.message_id, expected_id);
                            let ticket = channel
                                .begin_native_group_verification(window, header.anchor)
                                .unwrap();
                            Ok((ticket, header))
                        })
                        .unwrap()
                        .unwrap();
                    GroupRead::incoming(ticket, header)
                };

                let mut first = capture(&mut native, 7, 43);
                first.progress(&mut native, client, 11).unwrap();
                let mut queue = GroupQueue::default();
                queue.push(capture(&mut native, 8, 44));
                queue.push(capture(&mut native, 9, 43));

                let mut accepted = None;
                let mut first = Some(first);
                for expected_sender in [43, 44] {
                    let mut read = if expected_sender == 43 {
                        first.take().unwrap()
                    } else {
                        // Only after the first group lane has completed.
                        queue.pop_current().unwrap()
                    };
                    let mut completed = false;
                    for _ in 0..12 {
                        read.progress(&mut native, client, 11).unwrap();
                        let observed = native
                            .receive_projected(0, |event| {
                                let tdlib_native::native::ProjectedEvent::Reply(reply) = event
                                else {
                                    panic!("expected exact correlated group reply");
                                };
                                assert!(read.matches(&reply));
                                Ok(read.reply(reply, &channel, 11))
                            })
                            .unwrap()
                            .unwrap();
                        match observed {
                            Ok(GroupReply::Progress) => {}
                            Ok(GroupReply::Text(receipt, text)) => {
                                assert_eq!(expected_sender, 43);
                                assert_eq!(text.body, "@self hello");
                                accepted = Some((receipt, text));
                                completed = true;
                                break;
                            }
                            Err(error) => {
                                assert_eq!(expected_sender, 44);
                                assert_eq!(error.to_string(), "sender group membership denied");
                                completed = true;
                                break;
                            }
                        }
                    }
                    assert!(completed);
                    assert!(read.retire(&mut native).is_none());
                }
                assert!(native.receive_projected(0, |_| Ok(())).unwrap().is_none());
                (accepted.unwrap(), queue)
            }
        })
        .join()
        .unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let listener_channel = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(tx).await });
        channel
            .submit_selective_text(*result.0, result.1)
            .await
            .unwrap();
        let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.reply_target, "-100123:42");
        assert_eq!(message.platform_sender_id.as_deref(), Some("43"));
        assert!(channel.admit_inbound(&message).await.unwrap());
        // The third rapid update was queued before this configuration
        // revision changed. Removing and restoring the identical scope
        // must not rejuvenate its original receive ticket.
        let live = actor.live_tts.as_ref().unwrap();
        let original = live.handle().snapshot();
        let mut removed = original.clone();
        removed
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .trusted_groups
            .clear();
        live.publish(live.next_revision().unwrap(), removed)
            .unwrap();
        live.publish(live.next_revision().unwrap(), original)
            .unwrap();
        assert!(queue.pop_current().is_none());
        assert!(rx.try_recv().is_err());
        assert!(actor.outbound.try_recv().is_err());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }
}
