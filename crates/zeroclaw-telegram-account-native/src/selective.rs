//! Shared narrow inbound metadata predicates and test-only authority composition.
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
#[cfg(test)]
use std::time::Instant;
use tdlib_native::{Int53, Int64, api::types::Update};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, DeferredMediaKind, MAX_ACCOUNT_EVENT_AGE_SECS, MAX_ACCOUNT_TEXT_BYTES,
    TextUpdate,
};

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
struct MessageMeta {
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
    reply_to: Option<IgnoredAny>,
    topic_id: Option<IgnoredAny>,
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
    voice_note: Option<IgnoredAny>,
    audio: Option<IgnoredAny>,
    photo: Option<IgnoredAny>,
    document: Option<IgnoredAny>,
    link_preview: Option<IgnoredAny>,
    link_preview_options: Option<IgnoredAny>,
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
    entities: Vec<IgnoredAny>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Plain,
    RegularEmoji,
    DeferredMedia,
}
#[derive(Clone, Copy)]
struct MessageHeader {
    message_id: u64,
    sent_at_secs: u64,
    kind: TextKind,
}
impl Envelope {
    fn validate(self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
        self.validate_kind(enrolled, now_secs, None)
    }
    fn validate_kind(
        self,
        enrolled: AccountEnrollment,
        now_secs: u64,
        media: Option<DeferredMediaKind>,
    ) -> Result<MessageHeader> {
        let m = self.message;
        ensure!(
            self.kind == "updateNewMessage"
                && m.kind == "message"
                && m.chat_id == super::id(enrolled.owner_chat_id)?
                && m.sender_id.kind == "messageSenderUser"
                && m.sender_id.user_id == super::id(enrolled.owner_id)?,
            "account wrong peer or update"
        );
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
            m.media_album_id.0 == 0,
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
        ensure!(m.reply_to.is_none(), "account message predicate reply_to");
        ensure!(m.topic_id.is_none(), "account message predicate topic_id");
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
        let kind = match media {
            Some(media) => {
                ensure!(
                    m.content.text.is_none()
                        && m.content.animated_emoji.is_none()
                        && m.content.emoji.is_none()
                        && match media {
                            DeferredMediaKind::VoiceNote =>
                                m.content.kind == "messageVoiceNote"
                                    && m.content.voice_note.is_some()
                                    && m.content.photo.is_none()
                                    && m.content.audio.is_none()
                                    && m.content.document.is_none(),
                            DeferredMediaKind::AudioFile =>
                                m.content.kind == "messageAudio"
                                    && m.content.audio.is_some()
                                    && m.content.voice_note.is_none()
                                    && m.content.photo.is_none()
                                    && m.content.document.is_none(),
                            DeferredMediaKind::Photo =>
                                m.content.kind == "messagePhoto"
                                    && m.content.photo.is_some()
                                    && m.content.voice_note.is_none()
                                    && m.content.audio.is_none()
                                    && m.content.document.is_none(),
                            DeferredMediaKind::Document =>
                                m.content.kind == "messageDocument"
                                    && m.content.document.is_some()
                                    && m.content.voice_note.is_none()
                                    && m.content.photo.is_none()
                                    && m.content.audio.is_none(),
                        },
                    "account message predicate content_kind"
                );
                let caption = m.content.caption.as_ref().ok_or_else(|| {
                    anyhow::Error::msg("account message predicate formatted_missing")
                })?;
                ensure!(
                    caption.kind == "formattedText" && caption.entities.is_empty(),
                    "account message predicate formatted_kind"
                );
                TextKind::DeferredMedia
            }
            None => match m.content.kind.as_str() {
                "messageText" => {
                    let text = m.content.text.as_ref().ok_or_else(|| {
                        anyhow::Error::msg("account message predicate formatted_kind")
                    })?;
                    ensure!(
                        text.kind == "formattedText",
                        "account message predicate formatted_kind"
                    );
                    ensure!(
                        text.entities.is_empty(),
                        "account message predicate entities"
                    );
                    ensure!(
                        m.content.animated_emoji.is_none()
                            && m.content.emoji.is_none()
                            && m.content.caption.is_none()
                            && m.content.voice_note.is_none()
                            && m.content.photo.is_none()
                            && m.content.audio.is_none()
                            && m.content.document.is_none(),
                        "account message predicate content_kind"
                    );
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
                            && m.content.audio.is_none()
                            && m.content.document.is_none(),
                        "account message predicate regular_emoji"
                    );
                    TextKind::RegularEmoji
                }
                _ => return Err(anyhow::Error::msg("account message predicate content_kind")),
            },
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
            message_id: u64::try_from(m.id.get())?,
            sent_at_secs: u64::try_from(m.date)?,
            kind,
        };
        header.check_fresh(now_secs)?;
        Ok(header)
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
    fn into_text(self, enrolled: AccountEnrollment, body: String) -> Result<TextUpdate> {
        ensure!(
            self.kind != TextKind::DeferredMedia,
            "account deferred media cannot become text"
        );
        ensure!(
            !body.trim().is_empty() && body.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account plain text denied"
        );
        if self.kind == TextKind::RegularEmoji {
            // The pinned TDLib schema identifies a regular emoji (not custom)
            // and supplies its corresponding Unicode string. Keep only that
            // small text representation; no sticker, sound, or file fetch.
            ensure!(
                body.len() <= 64
                    && !body.is_ascii()
                    && !body.chars().any(|ch| ch.is_control()
                        || ch.is_whitespace()
                        || (ch.is_ascii() && !ch.is_ascii_digit() && ch != '#' && ch != '*')),
                "account regular emoji text denied"
            );
        }
        Ok(TextUpdate {
            chat_id: enrolled.owner_chat_id,
            sender_id: enrolled.owner_id,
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

trait ProjectionSource {
    fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader>;
    fn body(&self, kind: TextKind) -> Result<String>;
}
struct SyntheticProjection<'a>(&'a str);
impl ProjectionSource for SyntheticProjection<'_> {
    fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
        // No serde error includes raw payload in our boundary error.
        serde_json::from_str::<Envelope>(self.0)
            .map_err(|_| anyhow::Error::msg("account metadata malformed"))?
            .validate(enrolled, now_secs)
    }
    fn body(&self, kind: TextKind) -> Result<String> {
        match kind {
            TextKind::Plain => serde_json::from_str::<BodyEnvelope>(self.0)
                .map(|body| body.message.content.text.text),
            TextKind::RegularEmoji => {
                serde_json::from_str::<EmojiEnvelope>(self.0).map(|body| body.message.content.emoji)
            }
            TextKind::DeferredMedia => {
                return Err(anyhow::Error::msg(
                    "account deferred media text projection denied",
                ));
            }
        }
        .map_err(|_| anyhow::Error::msg("account text malformed"))
    }
}
pub(super) fn synthetic_text(
    update: &Update,
    enrolled: AccountEnrollment,
    now_secs: u64,
) -> Result<TextUpdate> {
    let wire = serde_json::to_string(update)
        .map_err(|_| anyhow::Error::msg("synthetic account update malformed"))?;
    let source = SyntheticProjection(&wire);
    let header = source.header(enrolled, now_secs)?;
    header.into_text(enrolled, source.body(header.kind)?)
}

// The authority composition is test-only until the dedicated native owner
// thread can perform a synchronous bounded actor capture. Returning header
// then awaiting capture would permit stale buffered data to be re-authorized.
#[cfg(test)]
#[derive(Clone, Copy)]
struct ReceiveWindow {
    epoch: u64,
    grant_secs: u64,
    deadline: Instant,
}
#[cfg(test)]
fn project_authorized<S: ProjectionSource, A>(
    source: &S,
    enrolled: AccountEnrollment,
    window: ReceiveWindow,
    now_secs: u64,
    capture: impl FnOnce(u64, MessageHeader) -> Option<A>,
) -> Result<(A, TextUpdate)> {
    let header = source.header(enrolled, now_secs)?;
    header.check_fresh(now_secs)?;
    ensure!(
        window.epoch != 0
            && window.grant_secs != 0
            && header.sent_at_secs > window.grant_secs
            && Instant::now() < window.deadline,
        "account receive window denied"
    );
    let authority = capture(window.epoch, header)
        .ok_or_else(|| anyhow::Error::msg("account receive authority denied"))?;
    ensure!(Instant::now() < window.deadline, "account receive deadline");
    let update = header.into_text(enrolled, source.body(header.kind)?)?;
    Ok((authority, update))
}

#[cfg(any(test, feature = "native-projection"))]
fn capture_actor_text<S: ProjectionSource>(
    source: &S,
    channel: &zeroclaw_channels::telegram_account::TelegramAccountChannel,
    window: zeroclaw_channels::telegram_account::SelectiveReceiveWindow,
    now_secs: u64,
) -> Result<(
    zeroclaw_channels::telegram_account::SelectiveTextReceipt,
    TextUpdate,
)> {
    let enrolled = window.enrollment();
    let header = source.header(enrolled, now_secs)?;
    let receipt =
        channel.capture_selective_receive(window, header.message_id, header.sent_at_secs)?;
    receipt.check_projection_deadline()?;
    let text = header.into_text(enrolled, source.body(header.kind)?)?;
    Ok((receipt, text))
}

// Real synchronous actor bridge; no native owner loop or login at this stage.
#[cfg(feature = "native-projection")]
mod native_composition {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tdlib_native::native::{ClientId, ProjectedUpdate};
    use zeroclaw_channels::telegram_account::{
        SelectiveReceiveWindow, SelectiveTextReceipt, TelegramAccountChannel,
    };

