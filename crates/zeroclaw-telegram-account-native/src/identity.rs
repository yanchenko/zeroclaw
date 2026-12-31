//! Narrow shared identity metadata. No display names, phones, history, draft or body.
use super::id;
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
use tdlib_native::Int53;
use zeroclaw_channels::telegram_account::AccountEnrollment;

#[derive(Deserialize)]
pub(super) struct UserMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    #[serde(rename = "type")]
    user_type: Tag,
    have_access: bool,
    is_support: bool,
    restriction_info: Option<IgnoredAny>,
    paid_message_star_count: Int53,
    usernames: Option<ActiveUsernames>,
}
#[derive(Deserialize)]
struct ActiveUsernames {
    active_usernames: Vec<String>,
}
#[derive(Deserialize)]
struct Tag {
    #[serde(rename = "@type")]
    kind: String,
}
#[derive(Deserialize)]
pub(super) struct ChatMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    #[serde(rename = "type")]
    chat_type: PrivateTag,
    has_protected_content: bool,
    message_auto_delete_time: i32,
    block_list: Option<IgnoredAny>,
    business_bot_manage_bar: Option<IgnoredAny>,
    permissions: PermissionMeta,
}
#[derive(Deserialize)]
struct PrivateTag {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Int53,
}
#[derive(Deserialize)]
struct PermissionMeta {
    #[serde(rename = "@type")]
    kind: String,
    can_send_basic_messages: bool,
    can_send_documents: Option<bool>,
    can_send_voice_notes: Option<bool>,
    can_send_other_messages: Option<bool>,
}
#[derive(Deserialize)]
pub(super) struct VoicePrivacyMeta {
    #[serde(rename = "@type")]
    kind: String,
    has_restricted_voice_and_video_note_messages: Option<bool>,
}
impl VoicePrivacyMeta {
    pub(super) fn restriction(&self) -> Option<bool> {
        (self.kind == "userFullInfo")
            .then_some(self.has_restricted_voice_and_video_note_messages)
            .flatten()
    }
}
impl UserMeta {
    pub(super) fn active_names(&self) -> Vec<String> {
        self.usernames.as_ref().map_or_else(Vec::new, |names| {
            names
                .active_usernames
                .iter()
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 32
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
                .take(16)
                .cloned()
                .collect()
        })
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn regular_id(&self) -> Result<u64> {
        let id = u64::try_from(self.id.get())?;
        self.check(id)?;
        Ok(id)
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn has_active_username(&self, username: &str) -> bool {
        self.usernames.as_ref().is_some_and(|names| {
            names
                .active_usernames
                .iter()
                .any(|value| value.eq_ignore_ascii_case(username))
        })
    }

    pub(super) fn check(&self, expected: u64) -> Result<()> {
        ensure!(
            self.kind == "user"
                && self.id == id(expected)?
                && self.user_type.kind == "userTypeRegular"
                && self.have_access
                && !self.is_support
                && self.restriction_info.is_none()
                && self.paid_message_star_count.get() == 0,
            "account user denied"
        );
        Ok(())
    }
}
impl ChatMeta {
    #[cfg(feature = "web-onboarding")]
    pub(super) fn discover_private(
        &self,
        self_id: u64,
        generation: u64,
    ) -> Result<AccountEnrollment> {
        let owner_id = u64::try_from(self.chat_type.user_id.get())?;
        let owner_chat_id = u64::try_from(self.id.get())?;
        ensure!(
            generation != 0 && self_id != owner_id && owner_id == owner_chat_id,
            "native enrollment must identify a distinct ordinary private peer"
        );
        let enrolled = AccountEnrollment {
            account_generation: generation,
            self_id,
            owner_id,
            owner_chat_id,
        };
        self.check(enrolled)?;
        Ok(enrolled)
    }

    pub(super) fn document_permission(&self) -> Option<bool> {
        self.permissions.can_send_documents
    }
    pub(super) fn sticker_permission(&self) -> Option<bool> {
        self.permissions.can_send_other_messages
    }
    pub(super) fn voice_note_permission(&self) -> Option<bool> {
        self.permissions.can_send_voice_notes
    }
    pub(super) fn check(&self, enrolled: AccountEnrollment) -> Result<()> {
        self.check_private(enrolled.owner_id, enrolled.owner_chat_id)
    }

    pub(super) fn check_private(&self, user_id: u64, chat_id: u64) -> Result<()> {
        ensure!(
            self.kind == "chat"
                && self.id == id(chat_id)?
                && self.chat_type.kind == "chatTypePrivate"
                && self.chat_type.user_id == id(user_id)?
                && !self.has_protected_content
                && self.message_auto_delete_time == 0
                && self.block_list.is_none()
                && self.business_bot_manage_bar.is_none()
                && self.permissions.kind == "chatPermissions"
                && self.permissions.can_send_basic_messages,
            "account private chat denied"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    fn user(id: i64) -> String {
        format!(
            r#"{{"@type":"user","id":{id},"type":{{"@type":"userTypeRegular"}},"have_access":true,"is_support":false,"paid_message_star_count":0,"first_name":"ignored","profile_photo":{{"ignored":1e9999}}}}"#
        )
    }
    fn chat() -> String {
        r#"{"@type":"chat","id":42,"type":{"@type":"chatTypePrivate","user_id":42},"has_protected_content":false,"message_auto_delete_time":0,"permissions":{"@type":"chatPermissions","can_send_basic_messages":true},"last_message":{"ignored":1e9999}}"#.into()
    }
    #[cfg(feature = "web-onboarding")]
    #[test]
    fn discovery_requires_active_username_and_distinct_private_peer() {
        let mut raw: serde_json::Value =
            serde_json::from_str(&user(42).replace("1e9999", "0")).unwrap();
        raw["usernames"] = serde_json::json!({"active_usernames":["Exact_Owner"]});
        let owner: UserMeta = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(owner.regular_id().unwrap(), 42);
        assert!(owner.has_active_username("exact_owner"));
        assert!(!owner.has_active_username("another"));
        raw["usernames"] = serde_json::json!({"active_usernames":[]});
        assert!(
            !serde_json::from_value::<UserMeta>(raw)
                .unwrap()
                .has_active_username("exact_owner")
        );
        let chat: ChatMeta = serde_json::from_str(&chat()).unwrap();
        assert!(chat.discover_private(11, 1).unwrap() == OWNER);
        assert!(chat.discover_private(42, 1).is_err());
        assert!(chat.discover_private(11, 0).is_err());
    }

    #[test]
    fn native_identity_metadata_is_required_and_never_decodes_history() {
        let me = serde_json::from_str::<UserMeta>(&user(11)).unwrap();
        let owner = serde_json::from_str::<UserMeta>(&user(42)).unwrap();
        let chat = serde_json::from_str::<ChatMeta>(&chat()).unwrap();
        assert!(me.check(OWNER.self_id).is_ok());
        assert!(owner.check(OWNER.owner_id).is_ok());
        assert!(chat.check(OWNER).is_ok());
        assert!(chat.check_private(42, 43).is_err());
        assert!(chat.check_private(43, 42).is_err());
        assert!(owner.check(OWNER.self_id).is_err());
        assert!(me.check(OWNER.owner_id).is_err());
        let denied = user(42).replace("\"have_access\":true", "\"have_access\":false");
        assert!(
            serde_json::from_str::<UserMeta>(&denied)
                .unwrap()
                .check(42)
                .is_err()
        );
        let missing = user(42).replace("\"have_access\":true,", "");
        assert!(serde_json::from_str::<UserMeta>(&missing).is_err());
    }
}

pub(super) mod updates {
    use super::*;
    use tdlib_native::native::{Error, ProjectedUpdate};
    type WireResult<T> = std::result::Result<T, Error>;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum IdentityEvent {
        Ready,
        Closed,
        AuthLost,
        Revoke,
        Unchanged,
        ChatMediaPermissions(Option<bool>, Option<bool>, Option<bool>),
        VoicePrivacy(Option<bool>),
        Other,
    }
    #[derive(Deserialize)]
    struct Auth {
        authorization_state: Tag,
    }
    #[derive(Deserialize)]
    struct Id {
        id: Int53,
    }
    #[derive(Deserialize)]
    struct UserId {
        user: Id,
    }
    #[derive(Deserialize)]
    struct UserScope {
        user_id: Int53,
    }
    #[derive(Deserialize)]
    struct FullInfoUpdate {
        user_full_info: VoicePrivacyMeta,
    }
    #[derive(Deserialize)]
    struct ChatId {
        chat: Id,
    }
    #[derive(Deserialize)]
    struct UserUpdate {
        user: UserMeta,
    }
    #[derive(Deserialize)]
    struct ChatUpdate {
        chat: ChatMeta,
    }
    #[derive(Deserialize)]
    struct ChatScope {
        chat_id: Int53,
    }
    #[derive(Deserialize)]
    struct PermissionsUpdate {
        permissions: PermissionMeta,
    }
    #[derive(Deserialize)]
    struct ProtectedUpdate {
        has_protected_content: bool,
    }
    #[derive(Deserialize)]
    struct AutoDeleteUpdate {
        message_auto_delete_time: i32,
    }
    fn required_nullable<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<IgnoredAny>, D::Error> {
        Option::<IgnoredAny>::deserialize(d)
    }
    // Explicit null allowed; absence is malformed, not proof of permission.
    #[derive(Deserialize)]
    struct BlockUpdate {
        #[serde(deserialize_with = "required_nullable")]
        block_list: Option<IgnoredAny>,
    }
    #[derive(Deserialize)]
    struct BusinessUpdate {
        #[serde(deserialize_with = "required_nullable")]
        business_bot_manage_bar: Option<IgnoredAny>,
    }
    pub trait MetadataUpdate {
        fn kind(&self) -> &str;
        fn project<P: serde::de::DeserializeOwned>(&self) -> WireResult<P>;
    }
    impl MetadataUpdate for ProjectedUpdate<'_> {
        fn kind(&self) -> &str {
            ProjectedUpdate::kind(self)
        }
        fn project<P: serde::de::DeserializeOwned>(&self) -> WireResult<P> {
            ProjectedUpdate::project(self)
        }
    }
    pub(crate) fn authorization_kind(update: &impl MetadataUpdate) -> WireResult<String> {
        Ok(update.project::<Auth>()?.authorization_state.kind)
    }

    pub fn classify(
        update: &impl MetadataUpdate,
        enrolled: AccountEnrollment,
    ) -> WireResult<IdentityEvent> {
        let kind = update.kind();
        if kind == "updateAuthorizationState" {
            return Ok(match authorization_kind(update)?.as_str() {
                "authorizationStateReady" => IdentityEvent::Ready,
                "authorizationStateClosed" => IdentityEvent::Closed,
                _ => IdentityEvent::AuthLost,
            });
        }
        if kind == "updateUser" {
            let peer = update.project::<UserId>()?.user.id.get();
            let expected = if i64::try_from(enrolled.self_id).ok() == Some(peer) {
                enrolled.self_id
            } else if i64::try_from(enrolled.owner_id).ok() == Some(peer) {
                enrolled.owner_id
            } else {
                return Ok(IdentityEvent::Other);
            };
            return Ok(
                if update.project::<UserUpdate>()?.user.check(expected).is_ok() {
                    IdentityEvent::Unchanged
                } else {
                    IdentityEvent::Revoke
                },
            );
        }
        if kind == "updateUserFullInfo" {
            let peer = update.project::<UserScope>()?.user_id.get();
            if i64::try_from(enrolled.owner_id).ok() != Some(peer) {
                return Ok(IdentityEvent::Other);
            }
            // Optional malformed privacy metadata cannot grant voice.
            let restriction = update
                .project::<FullInfoUpdate>()
                .ok()
                .and_then(|meta| meta.user_full_info.restriction());
            return Ok(IdentityEvent::VoicePrivacy(restriction));
        }
        classify_private_chat(update, enrolled.owner_id, enrolled.owner_chat_id)
    }

    fn classify_private_chat(
        update: &impl MetadataUpdate,
        user_id: u64,
        chat_id: u64,
    ) -> WireResult<IdentityEvent> {
        let kind = update.kind();
        if kind == "updateNewChat" {
            let peer = update.project::<ChatId>()?.chat.id.get();
            if i64::try_from(chat_id).ok() != Some(peer) {
                return Ok(IdentityEvent::Other);
            }
            let chat = update.project::<ChatUpdate>()?.chat;
            return Ok(if chat.check_private(user_id, chat_id).is_ok() {
                IdentityEvent::ChatMediaPermissions(
                    chat.document_permission(),
                    chat.voice_note_permission(),
                    chat.sticker_permission(),
                )
            } else {
                IdentityEvent::Revoke
            });
        }
        if !matches!(
            kind,
            "updateChatPermissions"
                | "updateChatHasProtectedContent"
                | "updateChatMessageAutoDeleteTime"
                | "updateChatBlockList"
                | "updateChatBusinessBotManageBar"
                | "updateChatMessageSender"
                | "updateChatIsMarkedAsSpam"
        ) {
            return Ok(IdentityEvent::Other);
        }
        let scope = update.project::<ChatScope>()?;
        if i64::try_from(chat_id).ok() != Some(scope.chat_id.get()) {
            return Ok(IdentityEvent::Other);
        }
        let allowed = match kind {
            "updateChatPermissions" => {
                let p = update.project::<PermissionsUpdate>()?.permissions;
                return Ok(
                    if p.kind == "chatPermissions" && p.can_send_basic_messages {
                        IdentityEvent::ChatMediaPermissions(
                            p.can_send_documents,
                            p.can_send_voice_notes,
                            p.can_send_other_messages,
                        )
                    } else {
                        IdentityEvent::Revoke
                    },
                );
            }
            "updateChatHasProtectedContent" => {
                !update.project::<ProtectedUpdate>()?.has_protected_content
            }
            "updateChatMessageAutoDeleteTime" => {
                update
                    .project::<AutoDeleteUpdate>()?
                    .message_auto_delete_time
                    == 0
            }
            "updateChatBlockList" => update.project::<BlockUpdate>()?.block_list.is_none(),
            "updateChatBusinessBotManageBar" => update
                .project::<BusinessUpdate>()?
                .business_bot_manage_bar
                .is_none(),
            // No authority proof for these states in this narrow profile.
            _ => false,
        };
        Ok(if allowed {
            IdentityEvent::Unchanged
        } else {
            IdentityEvent::Revoke
        })
    }

    /// Restrictive metadata for one known configured private peer. Unknown
    /// updates never decode a body or mutate another peer's authority.
    pub(crate) fn trusted_peer_restriction(
        update: &impl MetadataUpdate,
        known: &std::collections::BTreeSet<u64>,
    ) -> WireResult<Option<u64>> {
        let id = match update.kind() {
            "updateUser" => update.project::<UserId>()?.user.id.get(),
            "updateNewChat" => update.project::<ChatId>()?.chat.id.get(),
            "updateChatPermissions"
            | "updateChatHasProtectedContent"
            | "updateChatMessageAutoDeleteTime"
            | "updateChatBlockList"
            | "updateChatBusinessBotManageBar"
            | "updateChatMessageSender"
            | "updateChatIsMarkedAsSpam" => update.project::<ChatScope>()?.chat_id.get(),
            _ => return Ok(None),
        };
        let Ok(id) = u64::try_from(id) else {
            return Ok(None);
        };
        if !known.contains(&id) {
            return Ok(None);
        }
        let denied = if update.kind() == "updateUser" {
            !update
                .project::<UserUpdate>()
                .is_ok_and(|meta| meta.user.check(id).is_ok())
        } else {
            !matches!(
                classify_private_chat(update, id, id),
                Ok(IdentityEvent::Unchanged | IdentityEvent::ChatMediaPermissions(..))
            )
        };
        Ok(denied.then_some(id))
    }
}

#[cfg(test)]
mod update_tests {
    use super::updates::*;
    use super::*;
    use tdlib_native::native::Error;
    struct Fixture<'a> {
        kind: &'a str,
        wire: &'a str,
    }
    impl MetadataUpdate for Fixture<'_> {
        fn kind(&self) -> &str {
            self.kind
        }
        fn project<P: serde::de::DeserializeOwned>(&self) -> std::result::Result<P, Error> {
            serde_json::from_str(self.wire).map_err(|_| Error::InvalidResponse)
        }
    }
    const OWNER: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    #[test]
    fn trusted_private_peer_restrictions_retire_only_the_exact_peer() {
        let known = [43, 44].into_iter().collect();
        for (kind, wire, expected) in [
            (
                "updateChatBlockList",
                r#"{"chat_id":43,"block_list":{"@type":"blockListMain"}}"#,
                Some(43),
            ),
            (
                "updateChatBlockList",
                r#"{"chat_id":44,"block_list":null}"#,
                None,
            ),
            (
                "updateChatBlockList",
                r#"{"chat_id":42,"block_list":{"ignored":1e9999}}"#,
                None,
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":44,"permissions":{"@type":"chatPermissions","can_send_basic_messages":false}}"#,
                Some(44),
            ),
            (
                "updateUser",
                r#"{"user":{"@type":"user","id":43,"type":{"@type":"userTypeBot"},"have_access":true,"is_support":false,"paid_message_star_count":0}}"#,
                Some(43),
            ),
        ] {
            assert_eq!(
                trusted_peer_restriction(&Fixture { kind, wire }, &known).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn native_identity_updates_fail_closed_for_relevant_changes_and_malformed_fields() {
        use IdentityEvent::*;
        for (kind, wire, expected) in [
            (
                "updateAuthorizationState",
                r#"{"authorization_state":{"@type":"authorizationStateReady"}}"#,
                Ready,
            ),
            (
                "updateAuthorizationState",
                r#"{"authorization_state":{"@type":"authorizationStateClosed"}}"#,
                Closed,
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions","can_send_basic_messages":true}}"#,
                ChatMediaPermissions(None, None, None),
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions","can_send_basic_messages":true,"can_send_documents":false}}"#,
                ChatMediaPermissions(Some(false), None, None),
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions","can_send_basic_messages":true,"can_send_documents":true}}"#,
                ChatMediaPermissions(Some(true), None, None),
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions","can_send_basic_messages":false}}"#,
                Revoke,
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions","can_send_basic_messages":true,"can_send_documents":true,"can_send_voice_notes":false,"can_send_other_messages":true}}"#,
                ChatMediaPermissions(Some(true), Some(false), Some(true)),
            ),
            (
                "updateUserFullInfo",
                r#"{"user_id":42,"user_full_info":{"@type":"userFullInfo","has_restricted_voice_and_video_note_messages":false,"bio":{"ignored":1e9999}}}"#,
                VoicePrivacy(Some(false)),
            ),
            (
                "updateUserFullInfo",
                r#"{"user_id":42,"user_full_info":{"@type":"userFullInfo","has_restricted_voice_and_video_note_messages":true}}"#,
                VoicePrivacy(Some(true)),
            ),
            (
                "updateUserFullInfo",
                r#"{"user_id":42,"user_full_info":{"@type":"userFullInfo"}}"#,
                VoicePrivacy(None),
            ),
            (
                "updateUserFullInfo",
                r#"{"user_id":999,"private":1e9999}"#,
                Other,
            ),
            (
                "updateChatHasProtectedContent",
                r#"{"chat_id":42,"has_protected_content":true}"#,
                Revoke,
            ),
            (
                "updateChatMessageAutoDeleteTime",
                r#"{"chat_id":42,"message_auto_delete_time":30}"#,
                Revoke,
            ),
            (
                "updateChatBusinessBotManageBar",
                r#"{"chat_id":42,"business_bot_manage_bar":{"large":1e9999}}"#,
                Revoke,
            ),
            (
                "updateChatBlockList",
                r#"{"chat_id":42,"block_list":null}"#,
                Unchanged,
            ),
            (
                "updateChatBlockList",
                r#"{"chat_id":42,"block_list":{"@type":"blockListMain"}}"#,
                Revoke,
            ),
            (
                "updateChatMessageSender",
                r#"{"chat_id":42,"message_sender_id":{"@type":"messageSenderChat"}}"#,
                Revoke,
            ),
            (
                "updateUser",
                r#"{"user":{"id":999,"private":1e9999}}"#,
                Other,
            ),
            (
                "updateUser",
                r#"{"user":{"@type":"user","id":42,"type":{"@type":"userTypeRegular"},"have_access":false,"is_support":false,"paid_message_star_count":0}}"#,
                Revoke,
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":999,"private":1e9999}"#,
                Other,
            ),
            (
                "updateChatLastMessage",
                r#"{"chat_id":42,"last_message":{"private":1e9999}}"#,
                Other,
            ),
        ] {
            assert_eq!(
                classify(&Fixture { kind, wire }, OWNER).unwrap(),
                expected,
                "{kind}"
            );
        }
        for (kind, wire) in [
            (
                "updateAuthorizationState",
                r#"{"authorization_state":null}"#,
            ),
            (
                "updateChatPermissions",
                r#"{"chat_id":42,"permissions":{"@type":"chatPermissions"}}"#,
            ),
            ("updateChatBlockList", r#"{"chat_id":42}"#),
            ("updateUser", r#"{"user":{"id":42}}"#),
            ("updateNewChat", r#"{"chat":{"id":42}}"#),
        ] {
            assert!(classify(&Fixture { kind, wire }, OWNER).is_err(), "{kind}");
        }
    }
}
