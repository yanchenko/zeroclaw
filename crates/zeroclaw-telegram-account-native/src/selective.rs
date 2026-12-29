//! Shared narrow inbound metadata predicates and test-only authority composition.
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
#[cfg(test)]
use std::time::Instant;
use tdlib_native::{Int53, Int64, api::types::Update};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, MAX_ACCOUNT_EVENT_AGE_SECS, MAX_ACCOUNT_TEXT_BYTES, TextUpdate,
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
    has_timestamped_media: bool,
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
    text: FormattedMeta,
    link_preview: Option<IgnoredAny>,
    link_preview_options: Option<IgnoredAny>,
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

#[derive(Clone, Copy)]
struct MessageHeader {
    message_id: u64,
    sent_at_secs: u64,
}
impl Envelope {
    fn validate(self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
        let m = self.message;
        ensure!(
            self.kind == "updateNewMessage"
                && m.kind == "message"
                && m.chat_id == super::id(enrolled.owner_chat_id)?
                && m.sender_id.kind == "messageSenderUser"
                && m.sender_id.user_id == super::id(enrolled.owner_id)?,
            "account wrong peer or update"
        );
        ensure!(
            m.id.get() > 0
                && m.date > 0
                && m.edit_date == 0
                && !m.is_outgoing
                && !m.is_from_offline
                && m.can_be_saved
                && !m.has_timestamped_media
                && !m.is_channel_post
                && !m.is_paid_star_suggested_post
                && !m.is_paid_gram_suggested_post
                && m.self_destruct_in == 0.0
                && m.auto_delete_in == 0.0
                && m.via_bot_user_id.get() == 0
                && m.sender_business_bot_user_id.get() == 0
                && m.paid_message_star_count.get() == 0
                && m.media_album_id.0 == 0
                && m.ephemeral_message_id == 0
                && m.receiver_id.is_none()
                && m.sending_state.is_none()
                && m.scheduling_state.is_none()
                && m.forward_info.is_none()
                && m.import_info.is_none()
                && m.suggested_post_info.is_none()
                && m.reply_to.is_none()
                && m.topic_id.is_none()
                && m.self_destruct_type.is_none()
                && m.guest_bot_caller_id.is_none()
                && m.restriction_info.is_none()
                && m.ephemeral_content.is_none()
                && m.reply_markup.is_none(),
            "account message metadata denied"
        );
        ensure!(
            m.content.kind == "messageText"
                && m.content.text.kind == "formattedText"
                && m.content.text.entities.is_empty()
                && m.content.link_preview.is_none()
                && m.content.link_preview_options.is_none(),
            "account plain text metadata denied"
        );
        let header = MessageHeader {
            message_id: u64::try_from(m.id.get())?,
            sent_at_secs: u64::try_from(m.date)?,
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
            !body.trim().is_empty() && body.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account plain text denied"
        );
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

trait ProjectionSource {
    fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader>;
    fn body(&self) -> Result<String>;
}
struct SyntheticProjection<'a>(&'a str);
impl ProjectionSource for SyntheticProjection<'_> {
    fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
        // No serde error includes raw payload in our boundary error.
        serde_json::from_str::<Envelope>(self.0)
            .map_err(|_| anyhow::Error::msg("account metadata malformed"))?
            .validate(enrolled, now_secs)
    }
    fn body(&self) -> Result<String> {
        serde_json::from_str::<BodyEnvelope>(self.0)
            .map(|body| body.message.content.text.text)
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
    source
        .header(enrolled, now_secs)?
        .into_text(enrolled, source.body()?)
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
    let update = header.into_text(enrolled, source.body()?)?;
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
    let text = header.into_text(enrolled, source.body()?)?;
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
    impl ProjectionSource for ProjectedUpdate<'_> {
        fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
            self.project::<Envelope>()?.validate(enrolled, now_secs)
        }
        fn body(&self) -> Result<String> {
            Ok(self.project::<BodyEnvelope>()?.message.content.text.text)
        }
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
        fn body(&self) -> Result<String> {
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
    struct RecordedRaw<'a> {
        inner: SyntheticProjection<'a>,
        bodies: Cell<usize>,
    }
    impl ProjectionSource for RecordedRaw<'_> {
        fn header(&self, enrolled: AccountEnrollment, now_secs: u64) -> Result<MessageHeader> {
            self.inner.header(enrolled, now_secs)
        }
        fn body(&self) -> Result<String> {
            self.bodies.set(self.bodies.get() + 1);
            self.inner.body()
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