    #[derive(Deserialize)]
    struct PeerEnvelope {
        message: PeerMessage,
    }
    #[derive(Deserialize)]
    struct PeerMessage {
        chat_id: Int53,
        sender_id: SenderMeta,
    }
    pub(crate) fn exact_owner_message(
        update: &ProjectedUpdate<'_>,
        enrolled: AccountEnrollment,
    ) -> bool {
        update.kind() == "updateNewMessage"
            && update.project::<PeerEnvelope>().is_ok_and(|peer| {
                super::super::id(enrolled.owner_chat_id).ok() == Some(peer.message.chat_id)
                    && peer.message.sender_id.kind == "messageSenderUser"
                    && super::super::id(enrolled.owner_id).ok()
                        == Some(peer.message.sender_id.user_id)
            })
    }
    impl ProjectionSource for ProjectedUpdate<'_> {
        fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
            self.project::<Envelope>()
                .map_err(|_| anyhow::Error::msg("account native metadata malformed"))?
                .validate(enrolled, now_secs)
        }
        fn body(&self, kind: TextKind) -> Result<String> {
            match kind {
                TextKind::Plain => self
                    .project::<BodyEnvelope>()
                    .map(|body| body.message.content.text.text),
                TextKind::RegularEmoji => self
                    .project::<EmojiEnvelope>()
                    .map(|body| body.message.content.emoji),
                TextKind::DeferredMedia => {
                    return Err(anyhow::Error::msg(
                        "account deferred media text projection denied",
                    ));
                }
            }
            .map_err(|_| anyhow::Error::msg("account native body malformed"))
        }
    }

    #[derive(Deserialize)]
    struct KindEnvelope {
        message: KindMessage,
    }
    #[derive(Deserialize)]
    struct KindMessage {
        content: KindContent,
    }
    #[derive(Deserialize)]
    struct KindContent {
        #[serde(rename = "@type")]
        kind: String,
    }
    pub(crate) fn deferred_media_kind(update: &ProjectedUpdate<'_>) -> Option<DeferredMediaKind> {
        match update
            .project::<KindEnvelope>()
            .ok()?
            .message
            .content
            .kind
            .as_str()
        {
            "messageVoiceNote" => Some(DeferredMediaKind::VoiceNote),
            "messageAudio" => Some(DeferredMediaKind::AudioFile),
            "messagePhoto" => Some(DeferredMediaKind::Photo),
            "messageDocument" => Some(DeferredMediaKind::Document),
            _ => None,
        }
    }
    #[derive(Deserialize)]
    struct MediaEnvelope<T> {
        message: MediaMessage<T>,
    }
    #[derive(Deserialize)]
    struct MediaMessage<T> {
        content: T,
    }
    #[derive(Deserialize)]
    struct VoiceContent {
        #[serde(rename = "@type")]
        kind: String,
        voice_note: VoiceMeta,
        caption: MediaCaption,
    }
    #[derive(Deserialize)]
    struct MediaCaption {
        #[serde(rename = "@type")]
        kind: String,
        text: String,
        entities: Vec<IgnoredAny>,
    }
    impl MediaCaption {
        fn into_plain(self) -> Result<String> {
            ensure!(
                self.kind == "formattedText"
                    && self.entities.is_empty()
                    && self.text.len() <= MAX_ACCOUNT_TEXT_BYTES,
                "account media caption denied"
            );
            Ok(self.text)
        }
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
    struct AudioContent {
        #[serde(rename = "@type")]
        kind: String,
        audio: AudioMeta,
        caption: MediaCaption,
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
        fn descriptor(
            self,
        ) -> Result<(
            zeroclaw_channels::telegram_account::DeferredMediaDescriptor,
            String,
        )> {
            use zeroclaw_channels::telegram_account::DeferredMediaDescriptor;
            let caption = self.caption.into_plain()?;
            ensure!(
                self.kind == "messageAudio"
                    && self.audio.kind == "audio"
                    && self.audio.audio.kind == "file"
                    && caption.is_empty(),
                "account audio descriptor denied"
            );
            Ok((
                DeferredMediaDescriptor::audio_file(
                    self.audio.audio.id,
                    self.audio.audio.size.get(),
                    self.audio.audio.expected_size.get(),
                    self.audio.duration,
                    &self.audio.mime_type,
                )?,
                caption,
            ))
        }
    }
    #[derive(Deserialize)]
    struct DocumentContent {
        #[serde(rename = "@type")]
        kind: String,
        document: DocumentMeta,
        caption: MediaCaption,
    }
    #[derive(Deserialize)]
    struct DocumentMeta {
        #[serde(rename = "@type")]
        kind: String,
        mime_type: String,
        document: MediaFile,
    }
    impl DocumentContent {
        fn descriptor(
            self,
        ) -> Result<(
            zeroclaw_channels::telegram_account::DeferredMediaDescriptor,
            String,
        )> {
            use zeroclaw_channels::telegram_account::DeferredMediaDescriptor;
            let caption = self.caption.into_plain()?;
            ensure!(
                self.kind == "messageDocument"
                    && self.document.kind == "document"
                    && self.document.document.kind == "file",
                "account document descriptor denied"
            );
            Ok((
                DeferredMediaDescriptor::document(
                    self.document.document.id,
                    self.document.document.size.get(),
                    self.document.document.expected_size.get(),
                    &self.document.mime_type,
                )?,
                caption,
            ))
        }
    }
    #[derive(Deserialize)]
    struct PhotoContent {
        #[serde(rename = "@type")]
        kind: String,
        photo: PhotoMeta,
        video: Option<IgnoredAny>,
        caption: MediaCaption,
        has_spoiler: bool,
        is_secret: bool,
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
        size: tdlib_native::Int53,
        expected_size: tdlib_native::Int53,
    }
    impl PhotoContent {
        fn descriptor(
            self,
        ) -> Result<(
            zeroclaw_channels::telegram_account::DeferredMediaDescriptor,
            String,
        )> {
            use zeroclaw_channels::telegram_account::DeferredMediaDescriptor;
            ensure!(
                self.kind == "messagePhoto"
                    && self.photo.kind == "photo"
                    && !self.has_spoiler
                    && !self.is_secret
                    && self.video.is_none()
                    && !self.photo.has_stickers
                    && !self.photo.sizes.is_empty()
                    && self.photo.sizes.len() <= 16,
                "account photo descriptor denied"
            );
            let caption = self.caption.into_plain()?;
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
            Ok((descriptor, caption))
        }
    }
    #[cfg(test)]
    #[test]
    fn ordinary_document_projection_uses_only_bounded_text_descriptor() {
        let mut content = serde_json::json!({
            "@type":"messageDocument",
            "document":{"@type":"document","mime_type":"text/plain",
                "file_name":"../../untrusted.txt",
                "document":{"@type":"file","id":9,"size":128,"expected_size":128}},
            "caption":{"@type":"formattedText","text":"read this","entities":[]}
        });
        let (d, caption) = serde_json::from_value::<DocumentContent>(content.clone())
            .unwrap()
            .descriptor()
            .unwrap();
        assert_eq!(d.kind(), DeferredMediaKind::Document);
        assert_eq!(d.file_id(), 9);
        assert_eq!(caption, "read this");
        content["document"]["mime_type"] = serde_json::json!("application/pdf");
        assert!(
            serde_json::from_value::<DocumentContent>(content)
                .unwrap()
                .descriptor()
                .is_err()
        );
    }

    #[cfg(test)]
    #[test]
    fn ordinary_audio_projection_only_recognizes_bounded_mpeg_without_caption() {
        let mut audio = serde_json::json!({
            "@type":"messageAudio","audio":{"@type":"audio","duration":14,"mime_type":"audio/mpeg",
                "file_name":"ignored.mp3","audio":{"@type":"file","id":9,"size":4096,"expected_size":4096}},
            "caption":{"@type":"formattedText","text":"","entities":[]}
        });
        let (d, caption) = serde_json::from_value::<AudioContent>(audio.clone())
            .unwrap()
            .descriptor()
            .unwrap();
        assert_eq!(d.kind(), DeferredMediaKind::AudioFile);
        assert_eq!(d.file_id(), 9);
        assert!(caption.is_empty());
        audio["audio"]["mime_type"] = serde_json::json!("audio/mp4");
        assert!(
            serde_json::from_value::<AudioContent>(audio.clone())
                .unwrap()
                .descriptor()
                .is_err()
        );
        audio["audio"]["mime_type"] = serde_json::json!("audio/mpeg");
        audio["caption"]["text"] = serde_json::json!("unhandled caption");
        assert!(
            serde_json::from_value::<AudioContent>(audio)
                .unwrap()
                .descriptor()
                .is_err()
        );
    }

    #[test]
    fn photo_projection_selects_largest_bounded_variant_and_rejects_private_media() {
        let size = |id, bytes, width, height| {
            serde_json::json!({
                "@type":"photoSize", "width":width, "height":height,
                "photo":{"@type":"file","id":id,"size":bytes,"expected_size":bytes}
            })
        };
        let mut photo = serde_json::json!({
            "@type":"messagePhoto", "photo":{"@type":"photo","has_stickers":false,
            "sizes":[size(7,128,320,240),size(8,256,640,480),size(9,3_000_000,1280,960)]},
            "video":null, "caption":{"@type":"formattedText","text":"what is this?","entities":[]},
            "has_spoiler":false, "is_secret":false
        });
        let (d, caption) = serde_json::from_value::<PhotoContent>(photo.clone())
            .unwrap()
            .descriptor()
            .unwrap();
        assert_eq!(d.file_id(), 8);
        assert_eq!(d.kind(), DeferredMediaKind::Photo);
        assert_eq!(caption, "what is this?");
        for flag in ["has_spoiler", "is_secret"] {
            photo[flag] = serde_json::Value::Bool(true);
            assert!(
                serde_json::from_value::<PhotoContent>(photo.clone())
                    .unwrap()
                    .descriptor()
                    .is_err()
            );
            photo[flag] = serde_json::Value::Bool(false);
        }
        photo["photo"]["has_stickers"] = serde_json::Value::Bool(true);
        assert!(
            serde_json::from_value::<PhotoContent>(photo.clone())
                .unwrap()
                .descriptor()
                .is_err()
        );
        photo["photo"]["has_stickers"] = serde_json::Value::Bool(false);
        photo["video"] = serde_json::json!({"@type":"video"});
        assert!(
            serde_json::from_value::<PhotoContent>(photo)
                .unwrap()
                .descriptor()
                .is_err()
        );
    }

    pub(crate) fn capture_projected_media(
        channel: &TelegramAccountChannel,
        window: SelectiveReceiveWindow,
        expected_client: ClientId,
        actual_client: ClientId,
        update: &ProjectedUpdate<'_>,
        media: DeferredMediaKind,
    ) -> Result<(
        zeroclaw_channels::telegram_account::SelectiveMediaReceipt,
        zeroclaw_channels::telegram_account::DeferredMediaDescriptor,
        String,
    )> {
        use zeroclaw_channels::telegram_account::DeferredMediaDescriptor;
        ensure!(
            actual_client == expected_client && update.kind() == "updateNewMessage",
            "account media receive denied"
        );
        let now_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let h = update
            .project::<Envelope>()
            .map_err(|_| anyhow::Error::msg("account media metadata malformed"))?
            .validate_kind(window.enrollment(), now_secs, Some(media))?;
        let receipt =
            channel.capture_selective_media(window, h.message_id, h.sent_at_secs, media)?;
        receipt.check_projection_deadline()?;
        let (descriptor, caption) = match media {
            DeferredMediaKind::VoiceNote => {
                let v = update
                    .project::<MediaEnvelope<VoiceContent>>()
                    .map_err(|_| anyhow::Error::msg("account voice descriptor malformed"))?
                    .message
                    .content;
                let caption = v.caption.into_plain()?;
                ensure!(
                    v.kind == "messageVoiceNote"
                        && v.voice_note.kind == "voiceNote"
                        && v.voice_note.voice.kind == "file"
                        && caption.is_empty(),
                    "account voice descriptor denied"
                );
                (
                    DeferredMediaDescriptor::voice_note(
                        v.voice_note.voice.id,
                        v.voice_note.voice.size.get(),
                        v.voice_note.voice.expected_size.get(),
                        v.voice_note.duration,
                        &v.voice_note.mime_type,
                    )?,
                    caption,
                )
            }
            DeferredMediaKind::AudioFile => update
                .project::<MediaEnvelope<AudioContent>>()
                .map_err(|_| anyhow::Error::msg("account audio descriptor malformed"))?
                .message
                .content
                .descriptor()?,
            DeferredMediaKind::Document => update
                .project::<MediaEnvelope<DocumentContent>>()
                .map_err(|_| anyhow::Error::msg("account document descriptor malformed"))?
                .message
                .content
                .descriptor()?,
            DeferredMediaKind::Photo => update
                .project::<MediaEnvelope<PhotoContent>>()
                .map_err(|_| anyhow::Error::msg("account photo descriptor malformed"))?
                .message
                .content
                .descriptor()?,
        };
        Ok((receipt, descriptor, caption))
    }

    /// Call only within the same borrowed native receive callback, on the
    /// dedicated native owner thread. The owner must process identity and
    /// authorization updates before requesting another window; this routine
    /// is not itself a receive loop. The exact ClientId must be independently
    /// correlated by that owner with the verified account enrollment.
    pub fn capture_projected_text(
        channel: &TelegramAccountChannel,
        window: SelectiveReceiveWindow,
        expected_client: ClientId,
        actual_client: ClientId,
        update: &ProjectedUpdate<'_>,
    ) -> Result<(SelectiveTextReceipt, TextUpdate)> {
        ensure!(
            actual_client == expected_client && update.kind() == "updateNewMessage",
            "account native receive client/update denied"
        );
        let now_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        capture_actor_text(update, channel, window, now_secs)
    }

    #[cfg(test)]
    #[test]
    fn native_callback_shape_compiles_without_load() {
        use tdlib_native::native::{Native, ProjectedEvent};
        fn receive_once(
            native: &mut Native,
            channel: &TelegramAccountChannel,
            expected_client: ClientId,
            window: SelectiveReceiveWindow,
        ) -> std::result::Result<
            Option<Result<(SelectiveTextReceipt, TextUpdate)>>,
            tdlib_native::native::Error,
        > {
            native
                .receive_projected(0, |event| match event {
                    ProjectedEvent::Update { client, update }
                        if client == expected_client && update.kind() == "updateNewMessage" =>
                    {
                        Ok(Some(capture_projected_text(
                            channel,
                            window,
                            expected_client,
                            client,
                            &update,
                        )))
                    }
                    // Compile-only composition. The real owner must process
                    // every authority-affecting event before another poll.
                    _ => Ok(None),
                })
                .map(Option::flatten)
        }
        let _ = receive_once;
    }
}

