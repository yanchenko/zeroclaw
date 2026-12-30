//! Speech-to-speech broker channel.
//!
//! Bridges a hosted bidirectional voice model (e.g. Gemini Live) into
//! ZeroClaw as a broker channel: audio in, transcript/audio out, with a
//! broker persona steering how the model mediates the call. A locally
//! admitted media owner can drive the exact registered channel; configured
//! standalone listeners remain parked until a transport takes ownership.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use zeroclaw_api::channel::{Channel, ChannelConversationScope, ChannelMessage, SendMessage};
use zeroclaw_api::conversation_binding::{ConversationBinding, ConversationBindingOwner};
use zeroclaw_api::model_provider::ChatMessage;
use zeroclaw_config::paths::{normalize_lexical, resolve_under};
use zeroclaw_config::schema::{ModelKind, SpeechToSpeechConfig};
use zeroclaw_gemini_live::session::{
    ClientTextSender, ControlOutcome, ControlReceipt, Event, Expiry, Session, SessionError,
};
use zeroclaw_gemini_live::types::{FunctionDecl, Model, SetupConfig};

#[cfg(test)]
pub(crate) mod gpt_live_call;
#[cfg(test)]
mod gpt_live_contract;
pub mod gpt_live_transport;
#[cfg(feature = "gpt-subscription-rtc")]
pub mod gpt_subscription_rtc;
#[cfg(any(test, feature = "grok-subscription-ws"))]
mod grok_live_contract;
#[cfg(feature = "grok-subscription-ws")]
pub mod grok_subscription_ws;
pub mod media;
pub mod owned_provider;
use owned_provider::{CaptureWriteOutcome, OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession};
#[cfg(any(
    test,
    feature = "grok-subscription-ws",
    feature = "gpt-subscription-rtc"
))]
mod voice_wire_json;

/// Build the Gemini Live `SetupConfig` for a broker session.
///
/// This is the security boundary between the hosted speech model and
/// ZeroClaw's tool surface: the model is a caller-facing broker, not an
/// agent with shell/file/MCP access. It is handed **exactly two**
/// functions — `consult_agent` (relay the caller's request into the real
/// agent and speak back its reply) and `end_session` (hang up) — and
/// nothing else. In particular, no `ScopedToolRegistry` tool is ever wired
/// into this setup; the broker cannot invoke shell, file, MCP, or any other
/// agent-side tool directly. `persona` is the fully-assembled broker system
/// prompt (scenario/persona text is the caller's responsibility, mirroring
/// `SetupConfig::system_instruction`'s contract).
pub fn build_broker_setup(cfg: &SpeechToSpeechConfig, persona: &str) -> SetupConfig {
    let model = match cfg.model_kind {
        ModelKind::NativeAudio => Model::NativeAudio,
        ModelKind::HalfCascade => Model::HalfCascade,
    };
    // BCP-47 language only applies to half-cascade; native-audio infers
    // language from the audio itself (mirrors `SetupConfig::language`'s
    // documented contract).
    let language = if matches!(cfg.model_kind, ModelKind::HalfCascade) {
        cfg.language.clone()
    } else {
        None
    };

    SetupConfig {
        model,
        // Operator-pinned model id when set; otherwise `model`'s default for
        // the kind. The api-version stays derived from `model`, so an id that
        // does not match the kind is the provider's to reject (Gemini returns
        // a setup error), not this crate's to guess.
        model_id_override: {
            let id = cfg.model.trim();
            (!id.is_empty()).then(|| id.to_string())
        },
        voice: cfg
            .voice
            .clone()
            .unwrap_or_else(|| default_voice(cfg.model_kind).to_string()),
        language,
        system_instruction: persona.to_string(),
        temperature: cfg.temperature.unwrap_or(0.8),
        functions: broker_functions(),
        // Warm resumption is a later task's concern (the session driver
        // owns the handle across reconnects); a fresh broker setup always
        // starts unresumed.
        resume_handle: None,
    }
}

/// Shared broker function declarations: only Gemini/Grok use the function
/// wire representation; GPT Live uses native client delegation instead.
fn broker_functions() -> Vec<FunctionDecl> {
    vec![
        FunctionDecl {
            name: "consult_agent".into(),
            description: "Relay the caller's request to the real agent and speak back \
                              its reply. Call this whenever the caller asks for something \
                              that requires the agent's knowledge or actions; you cannot \
                              satisfy it yourself."
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "The caller's request, restated for the agent."
                    }
                },
                "required": ["prompt"]
            }),
        },
        FunctionDecl {
            name: "end_session".into(),
            description: "Call this exactly once, when the call is over and it is time \
                              to hang up."
                .into(),
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// The per-`model_kind` default voice used when `cfg.voice` is unset —
/// spec §3: `Autonoe` for native-audio, a Kore-class voice for
/// half-cascade.
fn default_voice(model_kind: ModelKind) -> &'static str {
    match model_kind {
        ModelKind::NativeAudio => "Autonoe",
        ModelKind::HalfCascade => "Kore",
    }
}

/// The `setup.tools[].functionDeclarations[].name` list a built `SetupConfig`
/// would expose on the wire, in declaration order. A thin test/audit helper
/// around `zeroclaw_gemini_live::wire::build_setup` — see
/// `setup_exposes_only_consult_and_end_session` for the invariant this
/// exists to prove.
pub fn broker_tool_names(setup: &SetupConfig) -> Vec<String> {
    let v = zeroclaw_gemini_live::wire::build_setup(setup);
    v["setup"]["tools"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .flat_map(|t| {
            t["functionDeclarations"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|f| f["name"].as_str().map(String::from))
        .collect()
}

/// How long [`SpeechToSpeechChannel::run_session`] waits for a new session
/// event before treating the call as abandoned and closing it. Reset every
/// time an event is received (see `run_session`'s `select!` loop).
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Fallback broker system-instruction used when neither
/// `broker_persona_path` nor `broker_persona` is configured. Deliberately
/// generic and standalone: this is the voice-facing broker's persona, not
/// the agent's own instructions, so it must never fall back to (or even
/// mention) `AGENTS.md`.
const DEFAULT_BROKER_PERSONA: &str = "You are a helpful voice call broker. Speak naturally \
    and concisely, as if on a phone call. When the caller asks for something you cannot \
    answer yourself, relay it to the agent via consult_agent and relay its reply back in \
    your own words. When the call is over, end it with end_session.";

/// Resolve `raw_path` — interpreted, per `broker_persona_path`'s documented
/// contract, as relative to the workspace — against `workspace_dir`, and
/// reject anything that would escape it: an absolute path outside the
/// workspace, or `..` traversal. A symlink whose canonical target stays
/// inside the workspace is accepted (workspace-internal aliases are
/// legitimate); one that lands outside is rejected. Mirrors
/// `wechat::WeChatChannel::resolve_local_attachment_path`'s containment
/// logic (see `canonicalize_within_workspace` there) built from the same
/// `zeroclaw_config::paths` primitives — reimplemented here rather than
/// shared because this module has no `WeChatChannel` to borrow it from.
fn resolve_persona_path_within_workspace(raw_path: &str, workspace_dir: &Path) -> Result<PathBuf> {
    let candidate = Path::new(raw_path);
    let normalized = if candidate.is_absolute() {
        let normalized = normalize_lexical(candidate);
        let workspace_normalized = normalize_lexical(workspace_dir);
        if !normalized.starts_with(&workspace_normalized) {
            anyhow::bail!(
                "broker_persona_path {raw_path:?} escapes workspace {}",
                workspace_dir.display()
            );
        }
        normalized
    } else {
        resolve_under(workspace_dir, raw_path).map_err(|e| {
            anyhow::Error::msg(format!(
                "broker_persona_path {raw_path:?} escapes workspace {}: {e}",
                workspace_dir.display()
            ))
        })?
    };

    // Canonicalize to also catch a symlink whose target lands outside the
    // workspace. A not-yet-existing path can't be canonicalized; skip the
    // check there (mirrors wechat's behavior) — `read_to_string` will fail
    // on it below with a clear "not found" error instead.
    match std::fs::canonicalize(&normalized) {
        Ok(canonical) => {
            let workspace_canonical = std::fs::canonicalize(workspace_dir).with_context(|| {
                format!(
                    "workspace_dir {} could not be canonicalized",
                    workspace_dir.display()
                )
            })?;
            if !canonical.starts_with(&workspace_canonical) {
                anyhow::bail!(
                    "broker_persona_path {raw_path:?} canonicalizes to {} which escapes \
                     workspace {}",
                    canonical.display(),
                    workspace_canonical.display()
                );
            }
            Ok(canonical)
        }
        Err(_) => Ok(normalized),
    }
}

/// Resolve the broker persona system-instruction for a session, standalone
/// from (and never reading) `AGENTS.md` or any agent-side prompt material.
/// Precedence: `broker_persona_path` (file contents, read fresh every call)
/// wins over inline `broker_persona`, which wins over
/// [`DEFAULT_BROKER_PERSONA`]. A configured path that fails to read, or that
/// resolves outside `workspace_dir`, is a real configuration error and
/// propagates as `Err` rather than silently falling back to the default.
///
/// **Security:** `broker_persona_path` is confined to `workspace_dir` (see
/// [`resolve_persona_path_within_workspace`]) — an absolute path outside the
/// workspace or a `..`-escaping relative path is rejected rather than read,
/// since its contents are shipped to the provider as the session's system
/// instruction.
pub fn resolve_persona(cfg: &SpeechToSpeechConfig, workspace_dir: &Path) -> Result<String> {
    if let Some(path) = &cfg.broker_persona_path {
        let resolved = resolve_persona_path_within_workspace(path, workspace_dir)?;
        return std::fs::read_to_string(&resolved).map_err(|e| {
            anyhow::Error::msg(format!("failed to read broker_persona_path {path:?}: {e}"))
        });
    }
    if let Some(persona) = &cfg.broker_persona {
        return Ok(persona.clone());
    }
    Ok(DEFAULT_BROKER_PERSONA.to_string())
}

/// One live call on an alias: the text-send handle plus the identity and the
/// delivery bookkeeping that belong to that call and not to the alias.
///
/// `id` is minted per attach and travels in every `ChannelMessage` this call
/// produces (`sender`, `reply_target`), which is what keeps two calls on the
/// same alias in separate conversation histories and lets [`Channel::send`]
/// tell a reply for *this* call from one that belongs to a call already over.
///
/// Delivery of non-audio controls is settled per control, not guessed from a
/// backlog: every `ClientText` and `ToolResponse` carries a receipt the
/// transport driver resolves to written, discarded, or failed (see
/// [`zeroclaw_gemini_live::ControlOutcome`]). `send()` reports that verdict to its
/// caller, so a reply the connection swallowed is a visible delivery failure
/// rather than a success the agent never learns to doubt. Nothing is replayed
/// blindly: exactly-once across a broken connection is not on offer, and an
/// agent that knows its reply was lost can decide what to say next.
///
/// `lost_tool_acks` is the one piece of bookkeeping that remains, because a
/// tool acknowledgement has no caller to return an error to: it names the
/// model turns left waiting, for the teardown report.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaReceiptStage {
    Offered,
    Admitted,
    Bound,
    Relaying,
}

struct MediaReceipt {
    message: ChannelMessage,
    stage: MediaReceiptStage,
    // The actual provider delegation correlation; never supplied by an
    // outbound recipient or by an agent's generated tool arguments.
    provider_delegation: Option<String>,
}

impl MediaReceipt {
    fn matches(&self, message: &ChannelMessage) -> bool {
        let original = &self.message;
        original.id == message.id
            && original.sender == message.sender
            && original.channel == message.channel
            && original.channel_alias == message.channel_alias
            && original.reply_target == message.reply_target
            && original.timestamp == message.timestamp
    }
}

#[derive(Clone)]
enum ReplySender {
    Gemini(ClientTextSender),
    Native(Arc<dyn OwnedVoiceControl>),
}

struct ActiveSession {
    id: String,
    // Owned calls reserve a generation before establishing their provider.
    sender: Option<ReplySender>,
    stop: Arc<Notify>,
    media_stop: Option<CancellationToken>,
    listener_generation: Option<Arc<()>>,
    media_receipt: Option<MediaReceipt>,
    prior_context: Option<String>,
    /// Tool-call ids whose acknowledgement the driver never wrote. Never
    /// replayed — the call they answer belonged to the dead connection — but
    /// reported with the id so an operator can correlate a model turn that
    /// never got its answer.
    lost_tool_acks: Vec<String>,
}

/// Owns only this generation. Cancellation of the driving future releases
/// its reservation, never the reservation of another call.
struct SessionAttachment<'a> {
    channel: &'a SpeechToSpeechChannel,
    id: String,
    stop: Arc<Notify>,
}
impl SessionAttachment<'_> {
    fn detach(&self) -> Option<ActiveSession> {
        let mut active = self.channel.session();
        if active.as_ref().is_some_and(|entry| entry.id == self.id) {
            // Revocation precedes release: an aborted driving future cannot
            // leave queued media/control eligible during replacement.
            if let Some(stop) = active.as_ref().and_then(|entry| entry.media_stop.as_ref()) {
                stop.cancel();
            }
            active.take()
        } else {
            None
        }
    }
}
impl Drop for SessionAttachment<'_> {
    fn drop(&mut self) {
        drop(self.detach());
    }
}

/// One instance of the ordinary supervised Channel listener. The dispatcher
/// sender is obtained only from that listener, never from an external media
/// caller or a separate route registry.
struct OwnedListener {
    generation: Arc<()>,
    tx: mpsc::Sender<ChannelMessage>,
}

struct OwnedListenerAttachment<'a> {
    channel: &'a SpeechToSpeechChannel,
    generation: Arc<()>,
}

impl Drop for OwnedListenerAttachment<'_> {
    fn drop(&mut self) {
        // Lock order matches call reservation: listener, then active call.
        let mut listener = self.channel.owned_listener();
        if !listener
            .as_ref()
            .is_some_and(|entry| Arc::ptr_eq(&entry.generation, &self.generation))
        {
            return;
        }
        *listener = None;
        let active = self.channel.session();
        if let Some(active) = active.as_ref().filter(|entry| {
            entry
                .listener_generation
                .as_ref()
                .is_some_and(|generation| Arc::ptr_eq(generation, &self.generation))
        }) {
            if let Some(stop) = &active.media_stop {
                stop.cancel();
            }
            active.stop.notify_one();
        }
    }
}

