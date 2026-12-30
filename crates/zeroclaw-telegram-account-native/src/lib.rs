//! Offline consumer of the exact generated official TDLib schema.
//!
//! These reducers operate on synthetic materialized typed fixtures. They must
//! not be wired to Native::receive for live account data: the wrapper needs
//! selective metadata projection before content materialization. An actual
//! transport must own exact client/receipt and receive-time authority. The
//! optional native owner polls one exact client, validates identity and
//! authority-changing metadata before subsequent polls, and submits selectively
//! captured text and one exact outbound typed message. Explicit optional
//! incoming native-call transport uses the same account actor gates. No
//! library loading, login or real account execution occurs in tests.
#[cfg(feature = "native-projection")]
mod authenticated_bootstrap;
#[cfg(feature = "native-projection")]
mod enrollment;
#[cfg(all(feature = "remember-credentials", unix))]
mod remembered_credentials;
#[cfg(feature = "web-onboarding")]
mod web_onboarding;
#[cfg(feature = "remember-credentials")]
mod web_vault;
#[cfg(feature = "native-projection")]
pub use enrollment::{DiscoveredEnrollment, discover_local_enrollment};
#[cfg(all(feature = "remember-credentials", unix))]
pub use remembered_credentials::{ForegroundCredentialScope, RememberedCredentials};
#[cfg(feature = "web-onboarding")]
pub use web_onboarding::{
    BeginEnrollment, LoginMethod, ManagedAccount, SetupPreview, SetupStatus, WebAccountController,
};
#[cfg(feature = "web-onboarding")]
pub use web_vault::EnrollmentScope;
#[cfg(feature = "native-projection")]
mod call_wire;
mod identity;
#[cfg(feature = "native-calls")]
mod tgcalls_engine;
#[cfg(feature = "native-projection")]
mod voice_call;
#[cfg(feature = "native-projection")]
pub use authenticated_bootstrap::{ExistingSessionParameters, LoginPrompt, LoginPromptKind};
#[cfg(feature = "native-projection")]
pub use call_wire::VoiceReady;
#[cfg(feature = "native-calls")]
pub use tgcalls_engine::{VoiceMediaPort, tgcalls_voice_factory};
#[cfg(feature = "native-projection")]
pub use voice_call::{VoiceEngine, VoiceEngineFactory};
#[cfg(feature = "native-projection")]
mod native_host;
#[cfg(feature = "native-projection")]
mod native_owner;
mod selective;
mod send_meta;
#[cfg(feature = "native-projection")]
pub use native_host::{NativeAccountHost, NativeHostControl};
#[cfg(feature = "native-projection")]
pub use native_owner::{NativeOwner, PollOutcome, ShutdownStatus};
#[cfg(feature = "native-projection")]
pub use selective::capture_projected_text;

