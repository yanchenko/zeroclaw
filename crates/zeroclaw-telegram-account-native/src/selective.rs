//! Metadata-before-body projection for ordinary private text and sticker semantics.
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tdlib_native::{
    Int53, Int64,
    native::{ClientId, ProjectedUpdate},
};
#[cfg(all(test, unix))]
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroclaw_channels::telegram_account::{
    AccountGroupAnchor, AccountGroupTarget, AccountGroupTopic, ChatId, DeferredMediaDescriptor,
    DeferredMediaKind, MAX_ACCOUNT_ALBUM_BYTES, MAX_ACCOUNT_EVENT_AGE_SECS, MAX_ACCOUNT_TEXT_BYTES,
    MediaAlbumMember, SelectiveMediaReceipt, SelectiveReceiveWindow, SelectiveTextReceipt,
    TelegramAccountChannel, TextUpdate,
};
use zeroclaw_channels::telegram_checklist::{
    ChecklistTask, bounded_task_count, describe as describe_checklist,
};
use zeroclaw_channels::telegram_sticker::{StickerFormat, is_bounded_emoji};
/// Required scalar facts have no serde defaults. Unknown/forbidden object
/// fields are skipped instead of materialized. Do not use internally tagged
/// enums for this projection: their buffering can retain ignored content.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "@type")]
    kind: String,
    message: MessageMeta,
}
#[derive(Deserialize)]
struct SenderMeta {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Int53,
}
#[derive(Deserialize)]
pub(super) struct MessageMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int53,
    chat_id: Int53,
    sender_id: SenderMeta,
    date: i32,
    edit_date: i32,
    is_outgoing: bool,
    is_from_offline: bool,
    can_be_saved: bool,
    // TDLib says this selects the target of media timestamp entities (this
    // message vs replied-to message), not whether actual media is present.
    // Still require the boolean on the wire; content and entities decide.
    #[serde(rename = "has_timestamped_media")]
    _has_timestamped_media: bool,
    is_channel_post: bool,
    is_paid_star_suggested_post: bool,
    is_paid_gram_suggested_post: bool,
    contains_unread_mention: Option<bool>,
    self_destruct_in: f64,
    auto_delete_in: f64,
    via_bot_user_id: Int53,
    sender_business_bot_user_id: Int53,
    paid_message_star_count: Int53,
    media_album_id: Int64,
    ephemeral_message_id: i32,
    receiver_id: Option<IgnoredAny>,
    sending_state: Option<IgnoredAny>,
    scheduling_state: Option<IgnoredAny>,
    forward_info: Option<IgnoredAny>,
    import_info: Option<IgnoredAny>,
    suggested_post_info: Option<IgnoredAny>,
    reply_to: Option<GroupReplyMeta>,
    topic_id: Option<GroupTopicMeta>,
    self_destruct_type: Option<IgnoredAny>,
    guest_bot_caller_id: Option<IgnoredAny>,
    restriction_info: Option<IgnoredAny>,
    ephemeral_content: Option<IgnoredAny>,
    reply_markup: Option<IgnoredAny>,
    content: ContentMeta,
}
#[derive(Deserialize)]
struct ContentMeta {
    #[serde(rename = "@type")]
    kind: String,
    text: Option<FormattedMeta>,
    animated_emoji: Option<AnimatedEmojiMeta>,
    emoji: Option<IgnoredAny>,
    caption: Option<FormattedMeta>,
    voice_note: Option<KindMeta>,
    audio: Option<KindMeta>,
    photo: Option<PhotoHeaderMeta>,
    document: Option<KindMeta>,
    video: Option<IgnoredAny>,
    has_spoiler: Option<bool>,
    is_secret: Option<bool>,
    sticker: Option<StickerMeta>,
    list: Option<IgnoredAny>,
    is_premium: Option<bool>,
    link_preview: Option<IgnoredAny>,
    link_preview_options: Option<IgnoredAny>,
}
#[derive(Deserialize)]
struct PhotoHeaderMeta {
    #[serde(rename = "@type")]
    kind: String,
    has_stickers: bool,
    #[serde(rename = "sizes")]
    _sizes_presence: IgnoredAny,
}
#[derive(Deserialize)]
struct StickerMeta {
    #[serde(rename = "@type")]
    kind: String,
    width: i32,
    height: i32,
    format: KindMeta,
    full_type: KindMeta,
    #[serde(rename = "emoji")]
    _emoji_presence: IgnoredAny,
    #[serde(rename = "sticker")]
    _file_presence: IgnoredAny,
}
#[derive(Deserialize)]
struct KindMeta {
    #[serde(rename = "@type")]
    kind: String,
}
impl StickerMeta {
    fn format(&self) -> Result<StickerFormat> {
        ensure!(
            self.kind == "sticker"
                && self.full_type.kind == "stickerFullTypeRegular"
                && self.width > 0
                && self.height > 0,
            "account sticker metadata denied"
        );
        match self.format.kind.as_str() {
            "stickerFormatWebp" => Ok(StickerFormat::Static),
            "stickerFormatTgs" => Ok(StickerFormat::Animated),
            "stickerFormatWebm" => Ok(StickerFormat::Video),
            _ => anyhow::bail!("account sticker format denied"),
        }
    }
}
#[derive(Deserialize)]
struct AnimatedEmojiMeta {
    #[serde(rename = "@type")]
    kind: String,
    is_regular_emoji: bool,
}
#[derive(Deserialize)]
struct FormattedMeta {
    #[serde(rename = "@type")]
    kind: String,
    // Require field presence, never decode the body before capture. Its
    // string type and size are checked by the second projection.
    #[serde(rename = "text")]
    _body_presence: IgnoredAny,
    #[serde(deserialize_with = "bounded_group_entities")]
    entities: Vec<GroupEntityMeta>,
}

fn bounded_group_entities<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<GroupEntityMeta>, D::Error> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Bounded;
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<GroupEntityMeta>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("bounded message entities")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element()? {
                if values.len() == 16 {
                    return Err(A::Error::custom("message entity bound"));
                }
                values.push(value);
            }
            Ok(values)
        }
    }
    d.deserialize_seq(Bounded)
}

#[derive(Clone, Eq, PartialEq, Deserialize)]
struct GroupEntityMeta {
    offset: i32,
    length: i32,
    #[serde(rename = "type")]
    entity_type: GroupEntityType,
}
#[derive(Clone, Eq, PartialEq, Deserialize)]
struct GroupEntityType {
    #[serde(rename = "@type")]
    kind: String,
    user_id: Option<Int53>,
}
#[derive(Deserialize)]
pub(super) struct GroupTopicMeta {
    #[serde(rename = "@type")]
    kind: String,
    forum_topic_id: Option<i32>,
    message_thread_id: Option<Int53>,
}
impl GroupTopicMeta {
    pub(super) fn topic(&self) -> Result<AccountGroupTopic> {
        match (
            self.kind.as_str(),
            self.forum_topic_id,
            self.message_thread_id,
        ) {
            ("messageTopicForum", Some(id), None) if id > 0 => Ok(AccountGroupTopic::Forum(id)),
            ("messageTopicThread", None, Some(id)) if id.get() > 0 => {
                Ok(AccountGroupTopic::Thread(id.get()))
            }
            _ => anyhow::bail!("invalid group topic metadata"),
        }
    }
}
#[derive(Deserialize)]
pub(super) struct GroupReplyMeta {
    #[serde(rename = "@type")]
    kind: String,
    // Other pinned TDLib MessageReplyTo variants (for example a story)
    // have different fields. They must remain selectively decodable for
    // unrelated native sends; only an exact message reply can grant group
    // address evidence or match a group send receipt.
    chat_id: Option<Int53>,
    message_id: Option<Int53>,
    origin: Option<IgnoredAny>,
    origin_send_date: Option<i32>,
    checklist_task_id: Option<i32>,
    poll_option_id: Option<String>,
}
impl GroupReplyMeta {
    pub(super) fn same_chat_reply(&self, chat_id: ChatId) -> Result<u64> {
        ensure!(
            self.kind == "messageReplyToMessage"
                && self.chat_id.is_some_and(|id| id.get() == chat_id.get())
                && self.origin.is_none()
                && self.origin_send_date == Some(0)
                && self.checklist_task_id == Some(0)
                && self.poll_option_id.as_deref() == Some(""),
            "group reply origin denied"
        );
        self.message_id
            .and_then(|id| u64::try_from(id.get()).ok())
            .filter(|id| *id > 0)
            .ok_or_else(|| anyhow::Error::msg("group reply message ID denied"))
    }
}