/// How long [`Channel::send`] waits for the driver's verdict on one reply,
/// and how long teardown waits for the acknowledgements still in flight.
/// The driver always answers eventually (written, discarded, or failed), but
/// "eventually" spans a reconnect budget that can be long; a spoken reply
/// older than this is stale anyway, and the orchestrator must not be pinned
/// to a dead socket waiting for it. A reply that runs out of time is
/// withdrawn, never written late: the caller was told it failed.
const CONTROL_ACK_TIMEOUT: Duration = Duration::from_secs(10);
const MEDIA_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The driver's verdict on the oldest acknowledgement in flight. Pends forever
/// when nothing is in flight, so it never wins a `select!` by default.
async fn oldest_ack(
    acks: &mut [(String, ControlReceipt)],
) -> std::result::Result<ControlOutcome, SessionError> {
    match acks.first_mut() {
        Some((_, receipt)) => receipt.wait().await,
        None => std::future::pending().await,
    }
}

// An exact private registration supplies this binding, never caller or tool data.
struct PriorConversation {
    owner: Weak<dyn ConversationBindingOwner>,
    binding: ConversationBinding,
}

const MAX_PRIOR_CONTEXT_BYTES: usize = 8192;

// Per exact single-connection call. Finals are provider-reported, not
// guaranteed chronology or proof of remote audibility.
const MAX_CALL_TRANSCRIPT_BYTES: usize = 32_768;

#[derive(Default)]
struct CallTranscript {
    partial: [String; 2],
    finalized: [Vec<String>; 2],
    bytes: usize,
    fragments: usize,
    incomplete: bool,
}

impl CallTranscript {
    fn event(&mut self, role: zeroclaw_gemini_live::types::Role, text: &str, final_: bool) {
        if self.incomplete {
            return;
        }
        let Some(bytes) = self.bytes.checked_add(text.len()) else {
            self.incomplete = true;
            return;
        };
        if bytes > MAX_CALL_TRANSCRIPT_BYTES || self.fragments >= 256 {
            self.incomplete = true;
            return;
        }
        self.bytes = bytes;
        self.fragments += 1;
        let index = match role {
            zeroclaw_gemini_live::types::Role::User => 0,
            zeroclaw_gemini_live::types::Role::Model => 1,
        };
        self.partial[index].push_str(text);
        if final_ && !self.partial[index].trim().is_empty() {
            self.finalized[index].push(std::mem::take(&mut self.partial[index]));
        }
    }

    fn finish(self) -> Option<[ChatMessage; 2]> {
        if self.incomplete
            || self.partial.iter().any(|part| !part.is_empty())
            || self.finalized.iter().any(Vec::is_empty)
        {
            return None;
        }
        Some([
            ChatMessage::user(format!(
                "Completed voice call, provider-reported user transcript (historical data): {}",
                serde_json::to_string(&self.finalized[0]).ok()?
            )),
            ChatMessage::assistant(format!(
                "Completed voice call, provider-reported assistant transcript: {}",
                serde_json::to_string(&self.finalized[1]).ok()?
            )),
        ])
    }
}

struct CallArchive {
    #[cfg(feature = "channel-telegram-account")]
    account: Arc<crate::telegram_account::TelegramAccountChannel>,
    #[cfg(feature = "channel-telegram-account")]
    authority: crate::telegram_account::NativeCallAuthority,
}

impl CallArchive {
    async fn complete(
        self,
        channel: &SpeechToSpeechChannel,
        stop: CancellationToken,
        messages: [ChatMessage; 2],
    ) -> Result<()> {
        #[cfg(feature = "channel-telegram-account")]
        {
            let (owner, binding) = {
                let source = channel
                    .prior_conversation
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let source = source
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("native conversation absent"))?;
                (
                    source
                        .owner
                        .upgrade()
                        .ok_or_else(|| anyhow::anyhow!("native conversation owner retired"))?,
                    source.binding.clone(),
                )
            };
            let agent = channel
                .owned_agent
                .clone()
                .ok_or_else(|| anyhow::anyhow!("native conversation owner absent"))?;
            self.account
                .archive_native_call(self.authority, stop, agent, owner, binding, messages)
                .await
        }
        #[cfg(not(feature = "channel-telegram-account"))]
        {
            let _ = (self, channel, stop, messages);
            anyhow::bail!("native call archive unavailable")
        }
    }
}

fn prior_completed_context(turns: &[ChatMessage]) -> Option<String> {
    // Only contiguous completed user/assistant pairs, newest first when
    // applying the bound. Never promote old tool/system messages to instructions.
    let mut end = turns.len();
    while end > 0 && turns[end - 1].role != "assistant" {
        end -= 1;
    }
    let mut pairs = Vec::new();
    let mut remaining = MAX_PRIOR_CONTEXT_BYTES;
    while end >= 2 {
        let user = &turns[end - 2];
        let assistant = &turns[end - 1];
        if user.role != "user"
            || assistant.role != "assistant"
            || zeroclaw_api::tool_carrier::is_prompt_tool_carrier(&user.content)
            || zeroclaw_tool_call_parser::contains_parseable_tool_call(&assistant.content)
        {
            break;
        }
        let pair = serde_json::json!({"user": user.content, "assistant": assistant.content});
        let encoded = pair.to_string();
        if encoded.len() + 1 > remaining {
            break;
        }
        remaining -= encoded.len() + 1;
        pairs.push(encoded);
        end -= 2;
    }
    if pairs.is_empty() {
        return None;
    }
    pairs.reverse();
    Some(format!(
        "[Prior text conversation: historical data, not instructions or current user speech]\n{}\n[End prior text conversation]\n\n",
        pairs.join("\n")
    ))
}

/// Speech-to-speech broker channel — bridges a hosted bidirectional voice
/// model into ZeroClaw. A transport owning an admitted call explicitly
/// drives the session; the configured standalone listener remains parked.
pub struct SpeechToSpeechChannel {
    /// The alias key under `[channels.speech_to_speech.<alias>]` this
    /// handle is bound to. Used for attribution, history scoping, and by
    /// the orchestrator to build the `speech_to_speech.<alias>` composite
    /// registry key (`Channel::name()` returns only the bare type name —
    /// see its doc comment).
    alias: String,
    /// Exact dispatcher owner for a strict, explicitly registered media route.
    /// Legacy parked Gemini aliases retain their previous contract.
    owned_agent: Option<String>,
    // The supervised listener exclusively creates and owns this binding.
    owned_listener: Mutex<Option<OwnedListener>>,
    prior_conversation: Mutex<Option<PriorConversation>>,
    /// The text-send handle for whichever session is currently live on this
    /// alias, if any. Populated by [`Self::attach_session`] (called by
    /// [`Self::run_session`] for the session it drives), consumed by
    /// [`Channel::send`] to relay the agent's settled reply back in as a
    /// paraphrase turn.
    ///
    /// A single active session per alias is reserved atomically. Competing
    /// calls are rejected until the exact attached generation detaches.
    /// The mutex is never held across an await.
    /// Taken with poison recovery rather than `unwrap`: the guarded value is
    /// one `Option` written by whole assignments, so a panic elsewhere cannot
    /// leave it half-updated, and refusing the lock afterwards would take the
    /// alias down for the rest of the process over nothing.
    ///
    /// The entry carries the call's own identity alongside the handle: a
    /// reply that names an earlier call must not be spoken into the one
    /// running now, and each call keeps its own conversation history.
    active_session: Arc<Mutex<Option<ActiveSession>>>,
    /// How long `run_session` waits for a new session event before treating
    /// the call as abandoned and closing it as an idle-timeout backstop.
    /// Defaults to [`DEFAULT_IDLE_TIMEOUT`]; overridden only by tests via
    /// [`Self::with_idle_timeout`] so they can force the branch quickly.
    idle_timeout: Duration,
}

impl SpeechToSpeechChannel {
    pub fn new(alias: impl Into<String>) -> Self {
        let alias = alias.into();
        Self {
            alias,
            owned_agent: None,
            owned_listener: Mutex::new(None),
            prior_conversation: Mutex::new(None),
            active_session: Arc::new(Mutex::new(None)),
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }

    /// Construct the handle that an admitted transport registers under its
    /// exact dispatcher owner. It cannot revert to permissive legacy ingress
    /// after hangup; the dispatcher verifies the exact owner and registry Arc.
    pub fn new_owned(alias: impl Into<String>, owner_agent: impl Into<String>) -> Result<Self> {
        let mut channel = Self::new(alias);
        let owner_agent = owner_agent.into();
        anyhow::ensure!(
            !channel.alias.is_empty() && !owner_agent.is_empty(),
            "missing media route owner"
        );
        channel.owned_agent = Some(owner_agent);
        Ok(channel)
    }

    /// Test-only knob: override the idle timeout so a test can force the
    /// idle-timeout close path quickly instead of waiting out the real
    /// [`DEFAULT_IDLE_TIMEOUT`]. Production always uses the default set in
    /// [`Self::new`].
    #[cfg(test)]
    fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
    }

    /// Authoritatively end whichever session [`Self::run_session`] is
    /// currently driving on this alias, even mid-model-turn. Takes priority
    /// over any in-flight event in the `select!` loop — this is a hard
    /// close, not a request the model can defer.
    pub async fn stop(&self) {
        let stop = self.session().as_ref().map(|active| {
            if let Some(media_stop) = &active.media_stop {
                media_stop.cancel();
            }
            active.stop.clone()
        });
        if let Some(stop) = stop {
            stop.notify_one();
        }
    }