use anyhow::{Result, anyhow, ensure};
use std::collections::BTreeMap;
use tdlib_native::{
    Int53, Int64,
    api::{
        functions::SendMessage,
        types::{
            AuthorizationState, Chat, FormattedText, InputDocument, InputFile, InputMessageContent,
            InputVoiceNote, LinkPreviewOptions, Message, MessageSendOptions, TextEntity,
            TextEntityType, Update, User,
        },
    },
};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, AccountOutboundAction, AccountOutboundMedia, ClaimedOutboundText,
    MAX_ACCOUNT_TEXT_BYTES, OutboundMediaKind, SubmissionOutcome, TextUpdate, VerifiedIdentity,
    outbound_voice_duration, valid_outbound_document,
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
        // Only this synthetic fixture path serializes already materialized
        // generated objects. Native replies project the same narrow metadata
        // directly from the borrowed wire.
        let me = serde_json::from_value::<identity::UserMeta>(serde_json::to_value(me)?)?;
        let owner = serde_json::from_value::<identity::UserMeta>(serde_json::to_value(owner)?)?;
        let chat = serde_json::from_value::<identity::ChatMeta>(serde_json::to_value(chat)?)?;
        identity::identity(self.enrolled, &me, &owner, &chat)
    }

    /// Only ordinary newMessage text, no history, edits, media, bots,
    /// ephemeral, suggested/paid, forwarded/imported or protected content.
    /// Current account capture and durable receipt are checked again by
    /// TelegramAccountChannel::submit_text; that token is not created here.
    pub fn text(&self, update: Update, now_secs: u64) -> Result<TextUpdate> {
        // Compatibility for synthetic generated fixtures only. The same
        // selective metadata predicates own validation; production must not
        // materialize a full generated update before authorization.
        selective::synthetic_text(&update, self.enrolled, now_secs)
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
    // TDLib reads InputFileLocal asynchronously. Keep the private snapshot
    // alive until the correlated terminal result or native-owner teardown.
    _upload_dir: Option<tempfile::TempDir>,
    sending_id: i32,
    temp_id: Option<i64>,
    early: BTreeMap<i64, Terminal>,
    outcome: Option<SubmissionOutcome>,
    confirmed_id: Option<i64>,
}
/// The shared HTML converter only emits a narrow set of formatting tags; the
/// fixed-mode local parser must return valid UTF-16 ranges and no other actions.
/// The trusted parser normally emits ordered non-overlapping entities for this
/// converter (a fenced block is a single Pre/PreCode entity). Anything else
/// falls back to the original literal response.
fn valid_owner_formatting(formatted: &FormattedText) -> bool {
    let FormattedText::FormattedText { text, entities } = formatted;
    if text.trim().is_empty() || text.len() > MAX_ACCOUNT_TEXT_BYTES || entities.is_empty() {
        return false;
    }
    let mut offsets = Vec::with_capacity(text.chars().count() + 1);
    offsets.push(0usize);
    let mut end = 0usize;
    for ch in text.chars() {
        end += ch.len_utf16();
        offsets.push(end);
    }
    let mut previous_end = 0;
    for entity in entities {
        let Some(TextEntity::TextEntity {
            offset,
            length,
            r#type,
        }) = entity.as_deref()
        else {
            return false;
        };
        let (Ok(start), Ok(len)) = (usize::try_from(*offset), usize::try_from(*length)) else {
            return false;
        };
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if len == 0
            || start < previous_end
            || offsets.binary_search(&start).is_err()
            || offsets.binary_search(&end).is_err()
        {
            return false;
        }
        previous_end = end;
        let allowed = match r#type.as_deref() {
            Some(
                TextEntityType::TextEntityTypeBold
                | TextEntityType::TextEntityTypeItalic
                | TextEntityType::TextEntityTypeUnderline
                | TextEntityType::TextEntityTypeStrikethrough
                | TextEntityType::TextEntityTypeCode
                | TextEntityType::TextEntityTypePre
                | TextEntityType::TextEntityTypeBlockQuote,
            ) => true,
            Some(TextEntityType::TextEntityTypePreCode { language }) => language.is_empty(),
            Some(TextEntityType::TextEntityTypeTextUrl { url }) => {
                (url.starts_with("http://") || url.starts_with("https://"))
                    && !url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            }
            _ => false,
        };
        if !allowed {
            return false;
        }
    }
    true
}