/// The native envelope proves an attachment arrived, but not that this
/// live provider can read its contents. Only this fixed typed fact is sent
/// as a user-role semantic message, never a caption, filename or payload.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LiveAttachmentKind {
    Photo,
    Document,
    Audio,
    VoiceNote,
}
impl LiveAttachmentKind {
    #[cfg(feature = "native-calls")]
    fn describe(self) -> &'static str {
        match self {
            Self::Photo => "[Photo received; contents unavailable in this live session]",
            Self::Document => "[Document received; contents unavailable in this live session]",
            Self::Audio => "[Audio file received; contents unavailable in this live session]",
            Self::VoiceNote => "[Voice note received; contents unavailable in this live session]",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Plain,
    RegularEmoji,
    Sticker(StickerFormat),
    Media(DeferredMediaKind),
    Checklist,
    LiveAttachment(LiveAttachmentKind),
}
#[derive(Clone, Copy)]
struct MessageHeader {
    chat_id: u64,
    sender_id: u64,
    message_id: u64,
    sent_at_secs: u64,
    album_id: Option<i64>,
    kind: TextKind,
}
fn validate_common_message(m: &MessageMeta, allow_album: bool) -> Result<()> {
    ensure!(m.id.get() > 0, "account message predicate message_id");
    ensure!(m.date > 0, "account message predicate date");
    ensure!(m.edit_date == 0, "account message predicate edit_date");
    ensure!(!m.is_outgoing, "account message predicate is_outgoing");
    ensure!(
        !m.is_from_offline,
        "account message predicate is_from_offline"
    );
    ensure!(m.can_be_saved, "account message predicate can_be_saved");
    ensure!(
        !m.is_channel_post,
        "account message predicate is_channel_post"
    );
    ensure!(
        !m.is_paid_star_suggested_post,
        "account message predicate is_paid_star_suggested_post"
    );
    ensure!(
        !m.is_paid_gram_suggested_post,
        "account message predicate is_paid_gram_suggested_post"
    );
    ensure!(
        m.self_destruct_in == 0.0,
        "account message predicate self_destruct_in"
    );
    ensure!(
        m.auto_delete_in == 0.0,
        "account message predicate auto_delete_in"
    );
    ensure!(
        m.via_bot_user_id.get() == 0,
        "account message predicate via_bot_user_id"
    );
    ensure!(
        m.sender_business_bot_user_id.get() == 0,
        "account message predicate sender_business_bot_user_id"
    );
    ensure!(
        m.paid_message_star_count.get() == 0,
        "account message predicate paid_message_star_count"
    );
    ensure!(
        m.media_album_id.0 == 0
            || (allow_album
                && matches!(m.content.kind.as_str(), "messagePhoto" | "messageDocument")),
        "account message predicate media_album_id"
    );
    ensure!(
        m.ephemeral_message_id == 0,
        "account message predicate ephemeral_message_id"
    );
    ensure!(
        m.receiver_id.is_none(),
        "account message predicate receiver_id"
    );
    ensure!(
        m.sending_state.is_none(),
        "account message predicate sending_state"
    );
    ensure!(
        m.scheduling_state.is_none(),
        "account message predicate scheduling_state"
    );
    ensure!(
        m.forward_info.is_none(),
        "account message predicate forward_info"
    );
    ensure!(
        m.import_info.is_none(),
        "account message predicate import_info"
    );
    ensure!(
        m.suggested_post_info.is_none(),
        "account message predicate suggested_post_info"
    );
    ensure!(
        m.self_destruct_type.is_none(),
        "account message predicate self_destruct_type"
    );
    ensure!(
        m.guest_bot_caller_id.is_none(),
        "account message predicate guest_bot_caller_id"
    );
    ensure!(
        m.restriction_info.is_none(),
        "account message predicate restriction_info"
    );
    ensure!(
        m.ephemeral_content.is_none(),
        "account message predicate ephemeral_content"
    );
    ensure!(
        m.reply_markup.is_none(),
        "account message predicate reply_markup"
    );
    Ok(())
}

fn validate_plain_text(m: &MessageMeta, allow_entities: bool) -> Result<()> {
    let text = m
        .content
        .text
        .as_ref()
        .ok_or_else(|| anyhow::Error::msg("account message predicate formatted_kind"))?;
    ensure!(
        text.kind == "formattedText",
        "account message predicate formatted_kind"
    );
    ensure!(
        allow_entities || text.entities.is_empty(),
        "account message predicate entities"
    );
    ensure!(
        m.content.animated_emoji.is_none()
            && m.content.emoji.is_none()
            && m.content.caption.is_none()
            && m.content.voice_note.is_none()
            && m.content.photo.is_none()
            && m.content.document.is_none()
            && m.content.video.is_none()
            && m.content.has_spoiler.is_none()
            && m.content.is_secret.is_none()
            && m.content.audio.is_none()
            && m.content.sticker.is_none()
            && m.content.list.is_none()
            && m.content.is_premium.is_none(),
        "account message predicate content_kind"
    );
    ensure!(
        m.content.link_preview.is_none() && m.content.link_preview_options.is_none(),
        "account text link preview denied"
    );
    Ok(())
}

impl Envelope {
    fn validate(
        self,
        peer: (u64, u64),
        now_secs: u64,
        allow_live_attachments: bool,
    ) -> Result<MessageHeader> {
        let m = self.message;
        ensure!(
            self.kind == "updateNewMessage"
                && m.kind == "message"
                && m.chat_id == super::id(peer.0)?
                && m.sender_id.kind == "messageSenderUser"
                && m.sender_id.user_id == super::id(peer.1)?,
            "account wrong peer or update"
        );
        validate_common_message(&m, !allow_live_attachments)?;
        ensure!(m.reply_to.is_none(), "account message predicate reply_to");
        ensure!(m.topic_id.is_none(), "account message predicate topic_id");
        let kind =
            match m.content.kind.as_str() {
                "messageText" => {
                    validate_plain_text(&m, false)?;
                    TextKind::Plain
                }
                "messageAnimatedEmoji" => {
                    let animation = m.content.animated_emoji.as_ref().ok_or_else(|| {
                        anyhow::Error::msg("account message predicate regular_emoji")
                    })?;
                    ensure!(
                        animation.kind == "animatedEmoji"
                            && animation.is_regular_emoji
                            && m.content.emoji.is_some()
                            && m.content.text.is_none()
                            && m.content.caption.is_none()
                            && m.content.voice_note.is_none()
                            && m.content.photo.is_none()
                            && m.content.document.is_none()
                            && m.content.video.is_none()
                            && m.content.has_spoiler.is_none()
                            && m.content.is_secret.is_none()
                            && m.content.audio.is_none()
                            && m.content.sticker.is_none()
                            && m.content.list.is_none()
                            && m.content.is_premium.is_none(),
                        "account message predicate regular_emoji"
                    );
                    TextKind::RegularEmoji
                }
                "messageSticker" => {
                    ensure!(
                        m.content.is_premium.is_some()
                            && m.content.text.is_none()
                            && m.content.animated_emoji.is_none()
                            && m.content.emoji.is_none()
                            && m.content.caption.is_none()
                            && m.content.voice_note.is_none()
                            && m.content.photo.is_none()
                            && m.content.document.is_none()
                            && m.content.video.is_none()
                            && m.content.has_spoiler.is_none()
                            && m.content.is_secret.is_none()
                            && m.content.audio.is_none()
                            && m.content.list.is_none(),
                        "account message predicate content_kind"
                    );
                    let sticker =
                        m.content.sticker.as_ref().ok_or_else(|| {
                            anyhow::Error::msg("account sticker metadata missing")
                        })?;
                    TextKind::Sticker(sticker.format()?)
                }
                "messageChecklist" => {
                    // Presence only: the native body and task text must wait
                    // until the exact owner/Chat receipt has been captured.
                    ensure!(
                        m.content.list.is_some()
                            && m.content.text.is_none()
                            && m.content.animated_emoji.is_none()
                            && m.content.emoji.is_none()
                            && m.content.caption.is_none()
                            && m.content.voice_note.is_none()
                            && m.content.photo.is_none()
                            && m.content.document.is_none()
                            && m.content.video.is_none()
                            && m.content.has_spoiler.is_none()
                            && m.content.is_secret.is_none()
                            && m.content.audio.is_none()
                            && m.content.sticker.is_none()
                            && m.content.is_premium.is_none(),
                        "account checklist metadata denied"
                    );
                    TextKind::Checklist
                }
                "messagePhoto" | "messageDocument" | "messageAudio" | "messageVoiceNote" => {
                    // Use the same private ordinary-message envelope and
                    // content-kind constraints, but never decode a caption,
                    // file, thumbnail, audio or other attachment payload.
                    let caption =
                        m.content.caption.as_ref().ok_or_else(|| {
                            anyhow::Error::msg("account attachment caption missing")
                        })?;
                    ensure!(
                        caption.kind == "formattedText"
                            && caption.entities.is_empty()
                            && m.content.text.is_none()
                            && m.content.animated_emoji.is_none()
                            && m.content.emoji.is_none()
                            && m.content.sticker.is_none()
                            && m.content.list.is_none()
                            && m.content.is_premium.is_none()
                            && m.content.video.is_none(),
                        "account live attachment metadata denied"
                    );
                    let (attachment, eligible) =
                        match m.content.kind.as_str() {
                            "messagePhoto" => (LiveAttachmentKind::Photo, {
                                m.content.photo.as_ref().is_some_and(|photo| {
                                    photo.kind == "photo" && !photo.has_stickers
                                }) && m.content.document.is_none()
                                    && m.content.audio.is_none()
                                    && m.content.voice_note.is_none()
                                    && m.content.has_spoiler == Some(false)
                                    && m.content.is_secret == Some(false)
                            }),
                            "messageDocument" => (LiveAttachmentKind::Document, {
                                m.content
                                    .document
                                    .as_ref()
                                    .is_some_and(|document| document.kind == "document")
                                    && m.content.photo.is_none()
                                    && m.content.audio.is_none()
                                    && m.content.voice_note.is_none()
                                    && m.content.has_spoiler.is_none()
                                    && m.content.is_secret.is_none()
                            }),
                            "messageAudio" => (LiveAttachmentKind::Audio, {
                                m.content
                                    .audio
                                    .as_ref()
                                    .is_some_and(|audio| audio.kind == "audio")
                                    && m.content.photo.is_none()
                                    && m.content.document.is_none()
                                    && m.content.voice_note.is_none()
                                    && m.content.has_spoiler.is_none()
                                    && m.content.is_secret.is_none()
                            }),
                            "messageVoiceNote" => (LiveAttachmentKind::VoiceNote, {
                                m.content
                                    .voice_note
                                    .as_ref()
                                    .is_some_and(|note| note.kind == "voiceNote")
                                    && m.content.photo.is_none()
                                    && m.content.document.is_none()
                                    && m.content.audio.is_none()
                                    && m.content.has_spoiler.is_none()
                                    && m.content.is_secret.is_none()
                            }),
                            _ => anyhow::bail!("account live attachment metadata denied"),
                        };
                    ensure!(eligible, "account live attachment metadata denied");
                    if allow_live_attachments {
                        TextKind::LiveAttachment(attachment)
                    } else {
                        match attachment {
                            LiveAttachmentKind::Photo => TextKind::Media(DeferredMediaKind::Photo),
                            LiveAttachmentKind::Document => {
                                TextKind::Media(DeferredMediaKind::Document)
                            }
                            LiveAttachmentKind::Audio => {
                                TextKind::Media(DeferredMediaKind::AudioFile)
                            }
                            LiveAttachmentKind::VoiceNote => {
                                TextKind::Media(DeferredMediaKind::VoiceNote)
                            }
                        }
                    }
                }
                _ => return Err(anyhow::Error::msg("account message predicate content_kind")),
            };
        ensure!(
            m.content.link_preview.is_none(),
            "account message predicate link_preview"
        );
        ensure!(
            m.content.link_preview_options.is_none(),
            "account message predicate link_preview_options"
        );
        let header = MessageHeader {
            chat_id: peer.0,
            sender_id: peer.1,
            message_id: u64::try_from(m.id.get())?,
            sent_at_secs: u64::try_from(m.date)?,
            album_id: (m.media_album_id.0 != 0).then_some(m.media_album_id.0),
            kind,
        };
        header.check_fresh(now_secs)?;
        Ok(header)
    }
}
/// Header-only group candidate. No text or quoted content is retained.
#[derive(Clone, Eq, PartialEq)]
pub(super) struct GroupHeader {
    pub(super) anchor: AccountGroupAnchor,
    pub(super) reply_to: Option<u64>,
    entities: Vec<GroupEntityMeta>,
    mentioned: bool,
}

impl GroupHeader {
    pub(super) fn from_message(
        mut message: MessageMeta,
        self_id: u64,
        now_secs: u64,
    ) -> Result<Self> {
        validate_common_message(&message, false)?;
        ensure!(
            message.kind == "message"
                && message.sender_id.kind == "messageSenderUser"
                && message.content.kind == "messageText",
            "group ordinary text denied"
        );
        validate_plain_text(&message, true)?;
        let chat_id = ChatId::new(message.chat_id.get())
            .ok_or_else(|| anyhow::Error::msg("invalid group chat ID"))?;
        let topic = message
            .topic_id
            .take()
            .as_ref()
            .map(GroupTopicMeta::topic)
            .transpose()?;
        let target = AccountGroupTarget::new(chat_id, topic)
            .ok_or_else(|| anyhow::Error::msg("invalid group target"))?;
        let sender_id = u64::try_from(message.sender_id.user_id.get())?;
        let message_id = u64::try_from(message.id.get())?;
        let sent_at_secs = u64::try_from(message.date)?;
        ensure!(
            sender_id > 0
                && sender_id != self_id
                && sent_at_secs <= now_secs
                && now_secs - sent_at_secs <= MAX_ACCOUNT_EVENT_AGE_SECS,
            "group sender or freshness denied"
        );
        let entities = message
            .content
            .text
            .take()
            .ok_or_else(|| anyhow::Error::msg("group text absent"))?
            .entities;
        ensure!(entities.len() <= 16, "too many group mention entities");
        let mentioned = message
            .contains_unread_mention
            .ok_or_else(|| anyhow::Error::msg("group mention metadata absent"))?;
        let mut end = 0;
        for entity in &entities {
            ensure!(
                entity.offset >= end && entity.length > 0,
                "overlapping group mention"
            );
            end = entity
                .offset
                .checked_add(entity.length)
                .ok_or_else(|| anyhow::Error::msg("group mention range overflow"))?;
            ensure!(
                usize::try_from(end)? <= MAX_ACCOUNT_TEXT_BYTES
                    && match entity.entity_type.kind.as_str() {
                        "textEntityTypeMention" => entity.entity_type.user_id.is_none(),
                        "textEntityTypeMentionName" =>
                            entity.entity_type.user_id == Some(super::id(self_id)?),
                        _ => false,
                    },
                "group mention entity denied"
            );
        }
        let reply_to = message
            .reply_to
            .take()
            .map(|reply| reply.same_chat_reply(chat_id))
            .transpose()?;
        ensure!(
            (mentioned && !entities.is_empty()) || reply_to.is_some(),
            "group message not addressed"
        );
        Ok(Self {
            anchor: AccountGroupAnchor {
                target,
                sender_id,
                message_id,
                sent_at_secs,
            },
            reply_to,
            entities,
            mentioned,
        })
    }

    pub(super) fn candidate(
        update: &ProjectedUpdate<'_>,
        self_id: u64,
        now_secs: u64,
    ) -> Result<Self> {
        let envelope: Envelope = update.project()?;
        ensure!(envelope.kind == "updateNewMessage", "invalid group update");
        Self::from_message(envelope.message, self_id, now_secs)
    }

