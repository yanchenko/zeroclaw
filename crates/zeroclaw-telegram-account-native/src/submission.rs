//! One native outbound attempt; local acceptance is not delivery.
use super::{
    id,
    send_meta::{DeleteMeta, MessageMeta, TerminalMeta},
};
use anyhow::{Result, ensure};
use std::collections::BTreeMap;
use tdlib_native::{
    Bytes, Int53, Int64,
    api::{
        functions::{
            DeleteMessages, EditMessageText, GetMessageProperties, SearchStickerSet,
            SearchStickers, SendMessage,
        },
        types::{
            FormattedText, InputDocument, InputFile, InputMessageContent, InputMessageReplyTo,
            InputSticker, InputVoiceNote, LinkPreviewOptions, MessageSendOptions, StickerType,
        },
    },
};
use zeroclaw_api::channel::StickerSelection;
use zeroclaw_channels::telegram_account::{
    AccountDraftAction, AccountEnrollment, ClaimedOutboundText, MAX_ACCOUNT_TEXT_BYTES,
    NativeIdentityEpoch, OutboundMedia, OutboundMediaKind, SubmissionOutcome,
    TelegramAccountChannel, outbound_voice_duration, valid_outbound_document,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

pub(super) struct PreparedSend {
    chat_id: Int53,
    self_id: Int53,
    claim: ClaimedOutboundText,
    request: Option<SendMessage>,
    upload_dir: Option<tempfile::TempDir>,
    sticker: Option<StickerSelection>,
    sending_id: i32,
    temp_id: Option<i64>,
    early: BTreeMap<i64, Terminal>,
    outcome: Option<SubmissionOutcome>,
    draft_server_id: Option<i64>,
    draft_properties_checked: bool,
}

fn owner_text_content(text: FormattedText) -> InputMessageContent {
    InputMessageContent::InputMessageText {
        text: Some(Box::new(text)),
        link_preview_options: Some(Box::new(LinkPreviewOptions::LinkPreviewOptions {
            is_disabled: true,
            url: String::new(),
            force_small_media: false,
            force_large_media: false,
            show_above_text: false,
        })),
        clear_draft: false,
    }
}

fn owner_media_content(
    media: OutboundMedia,
    caption: &str,
) -> Result<(InputMessageContent, tempfile::TempDir)> {
    use std::io::Write;
    let (filename, data, duration, caption) = match media {
        OutboundMedia::Sticker { .. } => anyhow::bail!("account sticker lookup required"),
        OutboundMedia::Document(document) => {
            ensure!(
                valid_outbound_document(&document),
                "account document denied"
            );
            let caption = zeroclaw_channels::util::media_caption(caption)
                .ok_or_else(|| anyhow::Error::msg("account document caption denied"))?;
            (
                document.file_name,
                document.data,
                None,
                Some(caption.to_owned()),
            )
        }
        OutboundMedia::VoiceNote {
            data,
            duration_secs,
        } => {
            ensure!(
                outbound_voice_duration(&data) == Some(duration_secs),
                "account voice note denied"
            );
            ("voice.ogg".into(), data, Some(duration_secs), None)
        }
    };
    let mut directory = tempfile::Builder::new();
    directory.prefix("zeroclaw-telegram-upload-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        directory.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = directory
        .tempdir()
        .map_err(|_| anyhow::Error::msg("account upload directory unavailable"))?;
    let path = directory.path().join(filename);
    let native_path = path
        .to_str()
        .ok_or_else(|| anyhow::Error::msg("account upload path unsupported"))?
        .to_owned();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|_| anyhow::Error::msg("account upload snapshot unavailable"))?;
    file.write_all(&data)
        .map_err(|_| anyhow::Error::msg("account upload snapshot failed"))?;
    drop(file);
    let file = Some(Box::new(InputFile::InputFileLocal { path: native_path }));
    let content = if let Some(duration) = duration {
        InputMessageContent::InputMessageVoiceNote {
            voice_note: Some(Box::new(InputVoiceNote::InputVoiceNote {
                voice_note: file,
                duration,
                waveform: Bytes(vec![]),
            })),
            caption: None,
            self_destruct_type: None,
        }
    } else {
        InputMessageContent::InputMessageDocument {
            document: Some(Box::new(InputDocument::InputDocument {
                document: file,
                thumbnail: None,
                disable_content_type_detection: true,
            })),
            caption: caption.map(|text| {
                Box::new(FormattedText::FormattedText {
                    text,
                    entities: vec![],
                })
            }),
        }
    };
    Ok((content, directory))
}

const PUBLIC_STICKER_LIMIT: i32 = 16;

pub(super) enum StickerLookup {
    Named(SearchStickerSet),
    Public(SearchStickers),
}

#[derive(serde::Deserialize)]
pub(super) struct StickerSearchMeta {
    stickers: Vec<Option<StickerMeta>>,
}

#[derive(serde::Deserialize)]
pub(super) struct StickerSetMeta {
    id: Int64,
    name: String,
    sticker_type: StickerTag,
    stickers: Vec<StickerMeta>,
}
#[derive(serde::Deserialize)]
struct StickerTag {
    #[serde(rename = "@type")]
    kind: String,
}
#[derive(serde::Deserialize)]
struct StickerMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: Int64,
    set_id: Int64,
    emoji: String,
    width: i32,
    height: i32,
    full_type: StickerFullTypeMeta,
    sticker: StickerFileMeta,
}
#[derive(serde::Deserialize)]
struct StickerFullTypeMeta {
    #[serde(rename = "@type")]
    kind: String,
    premium_animation: Option<serde::de::IgnoredAny>,
}
#[derive(serde::Deserialize)]
struct StickerFileMeta {
    #[serde(rename = "@type")]
    kind: String,
    id: i32,
}
impl StickerMeta {
    fn eligible(&self, selection: &StickerSelection) -> bool {
        self.emoji == selection.emoji() && self.eligible_metadata()
    }
    fn eligible_metadata(&self) -> bool {
        self.id.0 != 0
            && self.kind == "sticker"
            && self.set_id.0 != 0
            && self.full_type.kind == "stickerFullTypeRegular"
            && self.full_type.premium_animation.is_none()
            && self.sticker.kind == "file"
            && self.sticker.id > 0
            && self.width > 0
            && self.height > 0
    }
    fn into_content(self, selection: &StickerSelection) -> InputMessageContent {
        InputMessageContent::InputMessageSticker {
            sticker: Some(Box::new(InputSticker::InputSticker {
                sticker: Some(Box::new(InputFile::InputFileId {
                    id: self.sticker.id,
                })),
                thumbnail: None,
                width: self.width,
                height: self.height,
            })),
            emoji: selection.emoji().to_owned(),
        }
    }
}
impl StickerSetMeta {
    fn content(self, selection: &StickerSelection) -> Option<InputMessageContent> {
        if self.id.0 == 0
            || !selection.matches_named_pack(&self.name)
            || self.sticker_type.kind != "stickerTypeRegular"
        {
            return None;
        }
        let selected = selection
            .select_unique_eligible(self.stickers.into_iter(), |sticker| {
                (sticker.set_id == self.id && sticker.eligible_metadata())
                    .then_some(sticker.emoji.as_str())
            })
            .ok()?;
        Some(selected.into_content(selection))
    }
}
impl StickerSearchMeta {
    fn content(self, selection: &StickerSelection) -> Option<InputMessageContent> {
        if selection.pack().is_some() {
            return None;
        }
        // The user did not name a specific set. Respect Telegram's result
        // ordering and choose the first applicable regular sticker from the
        // bounded page, not a different emoji or a paid/premium sticker.
        self.stickers
            .into_iter()
            .take(PUBLIC_STICKER_LIMIT as usize)
            .flatten()
            .find(|sticker| sticker.set_id.0 > 0 && sticker.eligible(selection))
            .map(|sticker| sticker.into_content(selection))
    }
}

impl PreparedSend {
    pub(super) fn new(
        owner: AccountEnrollment,
        mut claim: ClaimedOutboundText,
        sending_id: i32,
    ) -> Result<Self> {
        ensure!(
            (Some(claim.chat_id())
                == zeroclaw_channels::telegram_account::ChatId::from_private(owner.owner_chat_id)
                || claim.is_trusted_private_text()
                || claim.is_trusted_group_text())
                && sending_id > 0
                && claim.text().len() <= MAX_ACCOUNT_TEXT_BYTES
                && (!claim.text().trim().is_empty()
                    || matches!(
                        claim.draft_action(),
                        Some(AccountDraftAction::Delete { .. })
                    )),
            "account claimed send denied"
        );
        let chat_id = Int53::new(claim.chat_id().get())
            .ok_or_else(|| anyhow::Error::msg("invalid claimed chat ID"))?;
        let self_id = id(owner.self_id)?;
        if let Some(
            AccountDraftAction::Edit { message_id, .. } | AccountDraftAction::Delete { message_id },
        ) = claim.draft_action()
        {
            ensure!(
                message_id > 0 && Int53::new(message_id).is_some() && claim.media_kind().is_none(),
                "account draft mutation denied"
            );
            return Ok(Self {
                chat_id,
                self_id,
                claim,
                request: None,
                upload_dir: None,
                sticker: None,
                sending_id,
                temp_id: None,
                early: BTreeMap::new(),
                outcome: None,
                draft_server_id: None,
                draft_properties_checked: false,
            });
        }
        let zero = Int53::new(0).ok_or_else(|| anyhow::Error::msg("invalid zero TDLib ID"))?;
        let reply_to = claim
            .notice_reply_to()
            .map(|message_id| -> Result<_> {
                Ok(Box::new(InputMessageReplyTo::InputMessageReplyToMessage {
                    message_id: id(message_id)?,
                    quote: None,
                    checklist_task_id: 0,
                    poll_option_id: String::new(),
                }))
            })
            .transpose()?;
        let mut sticker = None;
        let (content, upload_dir) = match claim.take_media() {
            Some(OutboundMedia::Sticker { selection, .. }) => {
                sticker = Some(selection);
                (None, None)
            }
            Some(media) => match owner_media_content(media, claim.text()) {
                Ok((content, dir)) => (Some(Box::new(content)), Some(dir)),
                Err(_) => {
                    return Ok(Self {
                        chat_id,
                        self_id,
                        claim,
                        request: None,
                        upload_dir: None,
                        sticker: None,
                        sending_id,
                        temp_id: None,
                        early: BTreeMap::new(),
                        outcome: Some(SubmissionOutcome::Rejected),
                        draft_server_id: None,
                        draft_properties_checked: false,
                    });
                }
            },
            None => (
                Some(Box::new(owner_text_content(FormattedText::FormattedText {
                    text: claim.text().to_owned(),
                    entities: vec![],
                }))),
                None,
            ),
        };
        let topic_id = claim
            .group_anchor()
            .and_then(|anchor| anchor.target.topic())
            .map(|topic| -> Result<_> {
                use tdlib_native::api::types::MessageTopic;
                use zeroclaw_channels::telegram_account::AccountGroupTopic;
                match topic {
                    AccountGroupTopic::Forum(forum_topic_id) => {
                        Ok(Box::new(MessageTopic::MessageTopicForum { forum_topic_id }))
                    }
                    AccountGroupTopic::Thread(message_thread_id) => {
                        Ok(Box::new(MessageTopic::MessageTopicThread {
                            message_thread_id: Int53::new(message_thread_id)
                                .ok_or_else(|| anyhow::Error::msg("invalid group thread ID"))?,
                        }))
                    }
                }
            })
            .transpose()?;
        let request = SendMessage {
            chat_id,
            topic_id,
            reply_to,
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
            input_message_content: content,
        };
        Ok(Self {
            chat_id,
            self_id,
            claim,
            request: Some(request),
            upload_dir,
            sticker,
            sending_id,
            temp_id: None,
            early: BTreeMap::new(),
            outcome: None,
            draft_server_id: None,
            draft_properties_checked: false,
        })
    }

    pub(super) fn sticker_lookup(&self) -> Option<StickerLookup> {
        self.sticker
            .as_ref()
            .map(|selection| match selection.pack() {
                Some(pack) => StickerLookup::Named(SearchStickerSet {
                    name: pack.to_owned(),
                    ignore_cache: true,
                }),
                None => StickerLookup::Public(SearchStickers {
                    sticker_type: Some(Box::new(StickerType::StickerTypeRegular)),
                    emojis: selection.emoji().to_owned(),
                    query: String::new(),
                    input_language_codes: Vec::new(),
                    offset: 0,
                    limit: PUBLIC_STICKER_LIMIT,
                }),
            })
    }