#[cfg(feature = "native-projection")]
pub use native_composition::capture_projected_text;
#[cfg(feature = "native-projection")]
pub(crate) use native_composition::exact_owner_message;
#[cfg(feature = "native-projection")]
pub(crate) use native_composition::{capture_projected_media, deferred_media_kind};

// Local debug only: map exact known error literals to static labels. Unknown
// errors never print their source text or any account data.
#[cfg(feature = "native-projection")]
pub(crate) fn inbound_debug_reason(error: &anyhow::Error) -> &'static str {
    match error.to_string().as_str() {
        "account message predicate message_id" => "metadata_message_id",
        "account message predicate date" => "metadata_date",
        "account message predicate edit_date" => "metadata_edit_date",
        "account message predicate is_outgoing" => "metadata_is_outgoing",
        "account message predicate is_from_offline" => "metadata_is_from_offline",
        "account message predicate can_be_saved" => "metadata_can_be_saved",
        "account message predicate is_channel_post" => "metadata_is_channel_post",
        "account message predicate is_paid_star_suggested_post" => {
            "metadata_is_paid_star_suggested_post"
        }
        "account message predicate is_paid_gram_suggested_post" => {
            "metadata_is_paid_gram_suggested_post"
        }
        "account message predicate self_destruct_in" => "metadata_self_destruct_in",
        "account message predicate auto_delete_in" => "metadata_auto_delete_in",
        "account message predicate via_bot_user_id" => "metadata_via_bot_user_id",
        "account message predicate sender_business_bot_user_id" => {
            "metadata_sender_business_bot_user_id"
        }
        "account message predicate paid_message_star_count" => "metadata_paid_message_star_count",
        "account message predicate media_album_id" => "metadata_media_album_id",
        "account message predicate ephemeral_message_id" => "metadata_ephemeral_message_id",
        "account message predicate receiver_id" => "metadata_receiver_id",
        "account message predicate sending_state" => "metadata_sending_state",
        "account message predicate scheduling_state" => "metadata_scheduling_state",
        "account message predicate forward_info" => "metadata_forward_info",
        "account message predicate import_info" => "metadata_import_info",
        "account message predicate suggested_post_info" => "metadata_suggested_post_info",
        "account message predicate reply_to" => "metadata_reply_to",
        "account message predicate topic_id" => "metadata_topic_id",
        "account message predicate self_destruct_type" => "metadata_self_destruct_type",
        "account message predicate guest_bot_caller_id" => "metadata_guest_bot_caller_id",
        "account message predicate restriction_info" => "metadata_restriction_info",
        "account message predicate ephemeral_content" => "metadata_ephemeral_content",
        "account message predicate reply_markup" => "metadata_reply_markup",
        "account message predicate content_kind" => "metadata_content_kind",
        "account message predicate regular_emoji" => "metadata_regular_emoji",
        "account regular emoji text denied" => "body_regular_emoji",
        "account message predicate formatted_kind" => "metadata_formatted_kind",
        "account message predicate entities" => "metadata_entities",
        "account message predicate link_preview" => "metadata_link_preview",
        "account message predicate link_preview_options" => "metadata_link_preview_options",
        "account native metadata malformed" => "metadata_projection",
        "account native body malformed" => "body_projection",
        "account wrong peer or update" => "metadata_peer",
        "account message stale" => "freshness",
        "account plain text denied" => "body_policy",
        "account selective receive deadline" => "projection_deadline",
        "account selective receive window denied" => "capture_window",
        "account pregrant message denied" => "capture_pregrant",
        "account selective metadata denied" => "capture_metadata",
        "account route absent" => "route_absent",
        "account native identity epoch changed" => "identity_epoch",
        "account selective grant absent" => "selective_grant_absent",
        "account Chat grant absent" => "chat_grant_absent",
        "account selective receipt mismatch" => "admission_receipt",
        "account ingress capacity" => "admission_capacity",
        "account metadata denied" => "admission_metadata",
        "account body denied" => "admission_body",
        "account message expired" => "admission_expired",
        "account receipt collision" => "admission_collision",
        "account ingress queue unavailable" => "admission_queue",
        "account worker unavailable" => "worker_unavailable",
        "account worker closed" => "worker_closed",
        "account worker outcome unknown" => "worker_unknown",
        "account receive clock regressed or unavailable" => "clock_regressed",
        _ => "unclassified",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Duration};

    const OWNER: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };

    struct FakeProjection {
        header: Option<MessageHeader>,
        header_calls: Cell<usize>,
        body_calls: Cell<usize>,
    }
    impl ProjectionSource for FakeProjection {
        fn header(&self, _: AccountEnrollment, _: u64) -> Result<MessageHeader> {
            self.header_calls.set(self.header_calls.get() + 1);
            self.header
                .ok_or_else(|| anyhow::Error::msg("unsafe metadata"))
        }
        fn body(&self, _kind: TextKind) -> Result<String> {
            self.body_calls.set(self.body_calls.get() + 1);
            Ok("synthetic owner text".into())
        }
    }
    fn source(header: Option<MessageHeader>) -> FakeProjection {
        FakeProjection {
            header,
            header_calls: Cell::new(0),
            body_calls: Cell::new(0),
        }
    }
    fn valid_header(date: u64) -> MessageHeader {
        MessageHeader {
            message_id: 7,
            sent_at_secs: date,
            kind: TextKind::Plain,
        }
    }
    fn window() -> ReceiveWindow {
        ReceiveWindow {
            epoch: 2,
            grant_secs: 100,
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    fn raw_message() -> serde_json::Value {
        serde_json::json!({
            "@type":"updateNewMessage",
            "message":{
                "@type":"message","id":7,"chat_id":42,
                "sender_id":{"@type":"messageSenderUser","user_id":42},
                "date":101,"edit_date":0,"is_outgoing":false,"is_from_offline":false,
                "can_be_saved":true,"has_timestamped_media":false,"is_channel_post":false,
                "is_paid_star_suggested_post":false,"is_paid_gram_suggested_post":false,
                "self_destruct_in":0.0,"auto_delete_in":0.0,"via_bot_user_id":0,
                "sender_business_bot_user_id":0,"paid_message_star_count":0,
                "media_album_id":"0","ephemeral_message_id":0,
                "content":{"@type":"messageText","text":{"@type":"formattedText","text":"synthetic owner text","entities":[]}}
            }
        })
    }
    #[test]
    fn voice_note_metadata_keeps_private_peer_and_safety_checks() {
        let mut raw = raw_message();
        raw["message"]["content"] = serde_json::json!({
            "@type": "messageVoiceNote", "caption": {"@type":"formattedText","text":"","entities":[]},
            "voice_note": {"@type":"voiceNote","duration":1,"mime_type":"audio/ogg","voice":{"@type":"file","id":7,"size":128,"expected_size":128}}
        });
        assert!(
            serde_json::from_value::<Envelope>(raw.clone())
                .unwrap()
                .validate_kind(OWNER, 101, Some(DeferredMediaKind::VoiceNote))
                .is_ok()
        );
        assert!(
            serde_json::from_value::<Envelope>(raw.clone())
                .unwrap()
                .validate(OWNER, 101)
                .is_err()
        );
        raw["message"]["forward_info"] = serde_json::json!({"@type":"messageForwardInfo"});
        assert!(
            serde_json::from_value::<Envelope>(raw)
                .unwrap()
                .validate_kind(OWNER, 101, Some(DeferredMediaKind::VoiceNote))
                .is_err()
        );
    }

    #[test]
    fn audio_metadata_rejects_mixed_content_or_wrong_owner() {
        let mut raw = raw_message();
        raw["message"]["content"] = serde_json::json!({
            "@type":"messageAudio","audio":{"@type":"audio"},
            "caption":{"@type":"formattedText","text":"","entities":[]}
        });
        let allowed = |raw: serde_json::Value| {
            serde_json::from_value::<Envelope>(raw)
                .unwrap()
                .validate_kind(OWNER, 101, Some(DeferredMediaKind::AudioFile))
                .is_ok()
        };
        assert!(allowed(raw.clone()));
        raw["message"]["content"]["photo"] = serde_json::json!({"@type":"photo"});
        assert!(!allowed(raw.clone()));
        raw["message"]["content"]
            .as_object_mut()
            .unwrap()
            .remove("photo");
        raw["message"]["sender_id"]["user_id"] = serde_json::json!(43);
        assert!(!allowed(raw));
    }

    struct RecordedRaw<'a> {
        inner: SyntheticProjection<'a>,
        bodies: Cell<usize>,
    }
    impl ProjectionSource for RecordedRaw<'_> {
        fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
            self.inner.header(enrolled, now_secs)
        }
        fn body(&self, kind: TextKind) -> Result<String> {
            self.bodies.set(self.bodies.get() + 1);
            self.inner.body(kind)
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn selective_actual_actor_capture_precedes_body_and_rejects_revoked_window() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::Arc,
            time::{SystemTime, UNIX_EPOCH},
        };
        use zeroclaw_channels::telegram_account::{TelegramAccountChannel, VerifiedIdentity};
        fn now() -> u64 {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (channel, _) = TelegramAccountChannel::open(
            "private".into(),
            OWNER,
            dir.path().join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let channel = Arc::new(channel);
        let ticket = channel.begin_authorization().await.unwrap();
        channel
            .verify_identity(
                ticket,
                VerifiedIdentity {
                    self_id: OWNER.self_id,
                    owner_id: OWNER.owner_id,
                    owner_chat_id: OWNER.owner_chat_id,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        channel.set_consent(true, false).await.unwrap();
        let cutoff = now();
        tokio::time::timeout(Duration::from_secs(2), async {
            while now() <= cutoff {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let c = channel.clone();
        let (receipt, update) = std::thread::spawn(move || {
            let window = c.begin_selective_receive().unwrap();
            let source = source(Some(valid_header(now())));
            let result = capture_actor_text(&source, &c, window, now()).unwrap();
            assert_eq!(source.body_calls.get(), 1);
            result
        })
        .join()
        .unwrap();
        channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let c = channel.clone();
        let window = std::thread::spawn(move || c.begin_selective_receive())
            .join()
            .unwrap()
            .unwrap();
        channel.set_consent(false, false).await.unwrap();
        let c = channel.clone();
        std::thread::spawn(move || {
            let source = source(Some(valid_header(now())));
            assert!(capture_actor_text(&source, &c, window, now()).is_err());
            assert_eq!(source.body_calls.get(), 0);
        })
        .join()
        .unwrap();
        channel.close().await.unwrap();
    }

    #[test]
    fn selective_regular_animated_emoji_is_text_only_after_capture() {
        let mut regular = raw_message();
        regular["message"]["content"] = serde_json::json!({
            "@type":"messageAnimatedEmoji",
            "animated_emoji":{"@type":"animatedEmoji","is_regular_emoji":true,
                "sticker":{"unread_ignored":"fixture"}, "sound":{"unread_ignored":"fixture"}},
            "emoji":"😀"
        });
        let wire = regular.to_string();
        let source = RecordedRaw {
            inner: SyntheticProjection(&wire),
            bodies: Cell::new(0),
        };
        let (_, update) = project_authorized(&source, OWNER, window(), 102, |_, _| {
            assert_eq!(source.bodies.get(), 0);
            Some(())
        })
        .unwrap();
        assert_eq!(update.body, "😀");
        assert_eq!(source.bodies.get(), 1);

        let mut custom = regular.clone();
        custom["message"]["content"]["animated_emoji"]["is_regular_emoji"] = false.into();
        let mut missing_flag = regular.clone();
        missing_flag["message"]["content"]["animated_emoji"]
            .as_object_mut()
            .unwrap()
            .remove("is_regular_emoji");
        let mut missing_emoji = regular.clone();
        missing_emoji["message"]["content"]
            .as_object_mut()
            .unwrap()
            .remove("emoji");
        let mut sticker = regular.clone();
        sticker["message"]["content"]["@type"] = "messageSticker".into();
        let mut mixed_audio = regular.clone();
        mixed_audio["message"]["content"]["audio"] = serde_json::json!({"@type":"audio"});
        for denied in [custom, missing_flag, missing_emoji, sticker, mixed_audio] {
            let wire = denied.to_string();
            let source = RecordedRaw {
                inner: SyntheticProjection(&wire),
                bodies: Cell::new(0),
            };
            assert!(
                project_authorized(&source, OWNER, window(), 102, |_, _| -> Option<()> {
                    panic!("unsupported content must not capture");
                })
                .is_err()
            );
            assert_eq!(source.bodies.get(), 0);
        }

        let source = RecordedRaw {
            inner: SyntheticProjection(&wire),
            bodies: Cell::new(0),
        };
        assert!(project_authorized(&source, OWNER, window(), 102, |_, _| None::<()>).is_err());
        assert_eq!(source.bodies.get(), 0);

        let mut oversized = regular;
        oversized["message"]["content"]["emoji"] = "😀".repeat(17).into();
        let wire = oversized.to_string();
        let source = RecordedRaw {
            inner: SyntheticProjection(&wire),
            bodies: Cell::new(0),
        };
        assert!(project_authorized(&source, OWNER, window(), 102, |_, _| Some(())).is_err());
        assert_eq!(source.bodies.get(), 1);
    }

    #[test]
    fn selective_plain_text_accepts_timestamp_target_flag_but_not_media_or_entities() {
        let mut plain = raw_message();
        plain["message"]["has_timestamped_media"] = serde_json::json!(true);
        let wire = plain.to_string();
        let source = RecordedRaw {
            inner: SyntheticProjection(&wire),
            bodies: Cell::new(0),
        };
        let (_, text) = project_authorized(&source, OWNER, window(), 102, |_, _| Some(())).unwrap();
        assert_eq!(text.body, "synthetic owner text");
        assert_eq!(source.bodies.get(), 1);

        let mut media = plain.clone();
        media["message"]["content"] = serde_json::json!({"@type":"messagePhoto"});
        let mut entity = plain;
        entity["message"]["content"]["text"]["entities"] = serde_json::json!([{
            "@type":"textEntity", "offset":0, "length":1,
            "type":{"@type":"textEntityTypeMediaTimestamp","media_timestamp":1}
        }]);
        for raw in [media, entity] {
            let wire = raw.to_string();
            let source = RecordedRaw {
                inner: SyntheticProjection(&wire),
                bodies: Cell::new(0),
            };
            assert!(
                project_authorized(&source, OWNER, window(), 102, |_, _| -> Option<()> {
                    panic!("media or entity must not capture");
                })
                .is_err()
            );
            assert_eq!(source.bodies.get(), 0);
        }
    }

    #[test]
    fn selective_raw_metadata_denials_do_not_capture_or_decode_body() {
        let mut cases = Vec::new();
        for field in [
            "id",
            "chat_id",
            "sender_id",
            "date",
            "edit_date",
            "is_outgoing",
            "is_from_offline",
            "can_be_saved",
            "has_timestamped_media",
            "is_channel_post",
            "is_paid_star_suggested_post",
            "is_paid_gram_suggested_post",
            "self_destruct_in",
            "auto_delete_in",
            "via_bot_user_id",
            "sender_business_bot_user_id",
            "paid_message_star_count",
            "media_album_id",
            "ephemeral_message_id",
        ] {
            let mut raw = raw_message();
            raw["message"].as_object_mut().unwrap().remove(field);
            cases.push(raw);
        }
        for field in [
            "receiver_id",
            "sending_state",
            "scheduling_state",
            "forward_info",
            "import_info",
            "suggested_post_info",
            "reply_to",
            "topic_id",
            "self_destruct_type",
            "guest_bot_caller_id",
            "restriction_info",
            "ephemeral_content",
            "reply_markup",
        ] {
            let mut raw = raw_message();
            raw["message"][field] = serde_json::json!({"@type":"fixture"});
            cases.push(raw);
        }
        for (field, value) in [
            ("chat_id", serde_json::json!(43)),
            (
                "sender_id",
                serde_json::json!({"@type":"messageSenderUser","user_id":43}),
            ),
            ("is_outgoing", serde_json::json!(true)),
            ("can_be_saved", serde_json::json!(false)),
            ("date", serde_json::json!(100)),
            ("content", serde_json::json!({"@type":"messagePhoto"})),
            (
                "content",
                serde_json::json!({"@type":"messageText","text":{"@type":"formattedText","text":"fixture","entities":[{}]}}),
            ),
            (
                "content",
                serde_json::json!({"@type":"messageText","text":{"@type":"formattedText","text":"fixture"}}),
            ),
            (
                "content",
                serde_json::json!({"@type":"messageText","link_preview":{},"text":{"@type":"formattedText","text":"fixture","entities":[]}}),
            ),
        ] {
            let mut raw = raw_message();
            raw["message"][field] = value;
            cases.push(raw);
        }
        let mut other = raw_message();
        other["@type"] = serde_json::json!("updateMessageEdited");
        cases.push(other);
        for raw in cases {
            let wire = raw.to_string();
            let source = RecordedRaw {
                inner: SyntheticProjection(&wire),
                bodies: Cell::new(0),
            };
            assert!(
                project_authorized(&source, OWNER, window(), 102, |_, _| -> Option<()> {
                    panic!("unsafe raw metadata must not capture");
                })
                .is_err()
            );
            assert_eq!(source.bodies.get(), 0);
        }
        let wire = raw_message().to_string();
        let source = RecordedRaw {
            inner: SyntheticProjection(&wire),
            bodies: Cell::new(0),
        };
        let (_, update) = project_authorized(&source, OWNER, window(), 102, |epoch, _| {
            assert_eq!(source.bodies.get(), 0);
            (epoch == 2).then_some(())
        })
        .unwrap();
        assert_eq!(source.bodies.get(), 1);
        assert_eq!(update.body, "synthetic owner text");
    }

    #[test]
    fn selective_capture_precedes_body_and_preserves_exact_epoch() {
        let src = source(Some(valid_header(101)));
        let (authority, update) = project_authorized(&src, OWNER, window(), 102, |epoch, meta| {
            assert_eq!(src.header_calls.get(), 1);
            assert_eq!(src.body_calls.get(), 0);
            assert_eq!(epoch, 2);
            assert_eq!(meta.message_id, 7);
            assert_eq!(meta.sent_at_secs, 101);
            Some(epoch)
        })
        .unwrap();
        assert_eq!(authority, 2);
        assert_eq!(src.body_calls.get(), 1);
        assert_eq!(update.chat_id, 42);
        assert_eq!(update.sender_id, 42);
        assert_eq!(update.message_id, 7);
        assert_eq!(update.sent_at_secs, 101);
        assert_eq!(update.body, "synthetic owner text");
    }

    #[test]
    fn selective_denial_never_materializes_body() {
        for date in [99, 100, 103] {
            let src = source(Some(valid_header(date)));
            assert!(
                project_authorized(&src, OWNER, window(), 102, |_, _| -> Option<()> {
                    panic!("invalid receive must not capture");
                })
                .is_err()
            );
            assert_eq!(src.body_calls.get(), 0);
        }
        let denied = source(None);
        assert!(
            project_authorized(&denied, OWNER, window(), 102, |_, _| -> Option<()> {
                panic!("invalid metadata must not capture");
            })
            .is_err()
        );
        assert_eq!(denied.body_calls.get(), 0);
        let revoked = source(Some(valid_header(101)));
        let current_epoch = 3;
        assert!(
            project_authorized(&revoked, OWNER, window(), 102, |epoch, _| {
                (epoch == current_epoch).then_some(())
            })
            .is_err()
        );
        assert_eq!(revoked.body_calls.get(), 0);
        let expired = source(Some(valid_header(101)));
        let stale = ReceiveWindow {
            deadline: Instant::now(),
            ..window()
        };
        assert!(
            project_authorized(&expired, OWNER, stale, 102, |_, _| -> Option<()> {
                panic!("expired window must not capture");
            })
            .is_err()
        );
        assert_eq!(expired.body_calls.get(), 0);
    }
}