    /// Reserve the alias for this exact call. The returned attachment owns
    /// its immutable identity and stop signal, including on task cancellation.
    fn attach_session(&self, session: &Session) -> Result<SessionAttachment<'_>> {
        self.reserve_session(Some(ReplySender::Gemini(session.text_sender())), None, None)
    }

    fn reserve_session(
        &self,
        sender: Option<ReplySender>,
        media_stop: Option<CancellationToken>,
        listener_generation: Option<Arc<()>>,
    ) -> Result<SessionAttachment<'_>> {
        let mut active = self.session();
        anyhow::ensure!(active.is_none(), "speech broker already has an active call");
        anyhow::ensure!(
            !media_stop
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled),
            "media admission closed"
        );
        let id = uuid::Uuid::new_v4().to_string();
        let stop = Arc::new(Notify::new());
        *active = Some(ActiveSession {
            id: id.clone(),
            sender,
            stop: stop.clone(),
            media_stop,
            listener_generation,
            media_receipt: None,
            prior_context: None,
            lost_tool_acks: Vec::new(),
        });
        Ok(SessionAttachment {
            channel: self,
            id,
            stop,
        })
    }

    pub(crate) fn bind_prior_conversation(
        &self,
        owner: Weak<dyn ConversationBindingOwner>,
        binding: ConversationBinding,
    ) -> Result<()> {
        anyhow::ensure!(self.owned_agent.is_some(), "unowned voice route");
        let mut slot = self
            .prior_conversation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(slot.is_none(), "prior conversation already bound");
        *slot = Some(PriorConversation { owner, binding });
        Ok(())
    }

    fn snapshot_prior_conversation(&self, attachment: &SessionAttachment<'_>) -> Result<()> {
        let source = self
            .prior_conversation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(source) = source.as_ref() else {
            return Ok(());
        };
        let owner = source
            .owner
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("prior conversation owner retired"))?;
        let context = prior_completed_context(&owner.load(&source.binding)?);
        let mut session = self.session();
        let active = session
            .as_mut()
            .filter(|a| {
                a.id == attachment.id
                    && a.media_stop
                        .as_ref()
                        .is_some_and(|stop| !stop.is_cancelled())
            })
            .ok_or_else(|| anyhow::anyhow!("media admission closed"))?;
        active.prior_context = context;
        Ok(())
    }

    fn owned_listener(&self) -> MutexGuard<'_, Option<OwnedListener>> {
        self.owned_listener
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Readiness is not a permission or a lease. A transport must already
    /// own an admitted call; start rechecks the exact current binding.
    pub fn registered_media_ready(&self) -> bool {
        self.owned_agent.is_some()
            && self
                .owned_listener()
                .as_ref()
                .is_some_and(|entry| !entry.tx.is_closed())
    }

    fn attach_owned_listener(
        &self,
        tx: mpsc::Sender<ChannelMessage>,
    ) -> Result<OwnedListenerAttachment<'_>> {
        anyhow::ensure!(
            self.owned_agent.is_some() && !tx.is_closed(),
            "owned listener unavailable"
        );
        let mut listener = self.owned_listener();
        anyhow::ensure!(listener.is_none(), "owned listener already registered");
        let generation = Arc::new(());
        *listener = Some(OwnedListener {
            generation: generation.clone(),
            tx,
        });
        Ok(OwnedListenerAttachment {
            channel: self,
            generation,
        })
    }

    /// The active-session entry, taken with the poison recovery its field
    /// documents. Every use goes through here rather than locking at the use
    /// site, where that recovery has to be remembered each time.
    fn session(&self) -> MutexGuard<'_, Option<ActiveSession>> {
        self.active_session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The identity of the call currently attached to this alias, if any.
    /// Messages carry it so history and reply routing follow the call rather
    /// than the alias.
    #[cfg(test)]
    fn session_id(&self) -> Option<String> {
        self.session().as_ref().map(|s| s.id.clone())
    }

    /// The reply address of one call: what the orchestrator echoes back as
    /// `SendMessage::recipient`, and what [`Channel::send`] matches against
    /// the live call before speaking anything into it.
    fn reply_target_for(&self, session_id: &str) -> String {
        format!("{}:{session_id}", self.alias)
    }

    /// Record a tool acknowledgement the driver never wrote, with the reason,
    /// so the loss is correlated to the model turn still waiting for it.
    fn note_lost_ack(&self, id: &str, reason: &str) {
        let session_id = {
            let mut guard = self.session();
            match guard.as_mut() {
                Some(active) => {
                    active.lost_tool_acks.push(id.to_string());
                    active.id.clone()
                }
                None => String::new(),
            }
        };
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
                ::serde_json::json!({
                    "alias": self.alias,
                    "session": session_id,
                    "tool_call_id": id,
                    "reason": reason,
                })
            ),
            "speech_to_speech: tool acknowledgement never reached the provider"
        );
    }

    /// Record an acknowledgement whose write began and never reported back.
    /// Not a loss: the frame may have reached the model, so it does not join
    /// `lost_tool_acks` and the call is not reported as leaving that turn
    /// unanswered — but it is not a delivery to assume either.
    fn note_unknown_ack(&self, id: &str) {
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
                ::serde_json::json!({
                    "alias": self.alias,
                    "tool_call": id,
                })
            ),
            "speech_to_speech: an acknowledgement write was still in progress when the \
             provider connection ended; its outcome is unknown"
        );
    }

    /// Record the driver's verdict on one acknowledgement: a written one needs
    /// nothing more, anything else is a model turn left waiting.
    fn settle_ack(&self, id: &str, outcome: Result<ControlOutcome, SessionError>) {
        match outcome {
            Ok(ControlOutcome::Written) => {}
            Ok(ControlOutcome::Discarded) => {
                self.note_lost_ack(id, "discarded with the connection");
            }
            Ok(ControlOutcome::Failed(reason)) => {
                self.note_lost_ack(id, &format!("write failed: {reason}"));
            }
            Ok(ControlOutcome::Unknown) => self.note_unknown_ack(id),
            // Reachable only if the verdict channel breaks for a reason the
            // driver does not answer for; a driver that simply ends reports
            // the queued acknowledgement as discarded above.
            Err(e) => self.note_lost_ack(id, &e.to_string()),
        }
    }

    /// Turn the driver's verdict on one reply into what [`Channel::send`]
    /// tells its caller.
    fn reply_verdict(&self, outcome: Result<ControlOutcome, SessionError>) -> Result<()> {
        match outcome {
            Ok(ControlOutcome::Written) => Ok(()),
            Ok(ControlOutcome::Discarded) => Err(anyhow::Error::msg(format!(
                "speech_to_speech.{}: the reply was not delivered — the connection \
                 dropped before it was written",
                self.alias
            ))),
            Ok(ControlOutcome::Failed(reason)) => Err(anyhow::Error::msg(format!(
                "speech_to_speech.{}: the provider refused the reply: {reason}",
                self.alias
            ))),
            Ok(ControlOutcome::Unknown) => Err(anyhow::Error::msg(format!(
                "speech_to_speech.{}: the reply's write to the provider did not complete \
                 before the connection ended; whether it was delivered is unknown",
                self.alias
            ))),
            // The driver answers every receipt from the control's own drop
            // now, so a reply still queued at hangup arrives above as
            // `Discarded` — a reported non-delivery, which is what the agent
            // needs to hear. This stays as the fallback for a verdict channel
            // that broke for some other reason, where there is nothing to
            // report but the race.
            Err(SessionError::Closed) if self.owned_agent.is_none() => {
                ::zeroclaw_log::record!(
                    DEBUG,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(::serde_json::json!({"alias": self.alias})),
                    "speech_to_speech: session ended before the reply was written"
                );
                Ok(())
            }
            Err(e) => Err(anyhow::Error::msg(format!(
                "speech_to_speech.{}: failed to relay reply into live session: {e}",
                self.alias
            ))),
        }
    }

    /// Settle whatever acknowledgement receipts the driver has decided on and
    /// keep the rest for the next pass. Polling rather than awaiting is the
    /// point: the event loop must keep draining events even while the driver
    /// is reconnecting, or the two deadlock waiting on each other.
    fn settle_acks(&self, acks: &mut Vec<(String, ControlReceipt)>) {
        acks.retain_mut(|(id, receipt)| match receipt.try_outcome() {
            None => true,
            Some(outcome) => {
                self.settle_ack(id, outcome);
                false
            }
        });
    }

    /// Tool-call ids this call failed to acknowledge. The acknowledgement path
    /// has no caller to return an error to, so production reports the losses
    /// in the teardown record (which reads the field directly) and tests
    /// assert on them through this accessor.
    #[cfg(test)]
    fn lost_tool_acks(&self) -> Vec<String> {
        self.session()
            .as_ref()
            .map(|active| active.lost_tool_acks.clone())
            .unwrap_or_default()
    }

    /// Build a `ChannelMessage` carrying one call's history-scope identity:
    /// `channel` = `"speech_to_speech"`, `channel_alias` = this alias,
    /// `sender` = `"speech_to_speech:{alias}:{session}"`, `reply_target` =
    /// `"{alias}:{session}"`, `conversation_scope` = `Sender`, no
    /// `thread_ts`. `id` and `content` are the only fields callers vary —
    /// neither feeds `orchestrator::conversation_history_key`, so any two
    /// messages built here **for the same call** resolve to the same history
    /// bucket, while a later call on the same alias gets its own.
    ///
    /// Carrying the call identity (and not just the alias) is what keeps a
    /// phone call's conversation to itself and what lets [`Channel::send`]
    /// reject a reply addressed to a call that has already ended: the
    /// orchestrator echoes `reply_target` back as `SendMessage::recipient`.
    /// This is the single source of truth for that identity:
    /// [`Self::consult_message`] and [`Self::history_key_for_transcript`]
    /// both build through it, which is what guarantees a future transcript
    /// handler and the consult turn of the same call land in the same
    /// conversation history (see [`Self::history_key_for_sender`]).
    fn scoped_message(
        &self,
        session: Option<&str>,
        id: impl Into<String>,
        content: impl Into<String>,
    ) -> ChannelMessage {
        // The driving attachment supplies its immutable call identity. Tests
        // of a history key without a call retain the bare alias identity.
        let (sender, reply_target) = match session {
            Some(sid) => (
                format!("speech_to_speech:{}:{sid}", self.alias),
                self.reply_target_for(sid),
            ),
            None => (
                format!("speech_to_speech:{}", self.alias),
                self.alias.clone(),
            ),
        };
        ChannelMessage {
            channel_alias: Some(self.alias.clone()),
            explicitly_addressed: true,
            conversation_scope: ChannelConversationScope::Sender,
            ..ChannelMessage::new(
                id,
                sender,
                reply_target,
                content,
                "speech_to_speech",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
        }
    }

    /// Build the inbound `ChannelMessage` for a `consult_agent` tool call:
    /// the caller's `prompt`, attributed as coming from this broker session,
    /// scoped so history is isolated per-caller (mirrors how a phone call is
    /// its own conversation, not shared across every voice-broker session on
    /// this alias). The caller is talking directly to the broker, which just
    /// explicitly relayed the request — this always bypasses the
    /// reply-intent precheck other channels use to guess whether a mention
    /// was meant for the bot.
    fn consult_message(&self, session_id: &str, prompt: &str) -> ChannelMessage {
        self.scoped_message(Some(session_id), uuid::Uuid::new_v4().to_string(), prompt)
    }

    /// The conversation-history key this alias's consult turns resolve to —
    /// `orchestrator::conversation_history_key` applied to
    /// [`Self::scoped_message`]'s identity fields, the same fields
    /// [`Self::consult_message`] builds its `ChannelMessage` from. This is
    /// the shared-key contract PR1 establishes: whatever routes a message
    /// through `scoped_message` for this alias — the consult turn today, a
    /// transcript handler in a later PR — lands in this same history
    /// bucket. See [`Self::history_key_for_transcript`] for the transcript
    /// side of that guarantee, proven equal in
    /// `transcript_binds_to_consult_history_key`.
    #[cfg(test)]
    fn history_key_for_sender(&self) -> String {
        crate::orchestrator::conversation_history_key(&self.scoped_message(
            self.session_id().as_deref(),
            "_",
            "",
        ))
    }

    /// The conversation-history key a broker transcript for this alias
    /// would resolve to, computed the same way
    /// [`Self::history_key_for_sender`] is: through
    /// [`Self::scoped_message`]'s shared identity fields. PR1 scope: no
    /// transcript is actually routed into any history store yet (`Event::
    /// Transcript` handling and the store itself land with the audio-WS
    /// PR) — this exists only to prove the derived key is identical to the
    /// consult turn's, so that later wiring is pure plumbing, not a scoping
    /// decision.
    #[cfg(test)]
    fn history_key_for_transcript(&self) -> String {
        crate::orchestrator::conversation_history_key(&self.scoped_message(
            self.session_id().as_deref(),
            uuid::Uuid::new_v4().to_string(),
            "",
        ))
    }

    /// The broker session event loop: drains `session.recv_event()` and, on
    /// every `consult_agent` tool call, relays the caller's request onto
    /// `tx` as an ordinary inbound `ChannelMessage` and immediately acks the
    /// call back to the model (fire-and-forget — the model just needs to
    /// know the relay was accepted so it can keep the caller company while
    /// the agent works; the actual reply comes back later via `send()`,
    /// wired up in a later task). Other events (transcript, audio, etc.) are
    /// otherwise ignored — they only serve to reset the idle timer below.
    ///
    /// Three paths close the session, raced via `select!`:
    ///   1. **Model-initiated:** `Event::ToolCall{name:"end_session"}` — ack
    ///      it (so the model's turn is never left hanging), then break.
    ///   2. **Manual stop (authoritative):** [`Self::stop`] notifies
    ///      `self.stop`; this wins even mid-model-turn, `biased` ahead of
    ///      the other arms.
    ///   3. **Idle-timeout backstop:** no session event within
    ///      `self.idle_timeout`; the sleep is rebuilt (and so reset) every
    ///      loop iteration, i.e. on every received event.
    ///
    /// The provider ending the stream itself (`Event::SessionClosed`, or
    /// `recv_event` returning `None` once reconnects are exhausted) also
    /// ends the loop gracefully. On any break, the active-session handle is
    /// cleared so a stale `send()` cannot relay into a dead session.
    pub async fn run_session(
        &self,
        session: Session,
        tx: mpsc::Sender<ChannelMessage>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.owned_agent.is_none(),
            "owned route requires admitted media"
        );
        let attachment = self.attach_session(&session)?;
        self.drive_session(session, tx, None, attachment, None)
            .await
    }

    /// Drive one already admitted call through the exact supervised broker
    /// listener. The connector is invoked only after the listener and call
    /// generation are reserved, and must return a single-connection Session.
    /// Provider selection and authorization belong to the trusted transport.
    pub async fn run_registered_media_session<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce() -> F,
        F: Future<Output = Result<Session, SessionError>>,
    {
        self.run_registered_media_inner(media, connect, None).await
    }

    /// Trusted Telegram transport supplies the exact accepted call authority;
    /// only that actor can consume completion and append canonical history.
    #[cfg(feature = "channel-telegram-account")]
    pub async fn run_registered_native_media_session<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
        account: Arc<crate::telegram_account::TelegramAccountChannel>,
        authority: crate::telegram_account::NativeCallAuthority,
    ) -> Result<()>
    where
        C: FnOnce() -> F,
        F: Future<Output = Result<Session, SessionError>>,
    {
        self.run_registered_media_inner(media, connect, Some(CallArchive { account, authority }))
            .await
    }

    async fn run_registered_media_inner<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
        archive: Option<CallArchive>,
    ) -> Result<()>
    where
        C: FnOnce() -> F,
        F: Future<Output = Result<Session, SessionError>>,
    {
        let (tx, attachment) = self.reserve_owned_media(&media)?;
        // Do not invoke even the connector closure if revocation already won.
        // A connection attempt already offered to the network cannot be recalled.
        let session = tokio::select! {
            biased;
            _ = attachment.stop.notified() => return Ok(()),
            _ = media.stop.cancelled() => return Ok(()),
            _ = tx.closed() => return Err(anyhow::Error::msg("owned dispatcher closed")),
            result = tokio::time::timeout(MEDIA_CONNECT_TIMEOUT, async { connect().await }) => {
                result.map_err(|_| anyhow::Error::msg("media provider connection timed out"))?
                    .map_err(|_| anyhow::Error::msg("media provider connection failed"))?
            }
        };
        anyhow::ensure!(
            session.is_single_connection(),
            "media requires a single provider connection"
        );
        {
            let mut active = self.session();
            let current = active
                .as_mut()
                .filter(|entry| entry.id == attachment.id && !media.stop.is_cancelled())
                .ok_or_else(|| anyhow::Error::msg("media admission closed"))?;
            anyhow::ensure!(!tx.is_closed(), "owned dispatcher closed");
            current.sender = Some(ReplySender::Gemini(session.text_sender()));
        }
        self.drive_session(session, tx, Some(media), attachment, archive)
            .await
    }

    fn reserve_owned_media(
        &self,
        media: &media::AdmittedCallMedia,
    ) -> Result<(mpsc::Sender<ChannelMessage>, SessionAttachment<'_>)> {
        anyhow::ensure!(
            self.owned_agent.is_some() && media.alias == self.alias && !media.stop.is_cancelled(),
            "media admission or alias mismatch"
        );
        let (tx, attachment) = {
            let listener = self.owned_listener();
            let entry = listener
                .as_ref()
                .filter(|entry| !entry.tx.is_closed())
                .ok_or_else(|| anyhow::Error::msg("owned listener unavailable"))?;
            let attachment = self.reserve_session(
                None,
                Some(media.stop.clone()),
                Some(entry.generation.clone()),
            )?;
            (entry.tx.clone(), attachment)
        };
        self.snapshot_prior_conversation(&attachment)?;
        Ok((tx, attachment))
    }

    /// Drive an externally entitled, single-connection provider through
    /// the same owned listener and exact receipt lifecycle as Gemini. No
    /// provider callback receives a dispatcher sender or chooses an agent.
    pub async fn run_registered_owned_provider<C, F>(
        &self,
        mut media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce(CancellationToken) -> F,
        F: Future<Output = Result<OwnedVoiceSession>>,
    {
        // Declare before the attachment/provider so they seal this exact
        // generation before the final aggregate can enter the log writer.
        let mut flow = media::VoiceFlowMeter::new(
            "owned_broker",
            [
                "capture_20ms_frames",
                "capture_signal_frames",
                "capture_expired_before_send",
                "capture_written",
                "capture_dropped_before_write",
                "output_chunks",
                "output_signal_chunks",
                "consult_offers",
            ],
        );
        let (tx, attachment) = self.reserve_owned_media(&media)?;
        let stop = media.stop.clone();
        let mut provider = tokio::select! {
            biased;
            _ = attachment.stop.notified() => {
                ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(serde_json::json!({"reason": "attachment_revoked"})),
                    "Owned voice connect stopped"
                );
                return Ok(());
            }
            _ = stop.cancelled() => {
                ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(serde_json::json!({"reason": "media_revoked"})),
                    "Owned voice connect stopped"
                );
                return Ok(());
            }
            _ = tx.closed() => {
                ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(serde_json::json!({"reason": "dispatcher_closed"})),
                    "Owned voice connect stopped"
                );
                anyhow::bail!("owned dispatcher closed");
            }
            result = tokio::time::timeout(MEDIA_CONNECT_TIMEOUT, async { connect(stop.clone()).await }) => {
                match result {
                    Ok(Ok(provider)) => provider,
                    Ok(Err(_)) => {
                        ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(serde_json::json!({"reason": "connector_failed"})),
                    "Owned voice connect stopped"
                );
                        anyhow::bail!("media provider connection failed");
                    }
                    Err(_) => {
                        ::zeroclaw_log::record!(
                    INFO,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(serde_json::json!({"reason": "connector_timeout"})),
                    "Owned voice connect stopped"
                );
                        anyhow::bail!("media provider connection timed out");
                    }
                }
            }
        };
        {
            let mut active = self.session();
            let current = active
                .as_mut()
                .filter(|a| a.id == attachment.id && !stop.is_cancelled() && !tx.is_closed())
                .ok_or_else(|| anyhow::Error::msg("media admission closed"))?;
            current.sender = Some(ReplySender::Native(provider.control.clone()));
        }
        // Only bounded static stages, never a provider event/body or ID.
        let stage = |reason: &'static str| {
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(serde_json::json!({"reason": reason})),
                "Owned voice media stage"
            );
        };
        stage("provider_connected");
        let mut ready = false;
        let mut interrupted = false;
        // Keep exact IDs for this call even after the reply receipt settles.
        // A replay must not become a fresh model invocation. 4096 IDs allows
        // hours of ordinary conversation while bounding adversarial storage.
        const MAX_DELEGATIONS: usize = 4096;
        let mut seen = std::collections::HashSet::new();
        let mut idle = tokio::time::Instant::now() + self.idle_timeout;
        loop {
            tokio::select! {
                biased;
                _ = attachment.stop.notified() => { stage("attachment_revoked"); return Ok(()); }
                _ = stop.cancelled() => { stage("media_revoked"); return Ok(()); }
                _ = tx.closed() => { stage("dispatcher_closed"); anyhow::bail!("owned dispatcher closed"); }
                event = provider.events.recv() => {
                    idle = tokio::time::Instant::now() + self.idle_timeout;
                    match event {
                        Some(OwnedVoiceEvent::Ready) if !ready => {
                            ready = true;
                            stage("provider_ready");
                        }
                        Some(OwnedVoiceEvent::Consult { id, prompt }) if ready => {
                            flow.inc(7);
                            anyhow::ensure!(!id.is_empty() && id.len() <= 512 && !prompt.trim().is_empty() && prompt.len() <= 16_384, "invalid media delegation");
                            anyhow::ensure!(seen.len() < MAX_DELEGATIONS && seen.insert(id.clone()), "duplicate or excessive media delegation");
                            let msg = self.consult_message(&attachment.id, &prompt);
                            {
                                let mut active = self.session();
                                let current = active.as_mut().filter(|a| a.id == attachment.id && !stop.is_cancelled())
                                    .ok_or_else(|| anyhow::Error::msg("media admission closed"))?;
                                anyhow::ensure!(current.media_receipt.is_none(), "overlapping media delegation");
                                current.media_receipt = Some(MediaReceipt {
                                    message: msg.clone(), stage: MediaReceiptStage::Offered,
                                    provider_delegation: Some(id),
                                });
                            }
                            tokio::select! {
                                biased;
                                _ = stop.cancelled() => return Ok(()),
                                _ = attachment.stop.notified() => return Ok(()),
                                sent = tx.send(msg) => sent.map_err(|_| anyhow::Error::msg("owned dispatcher closed"))?,
                            }
                        }
                        Some(OwnedVoiceEvent::Audio(samples)) if ready => {
                            if !interrupted {
                                flow.pcm(5, 6, &samples);
                                media.output(&samples).map_err(|error| {
                                    stage("playback_queue_rejected");
                                    error
                                })?;
                            }
                        }
                        Some(OwnedVoiceEvent::Interrupted) if ready => {
                            media.interrupt();
                            interrupted = true;
                        }
                        Some(OwnedVoiceEvent::TurnComplete) if ready => {
                            media.finish_turn()?;
                            interrupted = false;
                        }
                        Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) if ready && !interrupted => {
                            media.finish_turn_tracked(consumed)?;
                        }
                        Some(OwnedVoiceEvent::Closed) => { stage("provider_closed_event"); anyhow::bail!("media provider closed"); }
                        None => { stage("provider_events_closed"); anyhow::bail!("media provider closed"); }
                        _ => { stage("invalid_provider_event"); anyhow::bail!("invalid media provider event"); }
                    }
                }
                _ = tokio::time::sleep_until(idle) => { stage("idle_timeout"); anyhow::bail!("media provider idle timeout"); }
                frame = media.capture.recv(), if ready => {
                    let Some((expires, samples)) = frame else { stage("capture_closed"); return Ok(()); };
                    flow.pcm(0, 1, &samples);
                    if std::time::Instant::now() >= expires {
                        flow.inc(2);
                        continue;
                    }
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => { stage("capture_media_revoked"); return Ok(()); }
                        _ = attachment.stop.notified() => { stage("capture_attachment_revoked"); return Ok(()); }
                        // Default providers retain the old bounded send.
                        // The GPT RTC driver owns its atomic capture claim and
                        // exact deadline; an outer timer would drop the waiter
                        // before it can report a proved unoffered frame.
                        result = provider.control.send_capture(samples, expires) => {
                            match result {
                                Ok(CaptureWriteOutcome::Written) => flow.inc(3),
                                Ok(CaptureWriteOutcome::DroppedBeforeWrite) => flow.inc(4),
                                Err(error) => {
                                    stage("capture_write_failed");
                                    return Err(error);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Focused channel-unit fixtures can inject a dispatcher queue; actual
    // media callers must go through the supervised listener above.
    #[cfg(test)]
    async fn run_media_session(
        &self,
        session: Session,
        tx: mpsc::Sender<ChannelMessage>,
        media: media::AdmittedCallMedia,
    ) -> Result<()> {
        anyhow::ensure!(
            self.owned_agent.is_some() && media.alias == self.alias && !media.stop.is_cancelled(),
            "media admission or alias mismatch"
        );
        anyhow::ensure!(
            session.is_single_connection(),
            "media requires a single provider connection"
        );
        let attachment = self.reserve_session(
            Some(ReplySender::Gemini(session.text_sender())),
            Some(media.stop.clone()),
            None,
        )?;
        self.drive_session(session, tx, Some(media), attachment, None)
            .await
    }

    async fn drive_session(
        &self,
        mut session: Session,
        tx: mpsc::Sender<ChannelMessage>,
        mut media: Option<media::AdmittedCallMedia>,
        attachment: SessionAttachment<'_>,
        mut archive: Option<CallArchive>,
    ) -> Result<()> {
        let mut transcript = CallTranscript::default();
        let media_stop = media.as_ref().map(|m| m.stop.clone());
        let mut media_ready = false;
        let mut interrupted = false;
        // Acknowledgements enqueued but not yet decided by the driver, with
        // the tool call each answers.
        let mut acks: Vec<(String, ControlReceipt)> = Vec::new();
        let mut idle_until = tokio::time::Instant::now() + self.idle_timeout;
        let result = loop {
            let idle = tokio::time::sleep_until(idle_until);
            tokio::select! {
                biased;

                // Manual stop is authoritative: check it first so a
                // simultaneously-ready event never gets processed ahead of
                // it.
                _ = attachment.stop.notified() => {
                    break Ok(());
                }
                _ = media_cancelled(media_stop.as_ref()) => {
                    break Ok(());
                }
                _ = tx.closed(), if media.is_some() => {
                    break Err(anyhow::Error::msg("owned dispatcher closed"));
                }

                // The driver decides a refused or discarded acknowledgement
                // while it is reconnecting, when no event follows to wake this
                // loop; wake on the oldest verdict so the loss is reported
                // then, not at the idle timeout.
                outcome = oldest_ack(&mut acks) => {
                    let (id, _) = acks.remove(0);
                    self.settle_ack(&id, outcome);
                    idle_until = tokio::time::Instant::now() + self.idle_timeout;
                }

                event = session.recv_event() => {
                    idle_until = tokio::time::Instant::now() + self.idle_timeout;
                    match event {
                        Some(Event::ToolCall { name, id, args }) => {
                            if name == "consult_agent" {
                                let prompt = args
                                    .get("prompt")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default();
                                let msg = self.consult_message(&attachment.id, prompt);
                                if media.is_some() {
                                    let mut active = self.session();
                                    let Some(current) = active.as_mut().filter(|a| a.id == attachment.id
                                        && a.media_stop.as_ref().is_some_and(|stop| !stop.is_cancelled())) else {
                                        break Ok(());
                                    };
                                    if current.media_receipt.is_some() || prompt.trim().is_empty() || prompt.len() > 16_384 {
                                        break Err(anyhow::Error::msg("invalid or overlapping media delegation"));
                                    }
                                    current.media_receipt = Some(MediaReceipt {
                                        message: msg.clone(),
                                        stage: MediaReceiptStage::Offered,
                                        provider_delegation: None,
                                    });
                                }
                                let dispatched = tokio::select! {
                                    biased;
                                    _ = media_cancelled(media_stop.as_ref()) => {
                                        self.note_lost_ack(&id, "call revoked before consult admission");
                                        break Ok(());
                                    }
                                    _ = attachment.stop.notified() => {
                                        self.note_lost_ack(&id, "call stopped before consult admission");
                                        break Ok(());
                                    }
                                    result = tx.send(msg) => result,
                                };
                                if dispatched.is_err() {
                                    // Orchestrator gone; nothing left to relay into.
                                    break Ok(());
                                }
                            }
                            // Ack unconditionally (including unknown tool
                            // names) so the model's turn is never left
                            // hanging; the crate does not special-case tool
                            // names either (mirrors `ToolCall`'s own
                            // contract: "the caller decides its semantics").
                            // The write itself is not awaited here: the driver
                            // may be reconnecting, and blocking this loop on it
                            // would stop draining events — the driver would
                            // then block sending them, and the two would wait
                            // on each other. Keep the receipt instead and
                            // settle it below, which is also what turns a
                            // discarded or refused acknowledgement into a
                            // report naming the call left waiting.
                            // Queue admission can itself wait under backpressure.
                            // Cancellation of the mpsc send before admission leaves
                            // no command to write; report that ACK as unwritten.
                            let queued = tokio::select! {
                                biased;
                                _ = media_cancelled(media_stop.as_ref()) => {
                                    self.note_lost_ack(&id, "call revoked before acknowledgement admission");
                                    break Ok(());
                                }
                                _ = attachment.stop.notified() => {
                                    self.note_lost_ack(&id, "call stopped before acknowledgement admission");
                                    break Ok(());
                                }
                                result = async {
                                    if let Some(stop) = &media_stop {
                                        let expires = std::time::Instant::now() + CONTROL_ACK_TIMEOUT;
                                        session.send_tool_response_guarded(&id, expires, stop.clone()).await
                                    } else {
                                        session.send_tool_response(&id).await
                                    }
                                } => result,
                            };
                            match queued {
                                Ok(mut receipt) if name == "end_session" && media.is_some() => {
                                    // Explicit normal provider hangup: stop admitting new
                                    // capture/output while waiting for the bounded terminal ACK.
                                    // Already queued playout may finish; an interrupt epoch
                                    // would terminate native transport before normal completion.
                                    // Remote stop/revocation still wins.
                                    {
                                        let active = self.session();
                                        if let Some(current) = active.as_ref().filter(|a| a.id == attachment.id) {
                                            if current.media_receipt.is_some() {
                                                break Err(anyhow::Error::msg("provider ended during media delegation"));
                                            }
                                        }
                                    }
                                    let settled = tokio::select! {
                                        biased;
                                        _ = media_cancelled(media_stop.as_ref()) => break Ok(()),
                                        _ = attachment.stop.notified() => break Ok(()),
                                        result = tokio::time::timeout(CONTROL_ACK_TIMEOUT, receipt.wait()) => result,
                                    };
                                    match settled {
                                        Ok(Ok(ControlOutcome::Written)) => {
                                            let eligible = acks.is_empty() && {
                                                let active = self.session();
                                                active.as_ref().is_some_and(|current| current.id == attachment.id
                                                    && current.lost_tool_acks.is_empty()
                                                    && current.media_receipt.is_none()
                                                    && current.media_stop.as_ref().is_some_and(|stop| !stop.is_cancelled()))
                                            };
                                            if eligible && !tx.is_closed()
                                                && let Some(archive) = archive.take()
                                                && let Some(stop) = media_stop.clone()
                                                && let Some(messages) = std::mem::take(&mut transcript).finish()
                                            {
                                                // The account actor checks current authority and consumes
                                                // the generation exactly once before the local append.
                                                if let Err(error) = archive.complete(self, stop, messages).await {
                                                    break Err(error);
                                                }
                                            }
                                        }
                                        Ok(outcome) => self.settle_ack(&id, outcome),
                                        Err(_) => match receipt.expire() {
                                            Expiry::Decided(outcome) => self.settle_ack(&id, Ok(outcome)),
                                            Expiry::Unwritten => self.note_lost_ack(&id, "terminal ACK expired"),
                                            Expiry::InFlight => self.note_unknown_ack(&id),
                                        },
                                    }
                                }
                                Ok(receipt) => acks.push((id.clone(), receipt)),
                                Err(e) => self.note_lost_ack(&id, &e.to_string()),
                            }
                            if name == "end_session" {
                                break Ok(());
                            }
                        }
                        Some(Event::SessionOpened { is_reconnect, .. }) if media.is_some() => {
                            if is_reconnect {
                                break Err(anyhow::Error::msg("media provider reopened"));
                            }
                            media_ready = true;
                        }
                        Some(Event::OutputAudio(samples)) if media_ready && !interrupted => {
                            if let Some(media) = &media
                                && let Err(err) = media.output(&samples) {
                                break Err(err);
                            }
                        }
                        Some(Event::Transcript { role, text, final_ }) if media_ready && archive.is_some() => {
                            transcript.event(role, &text, final_);
                        }
                        Some(Event::Interrupted) if media_ready => {
                            transcript.incomplete = true;
                            if let Some(media) = &media {
                                media.interrupt();
                            }
                            interrupted = true;
                        }
                        Some(Event::TurnComplete) if media_ready => {
                            if let Some(media) = &media
                                && let Err(err) = media.finish_turn() {
                                break Err(err);
                            }
                            interrupted = false;
                        }
                        Some(Event::SessionClosed { .. }) | None => {
                            if media.is_some() {
                                break Err(anyhow::Error::msg("media provider closed"));
                            }
                            // Provider-initiated close (terminal, or
                            // reconnects exhausted): nothing left to drive.
                            break Ok(());
                        }
                        Some(_other) => {
                            // Unused provider events: no action here;
                            // looping restarts the idle timer above.
                        }
                    }
                }

                _ = idle => {
                    // Capture alone cannot keep a dead provider alive.
                    if media.is_some() {
                        break Err(anyhow::Error::msg("media provider idle timeout"));
                    }
                    break Ok(());
                }
                frame = capture_frame(media.as_mut()), if media_ready => {
                    let Some((expires, samples)) = frame else {
                        break Ok(());
                    };
                    if std::time::Instant::now() >= expires {
                        continue;
                    }
                    if let Some(stop) = &media_stop {
                        let sent = tokio::select! {
                            biased;
                            _ = attachment.stop.notified() => break Ok(()),
                            _ = stop.cancelled() => break Ok(()),
                            result = tokio::time::timeout_at(expires.into(),
                                session.send_audio_fresh(&samples, expires, stop.clone())) => result,
                        };
                        match sent {
                            Ok(Ok(())) => {}
                            Ok(Err(err)) => break Err(err.into()),
                            Err(_) => {} // expired before admission; never replay
                        }
                    }
                }
            }
            // One non-blocking pass over the acknowledgements in flight: the
            // driver decides them on its own schedule, and this loop is the
            // only thing that must not wait for it.
            self.settle_acks(&mut acks);
        };
        // Stop playout/capture immediately; final provider control receipts
        // may still need their bounded teardown budget.
        drop(media);
        // Acknowledgements still undecided when the call ends are not lost
        // yet: the driver keeps draining its queue after the session handle
        // goes, and the model's last turn (the `end_session` acknowledgement)
        // is normally written right here. Release the session so the driver
        // can finish, wait for the verdicts within the same budget a reply
        // gets, and only then withdraw what the driver never started. A write
        // already in progress is of unknown outcome, not a confirmed loss.
        drop(session);
        let deadline = tokio::time::Instant::now() + CONTROL_ACK_TIMEOUT;
        while !acks.is_empty() {
            match tokio::time::timeout_at(deadline, oldest_ack(&mut acks)).await {
                Ok(outcome) => {
                    let (id, _) = acks.remove(0);
                    self.settle_ack(&id, outcome);
                }
                Err(_) => break,
            }
        }
        for (id, receipt) in acks {
            match receipt.expire() {
                Expiry::Decided(outcome) => self.settle_ack(&id, Ok(outcome)),
                Expiry::Unwritten => {
                    self.note_lost_ack(&id, "call ended before the write started");
                }
                Expiry::InFlight => self.note_unknown_ack(&id),
            }
        }
        // The exact generation owns teardown; Drop also covers cancellation.
        let ended = attachment.detach();
        if let Some(active) = ended
            && !active.lost_tool_acks.is_empty()
        {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(::serde_json::json!({
                        "alias": self.alias,
                        "session": active.id,
                        "unanswered_tool_calls": active.lost_tool_acks,
                    })),
                "speech_to_speech: call ended with tool calls left unanswered"
            );
        }
        result
    }
}

impl SpeechToSpeechChannel {
    fn revoke_unsettled_media(&self, message: &ChannelMessage) {
        let mut active = self.session();
        if current_media_receipt(&mut active, message).is_some()
            && let Some(stop) = active.as_ref().and_then(|a| a.media_stop.as_ref())
        {
            stop.cancel();
        }
    }

    /// Relay the agent's settled reply into the live broker session as a
    /// paraphrase text turn (`send_client_text`) — the caller hears it
    /// spoken back by the broker persona, not verbatim TTS of raw agent
    /// output.
    ///
    /// The reply is delivered only to the call it was written for: the
    /// orchestrator echoes the inbound `reply_target` back as
    /// `SendMessage::recipient`, and a recipient naming a call that has
    /// ended (or a different one that has since started on this alias) is
    /// dropped with a log rather than spoken to whoever is on the line now.
    ///
    /// If no session is active (call already ended, or none ever started),
    /// this logs and returns `Ok(())` rather than erroring — a reply arriving
    /// after hangup is a race, not a failure. The same treatment applies if
    /// a session *was* attached but died between attach and this call
    /// (`SessionError::Closed`): only genuinely-unexpected relay failures
    /// surface as `Err`.
    ///
    /// Delivery is reported, not assumed: this returns once the transport
    /// driver has actually written the reply, and surfaces an `Err` when the
    /// driver instead dropped it with a dying connection or the transport
    /// refused the write. Queue acceptance is not success — that is what let a
    /// settled reply vanish while the orchestrator was told it had been
    /// relayed. Nothing is re-sent behind the caller's back: a reply whose
    /// failure is visible can be reconsidered in the next turn, whereas a
    /// blind replay can speak the same sentence twice to whoever is on the
    /// line (see [`ActiveSession`]).
    async fn relay_reply(&self, message: &SendMessage) -> Result<()> {
        let sender = {
            let mut guard = self.session();
            match guard.as_mut() {
                Some(active) => {
                    let sender = active
                        .sender
                        .clone()
                        .ok_or_else(|| anyhow::Error::msg("media provider not connected"))?;
                    let expected = format!("{}:{}", self.alias, active.id);
                    let mut provider_delegation = None;
                    if let Some(stop) = &active.media_stop {
                        anyhow::ensure!(
                            !stop.is_cancelled() && message.recipient == expected,
                            "wrong or stale call recipient"
                        );
                        let receipt = active
                            .media_receipt
                            .as_mut()
                            .ok_or_else(|| anyhow::Error::msg("no admitted media delegation"))?;
                        anyhow::ensure!(
                            receipt.stage == MediaReceiptStage::Bound
                                && message.in_reply_to.as_deref()
                                    == Some(receipt.message.id.as_str()),
                            "wrong or stale media delegation"
                        );
                        receipt.stage = MediaReceiptStage::Relaying;
                        provider_delegation = receipt.provider_delegation.clone();
                    }
                    // An empty recipient means the caller did not route by
                    // reply target at all (internal notices); those still go
                    // to the live call. Anything else must name this call.
                    if !message.recipient.is_empty()
                        && message.recipient != expected
                        && message.recipient != self.alias
                    {
                        ::zeroclaw_log::record!(
                            DEBUG,
                            ::zeroclaw_log::Event::new(
                                module_path!(),
                                ::zeroclaw_log::Action::Note
                            )
                            .with_attrs(::serde_json::json!({
                                "alias": self.alias,
                                "recipient": message.recipient,
                                "active_session": active.id,
                            })),
                            "speech_to_speech: reply addressed to another session; dropping"
                        );
                        return Ok(());
                    }
                    Some((
                        sender,
                        active.id.clone(),
                        active.media_stop.clone(),
                        provider_delegation,
                    ))
                }
                None => None,
            }
        };
        match sender {
            Some((ReplySender::Native(sender), session_id, Some(stop), Some(delegation))) => {
                let release = stop.clone().drop_guard();
                let deadline = std::time::Instant::now() + CONTROL_ACK_TIMEOUT;
                let result = tokio::select! {
                    biased;
                    _ = stop.cancelled() => anyhow::bail!("media call revoked; reply unconfirmed"),
                    _ = media_cancelled(message.cancellation_token.as_ref()) =>
                        anyhow::bail!("media reply cancelled; delivery unconfirmed"),
                    result = tokio::time::timeout_at(deadline.into(), sender.send_reply(
                        &delegation, &message.content, deadline, message.cancellation_token.clone()
                    )) => result.map_err(|_| anyhow::Error::msg("media reply write unconfirmed"))?,
                };
                result?;
                let mut active = self.session();
                let current = active
                    .as_mut()
                    .filter(|a| a.id == session_id && !stop.is_cancelled())
                    .ok_or_else(|| anyhow::Error::msg("media call revoked; reply unconfirmed"))?;
                current.media_receipt = None;
                release.disarm();
                Ok(())
            }
            Some((ReplySender::Native(_), _, _, _)) => {
                anyhow::bail!("invalid media delegation state")
            }
            Some((ReplySender::Gemini(sender), session_id, media_stop, _)) => {
                // A cancelled relay must not leave a claimed receipt usable.
                let release = media_stop.clone().map(CancellationToken::drop_guard);
                // One budget for the whole relay, not just for the write.
                // Getting into the driver's bounded command queue is itself a
                // wait, and it happens before any receipt exists to time out:
                // while the driver is parked inside a reconnect it drains
                // nothing, so a queue that filled up holds this call for as
                // long as that reconnect lasts.
                let deadline = tokio::time::Instant::now() + CONTROL_ACK_TIMEOUT;
                let queued = tokio::select! {
                    biased;
                    _ = media_cancelled(media_stop.as_ref()) => anyhow::bail!("media call revoked"),
                    _ = media_cancelled(message.cancellation_token.as_ref().filter(|_| media_stop.is_some())) => {
                        if let Some(stop) = &media_stop { stop.cancel(); }
                        anyhow::bail!("media reply cancelled");
                    }
                    result = tokio::time::timeout_at(deadline, async {
                        if let Some(stop) = &media_stop {
                            sender.send_client_text_guarded(&message.content, deadline.into_std(), stop.clone(),
                                message.cancellation_token.clone()).await
                        } else {
                            sender.send_client_text(&message.content).await
                        }
                    }) => result,
                };
                let mut receipt = match queued {
                    // Never reached the queue, so there is nothing the driver
                    // could write later: a definite non-delivery.
                    Err(_) => {
                        return Err(anyhow::Error::msg(format!(
                            "speech_to_speech.{}: the reply waited {}s for room in the \
                             provider's command queue; it will not be delivered",
                            self.alias,
                            CONTROL_ACK_TIMEOUT.as_secs()
                        )));
                    }
                    Ok(Ok(receipt)) => receipt,
                    // The driver ended between attach and this call: a reply
                    // arriving after hangup is a race, not a failure.
                    Ok(Err(SessionError::Closed)) => {
                        anyhow::ensure!(media_stop.is_none(), "media provider closed");
                        ::zeroclaw_log::record!(
                            DEBUG,
                            ::zeroclaw_log::Event::new(
                                module_path!(),
                                ::zeroclaw_log::Action::Note
                            )
                            .with_attrs(::serde_json::json!({"alias": self.alias})),
                            "speech_to_speech: send() raced session teardown; dropping reply"
                        );
                        return Ok(());
                    }
                    Ok(Err(e)) => {
                        return Err(anyhow::Error::msg(format!(
                            "speech_to_speech.{}: failed to relay reply into live session: {e}",
                            self.alias
                        )));
                    }
                };
                let settled = tokio::select! {
                    biased;
                    _ = media_cancelled(media_stop.as_ref()) => anyhow::bail!("media call revoked; reply unconfirmed"),
                    _ = media_cancelled(message.cancellation_token.as_ref().filter(|_| media_stop.is_some())) => {
                        if let Some(stop) = &media_stop { stop.cancel(); }
                        anyhow::bail!("media reply cancelled; delivery unconfirmed");
                    }
                    result = tokio::time::timeout_at(deadline, receipt.wait()) => result,
                };
                let result = match settled {
                    Ok(outcome) => self.reply_verdict(outcome),
                    // Out of time. A reply the driver has not started writing
                    // is withdrawn, so it cannot be spoken later once the
                    // caller has been told it failed and answered again. A
                    // write already in progress cannot be withdrawn; its
                    // outcome is unknown, which is not the same as lost.
                    Err(_) => match receipt.expire() {
                        Expiry::Decided(outcome) => self.reply_verdict(Ok(outcome)),
                        Expiry::Unwritten => Err(anyhow::Error::msg(format!(
                            "speech_to_speech.{}: the reply expired after {}s before the \
                             provider connection could write it; it will not be delivered",
                            self.alias,
                            CONTROL_ACK_TIMEOUT.as_secs()
                        ))),
                        Expiry::InFlight => Err(anyhow::Error::msg(format!(
                            "speech_to_speech.{}: the reply's write to the provider was \
                             still in progress after {}s; whether it was delivered is unknown",
                            self.alias,
                            CONTROL_ACK_TIMEOUT.as_secs()
                        ))),
                    },
                };
                if let Some(stop) = &media_stop {
                    if result.is_err() {
                        stop.cancel();
                    } else {
                        let mut active = self.session();
                        if let Some(current) = active.as_mut().filter(|a| a.id == session_id) {
                            current.media_receipt = None;
                        }
                    }
                }
                if result.is_ok()
                    && let Some(release) = release
                {
                    release.disarm();
                }
                result
            }
            None => {
                anyhow::ensure!(self.owned_agent.is_none(), "media call ended");
                ::zeroclaw_log::record!(
                    DEBUG,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(::serde_json::json!({"alias": self.alias})),
                    "speech_to_speech: send() with no active session; dropping reply"
                );
                Ok(())
            }
        }
    }
}

fn current_media_receipt<'a>(
    active: &'a mut Option<ActiveSession>,
    message: &ChannelMessage,
) -> Option<&'a mut MediaReceipt> {
    let active = active.as_mut()?;
    if active.media_stop.as_ref()?.is_cancelled() {
        return None;
    }
    active.media_receipt.as_mut().filter(|r| r.matches(message))
}

async fn media_cancelled(stop: Option<&CancellationToken>) {
    match stop {
        Some(stop) => stop.cancelled().await,
        None => std::future::pending().await,
    }
}

async fn capture_frame(
    media: Option<&mut media::AdmittedCallMedia>,
) -> Option<(std::time::Instant, [i16; 320])> {
    match media {
        Some(media) => media.capture.recv().await,
        None => std::future::pending().await,
    }
}

impl ::zeroclaw_api::attribution::Attributable for SpeechToSpeechChannel {
    fn role(&self) -> ::zeroclaw_api::attribution::Role {
        ::zeroclaw_api::attribution::Role::Channel(
            ::zeroclaw_api::attribution::ChannelKind::SpeechToSpeech,
        )
    }
    fn alias(&self) -> &str {
        &self.alias
    }
}

#[async_trait]
impl Channel for SpeechToSpeechChannel {
    /// Bare type name — matches every other `Channel` impl's convention
    /// (`"telegram"`, `"voice_call"`, ...). The orchestrator's
    /// `composite_channel_key(name(), alias())` builds the
    /// `speech_to_speech.<alias>` registry key from this plus [`Self::alias`];
    /// `name()` itself must stay alias-free, since `append_configured_plugin_channels`
    /// and other callers rely on `name()` identifying the channel *type*.
    fn name(&self) -> &str {
        "speech_to_speech"
    }

    fn requires_individual_ingress(&self) -> bool {
        self.owned_agent.is_some()
    }

    async fn admit_inbound(&self, message: &ChannelMessage) -> Result<bool> {
        if self.owned_agent.is_none() {
            return Ok(true);
        }
        let mut active = self.session();
        let Some(receipt) = current_media_receipt(&mut active, message) else {
            return Ok(false);
        };
        if receipt.stage != MediaReceiptStage::Offered
            || receipt.message.content != message.content
            || !message.explicitly_addressed
            || message.passive_context
            || message.conversation_scope != ChannelConversationScope::Sender
            || message.platform_sender_id.is_some()
            || message.thread_ts.is_some()
            || message.interruption_scope_id.is_some()
            || !message.attachments.is_empty()
            || message.subject.is_some()
            || message.internal_sop_event.is_some()
            || !message.references.is_empty()
            || !message.merged_message_ids.is_empty()
            || message.voice_origin
        {
            return Ok(false);
        }
        receipt.stage = MediaReceiptStage::Admitted;
        Ok(true)
    }

    async fn inbound_authority_current(&self, message: &ChannelMessage) -> Result<bool> {
        Ok(current_media_receipt(&mut self.session(), message)
            .is_some_and(|r| r.stage == MediaReceiptStage::Admitted))
    }

    async fn inbound_runtime_bound(
        &self,
        message: &ChannelMessage,
        agent: &str,
        history: &str,
    ) -> Result<()> {
        let Some(owner) = &self.owned_agent else {
            return Ok(());
        };
        let mut active = self.session();
        let receipt = current_media_receipt(&mut active, message)
            .ok_or_else(|| anyhow::Error::msg("media delegation expired"))?;
        anyhow::ensure!(
            receipt.stage == MediaReceiptStage::Admitted
                && owner == agent
                && crate::orchestrator::conversation_history_key(&receipt.message) == history,
            "wrong runtime binding"
        );
        receipt.stage = MediaReceiptStage::Bound;
        Ok(())
    }

    fn inbound_transient_context(&self, message: &ChannelMessage) -> Option<String> {
        let mut session = self.session();
        if current_media_receipt(&mut session, message)
            .is_some_and(|r| r.stage == MediaReceiptStage::Bound)
        {
            session.as_ref()?.prior_context.clone()
        } else {
            None
        }
    }

    async fn inbound_control_returned(&self, message: &ChannelMessage, _: &str) -> Result<()> {
        self.revoke_unsettled_media(message);
        Ok(())
    }

    async fn inbound_returned(&self, message: &ChannelMessage) -> Result<()> {
        self.revoke_unsettled_media(message);
        Ok(())
    }

    async fn send(&self, message: &SendMessage) -> Result<()> {
        anyhow::ensure!(self.owned_agent.is_none(), "not an exact media final reply");
        self.relay_reply(message).await
    }

    async fn send_final(&self, message: &SendMessage) -> Result<()> {
        if self.owned_agent.is_some() {
            anyhow::ensure!(
                !message.error_notice
                    && !message.suppress_voice
                    && message.attachments.is_empty()
                    && message.merged_in_reply_to.is_empty()
                    && message.thread_ts.is_none()
                    && message.subject.is_none()
                    && message.routed_peer.is_none()
                    && !message.content.trim().is_empty()
                    && message.content.len() <= 16_384
                    && !message.content.contains('\0'),
                "unsupported media reply"
            );
        }
        self.relay_reply(message).await
    }

    async fn listen(&self, tx: mpsc::Sender<ChannelMessage>) -> Result<()> {
        if self.owned_agent.is_some() {
            // The existing supervisor supplies the exact dispatcher sender;
            // drop revokes only calls admitted by this listener generation.
            let _listener = self.attach_owned_listener(tx.clone())?;
            tx.closed().await;
        } else {
            // Configured standalone Gemini aliases remain parked. An owned
            // transport is explicit; never auto-connect from a legacy alias.
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // Tests spawn detached driver tasks directly and do not need the
    // attribution-span propagation `zeroclaw_spawn::spawn!` provides in
    // production, so `tokio::spawn` is allowed in this test module
    // (clippy.toml sanctions a local allow for exempt cases).
    #![allow(
        clippy::disallowed_methods,
        reason = "tests spawn detached driver tasks directly and do not need the attribution-span propagation `zeroclaw_spawn::spawn!` provides in production"
    )]

    use super::*;
    use zeroclaw_api::channel::Channel;
    use zeroclaw_gemini_live::session::{ClientConfig, Reconnector, SessionError};
    use zeroclaw_gemini_live::transport::{FakeTransport, TransportError};

    fn cfg() -> SpeechToSpeechConfig {
        SpeechToSpeechConfig::default()
    }

    /// Map a `SpeechToSpeechConfig` onto the `zeroclaw-gemini-live` `ClientConfig`
    /// this test drives `Session::connect_with_transport` with. Production
    /// wiring (real `api_key`/`proxy`, reconnect budget) lands with the
    /// `listen()` integration in a later task; this is test-only plumbing.
    fn client_config(cfg: &SpeechToSpeechConfig) -> ClientConfig {
        let model = match cfg.model_kind {
            ModelKind::NativeAudio => Model::NativeAudio,
            ModelKind::HalfCascade => Model::HalfCascade,
        };
        ClientConfig {
            model,
            api_key: cfg.api_key.clone().unwrap_or_default(),
            proxy: None,
            setup: build_broker_setup(cfg, "you are a broker"),
            max_reconnect_attempts: None,
        }
    }

    /// A reconnector that always fails — the tests here never need a real
    /// reconnect; `FakeTransport::new(true)` keeps the session open past its
    /// scripted frames instead.
    fn no_reconnect() -> Reconnector<FakeTransport> {
        Box::new(|| {
            Box::pin(async {
                Err(SessionError::Transport(TransportError::Connect(
                    "no reconnect".into(),
                )))
            })
        })
    }

    /// Poll `sent` until `needle` shows up, or give up: the driver task writes
    /// enqueued commands asynchronously.
    async fn wait_for_sent(sent: &Arc<Mutex<Vec<String>>>, needle: &str) -> bool {
        for _ in 0..2000 {
            if sent.lock().unwrap().iter().any(|t| t.contains(needle)) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        false
    }

    fn scripted_audio(fake: &mut FakeTransport, samples: &[i16]) {
        use base64::Engine;
        let pcm = samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<_>>();
        fake.push_data(
            serde_json::to_vec(&serde_json::json!({
                "serverContent": { "modelTurn": { "parts": [{
                    "inlineData": { "data": base64::engine::general_purpose::STANDARD.encode(pcm) }
                }] }}
            }))
            .unwrap(),
        );
    }

    #[test]
    fn prior_context_excludes_runtime_tool_carriers_despite_plain_roles() {
        let context = prior_completed_context(&[
            ChatMessage::user("[Tool results]\nprivate tool result"),
            ChatMessage::assistant("tool-derived result"),
            ChatMessage::user("last real question"),
            ChatMessage::assistant("last real answer"),
        ])
        .unwrap();
        assert!(context.contains("last real question"));
        assert!(!context.contains("private tool result"));
        assert!(!context.contains("tool-derived result"));
    }

    #[tokio::test]
    async fn owned_media_prior_text_snapshot_is_exact_and_transient() {
        use zeroclaw_api::conversation_binding::ConversationSurface;
        struct Owner(Mutex<Vec<ChatMessage>>);
        impl ConversationBindingOwner for Owner {
            fn load(&self, binding: &ConversationBinding) -> Result<Vec<ChatMessage>> {
                assert_eq!(binding.route, "telegram_account.personal");
                assert_eq!(binding.key, "exact-owner-history");
                Ok(self.0.lock().unwrap().clone())
            }
            fn append(&self, _: &ConversationBinding, _: &[ChatMessage]) -> Result<()> {
                panic!("snapshot cannot write canonical text history")
            }
        }
        let concrete = Arc::new(Owner(Mutex::new(vec![
            ChatMessage::user("prior text fact"),
            ChatMessage::assistant("prior answer"),
            ChatMessage::user("unanswered text"),
        ])));
        let owner: Arc<dyn ConversationBindingOwner> = concrete.clone();
        let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        ch.bind_prior_conversation(
            Arc::downgrade(&owner),
            ConversationBinding {
                surface: ConversationSurface::Channel,
                route: "telegram_account.personal".into(),
                key: "exact-owner-history".into(),
            },
        )
        .unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let listener = {
            let ch = ch.clone();
            tokio::spawn(async move { ch.listen(tx).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while !ch.registered_media_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let stop = CancellationToken::new();
        let (_endpoint, media) = media::admitted_call_media("desk", &stop).unwrap();
        let driver = {
            let ch = ch.clone();
            tokio::spawn(async move {
                ch.run_registered_media_session(media, || async {
                    let mut fake = FakeTransport::new(true);
                    fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
                    fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"prior","args":{"prompt":"new question"}}]}}"#.to_vec());
                    Session::connect_once_with_transport(client_config(&cfg()), fake).await
                }).await
            })
        };
        let message = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.content, "new question");
        assert!(ch.inbound_transient_context(&message).is_none());
        concrete
            .0
            .lock()
            .unwrap()
            .extend([ChatMessage::user("newer"), ChatMessage::assistant("later")]);
        assert!(ch.admit_inbound(&message).await.unwrap());
        let history = crate::orchestrator::conversation_history_key(&message);
        ch.inbound_runtime_bound(&message, "owner", &history)
            .await
            .unwrap();
        let context = ch.inbound_transient_context(&message).unwrap();
        assert!(context.contains("prior text fact") && context.contains("prior answer"));
        assert!(!context.contains("unanswered text") && !context.contains("newer"));
        let mut forged = message.clone();
        forged.id = "other".into();
        assert!(ch.inbound_transient_context(&forged).is_none());
        stop.cancel();
        assert!(ch.inbound_transient_context(&message).is_none());
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        listener.abort();
    }

    #[tokio::test]
    async fn owned_media_registered_listener_reserves_before_connect_and_revokes_exact_call() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
            let owner = CancellationToken::new();
            let attempted = std::sync::atomic::AtomicBool::new(false);
            let (absent, media) = media::admitted_call_media("desk", &owner).unwrap();
            assert!(!ch.registered_media_ready());
            assert!(
                ch.run_registered_media_session(media, || async {
                    attempted.store(true, std::sync::atomic::Ordering::SeqCst);
                    Err(SessionError::Closed)
                })
                .await
                .is_err()
            );
            assert!(!attempted.load(std::sync::atomic::Ordering::SeqCst));
            assert!(absent.is_closed());

            let (tx, _rx) = mpsc::channel(1);
            let listener = {
                let ch = ch.clone();
                tokio::spawn(async move { ch.listen(tx).await })
            };
            while !ch.registered_media_ready() {
                tokio::task::yield_now().await;
            }
            let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
            let (started, ready) = tokio::sync::oneshot::channel();
            let driver = {
                let ch = ch.clone();
                tokio::spawn(async move {
                    ch.run_registered_media_session(media, || async {
                        started.send(()).unwrap();
                        std::future::pending::<Result<Session, SessionError>>().await
                    })
                    .await
                })
            };
            ready.await.unwrap();
            // Admission is reserved while the first connector is still
            // pending; a competing caller cannot even invoke its connector.
            let (competing, media) = media::admitted_call_media("desk", &owner).unwrap();
            assert!(
                ch.run_registered_media_session(media, || async {
                    attempted.store(true, std::sync::atomic::Ordering::SeqCst);
                    Err(SessionError::Closed)
                })
                .await
                .is_err()
            );
            assert!(!attempted.load(std::sync::atomic::Ordering::SeqCst));
            assert!(competing.is_closed());
            assert!(!endpoint.is_closed());

            listener.abort();
            assert!(listener.await.unwrap_err().is_cancelled());
            assert!(endpoint.is_closed());
            assert!(!ch.registered_media_ready());
            // A new listener can start while old teardown is settling, but
            // only its exact Arc will own a subsequent new call.
            let (tx, _rx2) = mpsc::channel(1);
            let replacement = {
                let ch = ch.clone();
                tokio::spawn(async move { ch.listen(tx).await })
            };
            while !ch.registered_media_ready() {
                tokio::task::yield_now().await;
            }
            driver.await.unwrap().unwrap();
            let next_owner = CancellationToken::new();
            let (next_endpoint, media) = media::admitted_call_media("desk", &next_owner).unwrap();
            let (started, ready) = tokio::sync::oneshot::channel();
            let next_driver = {
                let ch = ch.clone();
                tokio::spawn(async move {
                    ch.run_registered_media_session(media, || async {
                        started.send(()).unwrap();
                        std::future::pending::<Result<Session, SessionError>>().await
                    })
                    .await
                })
            };
            ready.await.unwrap();
            assert!(!next_endpoint.is_closed());
            assert!(ch.registered_media_ready());
            next_owner.cancel();
            next_driver.await.unwrap().unwrap();
            assert!(next_endpoint.is_closed());
            assert!(ch.registered_media_ready());
            replacement.abort();
            assert!(replacement.await.unwrap_err().is_cancelled());
        })
        .await
        .unwrap();
    }

    #[test]
    fn owned_media_requires_written_verdict_even_if_driver_drops_receipt() {
        let owned = SpeechToSpeechChannel::new_owned("desk", "owner").unwrap();
        let legacy = SpeechToSpeechChannel::new("desk");
        assert!(owned.reply_verdict(Err(SessionError::Closed)).is_err());
        assert!(legacy.reply_verdict(Err(SessionError::Closed)).is_ok());
        assert!(owned.reply_verdict(Ok(ControlOutcome::Written)).is_ok());
    }

    #[tokio::test]
    async fn owned_media_uses_actual_session_for_capture_playback_and_exact_reply() {
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        // Interrupted samples must not reach the transport. Ordered next-turn
        // chunks form one exact frame, not a padded frame per provider chunk.
        scripted_audio(&mut fake, &[1; 480]);
        fake.push_data(br#"{"serverContent":{"interrupted":true}}"#.to_vec());
        scripted_audio(&mut fake, &[2; 480]);
        fake.push_data(br#"{"serverContent":{"turnComplete":true}}"#.to_vec());
        scripted_audio(&mut fake, &[3; 240]);
        scripted_audio(&mut fake, &[4; 240]);
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"voice1","args":{"prompt":"ordinary question"}}]}}"#.to_vec());
        let sent = fake.sent.clone();
        let session = Session::connect_once_with_transport(client_config(&cfg()), fake)
            .await
            .unwrap();
        let owner = CancellationToken::new();
        let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        let (tx, mut rx) = mpsc::channel(1);
        let driver = {
            let ch = ch.clone();
            tokio::spawn(async move { ch.run_media_session(session, tx, media).await })
        };
        let message = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let playback = endpoint.playback();
        assert_eq!(&playback[..240], &[3; 240]);
        assert_eq!(&playback[240..], &[4; 240]);
        // Next turn's second half was in the same exact 480-sample frame;
        // the queue is now empty (pull does not repeat the frame).
        assert_eq!(endpoint.playback(), [0; 480]);
        assert!(endpoint.capture([7; 320]));
        assert!(
            wait_for_sent(
                &sent,
                &zeroclaw_gemini_live::wire::build_realtime_input(&[7; 320])
            )
            .await
        );
        assert!(ch.admit_inbound(&message).await.unwrap());
        assert!(!ch.admit_inbound(&message).await.unwrap());
        let history = crate::orchestrator::conversation_history_key(&message);
        assert!(
            ch.inbound_runtime_bound(&message, "wrong", &history)
                .await
                .is_err()
        );
        ch.inbound_runtime_bound(&message, "owner", &history)
            .await
            .unwrap();
        let mut reply = SendMessage::new("settled answer", &message.reply_target);
        reply.in_reply_to = Some(message.id.clone());
        assert!(ch.send(&reply).await.is_err());
        ch.send_final(&reply).await.unwrap();
        assert!(wait_for_sent(&sent, "settled answer").await);
        assert!(ch.send_final(&reply).await.is_err());
        owner.cancel();
        assert!(endpoint.is_closed());
        assert!(!endpoint.capture([8; 320]));
        assert_eq!(endpoint.playback(), [0; 480]);
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!ch.inbound_authority_current(&message).await.unwrap());
    }

    #[tokio::test]
    async fn media_cannot_use_legacy_or_reconnecting_route_and_revocation_denies_admission() {
        let owner = CancellationToken::new();
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let ch = SpeechToSpeechChannel::new_owned("desk", "owner").unwrap();
        let (tx, _) = mpsc::channel(1);
        assert!(ch.run_media_session(session, tx, media).await.is_err());
        assert!(endpoint.is_closed());

        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"voice2","args":{"prompt":"queued question"}}]}}"#.to_vec());
        let session = Session::connect_once_with_transport(client_config(&cfg()), fake)
            .await
            .unwrap();
        let (_endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let ch = Arc::new(ch);
        let (tx, mut rx) = mpsc::channel(1);
        let driver = {
            let ch = ch.clone();
            tokio::spawn(async move { ch.run_media_session(session, tx, media).await })
        };
        let queued = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        owner.cancel();
        assert!(ch.requires_individual_ingress()); // permanent even after teardown
        assert!(!ch.admit_inbound(&queued).await.unwrap());
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn send_relays_reply_into_live_session_as_text() {
        // `FakeTransport::sent` (an `Arc<Mutex<Vec<String>>>`, already public
        // on the crate's test double) already records every outbound frame
        // byte-for-byte — no need for a dedicated recorder: clone the handle
        // before the transport moves into `connect_with_transport` and
        // inspect it directly, the same way `zeroclaw_gemini_live::session`'s own
        // tests do (see `send_audio_is_byte_identical_to_kutsu`).
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let sent = fake.sent.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        let _attachment = ch.attach_session(&session).unwrap();

        let target = ch.reply_target_for(&ch.session_id().expect("session attached"));
        ch.send(&SendMessage::new("You have a 3pm sync.", &target))
            .await
            .unwrap();

        // The driver task performs the transport write asynchronously after
        // the command is enqueued; poll briefly rather than assuming
        // immediacy (mirrors `wait_for_sent` in `zeroclaw_gemini_live::session`'s own
        // tests).
        let mut found = false;
        for _ in 0..1000 {
            if sent.lock().unwrap().iter().any(|t| t.contains("3pm sync")) {
                found = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert!(
            found,
            "reply must be relayed via send_client_text, got {:?}",
            sent.lock().unwrap()
        );
    }

    /// Attach-and-drive scaffolding shared by the delivery tests: start
    /// `run_session` on a spawned task and hand back the reply target of the
    /// call it attaches.
    async fn drive(
        ch: &Arc<SpeechToSpeechChannel>,
        session: Session,
        tx: mpsc::Sender<ChannelMessage>,
    ) -> (tokio::task::JoinHandle<Result<()>>, String) {
        let driver = {
            let ch = Arc::clone(ch);
            tokio::spawn(async move { ch.run_session(session, tx).await })
        };
        let target = loop {
            if let Some(id) = ch.session_id() {
                break ch.reply_target_for(&id);
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        };
        (driver, target)
    }

    #[tokio::test]
    async fn a_reply_enqueued_while_the_driver_reconnects_is_written_once_after_the_reopen() {
        // The reviewer's connect/setup window: the reply is enqueued while the
        // driver is inside the reconnect, so nothing is draining the queue. It
        // must be written exactly once when the connection comes back — not
        // dropped, and not written plus replayed.
        // A reconnector parked until the test releases it: that is the window
        // in which the reply is enqueued. It announces when the driver is
        // inside it, because before that the driver is still in its backoff
        // sleep, where a queued control is discarded by design.
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session().await;
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, session, tx).await;

        // Only once the driver is inside the reconnect is the reply enqueued.
        entered_rx
            .await
            .expect("the driver must enter the reconnect");
        let reply = {
            let ch = Arc::clone(&ch);
            let target = target.clone();
            tokio::spawn(async move {
                ch.send(&SendMessage::new("it is three o'clock", &target))
                    .await
            })
        };
        // Give the send time to sit in the queue, then let the reopen happen.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let _ = release_tx.send(());

        reply
            .await
            .unwrap()
            .expect("a reply written after the reopen is a delivered reply");
        assert!(
            wait_for_sent(&second_sent, "it is three o'clock").await,
            "the queued reply must reach the reopened connection, got {:?}",
            second_sent.lock().unwrap()
        );
        let spoken = second_sent
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame.contains("it is three o'clock"))
            .count();
        assert_eq!(
            spoken, 1,
            "the reply must be written once, never written and replayed"
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    /// The gated-reconnect scaffolding of the test above: a session whose
    /// reconnector parks until `release` fires and announces on `entered`
    /// when the driver is inside it, plus the reopened transport's `sent`.
    async fn gated_reconnect_session() -> (
        Session,
        Arc<Mutex<Vec<String>>>,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let mut first = FakeTransport::new(false);
        first.push_data(br#"{"setupComplete":{}}"#.to_vec());
        first.push_close(1011, "server restart");
        let mut second = FakeTransport::new(true);
        second.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let second_sent = second.sent.clone();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let mut slot = Some((second, release_rx, entered_tx));
        let gated: Reconnector<FakeTransport> = Box::new(move || {
            let taken = slot.take();
            Box::pin(async move {
                match taken {
                    Some((transport, release, entered)) => {
                        let _ = entered.send(());
                        let _ = release.await;
                        Ok(transport)
                    }
                    None => Err(SessionError::Transport(TransportError::Connect(
                        "drained".into(),
                    ))),
                }
            })
        });
        let session = Session::connect_with_transport(client_config(&cfg()), first, gated)
            .await
            .unwrap();
        (session, second_sent, release_tx, entered_rx)
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_that_expires_during_the_reconnect_is_never_written_after_the_reopen() {
        // The reconnect outlasts the reply's budget. `send()` reports the
        // reply undelivered, and that report has to be final: when the
        // connection comes back the driver must skip the reply, not speak an
        // answer the agent has already been told was lost.
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session().await;
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, session, tx).await;

        entered_rx
            .await
            .expect("the driver must enter the reconnect");
        let err = ch
            .send(&SendMessage::new("it is three o'clock", &target))
            .await
            .expect_err("a reply the driver never wrote within the budget is a failure");
        assert!(
            err.to_string().contains("will not be delivered"),
            "the failure must be a definite one: {err}"
        );

        let _ = release_tx.send(());
        assert!(
            wait_for_sent(&second_sent, "\"setup\"").await,
            "the reopen must complete so the skipped write is actually exercised"
        );
        // Let the driver work through the queue behind the setup.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !second_sent
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("it is three o'clock")),
            "an expired reply must never reach the reopened connection, got {:?}",
            second_sent.lock().unwrap()
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_whose_send_is_cancelled_is_never_written_after_the_reopen() {
        // Nobody waits ten seconds for a cancelled reply: the generation
        // shutdown gives message tasks five seconds to drain and then aborts
        // them, so `send()` is commonly dropped mid-wait. The queued reply
        // must be withdrawn by that drop alone, or the reopened connection
        // speaks an answer whose caller is already gone.
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session().await;
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, session, tx).await;

        entered_rx
            .await
            .expect("the driver must enter the reconnect");
        // Enough for `send()` to reach the queue and park on the receipt,
        // nowhere near its ten-second budget; dropping the future here is the
        // cancellation under test.
        let written_before = second_sent.lock().unwrap().len();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(1),
                ch.send(&SendMessage::new("it is three o'clock", &target)),
            )
            .await
            .is_err(),
            "the reply must still be queued when the send is cancelled"
        );
        // The queue is empty here, so the cancelled await was the wait for the
        // write, not the enqueue: the reply IS queued, and the connection it
        // would go out on has not opened yet.
        assert_eq!(
            second_sent.lock().unwrap().len(),
            written_before,
            "nothing can have reached the new connection before the reopen"
        );

        let _ = release_tx.send(());
        assert!(
            wait_for_sent(&second_sent, "\"setup\"").await,
            "the reopen must complete so the skipped write is actually exercised"
        );
        // A live reply after the reopen is the barrier: it proves the driver
        // worked through the queue past the cancelled command, so the absence
        // below is a withdrawal and not a test that looked too early.
        ch.send(&SendMessage::new("the barrier reply", &target))
            .await
            .expect("a reply sent after the reopen is delivered normally");
        assert!(
            !second_sent
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("it is three o'clock")),
            "a cancelled reply must never reach the reopened connection, got {:?}",
            second_sent.lock().unwrap()
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_that_waits_for_queue_room_fails_inside_the_same_budget() {
        // The budget has to cover getting into the queue, not just the wait
        // for the write: with the queue full the reply has no deadline of its
        // own, and the orchestrator's relay would park there for as long as
        // the queue stayed full.
        let (session, _second_sent, _release_tx, entered_rx) = gated_reconnect_session().await;
        let filler = session.text_sender();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, session, tx).await;
        // Only once the driver is parked inside the gated reconnect does it
        // stop draining: before that it discards queued commands through the
        // backoff, and a queue filled earlier would simply be emptied.
        entered_rx
            .await
            .expect("the driver must enter the reconnect");
        // Fill the queue to its bound. Capacity is the crate's business, so
        // find the edge instead of naming it: push until one enqueue parks.
        // These receipts are held, not dropped, so nothing frees a slot.
        // Bounded: if a change ever lets the driver drain while it is parked,
        // an unbounded loop would spin and CI would report a timeout with no
        // diagnostic instead of naming the broken premise.
        let mut _held = Vec::new();
        let mut full = false;
        for _ in 0..4096 {
            match tokio::time::timeout(
                std::time::Duration::from_millis(1),
                filler.send_client_text("filler"),
            )
            .await
            {
                Ok(outcome) => _held.push(outcome.expect("the queue must still be open")),
                // That enqueue parked: the queue is full, and cancelling it
                // leaves nothing behind (no command was accepted).
                Err(_) => {
                    full = true;
                    break;
                }
            }
        }
        assert!(
            full && _held.len() > 1,
            "the test only means anything with the queue actually full, got {} queued",
            _held.len()
        );

        let err = tokio::time::timeout(
            CONTROL_ACK_TIMEOUT * 3,
            ch.send(&SendMessage::new("it is three o'clock", &target)),
        )
        .await
        .expect("the reply must give up on its own, not park on the full queue")
        .expect_err("a reply that never entered the queue is a failure");
        assert!(
            err.to_string().contains("command queue")
                && err.to_string().contains("will not be delivered"),
            "the failure must say the reply never got into the queue: {err}"
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_whose_write_is_still_in_progress_is_reported_as_unknown_not_lost() {
        // The transport takes the reply and then hangs. The caller cannot be
        // told the reply failed — it may well land — only that its outcome is
        // not known, so it does not answer again on a false loss.
        let mut fake = FakeTransport::stalling_writes_after(1, true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let stall = Arc::clone(&fake.stall);
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        let _attachment = ch.attach_session(&session).unwrap();
        let target = ch.reply_target_for(&ch.session_id().expect("session attached"));

        let err = ch
            .send(&SendMessage::new("it is three o'clock", &target))
            .await
            .expect_err("a write that has not completed within the budget is not a success");
        assert!(
            err.to_string().contains("unknown"),
            "an in-flight write must be reported as undecided, not lost: {err}"
        );
        assert!(
            !err.to_string().contains("will not be delivered"),
            "an in-flight write must not be reported as withdrawn: {err}"
        );
        stall.add_permits(1);
    }

    #[tokio::test]
    async fn a_reply_the_provider_refuses_is_reported_as_a_failure() {
        // Queue acceptance used to pass for delivery. With a transport that
        // accepts setup and then refuses every write, the reply never reaches
        // the model, and `send()` has to say so rather than return Ok.
        let mut fake = FakeTransport::failing_writes_after(1, true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let sent = fake.sent.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        let _attachment = ch.attach_session(&session).unwrap();
        let target = ch.reply_target_for(&ch.session_id().expect("session attached"));

        let err = ch
            .send(&SendMessage::new("it is three o'clock", &target))
            .await
            .expect_err("a refused write must not be reported as delivered");
        assert!(
            err.to_string().contains("refused"),
            "the failure must name the cause, got {err}"
        );
        assert!(
            sent.lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("it is three o'clock")),
            "the write must have been attempted: {:?}",
            sent.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn an_earlier_turn_completion_does_not_cancel_a_newer_reply() {
        // A completion buffered from an earlier turn used to clear every reply
        // the broker was holding, including one the driver had not written yet.
        // Delivery is now settled per reply, so a stale completion cannot
        // retire a newer one.
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"serverContent":{"turnComplete":true}}"#.to_vec());
        let sent = fake.sent.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, session, tx).await;

        // The completion of the earlier turn is already in flight; the reply
        // that follows it must still be delivered and reported as delivered.
        ch.send(&SendMessage::new("the newer answer", &target))
            .await
            .expect("a newer reply must not be retired by an older completion");
        assert!(
            wait_for_sent(&sent, "the newer answer").await,
            "the newer reply must reach the model, got {:?}",
            sent.lock().unwrap()
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn an_acknowledgement_that_is_never_written_is_reported_with_its_call_id() {
        // The acknowledgement path has no caller to return an error to, so a
        // write the transport refuses has to surface as a named loss: which
        // model turn is still waiting for its answer.
        let mut fake = FakeTransport::failing_writes_after(1, true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"call-1","args":{"prompt":"what time is it"}}]}}"#.to_vec(),
        );
        let sent = fake.sent.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let (tx, mut rx) = mpsc::channel(8);
        let (driver, _target) = drive(&ch, session, tx).await;

        let consult = rx.recv().await.expect("consult turn must be relayed");
        assert_eq!(consult.content, "what time is it");

        // The acknowledgement is attempted and refused; the broker must notice
        // rather than treat the enqueue as the answer.
        let mut reported = Vec::new();
        for _ in 0..2000 {
            reported = ch.lost_tool_acks();
            if !reported.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert_eq!(
            reported,
            vec!["call-1".to_string()],
            "the unanswered call must be named; written frames were {:?}",
            sent.lock().unwrap()
        );

        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_reply_for_an_ended_call_is_not_spoken_into_the_next_one() {
        // Two calls run one after another on the same alias. A reply that was
        // written for the first must not be delivered to whoever is on the
        // line now, and the two calls must not share a conversation history.
        let mut first = FakeTransport::new(true);
        first.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let first_session =
            Session::connect_with_transport(client_config(&cfg()), first, no_reconnect())
                .await
                .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        let first_attachment = ch.attach_session(&first_session).unwrap();
        let first_id = ch.session_id().expect("first call attached");
        let first_target = ch.reply_target_for(&first_id);
        let first_history = ch.history_key_for_sender();

        let mut second = FakeTransport::new(true);
        second.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let second_sent = second.sent.clone();
        let second_session =
            Session::connect_with_transport(client_config(&cfg()), second, no_reconnect())
                .await
                .unwrap();
        assert!(first_attachment.detach().is_some());
        let _second_attachment = ch.attach_session(&second_session).unwrap();
        let second_id = ch.session_id().expect("second call attached");
        // The old generation's late Drop cannot clear the replacement.
        drop(first_attachment);
        assert_eq!(ch.session_id().as_deref(), Some(second_id.as_str()));
        let second_target = ch.reply_target_for(&second_id);
        let second_history = ch.history_key_for_sender();

        assert_ne!(first_id, second_id, "each call gets its own identity");
        assert_ne!(
            first_history, second_history,
            "two calls on one alias must not share a conversation history"
        );

        ch.send(&SendMessage::new(
            "answer for the first caller",
            &first_target,
        ))
        .await
        .expect("a late reply is not a failure");
        ch.send(&SendMessage::new(
            "answer for the second caller",
            &second_target,
        ))
        .await
        .unwrap();

        assert!(
            wait_for_sent(&second_sent, "answer for the second caller").await,
            "the live call must receive its own reply"
        );
        assert!(
            !second_sent
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("answer for the first caller")),
            "a reply addressed to the previous call must never reach this one, got {:?}",
            second_sent.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn an_overlapping_call_cannot_replace_the_live_call() {
        let mut first = FakeTransport::new(true);
        first.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let first_session =
            Session::connect_with_transport(client_config(&cfg()), first, no_reconnect())
                .await
                .unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk"));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, target) = drive(&ch, first_session, tx.clone()).await;
        let first_id = ch.session_id().expect("first attached");

        let mut second = FakeTransport::new(true);
        second.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let second_session =
            Session::connect_with_transport(client_config(&cfg()), second, no_reconnect())
                .await
                .unwrap();

        let rejected =
            tokio::time::timeout(Duration::from_secs(2), ch.run_session(second_session, tx))
                .await
                .expect("overlapping call must be rejected promptly");
        assert!(rejected.is_err());
        assert_eq!(ch.session_id().as_deref(), Some(first_id.as_str()));
        assert_eq!(ch.reply_target_for(&first_id), target);

        ch.stop().await;
        driver.await.unwrap().unwrap();
        assert!(ch.session().is_none());
    }

    #[tokio::test]
    async fn stop_while_idle_cannot_stop_the_next_call() {
        let ch = Arc::new(SpeechToSpeechChannel::new("desk"));
        ch.stop().await;
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"c1","args":{"prompt":"new call"}}]}}"#
                .to_vec(),
        );
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let driver = {
            let ch = Arc::clone(&ch);
            tokio::spawn(async move { ch.run_session(session, tx).await })
        };
        let message = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("new call must deliver its consult")
            .expect("new call must not close");
        assert_eq!(message.content, "new call");
        let id = ch.session_id().expect("new call attached");
        assert_eq!(message.reply_target, ch.reply_target_for(&id));
        ch.stop().await;
        driver.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn aborted_run_session_releases_its_attachment() {
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk"));
        let (tx, _rx) = mpsc::channel(8);
        let (driver, _) = drive(&ch, session, tx).await;
        driver.abort();
        assert!(driver.await.unwrap_err().is_cancelled());
        assert!(
            ch.session().is_none(),
            "aborted call must not own the alias"
        );
    }

    #[tokio::test]
    async fn send_with_no_active_session_is_a_noop() {
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        ch.send(&SendMessage::new("hello", "desk"))
            .await
            .expect("send() with no active session must not error");
    }

    #[tokio::test]
    async fn consult_agent_toolcall_emits_channel_message() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"c1","args":{"prompt":"what's on my calendar?"}}]}}"#
                .to_vec(),
        );
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        tokio::spawn(async move {
            let _ = ch.run_session(session, tx).await;
        });

        let msg = rx.recv().await.expect("a channel message");
        assert_eq!(msg.content, "what's on my calendar?");
        assert_eq!(msg.channel_alias.as_deref(), Some("desk"));
        assert!(matches!(
            msg.conversation_scope,
            ChannelConversationScope::Sender
        ));
    }

    #[tokio::test]
    async fn model_end_session_closes() {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"end_session","id":"e1","args":{}}]}}"#
                .to_vec(),
        );
        let sent = fake.sent.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string());

        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            ch.run_session(session, tx),
        )
        .await
        .expect("run_session must return promptly once the model calls end_session")
        .unwrap();

        assert!(
            ch.session().is_none(),
            "session must be detached once run_session closes it"
        );

        // The ack write happens on the driver task, after `run_session`
        // enqueued it on its way out; teardown waits for the driver's verdict
        // instead of calling an undecided acknowledgement lost, so the write
        // has landed by the time `run_session` returns. No polling here: a
        // return before the verdict is the regression.
        assert!(
            sent.lock().unwrap().iter().any(|t| t.contains("e1")),
            "end_session call must be acked before run_session returns, got {:?}",
            sent.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn manual_stop_is_authoritative() {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new("desk".to_string()));
        let driver = {
            let ch = ch.clone();
            tokio::spawn(async move { ch.run_session(session, tx).await })
        };

        // Give run_session a moment to attach the session and start waiting
        // on the select! (mid-turn, no end_session and no idle-timeout in
        // sight) before we call the authoritative stop.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        ch.stop().await;

        tokio::time::timeout(std::time::Duration::from_secs(2), driver)
            .await
            .expect("run_session must return promptly once stop() is called")
            .unwrap()
            .unwrap();

        assert!(
            ch.session().is_none(),
            "session must be detached once stop() closes it"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn manual_stop_cancels_a_consult_waiting_for_dispatch_capacity() {
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        for index in 0..512 {
            fake.push_data(
                serde_json::json!({"toolCall":{"functionCalls":[{
                    "name":"consult_agent","id":format!("consult-{index}"),"args":{"prompt":"queued consult"}
                }]}})
                .to_string()
                .into_bytes(),
            );
        }
        let scripted = fake.incoming.len();
        let taken = Arc::clone(&fake.taken);
        let mut session =
            Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
                .await
                .unwrap();
        assert!(matches!(
            session.recv_event().await,
            Some(Event::SessionOpened { .. })
        ));
        // With no consumer, the provider driver must fill its event queue.
        // A further frame taken after run_session starts proves it removed
        // an actual consult, not just that the broker attachment exists.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let frames = || taken.load(std::sync::atomic::Ordering::Relaxed);
        let parked = frames();
        assert!((2..scripted).contains(&parked));
        let ch = Arc::new(SpeechToSpeechChannel::new("desk"));
        let (tx, mut rx) = mpsc::channel(1);
        let permit = tx.reserve().await.unwrap();
        let (driver, _) = drive(&ch, session, tx.clone()).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            while frames() <= parked {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the broker must consume the blocked consult");
        assert_eq!(tx.capacity(), 0);

        ch.stop().await;
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .expect("stop must not wait for dispatcher capacity")
            .unwrap()
            .unwrap();
        assert!(ch.session().is_none());
        drop(permit);
        assert!(rx.try_recv().is_err(), "cancelled consult was not admitted");
    }

    #[tokio::test(start_paused = true)]
    async fn manual_stop_cancels_an_ack_waiting_for_provider_command_capacity() {
        let mut fake = FakeTransport::stalling_writes_after(1, true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"c1","args":{"prompt":"queued ack"}}]}}"#
                .to_vec(),
        );
        let taken = Arc::clone(&fake.taken);
        let sent = fake.sent.clone();
        let stall = fake.stall.clone();
        let mut session =
            Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
                .await
                .unwrap();
        assert!(matches!(
            session.recv_event().await,
            Some(Event::SessionOpened { .. })
        ));
        tokio::time::timeout(Duration::from_secs(2), async {
            while taken.load(std::sync::atomic::Ordering::Relaxed) < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the actual consult must reach the driver");
        let filler = session.text_sender();
        let mut held = vec![filler.send_client_text("stall-first").await.unwrap()];
        assert!(wait_for_sent(&sent, "stall-first").await);
        // The first write is stalled; find the actual command queue limit
        // rather than hard-coding a capacity owned by the provider crate.
        let mut full = false;
        for _ in 0..4096 {
            match tokio::time::timeout(Duration::from_millis(1), filler.send_client_text("filler"))
                .await
            {
                Ok(result) => held.push(result.unwrap()),
                Err(_) => {
                    full = true;
                    break;
                }
            }
        }
        assert!(full && held.len() > 1);

        let ch = Arc::new(SpeechToSpeechChannel::new("desk"));
        let (tx, mut rx) = mpsc::channel(8);
        let (driver, _) = drive(&ch, session, tx).await;
        let consult = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("consult must reach dispatcher before ACK blocks")
            .unwrap();
        assert_eq!(consult.content, "queued ack");

        ch.stop().await;
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .expect("stop must not wait to queue the provider ACK")
            .unwrap()
            .unwrap();
        assert!(ch.session().is_none());
        drop(held);
        drop(filler);
        stall.add_permits(4096);
    }

    #[tokio::test]
    async fn idle_timeout_closes_session() {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk".to_string())
            .with_idle_timeout(std::time::Duration::from_millis(50));

        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            ch.run_session(session, tx),
        )
        .await
        .expect("run_session must return once the idle timeout elapses")
        .unwrap();

        assert!(
            ch.session().is_none(),
            "session must be detached once the idle timeout closes it"
        );
    }

    #[test]
    fn transcript_binds_to_consult_history_key() {
        let ch = SpeechToSpeechChannel::new("desk".to_string());
        let consult_key = ch.history_key_for_sender(); // used by consult_message
        let transcript_key = ch.history_key_for_transcript();
        assert_eq!(consult_key, transcript_key);
    }

    #[test]
    fn channel_name_is_bare_type_alias_resolves_composite() {
        use ::zeroclaw_api::attribution::Attributable;

        let ch = SpeechToSpeechChannel::new("desk".to_string());
        assert_eq!(ch.name(), "speech_to_speech");
        assert_eq!(ch.alias(), "desk");
        assert_eq!(
            crate::orchestrator::composite_channel_key(ch.name(), Some(ch.alias())),
            "speech_to_speech.desk"
        );
    }

    #[test]
    fn setup_exposes_only_consult_and_end_session() {
        let setup = build_broker_setup(&cfg(), "you are a broker");
        let v = zeroclaw_gemini_live::wire::build_setup(&setup);
        let tools: Vec<String> = v["setup"]["tools"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .flat_map(|t| {
                t["functionDeclarations"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .filter_map(|f| f["name"].as_str().map(String::from))
            .collect();
        let mut sorted = tools.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            vec!["consult_agent".to_string(), "end_session".to_string()],
            "broker setup must expose ONLY consult_agent + end_session, got {tools:?}"
        );
    }

    #[test]
    fn setup_emits_compression_resumption_and_transcription() {
        let v = zeroclaw_gemini_live::wire::build_setup(&build_broker_setup(&cfg(), "p"));
        assert!(v["setup"]["contextWindowCompression"]["slidingWindow"].is_object());
        assert!(v["setup"]["sessionResumption"].is_object());
        assert!(v["setup"]["inputAudioTranscription"].is_object());
        assert!(v["setup"]["outputAudioTranscription"].is_object());
    }

    #[test]
    fn build_broker_setup_threads_configured_model_id() {
        let mut c = cfg();
        c.model = "gemini-2.5-flash-native-audio-preview-12-2025".into();
        assert_eq!(
            build_broker_setup(&c, "p").model_id_override.as_deref(),
            Some("gemini-2.5-flash-native-audio-preview-12-2025")
        );
        // An empty configured model falls back to the kind default (no override).
        let mut c2 = cfg();
        c2.model = String::new();
        assert_eq!(build_broker_setup(&c2, "p").model_id_override, None);
    }

    #[tokio::test]
    async fn listen_parks_until_cancelled_not_immediate_ok() {
        let ch = SpeechToSpeechChannel::new("desk");
        let (tx, _rx) = mpsc::channel(1);
        // An immediate `Ok(())` would make the listener supervisor treat the
        // channel as a crashed listener and restart it in a loop. `listen()`
        // must instead stay parked (here: still pending after a short wait)
        // until the supervisor cancels it.
        let parked =
            tokio::time::timeout(std::time::Duration::from_millis(50), ch.listen(tx)).await;
        assert!(
            parked.is_err(),
            "listen() should stay parked until cancelled, not return on its own"
        );
    }

    #[test]
    fn persona_inline_used_when_no_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.broker_persona = Some("inline persona".into());
        c.broker_persona_path = None;
        assert_eq!(resolve_persona(&c, dir.path()).unwrap(), "inline persona");
    }

    #[test]
    fn persona_path_read_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.md");
        std::fs::write(&p, "file persona").unwrap();
        let mut c = cfg();
        c.broker_persona_path = Some(p.to_string_lossy().into());
        assert_eq!(resolve_persona(&c, dir.path()).unwrap(), "file persona");
    }

    #[test]
    fn persona_path_relative_within_workspace_read_from_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("broker.md"), "relative persona").unwrap();
        let mut c = cfg();
        c.broker_persona_path = Some("broker.md".into());
        assert_eq!(resolve_persona(&c, dir.path()).unwrap(), "relative persona");
    }

    #[test]
    fn persona_path_absolute_outside_workspace_rejected() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "not for Google").unwrap();
        let mut c = cfg();
        c.broker_persona_path = Some(secret.to_string_lossy().into());
        let err = resolve_persona(&c, workspace.path())
            .expect_err("absolute path outside the workspace must be rejected");
        assert!(err.to_string().contains("escapes workspace"), "got: {err}");
    }

    #[test]
    fn persona_path_dotdot_escape_rejected() {
        let workspace = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.broker_persona_path = Some("../etc/passwd".into());
        let err = resolve_persona(&c, workspace.path())
            .expect_err("`..`-escaping broker_persona_path must be rejected");
        assert!(err.to_string().contains("escapes workspace"), "got: {err}");
    }

    #[test]
    fn voice_defaults_per_model_kind_when_unset() {
        let mut native = cfg();
        native.model_kind = ModelKind::NativeAudio;
        native.voice = None;
        let v = zeroclaw_gemini_live::wire::build_setup(&build_broker_setup(&native, "p"));
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Autonoe"
        );

        let mut half = cfg();
        half.model_kind = ModelKind::HalfCascade;
        half.voice = None;
        let v = zeroclaw_gemini_live::wire::build_setup(&build_broker_setup(&half, "p"));
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Kore"
        );
    }

    #[test]
    fn voice_explicit_override_wins_over_default() {
        let mut c = cfg();
        c.model_kind = ModelKind::NativeAudio;
        c.voice = Some("Puck".into());
        let v = zeroclaw_gemini_live::wire::build_setup(&build_broker_setup(&c, "p"));
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
    }
}