    pub(super) fn accept_sticker_set(&mut self, set: Option<StickerSetMeta>) -> bool {
        let content = self
            .sticker
            .as_ref()
            .and_then(|selection| set.and_then(|set| set.content(selection)));
        self.finish_sticker_lookup(content)
    }

    pub(super) fn accept_sticker_search(&mut self, result: Option<StickerSearchMeta>) -> bool {
        let content = self
            .sticker
            .as_ref()
            .and_then(|selection| result.and_then(|result| result.content(selection)));
        self.finish_sticker_lookup(content)
    }

    fn finish_sticker_lookup(&mut self, content: Option<InputMessageContent>) -> bool {
        if self.sticker.take().is_none() {
            return false;
        }
        if let Some(content) = content
            && let Some(request) = self.request.as_mut()
        {
            request.input_message_content = Some(Box::new(content));
            true
        } else {
            self.outcome = Some(SubmissionOutcome::Rejected);
            false
        }
    }

    pub(super) fn reject_sticker_lookup(&mut self) {
        self.finish_sticker_lookup(None);
    }

    pub(super) fn draft_action(&self) -> Option<AccountDraftAction> {
        self.claim.draft_action()
    }
    pub(super) fn draft_target(&self) -> Option<Int53> {
        match self.claim.draft_action() {
            Some(
                AccountDraftAction::Edit { message_id, .. }
                | AccountDraftAction::Delete { message_id },
            ) => Int53::new(message_id),
            _ => None,
        }
    }
    pub(super) fn draft_properties_request(&self) -> Result<GetMessageProperties> {
        Ok(GetMessageProperties {
            chat_id: self.chat_id,
            message_id: self
                .draft_target()
                .ok_or_else(|| anyhow::Error::msg("account draft target absent"))?,
        })
    }
    pub(super) fn draft_properties_checked(&self) -> bool {
        self.draft_properties_checked
    }
    pub(super) fn matches_draft_deletion(&self, meta: &DeleteMeta) -> bool {
        meta.is_permanent
            && !meta.from_cache
            && self.chat_id == meta.chat_id
            && self
                .draft_target()
                .is_some_and(|target| meta.message_ids.contains(&target))
    }

    pub(super) fn accept_draft_properties(&mut self, can_edit: bool, can_delete: bool) -> bool {
        let allowed = match self.claim.draft_action() {
            Some(AccountDraftAction::Edit { .. }) => can_edit,
            Some(AccountDraftAction::Delete { .. }) => can_delete,
            _ => false,
        };
        self.draft_properties_checked = allowed;
        if !allowed {
            self.outcome = Some(SubmissionOutcome::Rejected);
        }
        allowed
    }
    pub(super) fn draft_edit_request(
        &self,
        parse: impl FnOnce(String) -> Option<FormattedText>,
    ) -> Result<EditMessageText> {
        ensure!(
            self.draft_properties_checked
                && matches!(self.draft_action(), Some(AccountDraftAction::Edit { .. })),
            "account draft edit not prepared"
        );
        let original = self.claim.text();
        let text =
            super::telegram_formatting::format_owner_text(original, parse).unwrap_or_else(|| {
                FormattedText::FormattedText {
                    text: original.to_owned(),
                    entities: vec![],
                }
            });
        Ok(EditMessageText {
            chat_id: self.chat_id,
            message_id: self
                .draft_target()
                .ok_or_else(|| anyhow::Error::msg("account draft target absent"))?,
            reply_markup: None,
            input_message_content: Some(Box::new(owner_text_content(text))),
        })
    }
    pub(super) fn draft_delete_request(&self) -> Result<DeleteMessages> {
        ensure!(
            self.draft_properties_checked
                && matches!(self.draft_action(), Some(AccountDraftAction::Delete { .. })),
            "account draft delete not prepared"
        );
        Ok(DeleteMessages {
            chat_id: self.chat_id,
            message_ids: vec![
                self.draft_target()
                    .ok_or_else(|| anyhow::Error::msg("account draft target absent"))?,
            ],
            revoke: true,
        })
    }
    pub(super) fn draft_edit_result(
        &mut self,
        reply: std::result::Result<MessageMeta, tdlib_native::native::Error>,
    ) {
        self.outcome = Some(match reply {
            Ok(meta)
                if Some(meta.id) == self.draft_target()
                    && meta.outgoing(self.chat_id, self.self_id)
                    && meta.succeeded() =>
            {
                SubmissionOutcome::Delivered
            }
            Err(tdlib_native::native::Error::Server { .. }) => SubmissionOutcome::Rejected,
            _ => SubmissionOutcome::Unknown,
        });
    }
    pub(super) fn draft_delete_result(
        &mut self,
        reply: std::result::Result<tdlib_native::api::types::Ok, tdlib_native::native::Error>,
    ) {
        self.outcome = Some(match reply {
            Ok(tdlib_native::api::types::Ok::Ok) => SubmissionOutcome::Delivered,
            Err(tdlib_native::native::Error::Server { .. }) => SubmissionOutcome::Rejected,
            _ => SubmissionOutcome::Unknown,
        });
    }
    pub(super) fn reject_draft_before_write(&mut self) {
        self.outcome = Some(SubmissionOutcome::Rejected);
    }

    /// Format only the one pending final text request. Protected SOP gate
    /// notices, document captions and voice notes remain exactly as already
    /// authorized; no parser call.
    pub(super) fn apply_telegram_formatting(
        &mut self,
        parse: impl FnOnce(String) -> Option<FormattedText>,
    ) {
        // Recap history must store exactly the delivered visible text. Use
        // the existing literal FormattedText request, not a parser rewrite.
        if self.claim.is_auto_summary()
            || self.claim.is_control_prompt()
            || self.claim.is_protected_sop_gate_notice()
        {
            return;
        }
        let Some(InputMessageContent::InputMessageText { text, .. }) = self
            .request
            .as_mut()
            .and_then(|request| request.input_message_content.as_deref_mut())
        else {
            return;
        };
        let Some(FormattedText::FormattedText {
            text: original,
            entities,
        }) = text.as_deref()
        else {
            return;
        };
        if entities.is_empty()
            && let Some(formatted) = super::telegram_formatting::format_owner_text(original, parse)
        {
            *text = Some(Box::new(formatted));
        }
    }
    pub(super) fn media_kind(&self) -> Option<OutboundMediaKind> {
        self.claim.media_kind()
    }
    pub(super) fn take_upload_dir(&mut self) -> Option<tempfile::TempDir> {
        self.upload_dir.take()
    }
    /// Exact typed direct media/draft-create rejection before any local/early receipt.
    pub(super) fn reject_initial_native_rejection(&mut self) -> bool {
        if (self.media_kind().is_some() || self.draft_action() == Some(AccountDraftAction::Create))
            && self.request.is_none()
            && self.temp_id.is_none()
            && self.early.is_empty()
            && self.outcome.is_none()
        {
            self.outcome = Some(SubmissionOutcome::Rejected);
            true
        } else {
            false
        }
    }
    pub(super) async fn reject_before_handoff(
        self,
        channel: &TelegramAccountChannel,
        epoch: NativeIdentityEpoch,
    ) -> Result<SubmissionOutcome> {
        channel.reject_unsubmitted_media(epoch, self.claim).await
    }
    pub(super) fn take_request(&mut self) -> Option<SendMessage> {
        if self.outcome.is_some() || self.sticker.is_some() {
            None
        } else {
            self.request.take()
        }
    }
    pub(super) fn temp_id(&self) -> Option<(i64, i64)> {
        self.temp_id.map(|id| (self.chat_id.get(), id))
    }
    pub(super) fn cancelled_or_expired(&self) -> bool {
        self.claim.cancelled_or_expired()
    }
    pub(super) fn outcome(&self) -> Option<SubmissionOutcome> {
        self.outcome
    }

    fn matches_outgoing(&self, message: &MessageMeta) -> bool {
        message.outgoing(self.chat_id, self.self_id)
            && self
                .claim
                .group_anchor()
                .is_none_or(|anchor| message.matches_group_reply(anchor))
    }

    pub(super) fn bind_local_meta(&mut self, message: MessageMeta) -> Result<()> {
        ensure!(
            self.request.is_none() && self.temp_id.is_none() && self.outcome.is_none(),
            "account local response state denied"
        );
        if !self.matches_outgoing(&message) || !message.pending(self.sending_id) {
            self.unknown();
            anyhow::bail!("account local pending response denied");
        }
        let temp = message.id.get();
        self.temp_id = Some(temp);
        if let Some(terminal) = self.early.remove(&temp) {
            self.record_terminal(terminal);
        }
        self.early.clear();
        Ok(())
    }

    pub(super) fn unknown(&mut self) {
        // Revocation, cancellation or uncertain shutdown supersede an
        // observed native success before the actor's final authority check.
        self.outcome = Some(SubmissionOutcome::Unknown);
        self.draft_server_id = None;
        self.early.clear();
    }

    fn record_terminal(&mut self, terminal: Terminal) {
        if self.draft_action() == Some(AccountDraftAction::Create)
            && let Terminal::Success(id) = terminal
        {
            self.draft_server_id = Some(id);
        }
        self.outcome = Some(terminal.into());
    }

    fn observe_terminal(&mut self, old: i64, terminal: Terminal) {
        if self.outcome.is_some() {
            return;
        }
        if old <= 0 {
            self.unknown();
            return;
        }
        if let Some(temp) = self.temp_id {
            if old == temp {
                self.record_terminal(terminal);
            }
            return;
        }
        // Bounded early metadata; no bodies or raw events. Both orders are
        // supported; conflicting results for the matching ID fail closed.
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

    pub(super) fn observe_terminal_meta(&mut self, meta: TerminalMeta) {
        if self.draft_target().is_some()
            || self.request.is_some()
            || self.outcome.is_some()
            || self.chat_id != meta.message.chat_id
        {
            return;
        }
        let terminal = if self.matches_outgoing(&meta.message) {
            match meta.kind.as_str() {
                "updateMessageSendSucceeded"
                    if meta.message.succeeded()
                        && meta.error.is_none()
                        && meta.message.id != meta.old_message_id =>
                {
                    Terminal::Success(meta.message.id.get())
                }
                "updateMessageSendFailed" if meta.message.failed() && meta.error.is_some() => {
                    Terminal::Rejected
                }
                _ => Terminal::Unknown,
            }
        } else {
            Terminal::Unknown
        };
        self.observe_terminal(meta.old_message_id.get(), terminal);
    }
    pub(super) fn observe_delete_meta(&mut self, meta: DeleteMeta) {
        if self.draft_target().is_some()
            || self.request.is_some()
            || self.outcome.is_some()
            || meta.kind != "updateDeleteMessages"
            || self.chat_id != meta.chat_id
        {
            return;
        }
        let _flags = (meta.is_permanent, meta.from_cache);
        for old in meta.message_ids {
            self.observe_terminal(old.get(), Terminal::Unknown);
        }
    }

    pub(super) async fn authorize_handoff(
        &self,
        channel: &TelegramAccountChannel,
        epoch: NativeIdentityEpoch,
    ) -> Result<()> {
        ensure!(
            (self.draft_target().is_none() || self.draft_properties_checked)
                && self.sticker.is_none(),
            "account send preparation incomplete"
        );
        channel.validate_native_claim(epoch, &self.claim).await
    }
    pub(super) fn group_anchor(
        &self,
    ) -> Option<zeroclaw_channels::telegram_account::AccountGroupAnchor> {
        self.claim.group_anchor()
    }
    pub(super) fn group_kind(
        &self,
    ) -> Option<zeroclaw_channels::telegram_account::AccountGroupKind> {
        self.claim.group_kind()
    }
    pub(super) fn begin_native_group_handoff(
        &self,
        anchor: zeroclaw_channels::telegram_account::AccountGroupAnchor,
        verified_at: std::time::Instant,
    ) -> Result<()> {
        self.claim.begin_native_group_handoff(anchor, verified_at)
    }
    pub(super) fn begin_native_handoff(&self) -> Result<()> {
        ensure!(
            (self.draft_target().is_none() || self.draft_properties_checked)
                && self.sticker.is_none(),
            "account send preparation incomplete"
        );
        self.claim.begin_native_handoff()
    }
    pub(super) async fn complete_native(
        self,
        channel: &TelegramAccountChannel,
        epoch: NativeIdentityEpoch,
    ) -> Result<SubmissionOutcome> {
        channel
            .complete_native_claim_with_server_id(
                epoch,
                self.claim,
                self.outcome.unwrap_or(SubmissionOutcome::Unknown),
                self.draft_server_id,
            )
            .await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{Actor, ENROLLMENT};
    use std::{future::Future, task::Poll, time::Duration};
    use zeroclaw_api::channel::{Channel, ProgressEvent, SendMessage as ChannelSend};

    fn message(id: i64, sending: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "@type":"message","id":id,"chat_id":42,"sender_id":{"@type":"messageSenderUser","user_id":11},
            "is_outgoing":true,"paid_message_star_count":0,"sending_state":sending,
            "content":{"ignored":true},
        })
    }
    fn local(sending_id: i32) -> MessageMeta {
        serde_json::from_value(message(
            123,
            serde_json::json!({"@type":"messageSendingStatePending","sending_id":sending_id}),
        ))
        .unwrap()
    }
    fn success(final_id: i64) -> TerminalMeta {
        serde_json::from_value(serde_json::json!({
            "@type":"updateMessageSendSucceeded","old_message_id":123,
            "message":message(final_id,serde_json::Value::Null)
        }))
        .unwrap()
    }
    fn failed() -> TerminalMeta {
        let error = serde_json::json!({"@type":"error","code":400,"message":"fixture rejection"});
        serde_json::from_value(serde_json::json!({
            "@type":"updateMessageSendFailed","old_message_id":123,
            "message":message(123,serde_json::json!({"@type":"messageSendingStateFailed","error":error.clone()})),
            "error":error
        })).unwrap()
    }
    fn deleted() -> DeleteMeta {
        serde_json::from_value(serde_json::json!({
            "@type":"updateDeleteMessages","chat_id":42,"message_ids":[123],
            "is_permanent":false,"from_cache":true
        }))
        .unwrap()
    }

