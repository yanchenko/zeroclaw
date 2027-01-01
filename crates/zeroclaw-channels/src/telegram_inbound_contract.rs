//! Shared test-only Telegram inbound contract. Both adapters construct their own
//! wire messages and exercise their actual ingress paths; these literal
//! expectations must not be derived from the production renderer.
//! The unpublished native crate includes this source only in workspace tests.

use zeroclaw_api::channel::ChannelMessage;

#[derive(Clone, Copy)]
pub(super) enum StickerFormat {
    Static,
    Animated,
    Video,
}

#[derive(Clone, Copy)]
pub(super) struct StickerCase {
    pub(super) name: &'static str,
    pub(super) format: StickerFormat,
    pub(super) emoji: Option<&'static str>,
    pub(super) expected: &'static str,
}

pub(super) const STICKER_CASES: [StickerCase; 3] = [
    StickerCase {
        name: "regular static sticker with emoji",
        format: StickerFormat::Static,
        emoji: Some("😀"),
        expected: "[Static sticker; associated emoji: 😀]",
    },
    StickerCase {
        name: "regular animated sticker with emoji",
        format: StickerFormat::Animated,
        emoji: Some("❤️"),
        expected: "[Animated sticker (TGS); associated emoji: ❤️]",
    },
    StickerCase {
        name: "regular video sticker without emoji",
        format: StickerFormat::Video,
        emoji: None,
        expected: "[Video sticker (WebM)]",
    },
];

pub(super) struct ChecklistTask {
    pub(super) id: i64,
    pub(super) text: &'static str,
    pub(super) done: bool,
}

pub(super) const CHECKLIST_NAME: &str = "private checklist with unfinished and completed tasks";
pub(super) const CHECKLIST_TITLE: &str = "Packing";
pub(super) const CHECKLIST_COMPLETER_ID: i64 = 991;
pub(super) const CHECKLIST_TASKS: [ChecklistTask; 2] = [
    ChecklistTask {
        id: 1,
        text: "Passport",
        done: false,
    },
    ChecklistTask {
        id: 2,
        text: "Tickets",
        done: true,
    },
];
pub(super) const CHECKLIST_EXPECTED: &str = r#"[Checklist] {"title":"Packing","tasks":[{"id":1,"text":"Passport","done":false},{"id":2,"text":"Tickets","done":true}]}"#;

pub(super) fn assert_inbound_message(name: &str, message: &ChannelMessage, expected: &str) {
    assert_eq!(message.content, expected, "{name}: projected content");
    assert_eq!(message.reply_target, "42", "{name}: reply target");
    assert!(
        message.attachments.is_empty(),
        "{name}: unexpected attachment"
    );
}