fn owner_text_content(text: String) -> InputMessageContent {
    InputMessageContent::InputMessageText {
        text: Some(Box::new(FormattedText::FormattedText {
            text,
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
    }
}
fn owner_upload_snapshot(file_name: &str, data: &[u8]) -> Result<(InputFile, tempfile::TempDir)> {
    use std::io::Write;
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
    let path = directory.path().join(file_name);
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
    file.write_all(data)
        .map_err(|_| anyhow::Error::msg("account upload snapshot failed"))?;
    drop(file);
    Ok((InputFile::InputFileLocal { path: native_path }, directory))
}

fn owner_document_content(
    document: zeroclaw_api::media::MediaAttachment,
    caption: String,
) -> Result<(InputMessageContent, tempfile::TempDir)> {
    ensure!(
        valid_outbound_document(&document),
        "account document denied"
    );
    let caption = zeroclaw_channels::util::media_caption(&caption)
        .ok_or_else(|| anyhow::Error::msg("account document caption denied"))?
        .to_owned();
    let (file, directory) = owner_upload_snapshot(&document.file_name, &document.data)?;
    Ok((
        InputMessageContent::InputMessageDocument {
            document: Some(Box::new(InputDocument::InputDocument {
                document: Some(Box::new(file)),
                thumbnail: None,
                disable_content_type_detection: true,
            })),
            caption: Some(Box::new(FormattedText::FormattedText {
                text: caption,
                entities: vec![],
            })),
        },
        directory,
    ))
}

fn owner_voice_note_content(
    data: Vec<u8>,
    duration_secs: i32,
) -> Result<(InputMessageContent, tempfile::TempDir)> {
    ensure!(
        outbound_voice_duration(&data) == Some(duration_secs),
        "account voice data denied"
    );
    let (file, directory) = owner_upload_snapshot("voice.ogg", &data)?;
    Ok((
        InputMessageContent::InputMessageVoiceNote {
            voice_note: Some(Box::new(InputVoiceNote::InputVoiceNote {
                voice_note: Some(Box::new(file)),
                duration: duration_secs,
                waveform: tdlib_native::Bytes(vec![]),
            })),
            caption: None,
            self_destruct_type: None,
        },
        directory,
    ))
}

fn format_owner_content(
    content: &mut InputMessageContent,
    parse: impl FnOnce(String) -> Option<FormattedText>,
) {
    let (text, is_caption) = match content {
        InputMessageContent::InputMessageText { text, .. } => (text, false),
        InputMessageContent::InputMessageDocument { caption, .. } => (caption, true),
        _ => return,
    };
    let Some(FormattedText::FormattedText { text: original, .. }) = text.as_deref() else {
        return;
    };
    let html = zeroclaw_channels::telegram_text::markdown_to_telegram_html(original);
    if html == *original {
        return;
    }
    if let Some(formatted) = parse(html).filter(valid_owner_formatting) {
        let FormattedText::FormattedText { text: parsed, .. } = &formatted;
        // Entity offsets refer to the exact parsed text. Do not trim it after
        // parsing; accept only if the shared caption helper would leave it
        // unchanged and within the same UTF-16 bound.
        if !is_caption || zeroclaw_channels::util::media_caption(parsed) == Some(parsed.as_str()) {
            *text = Some(Box::new(formatted));
        }
    }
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
                && matches!(
                    claim.action,
                    AccountOutboundAction::Create | AccountOutboundAction::CreateDraft
                )
                && sending_id > 0
                && !claim.text.trim().is_empty()
                && claim.text.len() <= MAX_ACCOUNT_TEXT_BYTES,
            "account claimed send denied"
        );
        let text = std::mem::take(&mut claim.text);
        let (content, upload_dir) = if let Some(media) = claim.take_media() {
            ensure!(
                claim.action == AccountOutboundAction::Create,
                "account media draft denied"
            );
            let (content, directory) = match media {
                AccountOutboundMedia::Document(document) => owner_document_content(document, text)?,
                AccountOutboundMedia::VoiceNote {
                    data,
                    duration_secs,
                } => owner_voice_note_content(data, duration_secs)?,
            };
            (content, Some(directory))
        } else {
            (owner_text_content(text), None)
        };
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
            input_message_content: Some(Box::new(content)),
        };
        Ok(Self {
            owner,
            claim,
            request: Some(request),
            _upload_dir: upload_dir,
            sending_id,
            temp_id: None,
            early: BTreeMap::new(),
            outcome: None,
            confirmed_id: None,
        })
    }
    /// Apply the shared Bot API formatting to the already claimed final text
    /// via a trusted local, non-network parser. No extra outbound receipt,
    /// message, or retry; anything invalid retains the literal original.
    pub fn apply_telegram_formatting(
        &mut self,
        parse: impl FnOnce(String) -> Option<FormattedText>,
    ) {
        if let Some(content) = self
            .request
            .as_mut()
            .and_then(|r| r.input_message_content.as_deref_mut())
        {
            format_owner_content(content, parse);
        }
    }
    #[cfg(feature = "native-projection")]
    fn take_upload_dir(&mut self) -> Option<tempfile::TempDir> {
        self._upload_dir.take()
    }
    #[cfg(feature = "native-projection")]
    fn media_kind(&self) -> Option<OutboundMediaKind> {
        self.claim.media_kind()
    }
    pub fn take_request(&mut self) -> Option<SendMessage> {
        if self.outcome.is_some() {
            None
        } else {
            self.request.take()
        }
    }
    /// Synthetic typed fixture compatibility. Native code projects this exact
    /// metadata directly from borrowed wire without materializing the body.
    pub fn bind_local(&mut self, message: Message) -> Result<()> {
        let metadata =
            serde_json::from_value::<send_meta::MessageMeta>(serde_json::to_value(message)?);
        match metadata {
            Ok(meta) => self.bind_local_meta(meta),
            Err(_) => {
                self.unknown();
                Err(anyhow!("account local metadata malformed"))
            }
        }
    }
    fn bind_local_meta(&mut self, message: send_meta::MessageMeta) -> Result<()> {
        ensure!(
            self.request.is_none() && self.temp_id.is_none() && self.outcome.is_none(),
            "account local response state denied"
        );
        if !message.outgoing(self.owner) || !message.pending(self.sending_id) {
            self.unknown();
            return Err(anyhow!("account local pending response denied"));
        }
        let temp = message.id.get();
        self.temp_id = Some(temp);
        if let Some(terminal) = self.early.remove(&temp) {
            self.record_terminal(terminal);
        }
        self.early.clear();
        Ok(())
    }
    fn record_terminal(&mut self, terminal: Terminal) {
        self.confirmed_id = match terminal {
            Terminal::Success(id) => Some(id),
            _ => None,
        };
        self.outcome = Some(terminal.into());
    }
    fn unknown(&mut self) {
        if self.outcome.is_none() {
            self.outcome = Some(SubmissionOutcome::Unknown);
        }
        self.early.clear();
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
        // Synthetic fixtures only. Native owner calls shared selective reducers.
        let Ok(value) = serde_json::to_value(update) else {
            self.unknown();
            return;
        };
        match value.get("@type").and_then(serde_json::Value::as_str) {
            Some("updateMessageSendSucceeded" | "updateMessageSendFailed") => {
                match serde_json::from_value::<send_meta::TerminalMeta>(value) {
                    Ok(meta) => self.observe_terminal_meta(meta),
                    Err(_) => self.unknown(),
                }
            }
            Some("updateDeleteMessages") => {
                match serde_json::from_value::<send_meta::DeleteMeta>(value) {
                    Ok(meta) => self.observe_delete_meta(meta),
                    Err(_) => self.unknown(),
                }
            }
            _ => {}
        }
    }
    fn observe_terminal_meta(&mut self, meta: send_meta::TerminalMeta) {
        if self.request.is_some()
            || self.outcome.is_some()
            || id(self.owner.owner_chat_id).ok() != Some(meta.message.chat_id)
        {
            return;
        }
        let terminal = if meta.message.outgoing(self.owner) {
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
    fn observe_delete_meta(&mut self, meta: send_meta::DeleteMeta) {
        if self.request.is_some()
            || self.outcome.is_some()
            || meta.kind != "updateDeleteMessages"
            || id(self.owner.owner_chat_id).ok() != Some(meta.chat_id)
        {
            return;
        }
        let _flags = (meta.is_permanent, meta.from_cache);
        for old in meta.message_ids {
            self.observe_terminal(old.get(), Terminal::Unknown);
        }
    }
    pub fn outcome(&self) -> Option<SubmissionOutcome> {
        self.outcome
    }
    pub fn complete(self) {
        self.claim
            .complete(self.outcome.unwrap_or(SubmissionOutcome::Unknown));
    }
    /// Exact actor terminal check shared by native owner and offline fixtures.
    pub async fn complete_native(
        self,
        channel: &zeroclaw_channels::telegram_account::TelegramAccountChannel,
        epoch: zeroclaw_channels::telegram_account::NativeIdentityEpoch,
    ) -> Result<SubmissionOutcome> {
        let outcome = self.outcome.unwrap_or(SubmissionOutcome::Unknown);
        channel
            .complete_native_claim_with_id(
                epoch,
                self.claim,
                outcome,
                if outcome == SubmissionOutcome::Delivered {
                    self.confirmed_id
                } else {
                    None
                },
            )
            .await
    }
    pub async fn authorize_handoff(
        &self,
        channel: &zeroclaw_channels::telegram_account::TelegramAccountChannel,
        epoch: zeroclaw_channels::telegram_account::NativeIdentityEpoch,
    ) -> Result<()> {
        channel.validate_native_claim(epoch, &self.claim).await
    }
}