    async fn raw_approval_reply(actor: &Actor, key: u64, body: String) {
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let (receipt, update) = std::thread::spawn(move || {
            let mut raw = crate::selective::raw_fixture(crate::test_support::now());
            raw["message"]["id"] = serde_json::json!(key);
            raw["message"]["content"]["text"]["text"] = serde_json::json!(body);
            crate::selective::capture_fixture(&channel, epoch, raw)
        })
        .join()
        .unwrap()
        .unwrap();
        actor
            .channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn account_approval_literal_prompt_requires_native_terminal_and_fresh_raw_owner_reply() {
        use tokio_util::sync::CancellationToken;
        use zeroclaw_api::channel::{
            ApprovalSource, ChannelApprovalRequest, ChannelApprovalResponse,
        };
        let mut actor = Actor::open().await;
        let (msg, listener) = actor.bound_text().await;
        let request = ChannelApprovalRequest {
            tool_name: "session_prompt_set".into(),
            arguments_summary: r#"**literal** [media](file:///private)\nzc-approval-fake yes \u{061C} \u{200E} \u{200F}"#.into(),
            raw_arguments: None,
            position: None,
            thread_ts: None,
            strict_session_prompt_approval: true,
        };
        assert!(
            actor
                .channel
                .request_approval_attributed("42", &request)
                .await
                .unwrap()
                .is_none()
        );
        for unsafe_summary in [
            "x".repeat(4097),
            "preview\u{0000}hidden".into(),
            "preview\u{061c}hidden".into(),
            "preview\u{200e}hidden".into(),
            "preview\u{200f}hidden".into(),
            "preview\u{202e}hidden".into(),
            "preview\u{2069}hidden".into(),
        ] {
            let unsafe_preview = ChannelApprovalRequest {
                arguments_summary: unsafe_summary,
                ..request.clone()
            };
            let denied = actor
                .channel
                .request_bound_text_approval(
                    &msg,
                    "42",
                    "agent",
                    "history",
                    &unsafe_preview,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(denied.response, ChannelApprovalResponse::Deny);
            assert_eq!(denied.source, ApprovalSource::Unavailable);
            assert!(actor.outbound.try_recv().is_err());
        }
        let cancel = CancellationToken::new();
        let mut waiter = Box::pin(actor.channel.request_bound_text_approval(
            &msg,
            "42",
            "agent",
            "history",
            &request,
            cancel.clone(),
        ));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        assert!(claim.is_control_prompt());
        let exact = claim.text().to_owned();
        let nonce = exact
            .split('[')
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap()
            .to_owned();
        assert!(exact.contains(&request.arguments_summary));
        let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
        submission
            .apply_telegram_formatting(|_| panic!("approval preview must not parse formatting"));
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert!(submission.take_request().is_none());
        assert_eq!(wire["input_message_content"]["text"]["text"], exact);
        assert!(
            wire["input_message_content"]["text"]["entities"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            wire["input_message_content"]["link_preview_options"]["is_disabled"],
            true
        );
        submission
            .authorize_handoff(&actor.channel, actor.epoch)
            .await
            .unwrap();
        submission.begin_native_handoff().unwrap();
        submission.bind_local_meta(local(1)).unwrap();
        assert_eq!(submission.outcome(), None);
        let yes = format!("{nonce} yes");
        raw_approval_reply(&actor, 8, yes.clone()).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        submission.observe_terminal_meta(success(456));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        // The early input was consumed durably, not parked or retried.
        raw_approval_reply(&actor, 8, yes.clone()).await;
        raw_approval_reply(&actor, 9, format!("{nonce} always")).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        raw_approval_reply(&actor, 10, yes.clone()).await;
        let decision = waiter.await.unwrap().unwrap();
        assert_eq!(decision.response, ChannelApprovalResponse::Approve);
        assert_eq!(decision.source, ApprovalSource::Operator);
        raw_approval_reply(&actor, 11, yes).await;
        assert!(actor.outbound.try_recv().is_err());
        // The strict prompt did not spend the final or draft receipt.
        let final_reply = ChannelSend::reply_to(&msg, "final");
        let mut final_waiter = Box::pin(actor.channel.send_final(&final_reply));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(final_waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        let mut final_submission = PreparedSend::new(ENROLLMENT, claim, 2).unwrap();
        assert!(final_submission.take_request().is_some());
        final_submission
            .authorize_handoff(&actor.channel, actor.epoch)
            .await
            .unwrap();
        final_submission.begin_native_handoff().unwrap();
        final_submission.bind_local_meta(local(2)).unwrap();
        final_submission.observe_terminal_meta(success(457));
        assert_eq!(
            final_submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        final_waiter.await.unwrap();
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_question_requires_terminal_confirmation_before_fresh_owner_reply() {
        use tokio_util::sync::CancellationToken;
        use zeroclaw_api::channel::AskOutcome;
        use zeroclaw_api::ingress::{IngressContext, SourceClass, Transport, TrustClass};
        use zeroclaw_api::tool::{TelegramPollOrigin, ToolExecutionContext};
        let mut actor = Actor::open().await;
        let (msg, listener) = actor.bound_text().await;
        let mut ingress = IngressContext::channel();
        ingress.source_class = SourceClass::External;
        ingress.trust = TrustClass::Untrusted;
        ingress.message_id = Some(msg.id.clone());
        ingress.sender = Some(msg.sender.clone());
        ingress.transport = Transport::Channel {
            kind: "telegram_account".into(),
            alias: "private".into(),
        };
        let execution = ToolExecutionContext::new(Some(CancellationToken::new()))
            .with_agent_alias(Some("agent"))
            .with_telegram_poll_origin(Some(TelegramPollOrigin::exact(
                "telegram_account",
                "private",
                "42",
            )));
        let choices = vec!["**literal** [media](file:///private)".to_owned()];
        let mut waiter = Box::pin(zeroclaw_api::TOOL_LOOP_INGRESS.scope(
            Some(ingress),
            execution.run(actor.channel.request_bound_text_answer(
                "Pick?",
                &choices,
                Duration::from_secs(10),
            )),
        ));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        assert!(claim.is_control_prompt());
        let exact = claim.text().to_owned();
        assert!(exact.contains(&choices[0]));
        let nonce = exact.split('[').nth(1).unwrap().split(']').next().unwrap();
        let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
        submission.apply_telegram_formatting(|_| panic!("question must be literal"));
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert_eq!(wire["input_message_content"]["text"]["text"], exact);
        submission
            .authorize_handoff(&actor.channel, actor.epoch)
            .await
            .unwrap();
        submission.begin_native_handoff().unwrap();
        submission.bind_local_meta(local(1)).unwrap();
        let reply = format!("{nonce} choose 1");
        raw_approval_reply(&actor, 8, reply.clone()).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        submission.observe_terminal_meta(success(456));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        raw_approval_reply(&actor, 8, reply.clone()).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        raw_approval_reply(&actor, 9, reply).await;
        assert_eq!(
            waiter.await.unwrap(),
            AskOutcome::Answered(choices[0].clone())
        );
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn account_approval_cancellation_and_chat_revocation_cannot_grant_from_a_late_reply() {
        use tokio_util::sync::CancellationToken;
        use zeroclaw_api::channel::{
            ApprovalSource, ChannelApprovalRequest, ChannelApprovalResponse,
        };
        for revoke in [false, true] {
            let mut actor = Actor::open().await;
            let (msg, listener) = actor.bound_text().await;
            let request = ChannelApprovalRequest {
                tool_name: "shell".into(),
                arguments_summary: "pwd".into(),
                raw_arguments: None,
                position: None,
                thread_ts: None,
                strict_session_prompt_approval: false,
            };
            let cancel = CancellationToken::new();
            let mut waiter = Box::pin(actor.channel.request_bound_text_approval(
                &msg,
                "42",
                "agent",
                "history",
                &request,
                cancel.clone(),
            ));
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = actor
                .channel
                .claim_outbound_for(actor.epoch, offer)
                .await
                .unwrap();
            let nonce = claim
                .text()
                .split('[')
                .nth(1)
                .unwrap()
                .split(']')
                .next()
                .unwrap()
                .to_owned();
            let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
            assert!(submission.take_request().is_some());
            submission
                .authorize_handoff(&actor.channel, actor.epoch)
                .await
                .unwrap();
            submission.begin_native_handoff().unwrap();
            submission.bind_local_meta(local(1)).unwrap();
            submission.observe_terminal_meta(success(456));
            assert_eq!(
                submission
                    .complete_native(&actor.channel, actor.epoch)
                    .await
                    .unwrap(),
                SubmissionOutcome::Delivered
            );
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            if revoke {
                actor.channel.revoke_native_chat_consent().await.unwrap();
            } else {
                cancel.cancel();
                raw_approval_reply(&actor, 8, format!("{nonce} yes")).await;
            }
            let decision = waiter.await.unwrap().unwrap();
            assert_eq!(decision.response, ChannelApprovalResponse::Deny);
            assert_ne!(decision.source, ApprovalSource::Operator);
            assert!(actor.outbound.try_recv().is_err());
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn regular_sticker_lookup_has_one_exact_receipt_and_current_permission() {
        use zeroclaw_api::channel::ConversationCapabilityReadiness as R;
        use zeroclaw_api::telegram_sticker_test_cases::{CASES, Candidate, EMOJI, PACK, SUCCESS};
        // Real admitted owner response, with the TDLib search response fixture.
        for (mode, case) in CASES.iter().map(|case| (case.name, case)).chain(
            [
                "revoked",
                "policy_revoked",
                "public_delivered",
                "public_no_match",
                "public_policy_revoked",
            ]
            .into_iter()
            .map(|mode| (mode, &SUCCESS)),
        ) {
            let mut actor = Actor::open().await;
            let (msg, listener) = actor.bound_text().await;
            let receipt = msg.id.as_str();
            // The permission-state transition is one scenario, not a
            // prerequisite assertion repeated for every selection fixture.
            if mode == SUCCESS.name {
                assert_eq!(
                    actor
                        .channel
                        .final_reply_sticker_readiness("42", receipt)
                        .await,
                    R::Unknown
                );
                actor
                    .channel
                    .update_native_chat_media_permissions(
                        actor.epoch,
                        None,
                        Some(false),
                        None,
                        None,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    actor
                        .channel
                        .final_reply_sticker_readiness("42", receipt)
                        .await,
                    R::Blocked
                );
            }
            actor
                .channel
                .update_native_chat_media_permissions(actor.epoch, None, Some(true), None, None)
                .await
                .unwrap();
            if mode == SUCCESS.name {
                assert_eq!(
                    actor
                        .channel
                        .final_reply_sticker_readiness("42", receipt)
                        .await,
                    R::Available
                );
            }
            let public = mode.starts_with("public_");
            let emoji = if public { "🐱" } else { EMOJI };
            let response = ChannelSend::reply_to(&msg, emoji).suppress_voice();
            let selection = if public {
                StickerSelection::search(emoji)
            } else {
                StickerSelection::new(PACK, emoji)
            }
            .unwrap();
            let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let policy: zeroclaw_api::channel::FinalStickerPolicy = {
                let current = current.clone();
                std::sync::Arc::new(move || current.load(std::sync::atomic::Ordering::Acquire))
            };
            let mut waiter = Box::pin(actor.channel.send_final_sticker(
                &response,
                selection.clone(),
                policy.clone(),
            ));
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = actor
                .channel
                .claim_outbound_for(actor.epoch, offer)
                .await
                .unwrap();
            let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
            match submission.sticker_lookup().unwrap() {
                StickerLookup::Named(request) => {
                    assert!(!public);
                    assert_eq!(
                        serde_json::to_value(request).unwrap(),
                        serde_json::json!({"@type":"searchStickerSet","name":PACK,"ignore_cache":true})
                    );
                }
                StickerLookup::Public(request) => {
                    assert!(public);
                    assert_eq!(
                        serde_json::to_value(request).unwrap(),
                        serde_json::json!({"@type":"searchStickers","sticker_type":{"@type":"stickerTypeRegular"},"emojis":"🐱","query":"","input_language_codes":[],"offset":0,"limit":16})
                    );
                }
            }
            assert!(submission.take_request().is_none());
            assert!(
                submission
                    .authorize_handoff(&actor.channel, actor.epoch)
                    .await
                    .is_err()
            );

            let resolved = if public {
                let sticker = serde_json::json!({
                    "@type":"sticker", "id":"11", "set_id":"17", "emoji":emoji,
                    "width":512,"height":512,"full_type":{"@type":"stickerFullTypeRegular","premium_animation":null},
                    "sticker":{"@type":"file","id":47},
                });
                let mut premium = sticker.clone();
                premium["full_type"]["premium_animation"] =
                    serde_json::json!({"@type":"file","id":48});
                let mut wrong_emoji = sticker.clone();
                wrong_emoji["emoji"] = serde_json::json!("🐶");
                let mut invalid_set = sticker.clone();
                invalid_set["set_id"] = serde_json::json!("0");
                let mut second = sticker.clone();
                second["id"] = serde_json::json!("12");
                second["sticker"]["id"] = serde_json::json!(49);
                let results = if mode == "public_no_match" {
                    vec![premium, wrong_emoji, invalid_set]
                } else {
                    vec![premium, wrong_emoji, invalid_set, sticker.clone(), second]
                };
                submission.accept_sticker_search(Some(
                    serde_json::from_value(
                        serde_json::json!({"@type":"stickers","stickers":results}),
                    )
                    .unwrap(),
                ))
            } else {
                let stickers: Vec<_> = case.candidates.iter().copied().enumerate().map(|(index, candidate)| {
                    let mut sticker = serde_json::json!({
                        "@type":"sticker", "id":(11+index).to_string(), "set_id":"17",
                        "emoji":candidate.emoji(),"width":512,"height":512,
                        "full_type":{"@type":if candidate == Candidate::NonRegular {"stickerFullTypeMask"} else {"stickerFullTypeRegular"},"premium_animation":null},
                        "sticker":{"@type":"file","id":47+index},
                    });
                    if mode == SUCCESS.name {
                        sticker["full_type"].as_object_mut().unwrap().remove("premium_animation");
                    }
                    if candidate == Candidate::Premium {
                        sticker["full_type"]["premium_animation"] =
                            serde_json::json!({"@type":"file","id":99});
                    }
                    sticker
                }).collect();
                let set = serde_json::from_value(serde_json::json!({
                    "@type":"stickerSet","id":"17","name":case.returned_pack,
                    "sticker_type":{"@type":if case.regular_set {"stickerTypeRegular"} else {"stickerTypeMask"}},
                    "stickers":stickers,
                })).unwrap();
                submission.accept_sticker_set(Some(set))
            };
            let expected = if public {
                (mode != "public_no_match").then_some(0)
            } else {
                case.expected
            };
            if expected.is_none() {
                assert!(!resolved);
                assert!(submission.take_request().is_none());
                assert_eq!(
                    submission
                        .complete_native(&actor.channel, actor.epoch)
                        .await
                        .unwrap(),
                    SubmissionOutcome::Rejected
                );
                assert!(waiter.await.is_err());
            } else {
                assert!(resolved);
                submission
                    .authorize_handoff(&actor.channel, actor.epoch)
                    .await
                    .unwrap();
                let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                assert_eq!(wire["chat_id"], 42);
                assert_eq!(
                    wire["input_message_content"],
                    serde_json::json!({
                        "@type":"inputMessageSticker","sticker":{"@type":"inputSticker","sticker":{"@type":"inputFileId","id":47+expected.unwrap()},"thumbnail":null,"width":512,"height":512},"emoji":emoji,
                    })
                );
                assert!(submission.take_request().is_none());
                if matches!(mode, "revoked" | "policy_revoked" | "public_policy_revoked") {
                    if matches!(mode, "policy_revoked" | "public_policy_revoked") {
                        current.store(false, std::sync::atomic::Ordering::Release);
                    } else {
                        actor
                            .channel
                            .update_native_chat_media_permissions(
                                actor.epoch,
                                None,
                                Some(false),
                                None,
                                None,
                            )
                            .await
                            .unwrap();
                        actor
                            .channel
                            .update_native_chat_media_permissions(
                                actor.epoch,
                                None,
                                Some(true),
                                None,
                                None,
                            )
                            .await
                            .unwrap();
                    }
                    assert!(submission.begin_native_handoff().is_err());
                    assert_eq!(
                        submission
                            .complete_native(&actor.channel, actor.epoch)
                            .await
                            .unwrap(),
                        SubmissionOutcome::Rejected
                    );
                    assert!(waiter.await.is_err());
                } else {
                    submission.begin_native_handoff().unwrap();
                    submission.bind_local_meta(local(1)).unwrap();
                    submission.observe_terminal_meta(success(456));
                    assert_eq!(
                        submission
                            .complete_native(&actor.channel, actor.epoch)
                            .await
                            .unwrap(),
                        SubmissionOutcome::Delivered
                    );
                    waiter.await.unwrap();
                }
            }
            assert!(
                actor
                    .channel
                    .send_final_sticker(&response, selection, policy)
                    .await
                    .is_err()
            );
            assert!(actor.outbound.try_recv().is_err());
            assert!(!actor.channel.native_transport_is_sealed());
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn proactive_text_requires_opt_in_and_exact_confirmed_native_submission() {
        let mut actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let body = "**literal** [IMAGE:/private.png]";
        let message = ChannelSend::new(body, "42");
        assert!(!channel.supports_outbound_send());
        assert!(channel.send(&message).await.is_err());
        let ticket = channel.prepare_native_chat_consent().await.unwrap();
        channel
            .grant_native_chat_consent_with_proactive(ticket, true)
            .await
            .unwrap();
        assert!(channel.supports_outbound_send());
        for target in ["43", "042", "-42", "@42", "11"] {
            assert!(channel.send(&ChannelSend::new(body, target)).await.is_err());
        }
        assert!(actor.outbound.try_recv().is_err());
        let (sent, ()) = tokio::join!(channel.send(&message), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let mut submission =
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
                    .await
                    .unwrap()
                    .unwrap();
            let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_eq!(wire["input_message_content"]["text"]["text"], body);
            assert!(wire["reply_to"].is_null());
            submission.begin_native_handoff().unwrap();
            assert!(submission.begin_native_handoff().is_err());
            submission.observe_terminal_meta(success(456));
            submission.bind_local_meta(local(1)).unwrap();
            assert_eq!(
                submission.complete_native(&channel, epoch).await.unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        sent.unwrap();
        assert!(actor.outbound.try_recv().is_err());
        // A later opt-out makes even an already queued command unofferable,
        // including when another fresh grant restores the same chat.
        let (sent, ()) = tokio::join!(channel.send(&message), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            channel.revoke_native_chat_consent().await.unwrap();
            let ticket = channel.prepare_native_chat_consent().await.unwrap();
            channel
                .grant_native_chat_consent_with_proactive(ticket, true)
                .await
                .unwrap();
            assert!(
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 2)
                    .await
                    .unwrap()
                    .is_none()
            );
        });
        assert!(sent.is_err());
        assert!(actor.outbound.try_recv().is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn protected_sop_gate_notice_preserves_literal_context_and_reply_reference() {
        let mut actor = Actor::open().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let ticket = channel.prepare_native_chat_consent().await.unwrap();
        channel
            .grant_native_chat_consent_with_proactive(ticket, true)
            .await
            .unwrap();
        // A complete notice can include operator-authored Markdown-looking
        // context. The protected route must never reinterpret it as formatting.
        let body = "SOP approval needed: **release**\n\n[context](https://example.com)\nReply `approve run-123-0001` or `deny run-123-0001` here.";
        let (sent, ()) = tokio::join!(
            channel.send_protected_sop_gate_notice(
                "agent",
                "42",
                body,
                std::sync::Arc::new(|claim| claim()),
            ),
            async {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let mut submission =
                    crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
                        .await
                        .unwrap()
                        .unwrap();
                submission
                    .apply_telegram_formatting(|_| panic!("protected gate must not call parser"));
                let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                assert_eq!(wire["chat_id"], 42);
                assert_eq!(wire["input_message_content"]["text"]["text"], body);
                assert_eq!(
                    wire["input_message_content"]["text"]["entities"],
                    serde_json::json!([])
                );
                assert_eq!(
                    wire["input_message_content"]["link_preview_options"]["is_disabled"],
                    true
                );
                assert!(wire["reply_to"].is_null());
                submission.begin_native_handoff().unwrap();
                submission.observe_terminal_meta(success(456));
                submission.bind_local_meta(local(1)).unwrap();
                assert_eq!(
                    submission.complete_native(&channel, epoch).await.unwrap(),
                    SubmissionOutcome::Delivered
                );
            }
        );
        sent.unwrap();
        assert!(actor.outbound.try_recv().is_err());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn proactive_text_cancellation_and_revocation_retire_exact_native_handoff() {
        for phase in ["queued", "prepared", "offered"] {
            let mut actor = Actor::open().await;
            let channel = actor.channel.clone();
            let epoch = actor.epoch;
            let ticket = channel.prepare_native_chat_consent().await.unwrap();
            channel
                .grant_native_chat_consent_with_proactive(ticket, true)
                .await
                .unwrap();
            let cancel = tokio_util::sync::CancellationToken::new();
            let message = ChannelSend::new("notification", "42").with_cancellation(cancel.clone());
            let (sent, ()) = tokio::join!(channel.send(&message), async {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if phase == "queued" {
                    cancel.cancel();
                    assert!(
                        crate::native_owner::prepare_send(
                            channel.clone(),
                            ENROLLMENT,
                            epoch,
                            offer,
                            1
                        )
                        .await
                        .unwrap()
                        .is_none()
                    );
                    return;
                }
                let mut submission =
                    crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
                        .await
                        .unwrap()
                        .unwrap();
                assert!(submission.take_request().is_some());
                if phase == "prepared" {
                    channel.revoke_native_chat_consent().await.unwrap();
                    assert!(submission.begin_native_handoff().is_err());
                    assert_eq!(
                        submission.complete_native(&channel, epoch).await.unwrap(),
                        SubmissionOutcome::Rejected
                    );
                } else {
                    submission.begin_native_handoff().unwrap();
                    channel.revoke_native_chat_consent().await.unwrap();
                    submission.observe_terminal_meta(success(456));
                    submission.bind_local_meta(local(1)).unwrap();
                    assert_eq!(
                        submission.complete_native(&channel, epoch).await.unwrap(),
                        SubmissionOutcome::Unknown
                    );
                }
            });
            assert!(sent.is_err(), "{phase}");
            assert!(actor.outbound.try_recv().is_err());
            channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn native_draft_mutations_require_confirmed_server_id_and_current_properties() {
        let mut actor =
            Actor::open_with_stream_mode(zeroclaw_config::schema::StreamMode::Partial).await;
        let (msg, listener) = actor.bound_text().await;
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let cancel = tokio_util::sync::CancellationToken::new();
        let placeholder = ChannelSend::reply_to(&msg, "...").with_cancellation(cancel.clone());
        let (draft, ()) = tokio::join!(channel.send_draft(&placeholder), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let mut submission =
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
                    .await
                    .unwrap()
                    .unwrap();
            let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_ne!(wire["input_message_content"]["text"]["text"], "...");
            submission.begin_native_handoff().unwrap();
            // Terminal success arriving before the local temporary receipt is
            // still correlated; actor must retain 456, never temporary 123.
            submission.observe_terminal_meta(success(456));
            submission.bind_local_meta(local(1)).unwrap();
            assert_eq!(
                submission.complete_native(&channel, epoch).await.unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        let draft = draft.unwrap().unwrap();
        channel
            .update_draft_lifecycle("42", &draft, ProgressEvent::Received)
            .await
            .unwrap();
        channel
            .update_draft_lifecycle("42", &draft, ProgressEvent::Planning)
            .await
            .unwrap();
        assert!(actor.outbound.try_recv().is_err());

        // Only typed, localized chrome may be shown before an answer.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        channel
            .update_draft_progress("42", &draft, "raw tool status: private-path")
            .await
            .unwrap();
        assert!(actor.outbound.try_recv().is_err());
        let (progressed, ()) = tokio::join!(
            channel.update_draft_lifecycle("42", &draft, ProgressEvent::RunningTool),
            async {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let mut submission =
                    crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 2)
                        .await
                        .unwrap()
                        .unwrap();
                assert!(submission.accept_draft_properties(true, false));
                let wire =
                    serde_json::to_value(submission.draft_edit_request(|_| None).unwrap()).unwrap();
                assert_eq!(wire["chat_id"], 42);
                assert_eq!(wire["message_id"], 456);
                let text = wire["input_message_content"]["text"]["text"]
                    .as_str()
                    .unwrap();
                assert!(!text.is_empty());
                assert!(!text.contains("private-path"));
                assert_eq!(text, submission.claim.text());
                submission.authorize_handoff(&channel, epoch).await.unwrap();
                submission.begin_native_handoff().unwrap();
                submission.draft_edit_result(Ok(serde_json::from_value(message(
                    456,
                    serde_json::Value::Null,
                ))
                .unwrap()));
                assert_eq!(
                    submission.complete_native(&channel, epoch).await.unwrap(),
                    SubmissionOutcome::Delivered
                );
            }
        );
        progressed.unwrap();

        // An answer attempt within the interval is coalesced, not replaced
        // by a later lifecycle event once that interval has elapsed.
        channel
            .update_draft("42", &draft, "too soon")
            .await
            .unwrap();
        assert!(actor.outbound.try_recv().is_err());
        tokio::time::sleep(Duration::from_millis(1100)).await;
        channel
            .update_draft_lifecycle("42", &draft, ProgressEvent::WaitingOnModel)
            .await
            .unwrap();
        assert!(actor.outbound.try_recv().is_err());
        let (edited, ()) = tokio::join!(channel.update_draft("42", &draft, "**preview**"), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let mut submission =
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 3)
                    .await
                    .unwrap()
                    .unwrap();
            assert!(submission.take_request().is_none());
            assert!(submission.draft_edit_request(|_| None).is_err());
            assert!(submission.accept_draft_properties(true, false));
            let wire = serde_json::to_value(
                submission
                    .draft_edit_request(|html| {
                        assert_eq!(html, "<b>preview</b>");
                        None // invalid parser output retains literal text, no extra write
                    })
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_eq!(wire["message_id"], 456);
            assert_eq!(wire["input_message_content"]["text"]["text"], "**preview**");
            assert_eq!(
                wire["input_message_content"]["link_preview_options"]["is_disabled"],
                true
            );
            submission.authorize_handoff(&channel, epoch).await.unwrap();
            submission.begin_native_handoff().unwrap();
            submission.draft_edit_result(Ok(serde_json::from_value(message(
                456,
                serde_json::Value::Null,
            ))
            .unwrap()));
            assert_eq!(
                submission.complete_native(&channel, epoch).await.unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        edited.unwrap();
        // A canceled turn may clean up only its previously confirmed server
        // ID under the still-current grant, after real property admission.
        cancel.cancel();
        let _ = channel
            .update_draft_lifecycle("42", &draft, ProgressEvent::FinalizingResponse)
            .await;
        assert!(actor.outbound.try_recv().is_err());
        let (deleted, ()) = tokio::join!(channel.cancel_draft("42", &draft), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let mut submission =
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 4)
                    .await
                    .unwrap()
                    .unwrap();
            let wire =
                serde_json::to_value(submission.draft_properties_request().unwrap()).unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_eq!(wire["message_id"], 456);
            assert!(submission.take_request().is_none());
            assert!(submission.authorize_handoff(&channel, epoch).await.is_err());
            assert!(submission.draft_delete_request().is_err());
            assert!(submission.accept_draft_properties(false, true));
            let wire = serde_json::to_value(submission.draft_delete_request().unwrap()).unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_eq!(wire["message_ids"], serde_json::json!([456]));
            assert_eq!(wire["revoke"], true);
            submission.authorize_handoff(&channel, epoch).await.unwrap();
            submission.begin_native_handoff().unwrap();
            // A real DeleteMessages may emit its own permanent deletion
            // update before the matching Ok, which is not an extra retry.
            channel
                .retire_deleted_native_messages(epoch, 42, vec![456])
                .await
                .unwrap();
            submission.draft_delete_result(Ok(tdlib_native::api::types::Ok::Ok));
            assert_eq!(
                submission.complete_native(&channel, epoch).await.unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        deleted.unwrap();
        assert!(
            actor
                .channel
                .send_final(&ChannelSend::reply_to(&msg, "must not recreate"))
                .await
                .is_err()
        );
        assert!(actor.outbound.try_recv().is_err());
        assert!(!actor.channel.native_transport_is_sealed());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[cfg(feature = "native-calls")]
    #[tokio::test]
    async fn live_input_notice_uses_exact_native_reply_and_terminal_custody() {
        let mut actor = Actor::open().await;
        let notice = actor.unsupported_live_input().await;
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
            1,
        )
        .await
        .unwrap()
        .unwrap();
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        assert_eq!(wire["chat_id"], 42);
        assert_eq!(wire["reply_to"]["@type"], "inputMessageReplyToMessage");
        assert_eq!(wire["reply_to"]["message_id"], 19);
        assert!(
            wire["input_message_content"]["text"]["text"]
                .as_str()
                .unwrap()
                .contains("not sent")
        );
        assert!(submission.take_request().is_none());
        assert!(
            submission
                .authorize_handoff(&actor.channel, actor.epoch)
                .await
                .is_err()
        );
        submission.begin_native_handoff().unwrap();
        submission.bind_local_meta(local(1)).unwrap();
        submission.observe_terminal_meta(success(124));
        assert_eq!(submission.outcome(), Some(SubmissionOutcome::Delivered));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Delivered
        );
        waiter.await.unwrap();
        actor.channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn verified_private_peer_uses_distinct_receipt_history_and_native_target() {
        use crate::{
            identity::{ChatMeta, UserMeta},
            selective::{capture_fixture, raw_fixture},
            test_support::now,
        };
        use zeroclaw_config::schema::{Config, TelegramAccountConfig};
        let mut config = Config::default();
        config.agents.insert("agent".into(), Default::default());
        config.channels.telegram_account.insert(
            "private".into(),
            TelegramAccountConfig {
                trusted_dm_users: vec!["43".into(), "44".into()],
                ..Default::default()
            },
        );
        let mut actor = Actor::open_with_voice_config(&config).await;
        let tickets = actor
            .channel
            .begin_native_trusted_peer_verification(actor.epoch)
            .await
            .unwrap();
        let mut tickets = tickets.into_iter();
        let ticket = tickets.next().unwrap();
        assert_eq!(ticket.user_id(), 43);
        // The synthetic native transport supplies the same restrictive metadata
        // checked by the production correlated reply path.
        let user = serde_json::from_value::<UserMeta>(serde_json::json!({
            "@type":"user","id":43,"type":{"@type":"userTypeRegular"},
            "have_access":true,"is_support":false,"paid_message_star_count":0
        }))
        .unwrap();
        let chat = serde_json::from_value::<ChatMeta>(serde_json::json!({
            "@type":"chat","id":43,"type":{"@type":"chatTypePrivate","user_id":43},
            "has_protected_content":false,"message_auto_delete_time":0,
            "permissions":{"@type":"chatPermissions","can_send_basic_messages":true}
        }))
        .unwrap();
        user.check(ticket.user_id()).unwrap();
        chat.check_private(ticket.user_id(), ticket.user_id())
            .unwrap();
        actor
            .channel
            .verify_native_trusted_peer(ticket, 43, 43)
            .await
            .unwrap();
        // Merely configured, never verified, remains unauthorized.
        let second_ticket = tickets.next().unwrap();
        assert_eq!(second_ticket.user_id(), 44);
        assert!(tickets.next().is_none());
        let floor = now();
        tokio::time::timeout(Duration::from_secs(2), async {
            while now() <= floor {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        let channel = actor.channel.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let listener_channel = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(tx).await });
        let epoch = actor.epoch;
        let (owner, trusted) = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let wire = |chat: u64, sender: u64| {
                    let mut raw = raw_fixture(now());
                    raw["message"]["chat_id"] = chat.into();
                    raw["message"]["sender_id"]["user_id"] = sender.into();
                    raw
                };
                assert!(capture_fixture(&channel, epoch, wire(44, 44)).is_err());
                assert!(capture_fixture(&channel, epoch, wire(43, 42)).is_err());
                (
                    capture_fixture(&channel, epoch, wire(42, 42)).unwrap(),
                    capture_fixture(&channel, epoch, wire(43, 43)).unwrap(),
                )
            }
        })
        .join()
        .unwrap();
        // Both chats use the same native message ID; durable receipt keys must differ.
        assert_eq!(owner.1.message_id, trusted.1.message_id);
        channel
            .submit_selective_text(owner.0, owner.1)
            .await
            .unwrap();
        channel
            .submit_selective_text(trusted.0, trusted.1)
            .await
            .unwrap();
        let owner = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let trusted = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(owner.reply_target, "42");
        assert_eq!(trusted.reply_target, "43");
        assert_eq!(trusted.sender, "43");
        let history = zeroclaw_channels::orchestrator::conversation_history_key;
        assert_ne!(history(&owner), history(&trusted));
        for (message, key) in [
            (&owner, "history".to_owned()),
            (&trusted, history(&trusted)),
        ] {
            assert!(channel.admit_inbound(message).await.unwrap());
            let projection = zeroclaw_api::channel::ChannelMessage {
                content: String::new(),
                platform_sender_id: None,
                ..message.clone()
            };
            channel
                .inbound_runtime_bound(&projection, "agent", &key)
                .await
                .unwrap();
        }
        let mut wrong = ChannelSend::reply_to(&trusted, "wrong destination");
        wrong.recipient = "42".into();
        assert!(channel.send_final(&wrong).await.is_err());
        assert!(actor.outbound.try_recv().is_err());

        for (message, target, sending_id) in [(&owner, 42, 1), (&trusted, 43, 2)] {
            let response = ChannelSend::reply_to(message, "bound reply");
            let (result, ()) = tokio::join!(channel.send_final(&response), async {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let mut submission = crate::native_owner::prepare_send(
                    channel.clone(),
                    ENROLLMENT,
                    epoch,
                    offer,
                    sending_id,
                )
                .await
                .unwrap()
                .unwrap();
                let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                assert_eq!(wire["chat_id"], target);
                submission.begin_native_handoff().unwrap();
                let mut local = local(sending_id);
                local.chat_id = Int53::new(target).unwrap();
                submission.bind_local_meta(local).unwrap();
                let mut terminal = success(456);
                terminal.message.chat_id = Int53::new(target).unwrap();
                submission.observe_terminal_meta(terminal);
                assert_eq!(
                    submission.complete_native(&channel, epoch).await.unwrap(),
                    SubmissionOutcome::Delivered
                );
            });
            result.unwrap();
        }

        // Verify the second configured peer with restrictive typed native metadata.
        let user = serde_json::from_value::<UserMeta>(serde_json::json!({
            "@type":"user","id":44,"type":{"@type":"userTypeRegular"},
            "have_access":true,"is_support":false,"paid_message_star_count":0
        }))
        .unwrap();
        let chat = serde_json::from_value::<ChatMeta>(serde_json::json!({
            "@type":"chat","id":44,"type":{"@type":"chatTypePrivate","user_id":44},
            "has_protected_content":false,"message_auto_delete_time":0,
            "permissions":{"@type":"chatPermissions","can_send_basic_messages":true}
        }))
        .unwrap();
        user.check(second_ticket.user_id()).unwrap();
        chat.check_private(second_ticket.user_id(), second_ticket.user_id())
            .unwrap();
        channel
            .verify_native_trusted_peer(second_ticket, 44, 44)
            .await
            .unwrap();
        let floor = now();
        tokio::time::timeout(Duration::from_secs(2), async {
            while now() <= floor {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let (receipt, update) = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let mut raw = raw_fixture(now());
                raw["message"]["chat_id"] = 44.into();
                raw["message"]["sender_id"]["user_id"] = 44.into();
                capture_fixture(&channel, epoch, raw).unwrap()
            }
        })
        .join()
        .unwrap();
        channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(channel.admit_inbound(&second).await.unwrap());
        let second_projection = zeroclaw_api::channel::ChannelMessage {
            content: String::new(),
            platform_sender_id: None,
            ..second.clone()
        };
        channel
            .inbound_runtime_bound(&second_projection, "agent", &history(&second))
            .await
            .unwrap();
        let lifetime = channel
            .inbound_text_lifetime(&second_projection)
            .await
            .unwrap()
            .unwrap();
        assert!(!lifetime.is_cancelled());
        channel.retire_native_trusted_peer(epoch, 44).await.unwrap();
        assert!(lifetime.is_cancelled());
        assert_eq!(
            channel.inbound_media_status(&second_projection).await,
            zeroclaw_api::channel::DeferredMediaStatus::Blocked
        );

        // New input creates a real pending/active receipt. Remove and re-add
        // the list before the prepared physical handoff; the old proof stays stale.
        let (receipt, update) = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let mut raw = raw_fixture(now());
                raw["message"]["id"] = 8.into();
                raw["message"]["chat_id"] = 43.into();
                raw["message"]["sender_id"]["user_id"] = 43.into();
                capture_fixture(&channel, epoch, raw).unwrap()
            }
        })
        .join()
        .unwrap();
        channel
            .submit_selective_text(receipt, update)
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(channel.admit_inbound(&msg).await.unwrap());
        let projection = zeroclaw_api::channel::ChannelMessage {
            content: String::new(),
            platform_sender_id: None,
            ..msg.clone()
        };
        channel
            .inbound_runtime_bound(&projection, "agent", &history(&msg))
            .await
            .unwrap();
        assert_eq!(
            channel.inbound_media_status(&projection).await,
            zeroclaw_api::channel::DeferredMediaStatus::None
        );
        let receipt_lifetime = channel
            .inbound_text_lifetime(&projection)
            .await
            .unwrap()
            .unwrap();
        assert!(!receipt_lifetime.is_cancelled());
        let response = ChannelSend::reply_to(&msg, "stale reply");
        let (result, ()) = tokio::join!(channel.send_final(&response), async {
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let mut submission =
                crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 3)
                    .await
                    .unwrap()
                    .unwrap();
            assert!(submission.take_request().is_some());
            let live = actor.live_tts.as_ref().unwrap();
            let original = live.handle().snapshot();
            let mut removed = original.clone();
            removed
                .channels
                .telegram_account
                .get_mut("private")
                .unwrap()
                .trusted_dm_users
                .clear();
            live.publish(live.next_revision().unwrap(), removed)
                .unwrap();
            live.publish(live.next_revision().unwrap(), original)
                .unwrap();
            assert_eq!(
                channel.inbound_media_status(&projection).await,
                zeroclaw_api::channel::DeferredMediaStatus::Blocked
            );
            assert!(channel.inbound_text_lifetime(&projection).await.is_err());
            assert!(submission.begin_native_handoff().is_err());
            assert_ne!(
                submission.complete_native(&channel, epoch).await.unwrap(),
                SubmissionOutcome::Delivered
            );
        });
        assert!(result.is_err());
        assert!(!channel.native_transport_is_sealed());
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[derive(Clone, Copy)]
    enum Case {
        LocalFirst,
        TerminalFirst,
        Rejected,
        Conflict,
        CachedDelete,
        WrongSendingId,
    }
    async fn actual_flow(case: Case) {
        let mut actor = Actor::open().await;
        let (msg, listener) = actor.bound_text().await;
        let response = ChannelSend::reply_to(&msg, "literal fixture");
        let mut waiter = Box::pin(actor.channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
        submission.apply_telegram_formatting(|_| panic!("literal plain text must not call parser"));
        let request = submission.take_request().unwrap();
        assert!(submission.take_request().is_none());
        let wire = serde_json::to_value(request).unwrap();
        assert_eq!(wire["chat_id"], 42);
        assert_eq!(wire["options"]["sending_id"], 1);
        assert_eq!(
            wire["input_message_content"]["text"]["text"],
            "literal fixture"
        );
        assert_eq!(
            wire["input_message_content"]["link_preview_options"]["is_disabled"],
            true
        );
        submission
            .authorize_handoff(&actor.channel, actor.epoch)
            .await
            .unwrap();
        assert!(
            submission
                .authorize_handoff(&actor.channel, actor.epoch)
                .await
                .is_err()
        );
        submission.begin_native_handoff().unwrap();
        let expected = match case {
            Case::LocalFirst => {
                submission.bind_local_meta(local(1)).unwrap();
                assert_eq!(submission.outcome(), None);
                // Unrelated real TDLib story-reply sends lack the message
                // reply anchor fields. Decode the exact TerminalMeta used
                // by NativeSend::update while this receipt is in flight.
                // Another chat may have the same local ID; the same chat
                // may have a separate manually sent story reply.
                for (chat_id, old_message_id) in [(43, 123), (42, 999)] {
                    let mut unrelated = message(789, serde_json::Value::Null);
                    unrelated["chat_id"] = chat_id.into();
                    unrelated["reply_to"] = serde_json::json!({
                        "@type":"messageReplyToStory","story_poster_chat_id":43,"story_id":7
                    });
                    let terminal: TerminalMeta = serde_json::from_value(serde_json::json!({
                        "@type":"updateMessageSendSucceeded","old_message_id":old_message_id,
                        "message":unrelated
                    }))
                    .unwrap();
                    submission.observe_terminal_meta(terminal);
                    assert_eq!(submission.outcome(), None);
                }
                submission.observe_terminal_meta(success(456));
                SubmissionOutcome::Delivered
            }
            Case::TerminalFirst => {
                submission.observe_terminal_meta(success(456));
                assert_eq!(submission.outcome(), None);
                submission.bind_local_meta(local(1)).unwrap();
                SubmissionOutcome::Delivered
            }
            Case::Rejected => {
                submission.bind_local_meta(local(1)).unwrap();
                assert_eq!(submission.outcome(), None);
                submission.observe_terminal_meta(failed());
                SubmissionOutcome::Rejected
            }
            Case::Conflict => {
                submission.observe_terminal_meta(success(456));
                submission.observe_terminal_meta(success(457));
                submission.bind_local_meta(local(1)).unwrap();
                SubmissionOutcome::Unknown
            }
            Case::CachedDelete => {
                submission.observe_delete_meta(deleted());
                submission.bind_local_meta(local(1)).unwrap();
                SubmissionOutcome::Unknown
            }
            Case::WrongSendingId => {
                assert!(submission.bind_local_meta(local(2)).is_err());
                SubmissionOutcome::Unknown
            }
        };
        assert_eq!(submission.outcome(), Some(expected));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            waiter.await.is_ok(),
            expected == SubmissionOutcome::Delivered
        );
        if expected == SubmissionOutcome::Rejected {
            // A correlated failure is not an ambiguous send or host seal.
            assert!(!actor.channel.native_transport_is_sealed());
        }
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[test]
    fn shared_native_formatter_accepts_table_pre_and_rejects_invalid_entities() {
        use crate::telegram_formatting::format_owner_text;
        let original = "| A | B |\n| --- | --- |\n| 1 | 2 |";
        let parsed = format_owner_text(original, |html| {
            assert!(html.starts_with("<pre><code>") && html.ends_with("</code></pre>"));
            assert!(html.contains("| 1 | 2 |"));
            Some(
                serde_json::from_value(serde_json::json!({
                    "@type": "formattedText", "text": original,
                    "entities": [{"@type":"textEntity", "offset":0,
                        "length":original.encode_utf16().count(),
                        "type":{"@type":"textEntityTypePreCode","language":""}}]
                }))
                .unwrap(),
            )
        })
        .expect("valid local table entity");
        let FormattedText::FormattedText { text, entities } = parsed;
        assert_eq!(text, original);
        assert_eq!(entities.len(), 1);

        for entities in [
            serde_json::json!([{"@type":"textEntity","offset":0,"length":2,"type":{"@type":"textEntityTypeBold"}},
                {"@type":"textEntity","offset":1,"length":2,"type":{"@type":"textEntityTypeItalic"}}]),
            serde_json::json!([{"@type":"textEntity","offset":0,"length":0,"type":{"@type":"textEntityTypeBold"}}]),
            serde_json::json!([{"@type":"textEntity","offset":0,"length":99,"type":{"@type":"textEntityTypeBold"}}]),
            serde_json::json!([{"@type":"textEntity","offset":0,"length":1,"type":{"@type":"textEntityTypeBotCommand"}}]),
        ] {
            assert!(
                format_owner_text("**abc**", |_| Some(
                    serde_json::from_value(serde_json::json!({
                        "@type":"formattedText","text":"abc","entities":entities
                    }))
                    .unwrap()
                ))
                .is_none()
            );
        }
    }

    #[tokio::test]
    async fn formatted_final_text_uses_one_exact_receipt_and_literal_fallback() {
        const ORIGINAL: &str = "🦀 **hello** [web](https://example.com)";
        const PLAIN: &str = "🦀 hello web";
        for case in [
            "valid",
            "split-surrogate",
            "unsafe-url",
            "parse-error",
            "non-http-literal",
        ] {
            let mut actor = Actor::open().await;
            let (msg, listener) = actor.bound_text().await;
            let original = if case == "non-http-literal" {
                "[owner](tg://user?id=42)"
            } else {
                ORIGINAL
            };
            let response = ChannelSend::reply_to(&msg, original);
            let mut waiter = Box::pin(actor.channel.send_final(&response));
            assert!(matches!(
                std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                Poll::Pending
            ));
            let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                .await
                .unwrap()
                .unwrap();
            let claim = actor
                .channel
                .claim_outbound_for(actor.epoch, offer)
                .await
                .unwrap();
            let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
            submission.apply_telegram_formatting(|html| {
                assert_ne!(case, "non-http-literal");
                assert_eq!(html, "🦀 <b>hello</b> <a href=\"https://example.com\">web</a>");
                if case == "parse-error" { return None; }
                let offset = if case == "split-surrogate" { 1 } else { 3 };
                let url = if case == "unsafe-url" { "tg://user?id=42" } else { "https://example.com" };
                Some(serde_json::from_value(serde_json::json!({
                    "@type":"formattedText", "text":PLAIN, "entities":[
                        {"@type":"textEntity","offset":offset,"length":5,"type":{"@type":"textEntityTypeBold"}},
                        {"@type":"textEntity","offset":9,"length":3,"type":{"@type":"textEntityTypeTextUrl","url":url}}
                    ]
                })).unwrap())
            });
            let request = submission.take_request().unwrap();
            assert!(submission.take_request().is_none());
            let wire = serde_json::to_value(request).unwrap();
            assert_eq!(wire["chat_id"], 42);
            assert_eq!(wire["options"]["sending_id"], 1);
            let content = &wire["input_message_content"];
            assert_eq!(content["link_preview_options"]["is_disabled"], true);
            let valid = case == "valid";
            assert_eq!(
                content["text"]["text"],
                if valid { PLAIN } else { original }
            );
            let entities = content["text"]["entities"].as_array().unwrap();
            assert_eq!(entities.len(), if valid { 2 } else { 0 });
            if valid {
                assert_eq!(entities[0]["offset"], 3);
                assert_eq!(entities[1]["type"]["url"], "https://example.com");
            }
            submission
                .authorize_handoff(&actor.channel, actor.epoch)
                .await
                .unwrap();
            submission.begin_native_handoff().unwrap();
            submission.bind_local_meta(local(1)).unwrap();
            submission.observe_terminal_meta(success(456));
            assert_eq!(
                submission
                    .complete_native(&actor.channel, actor.epoch)
                    .await
                    .unwrap(),
                SubmissionOutcome::Delivered
            );
            assert!(waiter.await.is_ok());
            assert!(actor.channel.send_final(&response).await.is_err());
            assert!(actor.outbound.try_recv().is_err());
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn owner_document_requires_current_permission_and_uses_one_owned_snapshot() {
        use zeroclaw_api::{
            channel::ConversationCapabilityReadiness::{Available, Blocked, Unknown},
            media::MediaAttachment,
        };
        let document = MediaAttachment {
            file_name: "report.pdf".into(),
            data: b"fixture document".to_vec(),
            mime_type: Some("application/pdf".into()),
            marker: None,
        };
        for (deliver, permission, expected) in [
            (false, None, Unknown),
            (false, Some(false), Blocked),
            (false, Some(true), Available),
            (true, Some(true), Available),
        ] {
            let mut actor = Actor::open_with_documents(permission).await;
            let (msg, listener) = actor.bound_text().await;
            assert_eq!(
                actor
                    .channel
                    .final_reply_attachment_readiness("42", &msg.id)
                    .await,
                expected
            );
            let response = ChannelSend::reply_to(&msg, "**report**")
                .with_attachments(vec![document.clone()])
                .with_inline_attachments(false)
                .suppress_voice();
            if expected != Available {
                assert!(actor.channel.send_final(&response).await.is_err());
                assert!(actor.outbound.try_recv().is_err());
            } else {
                assert_eq!(
                    actor.channel.final_reply_attachment_max_bytes(),
                    Some(2 * 1024 * 1024)
                );
                assert_eq!(
                    actor.channel.final_reply_attachment_caption_limit(),
                    Some(1024)
                );
                assert!(actor.channel.final_reply_attachment_valid(&document));
                for invalid in [
                    MediaAttachment {
                        data: Vec::new(),
                        ..document.clone()
                    },
                    MediaAttachment {
                        data: vec![0; 2 * 1024 * 1024 + 1],
                        ..document.clone()
                    },
                    MediaAttachment {
                        file_name: "bad!.pdf".into(),
                        ..document.clone()
                    },
                ] {
                    assert!(!actor.channel.final_reply_attachment_valid(&invalid));
                    let invalid_response = response.clone().with_attachments(vec![invalid]);
                    assert!(actor.channel.send_final(&invalid_response).await.is_err());
                    assert!(actor.outbound.try_recv().is_err());
                }
                let too_long = ChannelSend::reply_to(&msg, "😀".repeat(513))
                    .with_attachments(vec![document.clone()])
                    .with_inline_attachments(false)
                    .suppress_voice();
                assert!(
                    actor
                        .channel
                        .send_final(&too_long)
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("caption")
                );
                assert!(actor.outbound.try_recv().is_err());
                let mut waiter = Box::pin(actor.channel.send_final(&response));
                assert!(matches!(
                    std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
                    Poll::Pending
                ));
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = actor
                    .channel
                    .claim_outbound_for(actor.epoch, offer)
                    .await
                    .unwrap();
                let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
                submission.apply_telegram_formatting(|_| {
                    panic!("binary media or caption must remain literal")
                });
                let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                let media = &wire["input_message_content"];
                assert_eq!(media["@type"], "inputMessageDocument");
                assert_eq!(media["caption"]["text"], "**report**");
                assert!(media["caption"]["entities"].as_array().unwrap().is_empty());
                assert_eq!(media["document"]["document"]["@type"], "inputFileLocal");
                let path = std::path::PathBuf::from(
                    media["document"]["document"]["path"].as_str().unwrap(),
                );
                assert_eq!(path.file_name().unwrap(), "report.pdf");
                assert_eq!(std::fs::read(&path).unwrap(), document.data);
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert_eq!(
                    std::fs::metadata(path.parent().unwrap())
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o700
                );
                assert!(submission.take_request().is_none());
                submission
                    .authorize_handoff(&actor.channel, actor.epoch)
                    .await
                    .unwrap();
                submission.begin_native_handoff().unwrap();
                submission.bind_local_meta(local(1)).unwrap();
                let expected_verdict = if deliver {
                    submission.observe_terminal_meta(success(456));
                    SubmissionOutcome::Delivered
                } else {
                    submission.observe_terminal_meta(failed());
                    SubmissionOutcome::Rejected
                };
                assert_eq!(
                    submission
                        .complete_native(&actor.channel, actor.epoch)
                        .await
                        .unwrap(),
                    expected_verdict
                );
                assert_eq!(waiter.await.is_ok(), deliver);
                assert!(!path.exists());
                assert!(!actor.channel.native_transport_is_sealed());
                assert!(actor.channel.send_final(&response).await.is_err());
            }
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn revoked_document_permission_before_handoff_rejects_without_sealing_text_host() {
        use zeroclaw_api::media::MediaAttachment;
        let mut actor = Actor::open_with_documents(Some(true)).await;
        let (msg, listener) = actor.bound_text().await;
        let response = ChannelSend::reply_to(&msg, "report")
            .with_attachments(vec![MediaAttachment {
                file_name: "report.pdf".into(),
                data: b"fixture".to_vec(),
                mime_type: None,
                marker: None,
            }])
            .with_inline_attachments(false)
            .suppress_voice();
        let mut waiter = Box::pin(actor.channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
        let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
        let path = std::path::PathBuf::from(
            wire["input_message_content"]["document"]["document"]["path"]
                .as_str()
                .unwrap(),
        );
        actor
            .channel
            .update_native_document_permission(actor.epoch, Some(false))
            .await
            .unwrap();
        actor
            .channel
            .update_native_document_permission(actor.epoch, Some(true))
            .await
            .unwrap();
        assert!(
            submission
                .authorize_handoff(&actor.channel, actor.epoch)
                .await
                .is_err()
        );
        assert_eq!(
            submission
                .reject_before_handoff(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Rejected
        );
        assert!(waiter.await.is_err());
        assert!(!path.exists());
        assert!(!actor.channel.native_transport_is_sealed());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn document_permission_loss_after_handoff_cannot_be_reauthorized() {
        use zeroclaw_api::media::MediaAttachment;
        let mut actor = Actor::open_with_documents(Some(true)).await;
        let (msg, listener) = actor.bound_text().await;
        let response = ChannelSend::reply_to(&msg, "report")
            .with_attachments(vec![MediaAttachment {
                file_name: "report.pdf".into(),
                data: b"fixture".to_vec(),
                mime_type: None,
                marker: None,
            }])
            .with_inline_attachments(false)
            .suppress_voice();
        let mut waiter = Box::pin(actor.channel.send_final(&response));
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(waiter.as_mut().poll(cx))).await,
            Poll::Pending
        ));
        let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = actor
            .channel
            .claim_outbound_for(actor.epoch, offer)
            .await
            .unwrap();
        let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
        submission.take_request().unwrap();
        submission
            .authorize_handoff(&actor.channel, actor.epoch)
            .await
            .unwrap();
        submission.begin_native_handoff().unwrap();
        actor
            .channel
            .update_native_document_permission(actor.epoch, None)
            .await
            .unwrap();
        actor
            .channel
            .update_native_document_permission(actor.epoch, Some(true))
            .await
            .unwrap();
        submission.bind_local_meta(local(1)).unwrap();
        submission.observe_terminal_meta(success(456));
        assert_eq!(
            submission
                .complete_native(&actor.channel, actor.epoch)
                .await
                .unwrap(),
            SubmissionOutcome::Unknown
        );
        assert!(waiter.await.is_err());
        assert!(actor.channel.native_transport_is_sealed());
        actor.channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn explicit_voice_note_uses_owner_tts_and_one_exact_native_receipt() {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{method, path},
        };
        use zeroclaw_config::schema::{
            AliasedAgentConfig, Config, OpenAITtsProviderConfig, TtsProviderConfig,
        };
        const AUDIO: &[u8] = include_bytes!("../../zeroclaw-channels/src/testdata/voice_note.ogg");
        const SPEECH: &str =
            "This verified owner reply is long enough for the configured speech provider.";
        for mode in [
            "success",
            "revoke_synthesis",
            "revoke_handoff",
            "invalid_audio",
            "stereo",
        ] {
            let server = MockServer::start().await;
            let mut audio = AUDIO.to_vec();
            if mode == "invalid_audio" {
                audio = b"not Ogg".to_vec();
            } else if mode == "stereo" {
                let channel_byte = 27 + usize::from(audio[26]) + 9;
                audio[channel_byte] = 2;
            }
            let mut response = ResponseTemplate::new(200).set_body_bytes(audio);
            if mode == "revoke_synthesis" {
                response = response.set_delay(Duration::from_secs(3));
            }
            Mock::given(method("POST"))
                .and(path("/v1/audio/speech"))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            let mut config = Config::default();
            config.tts.enabled = true;
            config.agents.insert(
                "agent".into(),
                AliasedAgentConfig {
                    tts_provider: "openai.fixture".into(),
                    ..Default::default()
                },
            );
            config.providers.tts.openai.insert(
                "fixture".into(),
                OpenAITtsProviderConfig {
                    base: TtsProviderConfig {
                        api_key: Some("fixture-key".into()),
                        model: Some("fixture-model".into()),
                        uri: Some(format!("{}/v1/audio/speech", server.uri())),
                        response_format: Some("opus".into()),
                        ..Default::default()
                    },
                },
            );
            let mut disabled = config.clone();
            disabled.tts.enabled = false;
            assert!(
                zeroclaw_channels::telegram_account::configured_voice_tts(&disabled, "agent")
                    .is_none()
            );
            assert!(
                zeroclaw_channels::telegram_account::configured_voice_tts(
                    &config,
                    "different-agent"
                )
                .is_none()
            );
            let mut actor = Actor::open_with_voice_config(&config).await;
            let (msg, listener) = actor.bound_text().await;
            let reply = ChannelSend::reply_to(&msg, SPEECH).force_voice();
            assert!(actor.channel.send_final(&reply).await.is_err());
            actor
                .channel
                .update_native_voice_permissions(actor.epoch, Some(true), None)
                .await
                .unwrap();
            assert!(actor.channel.send_final(&reply).await.is_err());
            actor
                .channel
                .update_native_voice_permissions(actor.epoch, Some(true), Some(false))
                .await
                .unwrap();
            assert!(server.received_requests().await.unwrap().is_empty());
            let channel = actor.channel.clone();
            let send = reply.clone();
            let task = tokio::spawn(async move { channel.send_final(&send).await });
            if mode == "revoke_synthesis" {
                tokio::time::timeout(Duration::from_secs(2), async {
                    while server.received_requests().await.unwrap().is_empty() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                actor
                    .channel
                    .update_native_voice_permissions(actor.epoch, Some(true), Some(true))
                    .await
                    .unwrap();
                actor
                    .channel
                    .update_native_voice_permissions(actor.epoch, Some(true), Some(false))
                    .await
                    .unwrap();
                assert!(task.await.unwrap().is_err());
                assert!(actor.outbound.try_recv().is_err());
            } else if matches!(mode, "invalid_audio" | "stereo") {
                assert!(task.await.unwrap().is_err());
                assert!(actor.outbound.try_recv().is_err());
            } else {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = actor
                    .channel
                    .claim_outbound_for(actor.epoch, offer)
                    .await
                    .unwrap();
                let mut submission = PreparedSend::new(ENROLLMENT, claim, 1).unwrap();
                submission.apply_telegram_formatting(|_| {
                    panic!("binary media or caption must remain literal")
                });
                let wire = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                let content = &wire["input_message_content"];
                assert_eq!(wire["chat_id"], 42);
                assert_eq!(content["@type"], "inputMessageVoiceNote");
                assert!(content["caption"].is_null() && content["self_destruct_type"].is_null());
                assert_eq!(content["voice_note"]["duration"], 1);
                assert_eq!(content["voice_note"]["waveform"], "");
                let snapshot = std::path::PathBuf::from(
                    content["voice_note"]["voice_note"]["path"]
                        .as_str()
                        .unwrap(),
                );
                assert_eq!(snapshot.file_name().unwrap(), "voice.ogg");
                assert_eq!(std::fs::read(&snapshot).unwrap(), AUDIO);
                submission
                    .authorize_handoff(&actor.channel, actor.epoch)
                    .await
                    .unwrap();
                submission.begin_native_handoff().unwrap();
                submission.bind_local_meta(local(1)).unwrap();
                if mode == "revoke_handoff" {
                    actor
                        .channel
                        .update_native_voice_permissions(actor.epoch, Some(true), Some(true))
                        .await
                        .unwrap();
                    actor
                        .channel
                        .update_native_voice_permissions(actor.epoch, Some(true), Some(false))
                        .await
                        .unwrap();
                }
                submission.observe_terminal_meta(success(456));
                let expected = if mode == "success" {
                    SubmissionOutcome::Delivered
                } else {
                    SubmissionOutcome::Unknown
                };
                // Keep the upload owned until exact terminal/verified close, as the real NativeOwner does.
                let upload = submission.take_upload_dir().unwrap();
                assert_eq!(
                    submission
                        .complete_native(&actor.channel, actor.epoch)
                        .await
                        .unwrap(),
                    expected
                );
                assert_eq!(task.await.unwrap().is_ok(), mode == "success");
                assert!(snapshot.exists());
                // The fixture owns no actual TDLib client; dropping its snapshot is safe.
                drop(upload);
                assert!(!snapshot.exists());
            }
            assert!(actor.channel.send_final(&reply).await.is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn outbound_voice_uses_current_owner_tts_and_retires_stale_native_handoff() {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{method, path},
        };
        use zeroclaw_config::schema::{
            AliasedAgentConfig, Config, OpenAITtsProviderConfig, TtsProviderConfig,
        };
        const AUDIO: &[u8] = include_bytes!("../../zeroclaw-channels/src/testdata/voice_note.ogg");
        const SPEECH: &str =
            "This verified owner reply is long enough for the configured speech provider.";
        for mode in ["disabled", "rebind", "during_synthesis", "before_native"] {
            let server = MockServer::start().await;
            for provider in ["old", "new"] {
                let mut response = ResponseTemplate::new(200).set_body_bytes(AUDIO.to_vec());
                if provider == "old" && mode == "during_synthesis" {
                    response = response.set_delay(Duration::from_secs(4));
                }
                Mock::given(method("POST"))
                    .and(path(format!("/{provider}")))
                    .respond_with(response)
                    .mount(&server)
                    .await;
            }
            let mut config = Config::default();
            config.tts.enabled = true;
            config.agents.insert(
                "agent".into(),
                AliasedAgentConfig {
                    tts_provider: "openai.old".into(),
                    ..Default::default()
                },
            );
            for provider in ["old", "new"] {
                config.providers.tts.openai.insert(
                    provider.into(),
                    OpenAITtsProviderConfig {
                        base: TtsProviderConfig {
                            api_key: Some("fixture-key".into()),
                            model: Some("fixture-model".into()),
                            uri: Some(format!("{}/{provider}", server.uri())),
                            response_format: Some("opus".into()),
                            ..Default::default()
                        },
                    },
                );
            }
            let mut actor = Actor::open_with_voice_config(&config).await;
            let (msg, listener) = actor.bound_text().await;
            actor
                .channel
                .update_native_voice_permissions(actor.epoch, Some(true), Some(false))
                .await
                .unwrap();
            let live = actor.live_tts.as_ref().unwrap();
            let changed = |disable: bool| {
                let mut next = live.handle().snapshot();
                if disable {
                    next.tts.enabled = false;
                } else {
                    next.agents.get_mut("agent").unwrap().tts_provider = "openai.new".into();
                }
                live.publish(live.next_revision().unwrap(), next).unwrap();
            };
            if mode == "disabled" || mode == "rebind" {
                changed(mode == "disabled");
            }
            let channel = actor.channel.clone();
            let reply = ChannelSend::reply_to(&msg, SPEECH).force_voice();
            let task = tokio::spawn(async move { channel.send_final(&reply).await });
            if mode == "disabled" {
                assert!(
                    tokio::time::timeout(Duration::from_secs(2), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .is_err()
                );
                assert!(server.received_requests().await.unwrap().is_empty());
                // No TTS request/reservation was made, so ordinary text on
                // the original exact receipt remains possible.
                let text = ChannelSend::reply_to(&msg, "ordinary");
                let (sent, ()) = tokio::join!(actor.channel.send_final(&text), async {
                    let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    let claim = actor
                        .channel
                        .claim_outbound_for(actor.epoch, offer)
                        .await
                        .unwrap();
                    assert!(claim.media_kind().is_none());
                    actor
                        .channel
                        .validate_native_claim(actor.epoch, &claim)
                        .await
                        .unwrap();
                    claim.begin_native_handoff().unwrap();
                    actor
                        .channel
                        .complete_native_claim(actor.epoch, claim, SubmissionOutcome::Delivered)
                        .await
                        .unwrap();
                });
                sent.unwrap();
            } else if mode == "during_synthesis" {
                tokio::time::timeout(Duration::from_secs(2), async {
                    while server.received_requests().await.unwrap().is_empty() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                changed(false);
                assert!(
                    tokio::time::timeout(Duration::from_secs(2), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .is_err()
                );
                assert!(actor.outbound.try_recv().is_err());
            } else {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = actor
                    .channel
                    .claim_outbound_for(actor.epoch, offer)
                    .await
                    .unwrap();
                assert_eq!(claim.media_kind(), Some(OutboundMediaKind::VoiceNote));
                actor
                    .channel
                    .validate_native_claim(actor.epoch, &claim)
                    .await
                    .unwrap();
                if mode == "before_native" {
                    changed(true);
                    assert!(claim.begin_native_handoff().is_err());
                    assert_eq!(
                        actor
                            .channel
                            .complete_native_claim(actor.epoch, claim, SubmissionOutcome::Rejected)
                            .await
                            .unwrap(),
                        SubmissionOutcome::Rejected
                    );
                    assert!(task.await.unwrap().is_err());
                    assert!(!actor.channel.native_transport_is_sealed());
                } else {
                    claim.begin_native_handoff().unwrap();
                    actor
                        .channel
                        .complete_native_claim(actor.epoch, claim, SubmissionOutcome::Delivered)
                        .await
                        .unwrap();
                    task.await.unwrap().unwrap();
                }
            }
            let paths: Vec<_> = server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .map(|request| request.url.path().to_owned())
                .collect();
            assert_eq!(
                paths,
                match mode {
                    "disabled" => vec![],
                    "rebind" => vec!["/new".to_string()],
                    _ => vec!["/old".to_string()],
                }
            );
            assert!(actor.outbound.try_recv().is_err());
            actor.channel.close().await.unwrap();
            listener.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn exact_terminal_and_local_receipts_are_both_required_in_either_order() {
        actual_flow(Case::LocalFirst).await;
        actual_flow(Case::TerminalFirst).await;
    }
    #[tokio::test]
    async fn exact_pending_and_failed_terminal_receipts_are_rejected_not_unknown() {
        actual_flow(Case::Rejected).await;
    }
    #[tokio::test]
    async fn conflicting_early_or_cached_delete_or_wrong_sending_id_is_unknown() {
        for case in [Case::Conflict, Case::CachedDelete, Case::WrongSendingId] {
            actual_flow(case).await;
        }
    }

    #[tokio::test]
    async fn group_final_native_request_has_exact_topic_reply_and_fresh_one_use_handoff() {
        use crate::test_support::now;
        use zeroclaw_channels::telegram_account::{
            AccountGroupAnchor, AccountGroupKind, AccountGroupTarget, AccountGroupTopic, ChatId,
            TextUpdate,
        };
        use zeroclaw_config::schema::{Config, TelegramAccountConfig};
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
        let anchor = AccountGroupAnchor {
            target: AccountGroupTarget::new(
                ChatId::new(-100123).unwrap(),
                Some(AccountGroupTopic::Forum(42)),
            )
            .unwrap(),
            sender_id: 43,
            message_id: 7,
            sent_at_secs: now(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let listener_channel = channel.clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { listener_channel.listen(tx).await });
        let receipt = std::thread::spawn({
            let channel = channel.clone();
            move || {
                let window = channel.begin_selective_receive_for(epoch).unwrap();
                let ticket = channel
                    .begin_native_group_verification(window, anchor)
                    .unwrap();
                channel
                    .finish_native_group_verification(
                        ticket,
                        AccountGroupKind::Super(123),
                        std::time::Instant::now(),
                    )
                    .unwrap()
            }
        })
        .join()
        .unwrap();
        channel
            .submit_selective_text(
                receipt,
                TextUpdate {
                    chat_id: anchor.target.chat_id(),
                    sender_id: anchor.sender_id,
                    message_id: anchor.message_id,
                    sent_at_secs: anchor.sent_at_secs,
                    ordinary_private_human: false,
                    safe_unforwarded_non_ephemeral: true,
                    body: "group request".into(),
                },
            )
            .await
            .unwrap();
        let inbound = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(channel.admit_inbound(&inbound).await.unwrap());
        let history = zeroclaw_channels::orchestrator::conversation_history_key(&inbound);
        channel
            .inbound_runtime_bound(&inbound, "agent", &history)
            .await
            .unwrap();
        let response = ChannelSend::reply_to(&inbound, "group reply");
        let (result, ()) =
            tokio::join!(channel.send_final(&response), async {
                let offer = tokio::time::timeout(Duration::from_secs(2), actor.outbound.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let mut submission =
                    crate::native_owner::prepare_send(channel.clone(), ENROLLMENT, epoch, offer, 1)
                        .await
                        .unwrap()
                        .unwrap();
                let request = serde_json::to_value(submission.take_request().unwrap()).unwrap();
                assert_eq!(request["chat_id"], -100123);
                assert_eq!(request["topic_id"]["@type"], "messageTopicForum");
                assert_eq!(request["topic_id"]["forum_topic_id"], 42);
                assert_eq!(request["reply_to"]["message_id"], 7);
                assert!(submission.take_request().is_none());
                assert!(submission.begin_native_handoff().is_err());
                assert!(
                    submission
                        .begin_native_group_handoff(anchor, std::time::Instant::now())
                        .is_err()
                );
                submission.authorize_handoff(&channel, epoch).await.unwrap();
                let stale = std::time::Instant::now() - Duration::from_secs(3);
                assert!(
                    submission
                        .begin_native_group_handoff(anchor, stale)
                        .is_err()
                );
                submission
                    .begin_native_group_handoff(anchor, std::time::Instant::now())
                    .unwrap();
                assert!(
                    submission
                        .begin_native_group_handoff(anchor, std::time::Instant::now())
                        .is_err()
                );
                let mut local_wire = message(
                    123,
                    serde_json::json!({"@type":"messageSendingStatePending","sending_id":1}),
                );
                local_wire["chat_id"] = (-100123i64).into();
                local_wire["topic_id"] =
                    serde_json::json!({"@type":"messageTopicForum","forum_topic_id":42});
                local_wire["reply_to"] = serde_json::json!({
                    "@type":"messageReplyToMessage","chat_id":-100123,"message_id":7,
                    "origin_send_date":0,"checklist_task_id":0,"poll_option_id":""
                });
                submission
                    .bind_local_meta(serde_json::from_value(local_wire.clone()).unwrap())
                    .unwrap();
                local_wire["id"] = 124.into();
                local_wire["sending_state"] = serde_json::Value::Null;
                submission.observe_terminal_meta(serde_json::from_value(serde_json::json!({
                "@type":"updateMessageSendSucceeded","old_message_id":123,"message":local_wire
            })).unwrap());
                assert_eq!(
                    submission.complete_native(&channel, epoch).await.unwrap(),
                    SubmissionOutcome::Delivered
                );
            });
        result.unwrap();
        channel.close().await.unwrap();
        listener.await.unwrap().unwrap();
    }
}