    pub(super) fn has_mention_candidate(&self) -> bool {
        self.mentioned && !self.entities.is_empty()
    }

    pub(super) fn verify_reply(&self, mut message: MessageMeta, self_id: u64) -> Result<()> {
        let topic = message
            .topic_id
            .take()
            .as_ref()
            .map(GroupTopicMeta::topic)
            .transpose()?;
        ensure!(
            self.reply_to == Some(u64::try_from(message.id.get())?)
                && message.kind == "message"
                && message.chat_id.get() == self.anchor.target.chat_id().get()
                && topic == self.anchor.target.topic()
                && message.sender_id.kind == "messageSenderUser"
                && message.sender_id.user_id == super::id(self_id)?
                && message.is_outgoing
                && !message.is_channel_post
                && message.forward_info.is_none()
                && message.import_info.is_none(),
            "group reply does not address this account"
        );
        Ok(())
    }

    pub(super) fn reread(&self, message: MessageMeta, self_id: u64, now_secs: u64) -> bool {
        Self::from_message(message, self_id, now_secs).is_ok_and(|header| header == *self)
    }

    /// Verify bounded UTF-16 entity offsets and a real authenticated username,
    /// not substring matching. MentionName is already checked by user ID.
    pub(super) fn into_text(
        self,
        body: String,
        self_names: &[String],
        reply_verified: bool,
    ) -> Result<TextUpdate> {
        ensure!(
            !body.trim().is_empty() && body.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "group text denied"
        );
        let utf16: Vec<u16> = body.encode_utf16().collect();
        let mut verified_mention = false;
        for entity in &self.entities {
            let start = usize::try_from(entity.offset)?;
            let end = start
                .checked_add(usize::try_from(entity.length)?)
                .ok_or_else(|| anyhow::Error::msg("group mention range overflow"))?;
            let slice = utf16
                .get(start..end)
                .ok_or_else(|| anyhow::Error::msg("invalid UTF-16 mention range"))?;
            let text = String::from_utf16(slice)?;
            // The whole text was valid UTF-8; a truncated UTF-16 scalar
            // therefore fails from_utf16, never matches a username.
            if entity.entity_type.kind == "textEntityTypeMention" {
                let name = text
                    .strip_prefix('@')
                    .ok_or_else(|| anyhow::Error::msg("group mention missing @"))?;
                let identifier = |unit: &u16| {
                    u8::try_from(*unit).is_ok_and(|byte| {
                        byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'@'
                    })
                };
                ensure!(
                    self_names
                        .iter()
                        .any(|candidate| candidate.eq_ignore_ascii_case(name))
                        && !start
                            .checked_sub(1)
                            .and_then(|index| utf16.get(index))
                            .is_some_and(identifier)
                        && !utf16.get(end).is_some_and(identifier),
                    "group mention names another account or is a substring"
                );
            }
            verified_mention = true;
        }
        ensure!(
            (self.mentioned && verified_mention) || reply_verified,
            "group address denied"
        );
        Ok(TextUpdate {
            chat_id: self.anchor.target.chat_id(),
            sender_id: self.anchor.sender_id,
            message_id: self.anchor.message_id,
            sent_at_secs: self.anchor.sent_at_secs,
            ordinary_private_human: false,
            safe_unforwarded_non_ephemeral: true,
            body,
        })
    }
}

#[derive(Deserialize)]
pub(super) struct GroupTextBody {
    content: GroupTextContent,
}
#[derive(Deserialize)]
struct GroupTextContent {
    text: GroupFormattedBody,
}
#[derive(Deserialize)]
struct GroupFormattedBody {
    text: String,
}
impl GroupTextBody {
    pub(super) fn into_text(self) -> String {
        self.content.text.text
    }
}

impl MessageHeader {
    fn check_fresh(&self, now_secs: u64) -> Result<()> {
        ensure!(
            self.message_id > 0
                && self.sent_at_secs > 0
                && self.sent_at_secs <= now_secs
                && now_secs - self.sent_at_secs <= MAX_ACCOUNT_EVENT_AGE_SECS,
            "account message stale"
        );
        Ok(())
    }
    fn into_text(self, body: String) -> Result<TextUpdate> {
        ensure!(
            !matches!(self.kind, TextKind::Media(_) | TextKind::LiveAttachment(_)),
            "account live attachment body denied"
        );
        let body = if let TextKind::Sticker(format) = self.kind {
            format
                .describe(Some(&body))
                .ok_or_else(|| anyhow::Error::msg("account sticker emoji denied"))?
        } else {
            body
        };
        if self.kind == TextKind::RegularEmoji {
            // The pinned TDLib schema identifies a regular emoji (not custom)
            // and supplies its corresponding Unicode string. Keep only that
            // small text representation; no sticker, sound, or file fetch.
            ensure!(is_bounded_emoji(&body), "account regular emoji text denied");
        }
        self.into_update(body)
    }

    #[cfg(feature = "native-calls")]
    fn into_attachment_metadata(self) -> Result<TextUpdate> {
        let TextKind::LiveAttachment(kind) = self.kind else {
            anyhow::bail!("account live attachment metadata absent");
        };
        self.into_update(kind.describe().into())
    }

    fn into_update(self, body: String) -> Result<TextUpdate> {
        ensure!(
            body.len() <= MAX_ACCOUNT_TEXT_BYTES && !body.trim().is_empty(),
            "account plain text denied"
        );
        Ok(TextUpdate {
            chat_id: ChatId::from_private(self.chat_id)
                .ok_or_else(|| anyhow::Error::msg("invalid account private chat ID"))?,
            sender_id: self.sender_id,
            message_id: self.message_id,
            sent_at_secs: self.sent_at_secs,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
            body,
        })
    }
}

#[derive(Deserialize)]
struct BodyEnvelope {
    message: BodyMessage,
}
#[derive(Deserialize)]
struct BodyMessage {
    content: BodyContent,
}
#[derive(Deserialize)]
struct BodyContent {
    text: BodyText,
}
#[derive(Deserialize)]
struct BodyText {
    text: String,
}
#[derive(Deserialize)]
struct EmojiEnvelope {
    message: EmojiMessage,
}
#[derive(Deserialize)]
struct EmojiMessage {
    content: EmojiContent,
}
#[derive(Deserialize)]
struct EmojiContent {
    emoji: String,
}

#[derive(Deserialize)]
struct StickerEnvelope {
    message: StickerMessage,
}
#[derive(Deserialize)]
struct StickerMessage {
    content: StickerContent,
}
#[derive(Deserialize)]
struct StickerContent {
    sticker: StickerBody,
}
#[derive(Deserialize)]
struct StickerBody {
    emoji: String,
}

#[derive(Deserialize)]
struct PhotoEnvelope {
    message: PhotoMessage,
}
#[derive(Deserialize)]
struct PhotoMessage {
    content: PhotoContent,
}
#[derive(Deserialize)]
struct PhotoContent {
    #[serde(rename = "@type")]
    kind: String,
    photo: PhotoMeta,
    video: Option<IgnoredAny>,
    caption: CaptionBody,
    has_spoiler: bool,
    is_secret: bool,
}
#[derive(Deserialize)]
struct CaptionBody {
    #[serde(rename = "@type")]
    kind: String,
    text: String,
    entities: Vec<IgnoredAny>,
}
#[derive(Deserialize)]
struct PhotoMeta {
    #[serde(rename = "@type")]
    kind: String,
    has_stickers: bool,
    sizes: Vec<Option<PhotoSize>>,
}
#[derive(Deserialize)]
struct PhotoSize {
    #[serde(rename = "@type")]
    kind: String,
    photo: MediaFile,
    width: i32,
    height: i32,
}
#[derive(Deserialize)]
struct MediaFile {
    #[serde(rename = "@type")]
    kind: String,
    id: i32,
    size: Int53,
    expected_size: Int53,
}
impl PhotoContent {
    fn descriptor(self) -> Result<(DeferredMediaDescriptor, String)> {
        ensure!(
            self.kind == "messagePhoto"
                && self.photo.kind == "photo"
                && !self.has_spoiler
                && !self.is_secret
                && self.video.is_none()
                && !self.photo.has_stickers
                && !self.photo.sizes.is_empty()
                && self.photo.sizes.len() <= 16
                && self.caption.kind == "formattedText"
                && self.caption.entities.is_empty()
                && self.caption.text.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account photo descriptor denied"
        );
        let descriptor = self
            .photo
            .sizes
            .into_iter()
            .flatten()
            .filter(|s| s.kind == "photoSize" && s.photo.kind == "file")
            .filter_map(|s| {
                DeferredMediaDescriptor::photo(
                    s.photo.id,
                    s.photo.size.get(),
                    s.photo.expected_size.get(),
                    s.width,
                    s.height,
                )
                .ok()
                .map(|d| {
                    (
                        (
                            i64::from(s.width) * i64::from(s.height),
                            s.width,
                            s.height,
                            -i64::from(s.photo.id),
                        ),
                        d,
                    )
                })
            })
            .max_by_key(|(key, _)| *key)
            .map(|(_, d)| d)
            .ok_or_else(|| anyhow::Error::msg("account photo no bounded variant"))?;
        Ok((descriptor, self.caption.text))
    }
}

#[derive(Deserialize)]
struct DocumentEnvelope {
    message: DocumentMessage,
}
#[derive(Deserialize)]
struct DocumentMessage {
    content: DocumentContent,
}
#[derive(Deserialize)]
struct DocumentContent {
    #[serde(rename = "@type")]
    kind: String,
    document: DocumentMeta,
    caption: CaptionBody,
}
#[derive(Deserialize)]
struct DocumentMeta {
    #[serde(rename = "@type")]
    kind: String,
    mime_type: String,
    document: MediaFile,
}
impl DocumentContent {
    fn descriptor(self) -> Result<(DeferredMediaDescriptor, String)> {
        ensure!(
            self.kind == "messageDocument"
                && self.document.kind == "document"
                && self.document.document.kind == "file"
                && self.caption.kind == "formattedText"
                && self.caption.entities.is_empty()
                && self.caption.text.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account document descriptor denied"
        );
        let file = self.document.document;
        Ok((
            DeferredMediaDescriptor::document(
                file.id,
                file.size.get(),
                file.expected_size.get(),
                &self.document.mime_type,
            )?,
            self.caption.text,
        ))
    }
}

#[derive(Deserialize)]
struct AudioEnvelope {
    message: AudioMessage,
}
#[derive(Deserialize)]
struct AudioMessage {
    content: AudioContent,
}
#[derive(Deserialize)]
struct AudioContent {
    #[serde(rename = "@type")]
    kind: String,
    voice_note: Option<VoiceMeta>,
    audio: Option<AudioMeta>,
    caption: CaptionBody,
    is_secret: Option<bool>,
}
#[derive(Deserialize)]
struct VoiceMeta {
    #[serde(rename = "@type")]
    kind: String,
    duration: i32,
    mime_type: String,
    voice: MediaFile,
}
#[derive(Deserialize)]
struct AudioMeta {
    #[serde(rename = "@type")]
    kind: String,
    duration: i32,
    mime_type: String,
    audio: MediaFile,
}
impl AudioContent {
    fn descriptor(self) -> Result<(DeferredMediaDescriptor, String)> {
        ensure!(
            self.caption.kind == "formattedText"
                && self.caption.entities.is_empty()
                && self.caption.text.is_empty(),
            "account audio caption denied"
        );
        let descriptor = match (self.kind.as_str(), self.voice_note, self.audio) {
            ("messageVoiceNote", Some(voice), None)
                if self.is_secret.is_none()
                    && voice.kind == "voiceNote"
                    && voice.voice.kind == "file" =>
            {
                DeferredMediaDescriptor::voice_note(
                    voice.voice.id,
                    voice.voice.size.get(),
                    voice.voice.expected_size.get(),
                    voice.duration,
                    &voice.mime_type,
                )?
            }
            ("messageAudio", None, Some(audio))
                if self.is_secret.is_none()
                    && audio.kind == "audio"
                    && audio.audio.kind == "file" =>
            {
                DeferredMediaDescriptor::audio_file(
                    audio.audio.id,
                    audio.audio.size.get(),
                    audio.audio.expected_size.get(),
                    audio.duration,
                    &audio.mime_type,
                )?
            }
            _ => anyhow::bail!("account audio descriptor denied"),
        };
        Ok((descriptor, self.caption.text))
    }
}

pub(super) enum ProjectedInbound {
    Text(SelectiveTextReceipt, TextUpdate),
    Media(SelectiveMediaReceipt, DeferredMediaDescriptor, String),
    AlbumMember(MediaAlbumMember),
}

const ALBUM_QUIET: Duration = Duration::from_millis(700);
const ALBUM_LIMIT: Duration = Duration::from_millis(1500);
const MAX_PENDING_ALBUMS: usize = 4;
const MAX_PENDING_ALBUM_MEMBERS: usize = 10;

struct PendingAlbum {
    members: Option<Vec<MediaAlbumMember>>,
    first: Instant,
    last: Instant,
}

/// Only projection receipts and bounded captions enter this native-owner-local
/// collector. It never retains raw TDLib updates or opens any media file.
#[derive(Default)]
pub(super) struct MediaAlbumCollector {
    pending: BTreeMap<i64, PendingAlbum>,
}
impl MediaAlbumCollector {
    pub(super) fn push(&mut self, member: MediaAlbumMember, now: Instant) -> Result<()> {
        self.pending.retain(|_, album| {
            let expired = now.saturating_duration_since(album.first) >= ALBUM_LIMIT;
            // An eligible due album belongs to take_ready, not insertion cleanup.
            // Dropping it here would lose the observed members when a receive
            // crosses the hard deadline before the native owner's next flush.
            match &album.members {
                Some(members) => {
                    (!expired || members.len() >= 2)
                        && members.iter().all(MediaAlbumMember::is_current)
                }
                None => !expired,
            }
        });
        ensure!(member.is_current(), "account media album member expired");
        let album_id = member.album_id();
        let total_bytes: u64 = self
            .pending
            .values()
            .filter_map(|album| album.members.as_ref())
            .flatten()
            .map(MediaAlbumMember::download_limit)
            .sum();
        if !self.pending.contains_key(&album_id) {
            ensure!(
                self.pending.len() < MAX_PENDING_ALBUMS,
                "account media album collector full"
            );
            self.pending.insert(
                album_id,
                PendingAlbum {
                    members: Some(Vec::new()),
                    first: now,
                    last: now,
                },
            );
        }
        let album = self
            .pending
            .get_mut(&album_id)
            .ok_or_else(|| anyhow::Error::msg("account media album absent"))?;
        let Some(members) = album.members.as_mut() else {
            anyhow::bail!("account media album retired")
        };
        ensure!(
            now.saturating_duration_since(album.first) < ALBUM_LIMIT,
            "account media album settlement due"
        );
        if members
            .iter()
            .any(|old| old.message_id() == member.message_id())
        {
            return Ok(());
        }
        if members.first().is_some_and(|old| !old.same_scope(&member))
            || members.len() >= MAX_PENDING_ALBUM_MEMBERS
            || total_bytes + member.download_limit() > MAX_ACCOUNT_ALBUM_BYTES
        {
            album.members = None;
            anyhow::bail!("account media album scope or capacity denied");
        }
        members.push(member);
        album.last = now;
        Ok(())
    }

