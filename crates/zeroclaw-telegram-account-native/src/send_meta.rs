//! Selective outbound receipt metadata; never deserialize message contents.
use serde::{
    Deserialize,
    de::{self, IgnoredAny, SeqAccess, Visitor},
};
use tdlib_native::Int53;
use zeroclaw_channels::telegram_account::AccountEnrollment;

#[derive(Deserialize)]
pub(super) struct MessageMeta {
    #[serde(rename = "@type")]
    kind: String,
    pub id: Int53,
    pub chat_id: Int53,
    sender_id: Sender,
    is_outgoing: bool,
    scheduling_state: Option<IgnoredAny>,
    sending_state: Option<Sending>,
    paid_message_star_count: Int53,
}
#[derive(Deserialize)]
struct Sender {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Int53,
}
#[derive(Deserialize)]
struct Sending {
    #[serde(rename = "@type")]
    kind: String,
    sending_id: Option<i32>,
    error: Option<IgnoredAny>,
}
impl MessageMeta {
    pub(super) fn outgoing(&self, owner: AccountEnrollment) -> bool {
        self.kind == "message"
            && self.id.get() > 0
            && super::id(owner.owner_chat_id).ok() == Some(self.chat_id)
            && self.sender_id.kind == "messageSenderUser"
            && super::id(owner.self_id).ok() == Some(self.sender_id.user_id)
            && self.is_outgoing
            && self.scheduling_state.is_none()
            && self.paid_message_star_count.get() == 0
    }
    pub(super) fn pending(&self, sending_id: i32) -> bool {
        self.sending_state.as_ref().is_some_and(|state| {
            state.kind == "messageSendingStatePending"
                && state.sending_id == Some(sending_id)
                && state.error.is_none()
        })
    }
    pub(super) fn succeeded(&self) -> bool {
        self.sending_state.is_none()
    }
    pub(super) fn failed(&self) -> bool {
        self.sending_state
            .as_ref()
            .is_some_and(|state| state.kind == "messageSendingStateFailed" && state.error.is_some())
    }
}
#[derive(Deserialize)]
pub(super) struct TerminalMeta {
    #[serde(rename = "@type")]
    pub kind: String,
    pub message: MessageMeta,
    pub old_message_id: Int53,
    pub error: Option<IgnoredAny>,
}
#[derive(Deserialize)]
pub(super) struct DeleteMeta {
    #[serde(rename = "@type")]
    pub kind: String,
    pub chat_id: Int53,
    #[serde(deserialize_with = "bounded_ids")]
    pub message_ids: Vec<Int53>,
    // Required scalar metadata; deletion is ambiguous regardless of flags.
    pub is_permanent: bool,
    pub from_cache: bool,
}
fn bounded_ids<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Int53>, D::Error> {
    struct Bounded;
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<Int53>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded message IDs")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Int53>, A::Error> {
            let mut ids = Vec::new();
            while let Some(id) = seq.next_element()? {
                if ids.len() == 64 {
                    return Err(de::Error::custom("message ID bound"));
                }
                ids.push(id);
            }
            Ok(ids)
        }
    }
    d.deserialize_seq(Bounded)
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
    #[test]
    fn selective_send_metadata_does_not_decode_body_and_checks_exact_shape() {
        let raw = r#"{"@type":"message","id":7,"chat_id":42,"sender_id":{"@type":"messageSenderUser","user_id":11},"is_outgoing":true,"sending_state":{"@type":"messageSendingStatePending","sending_id":13},"paid_message_star_count":0,"content":{"ignored":1e9999}}"#;
        let meta = serde_json::from_str::<MessageMeta>(raw).unwrap();
        assert!(meta.outgoing(OWNER) && meta.pending(13));
        assert!(!meta.pending(14) && !meta.succeeded());
        let wrong = raw.replace("\"user_id\":11", "\"user_id\":42");
        assert!(
            !serde_json::from_str::<MessageMeta>(&wrong)
                .unwrap()
                .outgoing(OWNER)
        );
        let missing = raw.replace("\"is_outgoing\":true,", "");
        assert!(serde_json::from_str::<MessageMeta>(&missing).is_err());
        let paid = raw.replace(
            "\"paid_message_star_count\":0",
            "\"paid_message_star_count\":1",
        );
        assert!(
            !serde_json::from_str::<MessageMeta>(&paid)
                .unwrap()
                .outgoing(OWNER)
        );
        let large = format!(
            r#"{{"@type":"updateDeleteMessages","chat_id":42,"message_ids":[{}],"is_permanent":false,"from_cache":true}}"#,
            std::iter::repeat_n("7", 65).collect::<Vec<_>>().join(",")
        );
        assert!(serde_json::from_str::<DeleteMeta>(&large).is_err());
    }
}