    pub(super) fn take_ready(&mut self, now: Instant) -> Vec<Vec<MediaAlbumMember>> {
        let mut ready = Vec::new();
        self.pending.retain(|_, album| {
            let Some(members) = album.members.as_mut() else {
                return now.saturating_duration_since(album.first) < ALBUM_LIMIT;
            };
            if !members.iter().all(MediaAlbumMember::is_current) {
                return false;
            }
            let settled = now.saturating_duration_since(album.last) >= ALBUM_QUIET;
            let expired = now.saturating_duration_since(album.first) >= ALBUM_LIMIT;
            if members.len() >= 2
                && (settled || expired || members.len() == MAX_PENDING_ALBUM_MEMBERS)
            {
                members.sort_unstable_by_key(MediaAlbumMember::message_id);
                ready.push(std::mem::take(members));
                return false;
            }
            !expired
        });
        ready
    }

    pub(super) fn retire_deleted(&mut self, ids: &[u64]) {
        for album in self.pending.values_mut() {
            if album.members.as_ref().is_some_and(|members| {
                members
                    .iter()
                    .any(|member| ids.contains(&member.message_id()))
            }) {
                album.members = None;
            }
        }
    }
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }
}

#[derive(Deserialize)]
struct ChecklistEnvelope {
    message: ChecklistMessage,
}
#[derive(Deserialize)]
struct ChecklistMessage {
    content: ChecklistContent,
}
#[derive(Deserialize)]
struct ChecklistContent {
    #[serde(rename = "@type")]
    kind: String,
    list: ChecklistBody,
}
#[derive(Deserialize)]
struct ChecklistBody {
    #[serde(rename = "@type")]
    kind: String,
    title: ChecklistText,
    tasks: Vec<ChecklistBodyTask>,
}
#[derive(Deserialize)]
struct ChecklistText {
    #[serde(rename = "@type")]
    kind: String,
    text: String,
    entities: Vec<IgnoredAny>,
}
#[derive(Deserialize)]
struct ChecklistBodyTask {
    #[serde(rename = "@type")]
    kind: String,
    id: i32,
    text: ChecklistText,
    completion_date: i32,
}
impl ChecklistContent {
    fn describe(self) -> Result<String> {
        ensure!(
            self.kind == "messageChecklist"
                && self.list.kind == "checklist"
                && self.list.title.kind == "formattedText"
                && self.list.title.entities.is_empty()
                && bounded_task_count(self.list.tasks.len()),
            "account checklist title denied"
        );
        let tasks = self
            .list
            .tasks
            .into_iter()
            .map(|task| {
                ensure!(
                    task.kind == "checklistTask"
                        && task.text.kind == "formattedText"
                        && task.text.entities.is_empty()
                        && task.completion_date >= 0,
                    "account checklist task denied"
                );
                ChecklistTask::new(task.id, &task.text.text, task.completion_date != 0)
                    .ok_or_else(|| anyhow::Error::msg("account checklist task denied"))
            })
            .collect::<Result<Vec<_>>>()?;
        describe_checklist(&self.list.title.text, &tasks)
            .ok_or_else(|| anyhow::Error::msg("account checklist snapshot denied"))
    }
}

trait ProjectionSource {
    fn envelope(&self) -> Result<Envelope>;
    #[cfg(all(test, unix))]
    fn header(
        &self,
        enrolled: AccountEnrollment,
        now_secs: u64,
        allow_live_attachments: bool,
    ) -> Result<MessageHeader> {
        self.envelope()?.validate(
            (enrolled.owner_chat_id, enrolled.owner_id),
            now_secs,
            allow_live_attachments,
        )
    }
    fn body(&self, kind: TextKind) -> Result<String>;
    fn media(&self, kind: DeferredMediaKind) -> Result<(DeferredMediaDescriptor, String)>;
}
fn capture_actor_message<S: ProjectionSource>(
    source: &S,
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    now_secs: u64,
) -> Result<ProjectedInbound> {
    let enrolled = window.enrollment();
    let envelope = source.envelope()?;
    let window = window.select_private_peer(
        u64::try_from(envelope.message.chat_id.get())?,
        u64::try_from(envelope.message.sender_id.user_id.get())?,
    )?;
    let peer = window.private_peer();
    let header = envelope.validate(peer, now_secs, false)?;
    ensure!(
        peer == (enrolled.owner_chat_id, enrolled.owner_id)
            || matches!(header.kind, TextKind::Plain | TextKind::RegularEmoji),
        "account trusted private peer content denied"
    );
    if let TextKind::Media(kind) = header.kind {
        if let Some(album_id) = header.album_id {
            let receipt = channel.capture_selective_album(
                window,
                header.message_id,
                header.sent_at_secs,
                album_id,
                kind,
            )?;
            receipt.check_projection_deadline()?;
            let (descriptor, caption) = source.media(kind)?;
            return Ok(ProjectedInbound::AlbumMember(MediaAlbumMember::new(
                receipt, descriptor, caption,
            )?));
        }
        let receipt = channel.capture_selective_media(
            window,
            header.message_id,
            header.sent_at_secs,
            kind,
        )?;
        receipt.check_projection_deadline()?;
        let (descriptor, caption) = source.media(kind)?;
        return Ok(ProjectedInbound::Media(receipt, descriptor, caption));
    }
    let (receipt, text) = capture_text_from_header(source, channel, window, header)?;
    Ok(ProjectedInbound::Text(receipt, text))
}
fn capture_text_from_header<S: ProjectionSource>(
    source: &S,
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    header: MessageHeader,
) -> Result<(SelectiveTextReceipt, TextUpdate)> {
    ensure!(
        !matches!(
            header.kind,
            TextKind::Media(_) | TextKind::LiveAttachment(_)
        ),
        "media is not text"
    );
    let receipt =
        channel.capture_selective_receive(window, header.message_id, header.sent_at_secs)?;
    receipt.check_projection_deadline()?;
    let body = source.body(header.kind)?;
    Ok((receipt, header.into_text(body)?))
}

#[cfg(feature = "native-calls")]
fn capture_actor_header<S: ProjectionSource>(
    source: &S,
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    now_secs: u64,
    allow_live_attachments: bool,
) -> Result<(MessageHeader, SelectiveTextReceipt)> {
    let enrolled = window.enrollment();
    let header = source.envelope()?.validate(
        (enrolled.owner_chat_id, enrolled.owner_id),
        now_secs,
        allow_live_attachments,
    )?;
    let receipt =
        channel.capture_selective_receive(window, header.message_id, header.sent_at_secs)?;
    receipt.check_projection_deadline()?;
    Ok((header, receipt))
}

#[cfg(feature = "native-calls")]
pub(super) enum LiveProjectedInput {
    Text(Box<SelectiveTextReceipt>, TextUpdate),
    Notice(zeroclaw_channels::telegram_account::LiveInputNotice),
}

#[cfg(feature = "native-calls")]
fn capture_actor_live_input<S: ProjectionSource>(
    source: &S,
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    now_secs: u64,
    supports_text: bool,
) -> Result<LiveProjectedInput> {
    use zeroclaw_channels::telegram_account::LiveInputNotice;
    let (header, receipt) = capture_actor_header(source, channel, window, now_secs, true)?;
    if matches!(header.kind, TextKind::LiveAttachment(_)) {
        return if supports_text {
            Ok(LiveProjectedInput::Text(
                Box::new(receipt),
                header.into_attachment_metadata()?,
            ))
        } else {
            Ok(LiveProjectedInput::Notice(
                LiveInputNotice::unsupported_media(receipt),
            ))
        };
    }
    if !supports_text {
        return Ok(LiveProjectedInput::Notice(LiveInputNotice::unsupported(
            receipt,
        )));
    }
    let text = header.into_text(source.body(header.kind)?)?;
    Ok(LiveProjectedInput::Text(Box::new(receipt), text))
}

#[cfg(all(test, unix))]
fn capture_actor_text<S: ProjectionSource>(
    source: &S,
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    now_secs: u64,
) -> Result<(SelectiveTextReceipt, TextUpdate)> {
    match capture_actor_message(source, channel, window, now_secs)? {
        ProjectedInbound::Text(receipt, text) => Ok((receipt, text)),
        ProjectedInbound::Media(..) | ProjectedInbound::AlbumMember(..) => {
            anyhow::bail!("media is not text")
        }
    }
}
impl ProjectionSource for ProjectedUpdate<'_> {
    fn envelope(&self) -> Result<Envelope> {
        self.project::<Envelope>()
            .map_err(|_| anyhow::Error::msg("account native metadata malformed"))
    }
    fn body(&self, kind: TextKind) -> Result<String> {
        match kind {
            TextKind::Plain => self
                .project::<BodyEnvelope>()
                .map(|body| body.message.content.text.text),
            TextKind::RegularEmoji => self
                .project::<EmojiEnvelope>()
                .map(|body| body.message.content.emoji),
            TextKind::Sticker(_) => self
                .project::<StickerEnvelope>()
                .map(|body| body.message.content.sticker.emoji),
            TextKind::Media(_) => anyhow::bail!("media is not text"),
            TextKind::LiveAttachment(_) => anyhow::bail!("account live attachment body denied"),
            TextKind::Checklist => {
                return self
                    .project::<ChecklistEnvelope>()
                    .map_err(|_| anyhow::Error::msg("account checklist body malformed"))?
                    .message
                    .content
                    .describe();
            }
        }
        .map_err(|_| anyhow::Error::msg("account native body malformed"))
    }
    fn media(&self, kind: DeferredMediaKind) -> Result<(DeferredMediaDescriptor, String)> {
        match kind {
            DeferredMediaKind::Photo => self
                .project::<PhotoEnvelope>()
                .map_err(|_| anyhow::Error::msg("account photo body malformed"))?
                .message
                .content
                .descriptor(),
            DeferredMediaKind::Document => self
                .project::<DocumentEnvelope>()
                .map_err(|_| anyhow::Error::msg("account document body malformed"))?
                .message
                .content
                .descriptor(),
            DeferredMediaKind::VoiceNote | DeferredMediaKind::AudioFile => self
                .project::<AudioEnvelope>()
                .map_err(|_| anyhow::Error::msg("account audio body malformed"))?
                .message
                .content
                .descriptor(),
        }
    }
}
/// Call only within the same borrowed native receive callback, on the
/// dedicated native owner thread. The owner must process identity and
/// authorization updates before requesting another window; this routine
/// is not itself a receive loop. The exact ClientId must be independently
/// correlated by that owner with the verified account enrollment.
pub(super) fn capture_projected_message(
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    expected_client: ClientId,
    actual_client: ClientId,
    update: &ProjectedUpdate<'_>,
) -> Result<ProjectedInbound> {
    ensure!(
        actual_client == expected_client && update.kind() == "updateNewMessage",
        "account native receive client/update denied"
    );
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    capture_actor_message(update, channel, window, now_secs)
}

/// Capture one exact current live input. Unsupported capabilities get a
/// metadata-only local notice; supported semantic text uses the same decoder
/// as ordinary chat. Neither route can fall back to the ordinary agent.
#[cfg(feature = "native-calls")]
pub(super) fn capture_projected_live_input(
    channel: &TelegramAccountChannel,
    window: SelectiveReceiveWindow,
    expected_client: ClientId,
    actual_client: ClientId,
    update: &ProjectedUpdate<'_>,
    supports_text: bool,
) -> Result<LiveProjectedInput> {
    ensure!(
        actual_client == expected_client && update.kind() == "updateNewMessage",
        "account native receive client/update denied"
    );
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    capture_actor_live_input(update, channel, window, now_secs, supports_text)
}

#[cfg(all(test, unix))]
pub(super) fn raw_fixture(date: u64) -> serde_json::Value {
    serde_json::json!({
        "@type":"updateNewMessage",
        "message":{
            "@type":"message","id":7,"chat_id":42,
            "sender_id":{"@type":"messageSenderUser","user_id":42},
            "date":date,"edit_date":0,"is_outgoing":false,"is_from_offline":false,
            "can_be_saved":true,"has_timestamped_media":false,"is_channel_post":false,
            "is_paid_star_suggested_post":false,"is_paid_gram_suggested_post":false,
            "self_destruct_in":0.0,"auto_delete_in":0.0,"via_bot_user_id":0,
            "sender_business_bot_user_id":0,"paid_message_star_count":0,
            "media_album_id":"0","ephemeral_message_id":0,
            "content":{"@type":"messageText","text":{"@type":"formattedText","text":"synthetic owner text","entities":[]}}
        }
    })
}

#[cfg(all(test, unix))]
struct RawFixture<'a> {
    wire: &'a str,
    body_calls: std::cell::Cell<usize>,
}
#[cfg(all(test, unix))]
impl ProjectionSource for RawFixture<'_> {
    fn envelope(&self) -> Result<Envelope> {
        serde_json::from_str::<Envelope>(self.wire)
            .map_err(|_| anyhow::Error::msg("fixture metadata malformed"))
    }
    fn body(&self, kind: TextKind) -> Result<String> {
        self.body_calls.set(self.body_calls.get() + 1);
        match kind {
            TextKind::Plain => serde_json::from_str::<BodyEnvelope>(self.wire)
                .map(|body| body.message.content.text.text),
            TextKind::RegularEmoji => serde_json::from_str::<EmojiEnvelope>(self.wire)
                .map(|body| body.message.content.emoji),
            TextKind::Sticker(_) => serde_json::from_str::<StickerEnvelope>(self.wire)
                .map(|body| body.message.content.sticker.emoji),
            TextKind::Media(_) => anyhow::bail!("media is not text"),
            TextKind::LiveAttachment(_) => anyhow::bail!("account live attachment body denied"),
            TextKind::Checklist => {
                return serde_json::from_str::<ChecklistEnvelope>(self.wire)
                    .map_err(|_| anyhow::Error::msg("fixture checklist body malformed"))?
                    .message
                    .content
                    .describe();
            }
        }
        .map_err(|_| anyhow::Error::msg("fixture body malformed"))
    }
    fn media(&self, kind: DeferredMediaKind) -> Result<(DeferredMediaDescriptor, String)> {
        self.body_calls.set(self.body_calls.get() + 1);
        match kind {
            DeferredMediaKind::Photo => serde_json::from_str::<PhotoEnvelope>(self.wire)
                .map_err(|_| anyhow::Error::msg("fixture photo malformed"))?
                .message
                .content
                .descriptor(),
            DeferredMediaKind::Document => serde_json::from_str::<DocumentEnvelope>(self.wire)
                .map_err(|_| anyhow::Error::msg("fixture document malformed"))?
                .message
                .content
                .descriptor(),
            DeferredMediaKind::VoiceNote | DeferredMediaKind::AudioFile => {
                serde_json::from_str::<AudioEnvelope>(self.wire)
                    .map_err(|_| anyhow::Error::msg("fixture audio malformed"))?
                    .message
                    .content
                    .descriptor()
            }
        }
    }
}
#[cfg(all(test, unix))]
pub(super) fn capture_fixture(
    channel: &TelegramAccountChannel,
    epoch: zeroclaw_channels::telegram_account::NativeIdentityEpoch,
    wire: serde_json::Value,
) -> Result<(SelectiveTextReceipt, TextUpdate)> {
    let wire = wire.to_string();
    let source = RawFixture {
        wire: &wire,
        body_calls: std::cell::Cell::new(0),
    };
    let window = channel.begin_selective_receive_for(epoch)?;
    capture_actor_text(&source, channel, window, crate::test_support::now())
}

// Workspace-only test source, shared with the Bot API tests. The native
// crate is unpublished; this adds no public test API or runtime dependency.
#[cfg(all(test, unix))]
#[path = "../../zeroclaw-channels/src/telegram_inbound_contract.rs"]
mod inbound_contract;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{Actor, ENROLLMENT, now};
    use std::cell::Cell;

    #[tokio::test]
    async fn photo_projection_captures_only_enrolled_owner_and_bounded_static_variant() {
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (receipt,descriptor,caption)=std::thread::spawn(move || {
            let size=|id,bytes,width,height| serde_json::json!({"@type":"photoSize","width":width,"height":height,"photo":{"@type":"file","id":id,"size":bytes,"expected_size":bytes,"local":{"path":"/ignored"}}});
            let mut raw=raw_fixture(now());
            raw["message"]["content"]=serde_json::json!({
                "@type":"messagePhoto","photo":{"@type":"photo","has_stickers":false,"sizes":[size(7,128,320,240),size(8,256,640,480),size(9,3_000_000,1280,960)]},
                "video":null,"caption":{"@type":"formattedText","text":"what is this?","entities":[]},"has_spoiler":false,"is_secret":false
            });
            let mut wrong=raw.clone();
            wrong["message"]["chat_id"]=43.into();
            let wire=wrong.to_string();
            let source=RawFixture { wire:&wire,body_calls:Cell::new(0) };
            let window=channel.begin_selective_receive_for(epoch).unwrap();
            assert!(capture_actor_message(&source,&channel,window,now()).is_err());
            assert_eq!(source.body_calls.get(),0);
            for flag in ["has_spoiler","is_secret"] {
                let mut denied=raw.clone();
                denied["message"]["content"][flag]=true.into();
                let wire=denied.to_string();
                let source=RawFixture {wire:&wire,body_calls:Cell::new(0)};
                let window=channel.begin_selective_receive_for(epoch).unwrap();
                assert!(capture_actor_message(&source,&channel,window,now()).is_err());
            }
            let wire=raw.to_string();
            let source=RawFixture {wire:&wire,body_calls:Cell::new(0)};
            let window=channel.begin_selective_receive_for(epoch).unwrap();
            match capture_actor_message(&source,&channel,window,now()).unwrap() {
                ProjectedInbound::Media(receipt,descriptor,caption)=>(receipt,descriptor,caption),
                _=>panic!("expected photo"),
            }
        }).join().unwrap();
        assert_eq!(descriptor.file_id(), 8);
        assert_eq!(caption, "what is this?");
        actor.channel.revoke_native_chat_consent().await.unwrap();
        assert!(
            actor
                .channel
                .submit_selective_media(receipt, descriptor, caption)
                .await
                .is_err()
        );
        actor.channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn album_projection_keeps_original_members_rejects_mixed_and_never_projects_guest_body() {
        for (document, mixed) in [(false, false), (true, false), (true, true)] {
            let actor = Actor::open().await;
            let channel = actor.channel.clone();
            let epoch = actor.epoch;
            let mut collector = std::thread::spawn(move || {
                let start = Instant::now();
                let mut collector = MediaAlbumCollector::default();
                for (id, caption) in [(8, "second"), (7, "first")] {
                    let mut raw = raw_fixture(now());
                    raw["message"]["id"] = id.into();
                    raw["message"]["media_album_id"] = "-42".into();
                    raw["message"]["content"] = if document && !(mixed && id == 7) {
                        let mime = if id == 7 { "application/pdf" } else { "text/csv" };
                        serde_json::json!({
                            "@type":"messageDocument",
                            "document":{"@type":"document","mime_type":mime,
                            "file_name":"../../untrusted", "document":{"@type":"file","id":id,
                            "size":128,"expected_size":128,"local":{"path":"/ignored"}}},
                            "caption":{"@type":"formattedText","text":caption,"entities":[]}
                        })
                    } else {
                        serde_json::json!({
                            "@type":"messagePhoto", "photo":{"@type":"photo","has_stickers":false,
                            "sizes":[{"@type":"photoSize","width":1,"height":1,
                            "photo":{"@type":"file","id":id,"size":128,"expected_size":128,"local":{"path":"/ignored"}}}]},
                            "video":null,"caption":{"@type":"formattedText","text":caption,"entities":[]},
                            "has_spoiler":false,"is_secret":false
                        })
                    };
                    let mut guest = raw.clone();
                    guest["message"]["chat_id"] = 43.into();
                    let wire = guest.to_string();
                    let source = RawFixture {wire: &wire, body_calls: Cell::new(0)};
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    assert!(capture_actor_message(&source, &channel, window, now()).is_err());
                    assert_eq!(source.body_calls.get(), 0);
                    let wire = raw.to_string();
                    let source = RawFixture {wire: &wire, body_calls: Cell::new(0)};
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    let ProjectedInbound::AlbumMember(member) =
                        capture_actor_message(&source, &channel, window, now()).unwrap()
                    else { panic!("expected album member") };
                    assert_eq!(collector.push(member, start).is_err(), mixed && id == 7);
                }
                assert!(collector.take_ready(start).is_empty());
                collector
            }).join().unwrap();
            let groups = collector.take_ready(Instant::now() + Duration::from_secs(1));
            if mixed {
                assert!(
                    groups.is_empty(),
                    "mixed eligible media must retire the album"
                );
            } else {
                assert_eq!(groups.len(), 1);
                let members = &groups[0];
                assert_eq!(
                    members.iter().map(|m| m.message_id()).collect::<Vec<_>>(),
                    [7, 8]
                );
                actor.channel.revoke_native_chat_consent().await.unwrap();
                assert!(
                    actor
                        .channel
                        .submit_selective_album(groups.into_iter().next().unwrap())
                        .await
                        .is_err()
                );
            }
            actor.channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn photo_album_due_at_hard_limit_survives_next_member_before_flush() {
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        std::thread::spawn(move || {
            for next_album_id in [-42, -43] {
                let start = Instant::now();
                let mut collector = MediaAlbumCollector::default();
                let member = |album_id, message_id| {
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    let receipt = channel
                        .capture_selective_album(
                            window,
                            message_id,
                            now(),
                            album_id,
                            DeferredMediaKind::Photo,
                        )
                        .unwrap();
                    MediaAlbumMember::new(
                        receipt,
                        DeferredMediaDescriptor::photo(9, 128, 128, 1, 1).unwrap(),
                        String::new(),
                    )
                    .unwrap()
                };
                // Incoming members are frequent enough to keep resetting the
                // quiet timer, so the absolute limit (not quiet time) settles A.
                for (id, elapsed) in [(7, 0), (8, 650), (9, 1300)] {
                    let observed = start + Duration::from_millis(elapsed);
                    collector.push(member(-42, id), observed).unwrap();
                    assert!(collector.take_ready(observed).is_empty());
                }
                // NativeOwner receives a new event before its post-event flush.
                let observed = start + Duration::from_millis(1501);
                let insertion = collector.push(member(next_album_id, 10), observed);
                assert_eq!(insertion.is_ok(), next_album_id != -42);
                let ready = collector.take_ready(observed);
                assert_eq!(ready.len(), 1);
                assert_eq!(
                    ready[0]
                        .iter()
                        .map(MediaAlbumMember::message_id)
                        .collect::<Vec<_>>(),
                    [7, 8, 9]
                );
                assert!(collector.take_ready(observed).is_empty());
                if next_album_id == -43 {
                    collector
                        .push(member(-43, 11), observed + Duration::from_millis(50))
                        .unwrap();
                    let next = collector.take_ready(observed + Duration::from_millis(800));
                    assert_eq!(next.len(), 1);
                    assert_eq!(
                        next[0]
                            .iter()
                            .map(MediaAlbumMember::message_id)
                            .collect::<Vec<_>>(),
                        [10, 11]
                    );
                }
            }
        })
        .join()
        .unwrap();
        actor.channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn audio_projection_only_captures_ordinary_owner_voice_or_audio_metadata() {
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        std::thread::spawn(move || {
            for (id, kind, content, file) in [
                (7, DeferredMediaKind::VoiceNote, serde_json::json!({
                    "@type":"messageVoiceNote", "is_listened":false,
                    "voice_note":{"@type":"voiceNote","duration":2,"mime_type":"audio/mp4","voice":{"@type":"file","id":9,"size":128,"expected_size":128,"local":{"path":"/untrusted"}}}
                }), "voice_note"),
                (8, DeferredMediaKind::AudioFile, serde_json::json!({
                    "@type":"messageAudio",
                    "audio":{"@type":"audio","duration":2,"mime_type":"audio/mp4","file_name":"../../untrusted.m4a","audio":{"@type":"file","id":9,"size":128,"expected_size":128,"local":{"path":"/untrusted"}}}
                }), "audio"),
            ] {
                let mut raw = raw_fixture(now());
                raw["message"]["id"] = id.into();
                raw["message"]["content"] = content;
                raw["message"]["content"]["caption"] = serde_json::json!({"@type":"formattedText","text":"","entities":[]});
                for (field, value) in [
                    ("photo", serde_json::json!({"@type":"photo","has_stickers":false,"sizes":[]})),
                    ("text", serde_json::json!({"@type":"formattedText","text":"injected","entities":[]})),
                ] {
                    let mut mixed = raw.clone();
                    mixed["message"]["content"][field] = value;
                    let wire = mixed.to_string();
                    let source = RawFixture { wire: &wire, body_calls: Cell::new(0) };
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    assert!(capture_actor_message(&source, &channel, window, now()).is_err());
                    assert_eq!(source.body_calls.get(), 0);
                }
                let mut denied = raw.clone();
                denied["message"]["content"][file]["mime_type"] = "application/octet-stream".into();
                let wire = denied.to_string();
                let source = RawFixture { wire: &wire, body_calls: Cell::new(0) };
                let window = channel.begin_selective_receive_for(epoch).unwrap();
                assert!(capture_actor_message(&source, &channel, window, now()).is_err());
                assert_eq!(source.body_calls.get(), 1);
                let wire = raw.to_string();
                let source = RawFixture { wire:&wire, body_calls:Cell::new(0) };
                let window = channel.begin_selective_receive_for(epoch).unwrap();
                match capture_actor_message(&source, &channel, window, now()).unwrap() {
                    ProjectedInbound::Media(_, descriptor, caption) => {
                        assert_eq!(descriptor.kind(), kind);
                        assert_eq!(descriptor.file_id(), 9);
                        assert!(caption.is_empty());
                    }
                    _ => panic!("expected account audio descriptor"),
                }
            }
        }).join().unwrap();
        actor.channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn document_projection_checks_owner_before_body_and_never_uses_filename() {
        use zeroclaw_api::channel::Channel;
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (receipt, descriptor, caption) = std::thread::spawn(move || {
            let mut raw = raw_fixture(now());
            raw["message"]["content"] = serde_json::json!({
                "@type": "messageDocument",
                "document": {"@type":"document","mime_type":"application/pdf","file_name":"../../untrusted.pdf","document":{"@type":"file","id":9,"size":128,"expected_size":128,"local":{"path":"/untrusted"}}},
                "caption":{"@type":"formattedText","text":"read this","entities":[]}
            });
            let mut wrong = raw.clone();
            wrong["message"]["chat_id"] = 43.into();
            let wire = wrong.to_string();
            let source = RawFixture { wire: &wire, body_calls: Cell::new(0) };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            assert!(capture_actor_message(&source, &channel, window, now()).is_err());
            assert_eq!(source.body_calls.get(), 0);
            let mut wrong = raw.clone();
            wrong["message"]["content"]["document"]["mime_type"] = "application/octet-stream".into();
            let wire = wrong.to_string();
            let source = RawFixture { wire: &wire, body_calls: Cell::new(0) };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            assert!(capture_actor_message(&source, &channel, window, now()).is_err());
            assert_eq!(source.body_calls.get(), 1);
            let wire = raw.to_string();
            let source = RawFixture { wire: &wire, body_calls: Cell::new(0) };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            match capture_actor_message(&source, &channel, window, now()).unwrap() {
                ProjectedInbound::Media(receipt, descriptor, caption) => (receipt, descriptor, caption),
                _ => panic!("expected document"),
            }
        }).join().unwrap();
        assert_eq!(descriptor.kind(), DeferredMediaKind::Document);
        assert_eq!(descriptor.file_id(), 9);
        assert_eq!(caption, "read this");
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let listener_channel = actor.channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(tx).await });
        actor
            .channel
            .submit_selective_media(receipt, descriptor, caption)
            .await
            .unwrap();
        let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(msg.content, "read this");
        assert!(msg.attachments.is_empty());
        assert!(actor.channel.admit_inbound(&msg).await.unwrap());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn owner_stickers_dispatch_metadata_without_projecting_file_or_bypassing_grant() {
        use zeroclaw_api::channel::Channel;
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let listener = ::zeroclaw_spawn::spawn!(async move { channel.listen(tx).await });
        use super::inbound_contract::{self, StickerFormat};
        for (index, case) in inbound_contract::STICKER_CASES.into_iter().enumerate() {
            let id = u64::try_from(index).unwrap() + 7;
            let format = match case.format {
                StickerFormat::Static => "stickerFormatWebp",
                StickerFormat::Animated => "stickerFormatTgs",
                StickerFormat::Video => "stickerFormatWebm",
            };
            let emoji = case.emoji.unwrap_or("");
            let channel = actor.channel.clone();
            let epoch = actor.epoch;
            let (receipt, update) = std::thread::spawn(move || {
                let raw = raw_sticker_fixture(now(), id, format, emoji);
                // Wrong peer and custom emoji never reach the body projection.
                for (path, replacement) in [
                    ("/message/chat_id", serde_json::json!(43)),
                    (
                        "/message/content/sticker/full_type",
                        serde_json::json!({"@type": "stickerFullTypeCustomEmoji"}),
                    ),
                ] {
                    let mut invalid = raw.clone();
                    *invalid.pointer_mut(path).unwrap() = replacement;
                    let wire = invalid.to_string();
                    let source = RawFixture {
                        wire: &wire,
                        body_calls: Cell::new(0),
                    };
                    let window = channel.begin_selective_receive_for(epoch).unwrap();
                    assert!(capture_actor_text(&source, &channel, window, now()).is_err());
                    assert_eq!(source.body_calls.get(), 0);
                }
                let wire = raw.to_string();
                let source = RawFixture {
                    wire: &wire,
                    body_calls: Cell::new(0),
                };
                let window = channel.begin_selective_receive_for(epoch).unwrap();
                let captured = capture_actor_text(&source, &channel, window, now()).unwrap();
                assert_eq!(source.body_calls.get(), 1);
                captured
            })
            .join()
            .unwrap();
            actor
                .channel
                .submit_selective_text(receipt, update)
                .await
                .unwrap();
            let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            inbound_contract::assert_inbound_message(case.name, &message, case.expected);
            assert!(actor.channel.admit_inbound(&message).await.unwrap());
        }
        actor.channel.close().await.unwrap();
        listener.abort();
    }

    #[tokio::test]
    async fn owner_checklist_snapshot_uses_exact_receipt_and_discards_completion_identity() {
        use zeroclaw_api::channel::Channel;
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let listener_channel = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(tx).await });
        let epoch = actor.epoch;
        let (receipt, update) = std::thread::spawn(move || {
            let raw = raw_checklist_fixture(now(), 7);
            let mut wrong = raw.clone();
            wrong["message"]["chat_id"] = 43.into();
            let wire = wrong.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: Cell::new(0),
            };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            assert!(capture_actor_text(&source, &channel, window, now()).is_err());
            assert_eq!(source.body_calls.get(), 0);
            let mut malformed = raw.clone();
            malformed["message"]["content"]["list"]["tasks"][1]["id"] = 1.into();
            let wire = malformed.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: Cell::new(0),
            };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            assert!(capture_actor_text(&source, &channel, window, now()).is_err());
            assert_eq!(source.body_calls.get(), 1);
            let wire = raw.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: Cell::new(0),
            };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            let captured = capture_actor_text(&source, &channel, window, now()).unwrap();
            assert_eq!(source.body_calls.get(), 1);
            captured
        })
        .join()
        .unwrap();
        actor
            .channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        inbound_contract::assert_inbound_message(
            inbound_contract::CHECKLIST_NAME,
            &message,
            inbound_contract::CHECKLIST_EXPECTED,
        );
        assert!(actor.channel.admit_inbound(&message).await.unwrap());
        actor.channel.close().await.unwrap();
        listener.abort();
    }

    #[tokio::test]
    async fn actual_actor_capture_precedes_body_and_revoked_window_never_decodes() {
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (receipt, update, stale_window) = std::thread::spawn(move || {
            let wire = raw_fixture(now()).to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: Cell::new(0),
            };
            let window = channel.begin_selective_receive_for(epoch).unwrap();
            let (receipt, update) = capture_actor_text(&source, &channel, window, now()).unwrap();
            assert_eq!(source.body_calls.get(), 1);
            let stale = channel.begin_selective_receive_for(epoch).unwrap();
            (receipt, update, stale)
        })
        .join()
        .unwrap();
        actor
            .channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        actor.channel.revoke_native_chat_consent().await.unwrap();
        let channel = actor.channel.clone();
        std::thread::spawn(move || {
            let wire = raw_fixture(now()).to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: Cell::new(0),
            };
            assert!(capture_actor_text(&source, &channel, stale_window, now()).is_err());
            assert_eq!(source.body_calls.get(), 0);
        })
        .join()
        .unwrap();
        actor.channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn selective_invalid_metadata_refuses_before_body_and_regular_emoji_is_text_only() {
        let actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        std::thread::spawn(move || {
            let mut cases=Vec::new();
            for field in ["id","chat_id","sender_id","date","edit_date","is_outgoing","is_from_offline",
                "can_be_saved","has_timestamped_media","is_channel_post","is_paid_star_suggested_post",
                "is_paid_gram_suggested_post","self_destruct_in","auto_delete_in","via_bot_user_id",
                "sender_business_bot_user_id","paid_message_star_count","media_album_id","ephemeral_message_id"] {
                let mut raw=raw_fixture(now());
                raw["message"].as_object_mut().unwrap().remove(field);
                cases.push(raw);
            }
            for field in ["receiver_id","sending_state","scheduling_state","forward_info","import_info",
                "suggested_post_info","reply_to","topic_id","self_destruct_type","guest_bot_caller_id",
                "restriction_info","ephemeral_content","reply_markup"] {
                let mut raw=raw_fixture(now());
                raw["message"][field]=serde_json::json!({"@type":"fixture"});
                cases.push(raw);
            }
            for (field,value) in [
                ("chat_id",serde_json::json!(43)),
                ("sender_id",serde_json::json!({"@type":"messageSenderUser","user_id":43})),
                ("is_outgoing",serde_json::json!(true)),
                ("can_be_saved",serde_json::json!(false)),
                ("content",serde_json::json!({"@type":"messagePhoto"})),
                ("content",serde_json::json!({"@type":"messageText","text":{"@type":"formattedText","text":"fixture","entities":[{}]}})),
                ("content",serde_json::json!({"@type":"messageText","link_preview":{},"text":{"@type":"formattedText","text":"fixture","entities":[]}})),
            ] {
                let mut raw=raw_fixture(now());
                raw["message"][field]=value;
                cases.push(raw);
            }
            let mut emoji=raw_fixture(now());
            emoji["message"]["content"]=serde_json::json!({
                "@type":"messageAnimatedEmoji","animated_emoji":{"@type":"animatedEmoji","is_regular_emoji":true,
                "sticker":{"ignored":"fixture"}},"emoji":"😀"
            });
            let mut custom=emoji.clone();
            custom["message"]["content"]["animated_emoji"]["is_regular_emoji"]=false.into();
            cases.push(custom);
            let mut mixed=emoji.clone();
            mixed["message"]["content"]["audio"]=serde_json::json!({"@type":"audio"});
            cases.push(mixed);
            for raw in cases {
                let wire=raw.to_string();
                let source=RawFixture{wire:&wire,body_calls:Cell::new(0)};
                let window=channel.begin_selective_receive_for(epoch).unwrap();
                assert!(capture_actor_text(&source,&channel,window,now()).is_err());
                assert_eq!(source.body_calls.get(),0);
            }
            let wire=emoji.to_string();
            let source=RawFixture{wire:&wire,body_calls:Cell::new(0)};
            let window=channel.begin_selective_receive_for(epoch).unwrap();
            let (_,text)=capture_actor_text(&source,&channel,window,now()).unwrap();
            assert_eq!(text.body,"😀");
            assert_eq!(source.body_calls.get(),1);
            // TDLib's required timestamp target flag is not media itself.
            let mut plain=raw_fixture(now());
            plain["message"]["has_timestamped_media"]=true.into();
            let wire=plain.to_string();
            let source=RawFixture{wire:&wire,body_calls:Cell::new(0)};
            assert!(source.header(ENROLLMENT,now(),false).is_ok());
        }).join().unwrap();
        actor.channel.close().await.unwrap();
    }
}

#[cfg(all(test, unix, feature = "native-calls"))]
#[tokio::test]
async fn live_unsupported_input_captures_exact_metadata_without_projecting_body() {
    use crate::test_support::{Actor, now};
    use zeroclaw_channels::speech_to_speech::media::PlaybackMode;
    let mut actor = Actor::open().await;
    let (route, lease, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
    let authority = lease.authority();
    let epoch = actor.epoch;
    let channel = actor.channel.clone();
    std::thread::spawn(move || {
        let (_endpoint, _media, permit) = route.admit_unsupported_media_now(&lease).unwrap();
        let permit = permit.unwrap();
        let date = now();
        for raw in [
            raw_fixture(date),
            raw_sticker_fixture(date, 19, "stickerFormatTgs", "🐱"),
            raw_checklist_fixture(date, 20),
        ] {
            let wire = raw.to_string();
            let fixture = RawFixture {
                wire: &wire,
                body_calls: std::cell::Cell::new(0),
            };
            let window = permit.begin_receive(epoch).unwrap();
            assert!(matches!(
                capture_actor_live_input(&fixture, &channel, window, date, false).unwrap(),
                LiveProjectedInput::Notice(_)
            ));
            assert_eq!(fixture.body_calls.get(), 0);
        }
        let mut wrong = raw_fixture(date);
        wrong["message"]["sender_id"]["user_id"] = serde_json::json!(43);
        let wire = wrong.to_string();
        let fixture = RawFixture {
            wire: &wire,
            body_calls: std::cell::Cell::new(0),
        };
        let window = permit.begin_receive(epoch).unwrap();
        assert!(capture_actor_live_input(&fixture, &channel, window, date, false).is_err());
        assert_eq!(fixture.body_calls.get(), 0);
    })
    .join()
    .unwrap();
    actor.channel.stop_native_call(authority).await.unwrap();
    actor.channel.close().await.unwrap();
    listener.abort();
}

#[cfg(all(test, unix))]
fn raw_sticker_fixture(date: u64, id: u64, format: &str, emoji: &str) -> serde_json::Value {
    let mut raw = raw_fixture(date);
    raw["message"]["id"] = id.into();
    raw["message"]["content"] = serde_json::json!({
        "@type": "messageSticker", "is_premium": false,
        "sticker": {
            "@type": "sticker", "id": "100", "set_id": "200",
            "width": 512, "height": 512, "emoji": emoji,
            "format": {"@type": format},
            "full_type": {"@type": "stickerFullTypeRegular"},
            "sticker": {"@type": "file", "id": 11, "local": {"path": "/ignored"}}
        }
    });
    raw
}

#[cfg(all(test, unix))]
fn raw_checklist_fixture(date: u64, id: u64) -> serde_json::Value {
    let mut raw = raw_fixture(date);
    raw["message"]["id"] = id.into();
    raw["message"]["content"] = serde_json::json!({
        "@type":"messageChecklist",
        "list":{"@type":"checklist",
            "title":{"@type":"formattedText","text":"Packing","entities":[]},
            "tasks":[
                {"@type":"checklistTask","id":1,"text":{"@type":"formattedText","text":"Passport","entities":[]},"completed_by":null,"completion_date":0},
                {"@type":"checklistTask","id":2,"text":{"@type":"formattedText","text":"Tickets","entities":[]},"completed_by":{"@type":"messageSenderUser","user_id":991},"completion_date":1730000001}
            ],
            "others_can_add_tasks":false,"can_add_tasks":false,"others_can_mark_tasks_as_done":true,"can_mark_tasks_as_done":false
        }
    });
    raw
}

#[cfg(all(test, unix, feature = "native-calls"))]
fn raw_live_attachment_fixtures(date: u64) -> Vec<(i32, serde_json::Value, &'static str)> {
    let caption =
        serde_json::json!({"@type":"formattedText","text":"private caption","entities":[]});
    [
        (30, serde_json::json!({
            "@type":"messagePhoto","photo":{"@type":"photo","has_stickers":false,"sizes":[{"@type":"photoSize","photo":{"@type":"file","id":7,"local":{"path":"/private"}}}]},
            "video":null,"caption":caption.clone(),"has_spoiler":false,"is_secret":false
        }), "[Photo received; contents unavailable in this live session]"),
        (31, serde_json::json!({
            "@type":"messageDocument","document":{"@type":"document","file_name":"private.txt","document":{"@type":"file","id":9}},
            "caption":caption.clone()
        }), "[Document received; contents unavailable in this live session]"),
        (32, serde_json::json!({
            "@type":"messageAudio","audio":{"@type":"audio","title":"private audio","audio":{"@type":"file","id":10}},
            "caption":caption.clone()
        }), "[Audio file received; contents unavailable in this live session]"),
        (33, serde_json::json!({
            "@type":"messageVoiceNote","voice_note":{"@type":"voiceNote","voice":{"@type":"file","id":11}},
            "caption":caption
        }), "[Voice note received; contents unavailable in this live session]"),
    ].into_iter().map(|(id, content, expected)| {
        let mut raw = raw_fixture(date);
        raw["message"]["id"] = id.into();
        raw["message"]["content"] = content;
        (id, raw, expected)
    }).collect()
}

#[cfg(all(test, unix, feature = "native-calls"))]
#[tokio::test]
async fn active_native_sticker_and_checklist_reach_one_registered_gemini_session_only() {
    use crate::test_support::{Actor, now};
    use zeroclaw_api::channel::Channel;
    use zeroclaw_channels::speech_to_speech::{
        build_broker_setup, media::PlaybackMode, native_account_route::LiveTextOutcome,
    };
    use zeroclaw_gemini_live::{
        session::{ClientConfig, Session},
        transport::FakeTransport,
        wire,
    };

    let mut actor = Actor::open().await;
    let (route, lease, broker_listener, mut broker_rx) =
        actor.accepted_voice_route(PlaybackMode::Legacy).await;
    let authority = lease.authority();
    let (ordinary_tx, mut ordinary_rx) = tokio::sync::mpsc::channel(4);
    let listener_channel = actor.channel.clone();
    let ordinary_listener =
        ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(ordinary_tx).await });
    let channel = actor.channel.clone();
    let epoch = actor.epoch;
    let admitted_route = route.clone();
    let sticker = "[Animated sticker (TGS); associated emoji: 🐱]";
    let checklist = r#"[Checklist] {"title":"Packing","tasks":[{"id":1,"text":"Passport","done":false},{"id":2,"text":"Tickets","done":true}]}"#;
    let (_lease, endpoint, media, ingress) = std::thread::spawn(move || {
        let (endpoint, media, ingress) = admitted_route.admit_live_text_media_now(&lease).unwrap();
        (lease, endpoint, media, ingress)
    })
    .join()
    .unwrap();

    let mut fake = FakeTransport::new(true);
    fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
    let sent = fake.sent.clone();
    let profile = zeroclaw_config::schema::SpeechToSpeechConfig::default();
    let setup = build_broker_setup(&profile, "fixture voice");
    let client = ClientConfig {
        model: setup.model,
        setup,
        api_key: "fixture".into(),
        proxy: None,
        max_reconnect_attempts: Some(0),
    };
    let broker = route.broker().clone();
    let call = ::zeroclaw_spawn::spawn!(async move {
        broker
            .run_registered_media_session(media, || {
                Session::connect_once_with_transport(client, fake)
            })
            .await
    });
    // A real nonzero PCM frame before metadata proves the registered
    // provider session is already active, not merely an unopened inbox.
    async fn observe_audio(
        endpoint: &zeroclaw_channels::speech_to_speech::media::MediaEndpoint,
        sent: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        sample: i16,
    ) {
        let expected = wire::build_realtime_input(&[sample; 320]);
        let mut pace = tokio::time::interval(std::time::Duration::from_millis(20));
        pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                pace.tick().await;
                if sent.lock().unwrap().iter().any(|frame| frame == &expected) {
                    break;
                }
                assert!(!endpoint.is_closed());
                // A fresh capture each audio slot, never re-offer a stale frame.
                let _ = endpoint.capture([sample; 320]);
            }
        })
        .await
        .unwrap();
    }
    observe_audio(&endpoint, &sent, 9).await;
    let (_ingress, deliveries, forbidden_ordinary) = std::thread::spawn(move || {
        let date = now();
        let capture = |raw: serde_json::Value, expected: &str, body_calls: usize| {
            let wire = raw.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: std::cell::Cell::new(0),
            };
            let window = ingress.begin_receive(epoch).unwrap();
            let LiveProjectedInput::Text(receipt, update) =
                capture_actor_live_input(&source, &channel, window, date, true).unwrap()
            else {
                panic!("supported metadata was not routed to live text")
            };
            assert_eq!(source.body_calls.get(), body_calls);
            assert_eq!(update.body, expected);
            (receipt, update)
        };
        let mut deliveries = Vec::new();
        for (raw, expected) in [
            (
                raw_sticker_fixture(date, 19, "stickerFormatTgs", "🐱"),
                sticker,
            ),
            (raw_checklist_fixture(date, 20), checklist),
        ] {
            let (receipt, update) = capture(raw, expected, 1);
            deliveries.push(ingress.offer(receipt, update).unwrap());
        }
        // Unsupported binary contents still truthfully report attachment
        // arrival as a fixed metadata user turn on the capable live model.
        for (_, raw, expected) in raw_live_attachment_fixtures(date) {
            let (receipt, update) = capture(raw, expected, 0);
            deliveries.push(ingress.offer(receipt, update).unwrap());
        }
        let forbidden_ordinary = capture(
            raw_sticker_fixture(date, 21, "stickerFormatTgs", "🐱"),
            sticker,
            1,
        );
        (ingress, deliveries, forbidden_ordinary)
    })
    .join()
    .unwrap();
    assert!(
        actor
            .channel
            .submit_selective_text(*forbidden_ordinary.0, forbidden_ordinary.1)
            .await
            .is_err()
    );
    for delivery in deliveries {
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delivery)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.outcome(), LiveTextOutcome::Written);
        assert!(result.into_notice().is_none());
    }
    // The exact same connection continues carrying audio after both inputs.
    observe_audio(&endpoint, &sent, 10).await;
    {
        let frames = sent.lock().unwrap();
        for expected in [sticker, checklist].into_iter().chain(
            raw_live_attachment_fixtures(0)
                .into_iter()
                .map(|(_, _, text)| text),
        ) {
            let expected = wire::build_client_content(expected);
            assert_eq!(frames.iter().filter(|frame| **frame == expected).count(), 1);
        }
        // Exactly these six user-role controls; no duplicate text turn or
        // other provider frame exposing artwork, caption or identity metadata.
        assert_eq!(
            frames
                .iter()
                .filter(|frame| {
                    serde_json::from_str::<serde_json::Value>(frame)
                        .is_ok_and(|value| value.get("client_content").is_some())
                })
                .count(),
            6
        );
    }
    assert!(matches!(
        ordinary_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        broker_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
    actor.channel.stop_native_call(authority).await.unwrap();
    assert!(endpoint.is_closed());
    tokio::time::timeout(std::time::Duration::from_secs(3), call)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    actor.channel.close().await.unwrap();
    ordinary_listener.abort();
    broker_listener.abort();
}

#[cfg(all(test, unix, feature = "native-calls"))]
#[tokio::test]
async fn live_attachments_are_local_metadata_refusals_never_body_or_ordinary_dispatch() {
    use crate::test_support::{Actor, ENROLLMENT, now};
    use std::{future::Future, task::Poll, time::Duration};
    use zeroclaw_channels::{
        speech_to_speech::media::PlaybackMode, telegram_account::SubmissionOutcome,
    };

    let mut actor = Actor::open().await;
    let (route, lease, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
    let authority = lease.authority();
    let epoch = actor.epoch;
    let channel = actor.channel.clone();
    let notices = std::thread::spawn(move || {
        let (_endpoint, _media, permit) = route.admit_unsupported_media_now(&lease).unwrap();
        let permit = permit.unwrap();
        let date = now();
        let caption =
            serde_json::json!({"@type":"formattedText","text":"private caption","entities":[]});
        let mut notices = Vec::new();
        for (id, mut raw, _) in raw_live_attachment_fixtures(date) {
            let wire = raw.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: std::cell::Cell::new(0),
            };
            // Ordinary attachment metadata is eligible, but its body
            // still requires the separate exact typed media receipt and
            // configured option. Live refusal does not materialize it.
            match id {
                30 => assert!(matches!(
                    source.header(ENROLLMENT, date, false).unwrap().kind,
                    TextKind::Media(DeferredMediaKind::Photo)
                )),
                31 => assert!(matches!(
                    source.header(ENROLLMENT, date, false).unwrap().kind,
                    TextKind::Media(DeferredMediaKind::Document)
                )),
                32 => assert!(matches!(
                    source.header(ENROLLMENT, date, false).unwrap().kind,
                    TextKind::Media(DeferredMediaKind::AudioFile)
                )),
                33 => assert!(matches!(
                    source.header(ENROLLMENT, date, false).unwrap().kind,
                    TextKind::Media(DeferredMediaKind::VoiceNote)
                )),
                _ => panic!("unexpected attachment fixture"),
            }
            assert_eq!(source.body_calls.get(), 0);
            let window = permit.begin_receive(epoch).unwrap();
            let LiveProjectedInput::Notice(notice) =
                capture_actor_live_input(&source, &channel, window, date, false).unwrap()
            else {
                panic!("attachment unexpectedly became live text")
            };
            assert_eq!(source.body_calls.get(), 0);
            notices.push((id, notice));

            raw["message"]["sender_id"]["user_id"] = 43.into();
            let wire = raw.to_string();
            let source = RawFixture {
                wire: &wire,
                body_calls: std::cell::Cell::new(0),
            };
            let window = permit.begin_receive(epoch).unwrap();
            assert!(capture_actor_live_input(&source, &channel, window, date, false).is_err());
            assert_eq!(source.body_calls.get(), 0);
        }
        let mut malformed = raw_fixture(date);
        malformed["message"]["id"] = 35.into();
        malformed["message"]["content"] = serde_json::json!({
            "@type":"messageDocument", "document":{"@type":"photo"},
            "caption":caption.clone()
        });
        let wire = malformed.to_string();
        let source = RawFixture {
            wire: &wire,
            body_calls: std::cell::Cell::new(0),
        };
        let window = permit.begin_receive(epoch).unwrap();
        assert!(capture_actor_live_input(&source, &channel, window, date, false).is_err());
        assert_eq!(source.body_calls.get(), 0);
        // Protected/secret media must not even create a local refusal.
        let mut secret = raw_fixture(date);
        secret["message"]["id"] = 34.into();
        secret["message"]["content"] = serde_json::json!({
            "@type":"messagePhoto","photo":{"@type":"photo","has_stickers":false,"sizes":[]},
            "video":null,"caption":caption,"has_spoiler":false,"is_secret":true
        });
        let wire = secret.to_string();
        let source = RawFixture {
            wire: &wire,
            body_calls: std::cell::Cell::new(0),
        };
        let window = permit.begin_receive(epoch).unwrap();
        assert!(capture_actor_live_input(&source, &channel, window, date, false).is_err());
        assert_eq!(source.body_calls.get(), 0);
        notices
    })
    .join()
    .unwrap();
    actor.channel.stop_native_call(authority).await.unwrap();

    for (id, notice) in notices {
        let mut waiter = Box::pin(actor.channel.send_live_input_notice(notice));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let mut submission = crate::native_owner::prepare_send(
            actor.channel.clone(),
            ENROLLMENT,
            actor.epoch,
            offer,
            id,
        )
        .await
        .unwrap()
        .unwrap();
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert_eq!(wire["chat_id"], 42);
        assert_eq!(wire["reply_to"]["message_id"], id);
        let text = wire["input_message_content"]["text"]["text"]
            .as_str()
            .unwrap();
        assert!(text.contains("attachment was not sent"));
        assert!(!text.contains("private"));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Rejected
        );
        assert!(waiter.await.is_err());
        assert!(!actor.channel.native_transport_is_sealed());
    }
    actor.channel.close().await.unwrap();
    listener.abort();
}

#[cfg(all(test, unix))]
mod group_projection_tests {
    use super::*;

    fn group_wire() -> serde_json::Value {
        let mut wire = raw_fixture(100);
        let message = &mut wire["message"];
        message["chat_id"] = (-100123i64).into();
        message["sender_id"]["user_id"] = 43.into();
        message["contains_unread_mention"] = true.into();
        message["topic_id"] = serde_json::json!({"@type":"messageTopicForum","forum_topic_id":42});
        message["content"]["text"] = serde_json::json!({
            "@type":"formattedText","text":"🙂 @self please answer",
            "entities":[{"@type":"textEntity","offset":3,"length":5,
                       "type":{"@type":"textEntityTypeMention"}}],
        });
        wire
    }

    fn header(wire: &serde_json::Value) -> Result<GroupHeader> {
        GroupHeader::from_message(serde_json::from_value(wire["message"].clone())?, 11, 101)
    }

    #[test]
    fn native_group_mentions_require_exact_authenticated_username_and_utf16_offsets() {
        let wire = group_wire();
        let h = header(&wire).unwrap();
        assert_eq!(h.anchor.target.chat_id().get(), -100123);
        assert_eq!(h.anchor.target.topic(), Some(AccountGroupTopic::Forum(42)));
        assert!(
            h.clone()
                .into_text("🙂 @SELF please answer".into(), &["self".into()], false)
                .is_ok()
        );
        assert!(
            h.clone()
                .into_text("🙂 @other please answer".into(), &["self".into()], false)
                .is_err()
        );
        assert!(
            h.clone()
                .into_text("🙂 @selfish please answer".into(), &["self".into()], false)
                .is_err()
        );

        let mut split = wire.clone();
        split["message"]["content"]["text"]["entities"][0]["offset"] = 1.into();
        assert!(
            header(&split)
                .unwrap()
                .into_text("🙂 @self please answer".into(), &["self".into()], false)
                .is_err()
        );

        let mut overlap = wire.clone();
        let entity = overlap["message"]["content"]["text"]["entities"][0].clone();
        overlap["message"]["content"]["text"]["entities"]
            .as_array_mut()
            .unwrap()
            .push(entity);
        assert!(header(&overlap).is_err());

        let mut no_mention = wire.clone();
        no_mention["message"]["contains_unread_mention"] = false.into();
        assert!(header(&no_mention).is_err());
        let mut anonymous = wire.clone();
        anonymous["message"]["sender_id"] =
            serde_json::json!({"@type":"messageSenderChat","chat_id":-100123});
        assert!(header(&anonymous).is_err());
        let mut changed = wire;
        changed["message"]["topic_id"]["forum_topic_id"] = 43.into();
        assert!(!h.reread(
            serde_json::from_value(changed["message"].clone()).unwrap(),
            11,
            101
        ));
    }

    #[test]
    fn group_reply_requires_exact_original_self_author_and_topic() {
        let mut wire = group_wire();
        wire["message"]["contains_unread_mention"] = false.into();
        wire["message"]["content"]["text"]["entities"] = serde_json::json!([]);
        wire["message"]["reply_to"] = serde_json::json!({
            "@type":"messageReplyToMessage","chat_id":-100123,"message_id":44,
            "origin_send_date":0,"checklist_task_id":0,"poll_option_id":""
        });
        let h = header(&wire).unwrap();
        assert_eq!(h.reply_to, Some(44));
        assert!(h.clone().into_text("reply".into(), &[], false).is_err());
        let mut replied = group_wire();
        replied["message"]["id"] = 44.into();
        replied["message"]["sender_id"]["user_id"] = 11.into();
        replied["message"]["is_outgoing"] = true.into();
        assert!(
            h.verify_reply(
                serde_json::from_value(replied["message"].clone()).unwrap(),
                11
            )
            .is_ok()
        );
        assert!(h.clone().into_text("reply".into(), &[], true).is_ok());
        replied["message"]["topic_id"]["forum_topic_id"] = 43.into();
        assert!(
            h.verify_reply(
                serde_json::from_value(replied["message"].clone()).unwrap(),
                11
            )
            .is_err()
        );
        replied["message"]["topic_id"]["forum_topic_id"] = 42.into();
        replied["message"]["sender_id"]["user_id"] = 44.into();
        assert!(
            h.verify_reply(
                serde_json::from_value(replied["message"].clone()).unwrap(),
                11
            )
            .is_err()
        );
        let mut incomplete = wire.clone();
        incomplete["message"]["reply_to"]
            .as_object_mut()
            .unwrap()
            .remove("origin_send_date");
        assert!(header(&incomplete).is_err());
        let mut story = wire.clone();
        story["message"]["reply_to"] = serde_json::json!({
            "@type":"messageReplyToStory","story_poster_chat_id":-100123,"story_id":7
        });
        assert!(header(&story).is_err());
        wire["message"]["reply_to"]["chat_id"] = (-100999i64).into();
        assert!(header(&wire).is_err());
    }
}
