//! Speech-to-speech broker channel.
//!
//! Bridges a hosted bidirectional voice model (e.g. Gemini Live) into
//! ZeroClaw as a broker channel: audio in, transcript/audio out, with a
//! broker persona steering how the model mediates the call. A locally
//! admitted media owner can drive the exact registered channel; standalone
//! configured listeners remain parked until a transport owns a call.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "gemini-live-api")]
mod gemini_owned;
#[cfg(any(feature = "gpt-live-api", feature = "gpt-live-subscription"))]
pub mod gpt_live_rtc;
#[cfg(feature = "grok-live-transport")]
mod grok_live_contract;
#[cfg(feature = "grok-live-transport")]
pub(crate) mod grok_live_ws;
pub mod media;
#[cfg(any(test, feature = "channel-telegram-account"))]
pub mod native_account_route;
pub mod owned_provider;
pub mod voice_transcript;
#[cfg(any(
    feature = "gpt-live-api",
    feature = "gpt-live-subscription",
    feature = "grok-live-transport"
))]
mod voice_wire_json;
#[cfg(feature = "grok-live-transport")]
mod websocket_upgrade_guard;
#[cfg(feature = "gemini-live-api")]
use gemini_owned::GeminiOwnedSession;
use owned_provider::{
    CaptureWriteOutcome, OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession, OwnedVoiceTerminal,
};
use voice_transcript::TranscriptObserver;

#[cfg(feature = "gemini-live-api")]
const GEMINI_PROXY_SERVICE: &str = "model_provider.gemini";
#[cfg(feature = "gemini-live-api")]
const GEMINI_ENDPOINT: &str = "wss://generativelanguage.googleapis.com/";

use zeroclaw_api::channel::{Channel, ChannelConversationScope, ChannelMessage, SendMessage};
use zeroclaw_config::paths::{normalize_lexical, resolve_under};
#[cfg(feature = "gemini-live-api")]
use zeroclaw_config::providers::SpeechToSpeechProviderEntry;
#[cfg(any(feature = "gemini-live-api", feature = "grok-live-transport"))]
use zeroclaw_config::providers::SpeechToSpeechProviderRef;
#[cfg(any(feature = "gemini-live-api", feature = "grok-live-transport"))]
use zeroclaw_config::schema::Config;
#[cfg(feature = "gemini-live-api")]
use zeroclaw_config::schema::ModelKind;
use zeroclaw_config::schema::SpeechToSpeechConfig;
#[cfg(feature = "gemini-live-api")]
use zeroclaw_gemini_live::session::{
    ClientConfig, ClientTextSender, ControlOutcome, ControlReceipt, Event, Expiry, Session,
    SessionError,
};
#[cfg(feature = "gemini-live-api")]
use zeroclaw_gemini_live::types::{FunctionDecl, Model, SetupConfig};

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
#[cfg(feature = "gemini-live-api")]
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
        functions: broker_tools()
            .into_iter()
            .map(|tool| FunctionDecl {
                name: tool.name.into(),
                description: tool.description.into(),
                parameters: tool.parameters,
            })
            .collect(),
        // Warm resumption is a later task's concern (the session driver
        // owns the handle across reconnects); a fresh broker setup always
        // starts unresumed.
        resume_handle: None,
    }
}

#[cfg(any(feature = "gemini-live-api", feature = "grok-live-transport"))]
struct BrokerTool {
    name: &'static str,
    description: &'static str,
    parameters: serde_json::Value,
}

#[cfg(any(feature = "gemini-live-api", feature = "grok-live-transport"))]
fn broker_tools() -> Vec<BrokerTool> {
    vec![
        BrokerTool {
            name: "consult_agent",
            description: "Relay the caller's request to the real agent and speak back \
                          its reply. Call this whenever the caller asks for something \
                          that requires the agent's knowledge or actions; you cannot \
                          satisfy it yourself.",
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
        BrokerTool {
            name: "end_session",
            description: "Call this exactly once, when the call is over and it is time \
                          to hang up.",
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// The per-`model_kind` default voice used when `cfg.voice` is unset —
/// spec §3: `Autonoe` for native-audio, a Kore-class voice for
/// half-cascade.
#[cfg(feature = "gemini-live-api")]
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
#[cfg(feature = "gemini-live-api")]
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
pub const DEFAULT_BROKER_PERSONA: &str = "You are a helpful voice call broker. Speak naturally \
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
/// `zeroclaw_gemini_live::ControlOutcome`). `send()` reports that verdict to its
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
    // Provider-local delegation identity, never an agent-controlled route.
    provider_delegation: String,
    stop: CancellationToken,
}

#[derive(Clone)]
enum ReplySender {
    #[cfg(feature = "gemini-live-api")]
    LegacyGemini(ClientTextSender),
    Owned(OwnedReplySender),
}

#[derive(Clone)]
enum OwnedReplySender {
    #[cfg(feature = "gemini-live-api")]
    Gemini(ClientTextSender),
    External(Arc<dyn OwnedVoiceControl>),
}

impl OwnedReplySender {
    async fn send_reply(
        &self,
        delegation: &str,
        reply: &str,
        deadline: std::time::Instant,
        generation: CancellationToken,
        receipt_stop: CancellationToken,
        turn: Option<CancellationToken>,
    ) -> Result<()> {
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(sender) => {
                gemini_owned::send_reply(sender, reply, deadline, receipt_stop, turn).await
            }
            Self::External(sender) => {
                tokio::select! {
                    biased;
                    _ = generation.cancelled() => anyhow::bail!("media call revoked; reply unconfirmed"),
                    _ = receipt_stop.cancelled() => anyhow::bail!("media delegation revoked; reply unconfirmed"),
                    _ = media_cancelled(turn.as_ref()) =>
                        anyhow::bail!("media reply cancelled; delivery unconfirmed"),
                    result = tokio::time::timeout_at(deadline.into(), sender.send_reply(
                        delegation, reply, deadline, turn.clone(),
                    )) => result
                        .map_err(|_| anyhow::Error::msg("media reply write unconfirmed"))?
                        .map_err(|_| anyhow::Error::msg("media provider reply write failed")),
                }
            }
        }
    }
}

/// An owned Gemini session needs no extra pump or command queue. Other
/// providers supply their existing normalized event/control handles.
enum OwnedProvider {
    #[cfg(feature = "gemini-live-api")]
    Gemini(GeminiOwnedSession),
    External(OwnedVoiceSession),
}

/// A wire-only ACK must be handled after the provider event has won the
/// supervisor's select. Its queue admission can await under backpressure.
enum OwnedProviderEvent {
    Voice(OwnedVoiceEvent),
    #[cfg(feature = "gemini-live-api")]
    Acknowledge(String),
}

impl OwnedProvider {
    /// The provider seals its generation before returning; the broker's
    /// biased stop branch must not hide a recorded terminal cause.
    fn cancelled_result(&self) -> Result<()> {
        match self {
            Self::External(session) => match session.terminal.get() {
                Some(OwnedVoiceTerminal::Closed) => anyhow::bail!("media provider closed"),
                Some(OwnedVoiceTerminal::Failed(reason)) => {
                    anyhow::bail!("media provider failed: {reason}")
                }
                Some(OwnedVoiceTerminal::Completed) | None => Ok(()),
            },
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(_) => Ok(()),
        }
    }

    fn reply_sender(&self) -> OwnedReplySender {
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => OwnedReplySender::Gemini(session.reply_sender()),
            Self::External(session) => OwnedReplySender::External(session.control.clone()),
        }
    }

    async fn next_event(
        &mut self,
        broker: &SpeechToSpeechChannel,
    ) -> Result<Option<OwnedProviderEvent>> {
        let _ = broker;
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => session.next_event(broker).await,
            Self::External(session) => {
                Ok(session.events.recv().await.map(OwnedProviderEvent::Voice))
            }
        }
    }

    async fn send_capture(
        &self,
        samples: [i16; 320],
        deadline: std::time::Instant,
    ) -> Result<CaptureWriteOutcome> {
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => session.send_capture(samples, deadline).await,
            Self::External(session) => session.control.send_capture(samples, deadline).await,
        }
    }

    async fn acknowledge_tool(
        &mut self,
        broker: &SpeechToSpeechChannel,
        id: &str,
        receipt_stop: Option<&CancellationToken>,
    ) -> Result<()> {
        let _ = (broker, id, receipt_stop);
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => session.acknowledge(broker, id, receipt_stop).await,
            Self::External(_) => Ok(()),
        }
    }

    async fn acknowledge_end(&mut self, broker: &SpeechToSpeechChannel) -> Result<()> {
        let _ = broker;
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => session.acknowledge_end(broker).await,
            Self::External(_) => Ok(()),
        }
    }

    async fn finish(self, broker: &SpeechToSpeechChannel) {
        match self {
            #[cfg(feature = "gemini-live-api")]
            Self::Gemini(session) => session.finish(broker).await,
            Self::External(_) => {
                let _ = broker;
            }
        }
    }
}

struct ActiveSession {
    id: String,
    // Owned calls reserve a generation before establishing their provider.
    sender: Option<ReplySender>,
    stop: Arc<Notify>,
    media_stop: Option<CancellationToken>,
    listener_generation: Option<Arc<()>>,
    media_receipt: Option<MediaReceipt>,
    /// Tool-call ids whose acknowledgement the driver never wrote. Never
    /// replayed — the call they answer belonged to the dead connection — but
    /// reported with the id so an operator can correlate a model turn that
    /// never got its answer.
    #[cfg(feature = "gemini-live-api")]
    lost_tool_acks: Vec<String>,
}

/// Owns only this generation. Cancellation of the driving future releases
/// its reservation, never the reservation of another call.
struct SessionAttachment<'a> {
    channel: &'a SpeechToSpeechChannel,
    id: String,
    stop: Arc<Notify>,
    #[cfg(any(test, feature = "channel-telegram-account"))]
    native_transcript: Option<voice_transcript::TranscriptPermit>,
}
impl SessionAttachment<'_> {
    fn detach(&self) -> Option<ActiveSession> {
        #[cfg(any(test, feature = "channel-telegram-account"))]
        if let Some(permit) = &self.native_transcript {
            // Finalization is exact and idempotent, including an aborted driver.
            permit.finish();
        }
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

/// A failed or abandoned relay revokes its call only while its exact
/// delegation is still current. Provider cancellation may already have
/// withdrawn it and admitted another one on the same connection.
struct MediaRelayGuard<'a> {
    channel: &'a SpeechToSpeechChannel,
    session_id: &'a str,
    message_id: &'a str,
}

impl Drop for MediaRelayGuard<'_> {
    fn drop(&mut self) {
        let active = self.channel.session();
        if let Some(current) = active.as_ref().filter(|a| a.id == self.session_id)
            && current
                .media_receipt
                .as_ref()
                .is_some_and(|r| r.message.id == self.message_id)
            && let Some(stop) = &current.media_stop
        {
            stop.cancel();
        }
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

/// How long a broker control write may remain undecided before the caller
/// is told it has not completed or that its outcome is unknown.
const CONTROL_ACK_TIMEOUT: Duration = Duration::from_secs(10);
const MEDIA_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The driver's verdict on the oldest acknowledgement in flight. Pends forever
/// when nothing is in flight, so it never wins a `select!` by default.
#[cfg(feature = "gemini-live-api")]
async fn oldest_ack(
    acks: &mut [(String, ControlReceipt)],
) -> std::result::Result<ControlOutcome, SessionError> {
    match acks.first_mut() {
        Some((_, receipt)) => receipt.wait().await,
        None => std::future::pending().await,
    }
}

/// Speech-to-speech broker channel. A configured legacy Gemini client or an
/// admitted media host delegates through the existing ZeroClaw dispatcher.
pub struct SpeechToSpeechChannel {
    /// The alias key under `[channels.speech_to_speech.<alias>]` this
    /// handle is bound to. Used for attribution, history scoping, and by
    /// the orchestrator to build the `speech_to_speech.<alias>` composite
    /// registry key (`Channel::name()` returns only the bare type name —
    /// see its doc comment).
    alias: String,
    /// Exact dispatcher owner; legacy aliases remain parked.
    owned_agent: Option<String>,
    native_route: Option<Arc<()>>,
    owned_listener: Mutex<Option<OwnedListener>>,
    /// The text-send handle for whichever session is currently live on this
    /// alias, if any. Populated by `Self::attach_session` (called by
    /// `Self::run_session` for the session it drives), consumed by
    /// [`Channel::send`] to relay the agent's settled reply back in as a
    /// paraphrase turn.
    ///
    /// A single active session per alias is reserved atomically. Competing
    /// calls are rejected until the exact attached generation detaches.
    /// The mutex is never held across an await. Poison recovery is safe
    /// because the guarded value is assigned as one complete reservation.
    ///
    /// The entry carries the call's own identity alongside the handle: a
    /// reply that names an earlier call must not be spoken into the one
    /// running now, and each call keeps its own conversation history.
    active_session: Arc<Mutex<Option<ActiveSession>>>,
    /// How long `run_session` waits for a new session event before treating
    /// the call as abandoned and closing it as an idle-timeout backstop.
    /// Defaults to [`DEFAULT_IDLE_TIMEOUT`]; overridden only by tests via
    /// `Self::with_idle_timeout` so they can force the branch quickly.
    idle_timeout: Duration,
}

impl SpeechToSpeechChannel {
    pub fn new(alias: impl Into<String>) -> Self {
        let alias = alias.into();
        Self {
            alias,
            owned_agent: None,
            native_route: None,
            owned_listener: Mutex::new(None),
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

    #[cfg(any(test, feature = "channel-telegram-account"))]
    fn new_native_owned(alias: String, owner_agent: String, route: Arc<()>) -> Result<Self> {
        let mut channel = Self::new_owned(alias, owner_agent)?;
        channel.native_route = Some(route);
        Ok(channel)
    }

    /// Test-only knob: override the idle timeout so a test can force the
    /// idle-timeout close path quickly instead of waiting out the real
    /// [`DEFAULT_IDLE_TIMEOUT`]. Production always uses the default set in
    /// [`Self::new`].
    #[cfg(all(test, feature = "gemini-live-api"))]
    fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
    }

    /// Request termination of the exact call currently attached. An idle
    /// stop cannot affect a later call. The existing transport receipt drain
    /// remains bounded; this does not recall a provider write already offered.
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
    #[cfg(feature = "gemini-live-api")]
    fn attach_session(&self, session: &Session) -> Result<SessionAttachment<'_>> {
        self.reserve_session(
            #[cfg(feature = "gemini-live-api")]
            Some(ReplySender::LegacyGemini(session.text_sender())),
            None,
            None,
        )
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
            #[cfg(feature = "gemini-live-api")]
            lost_tool_acks: Vec::new(),
        });
        Ok(SessionAttachment {
            channel: self,
            id,
            stop,
            #[cfg(any(test, feature = "channel-telegram-account"))]
            native_transcript: None,
        })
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
    #[cfg(all(test, feature = "gemini-live-api"))]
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
    #[cfg(feature = "gemini-live-api")]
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
    #[cfg(feature = "gemini-live-api")]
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
             broker stopped waiting; its outcome is unknown"
        );
    }

    /// Record the driver's verdict on one acknowledgement: a written one needs
    /// nothing more, anything else is a model turn left waiting.
    #[cfg(feature = "gemini-live-api")]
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

    /// Expire pending Gemini ACKs by wire ID, even if the consult receipt
    /// already settled. A started write cannot be withdrawn.
    #[cfg(feature = "gemini-live-api")]
    fn expire_cancelled_acks(&self, ids: &[String], acks: &mut Vec<(String, ControlReceipt)>) {
        for (id, receipt) in acks.extract_if(.., |(id, _)| ids.contains(id)) {
            if matches!(
                receipt.expire(),
                Expiry::InFlight | Expiry::Decided(ControlOutcome::Unknown)
            ) {
                self.note_unknown_ack(&id);
            }
        }
    }

    /// Turn the driver's verdict on one reply into what [`Channel::send`]
    /// tells its caller.
    #[cfg(feature = "gemini-live-api")]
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
    #[cfg(feature = "gemini-live-api")]
    fn settle_acks(&self, acks: &mut Vec<(String, ControlReceipt)>) {
        acks.retain_mut(|(id, receipt)| match receipt.try_outcome() {
            None => true,
            Some(outcome) => {
                self.settle_ack(id, outcome);
                false
            }
        });
    }

    #[cfg(feature = "gemini-live-api")]
    async fn drain_acks(&self, mut acks: Vec<(String, ControlReceipt)>) {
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
                Expiry::Unwritten => self.note_lost_ack(&id, "call ended before the write started"),
                Expiry::InFlight => self.note_unknown_ack(&id),
            }
        }
    }

    fn report_ended(&self, ended: Option<ActiveSession>) {
        #[cfg(not(feature = "gemini-live-api"))]
        let _ = ended;
        #[cfg(feature = "gemini-live-api")]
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
    }

    /// Tool-call ids this call failed to acknowledge. The acknowledgement path
    /// has no caller to return an error to, so production reports the losses
    /// in the teardown record (which reads the field directly) and tests
    /// assert on them through this accessor.
    #[cfg(all(test, feature = "gemini-live-api"))]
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
    /// [`Self::consult_message`] and `Self::history_key_for_transcript`
    /// both build through it, which is what guarantees a future transcript
    /// handler and the consult turn of the same call land in the same
    /// conversation history (see `Self::history_key_for_sender`).
    fn scoped_message(
        &self,
        session: Option<&str>,
        id: impl Into<String>,
        content: impl Into<String>,
    ) -> ChannelMessage {
        let kind = self.name();
        let (sender, reply_target) = match session {
            Some(sid) => (
                format!("{kind}:{}:{sid}", self.alias),
                self.reply_target_for(sid),
            ),
            None => (format!("{kind}:{}", self.alias), self.alias.clone()),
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
                kind,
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
    /// bucket. See `Self::history_key_for_transcript` for the transcript
    /// side of that guarantee, proven equal in
    /// `transcript_binds_to_consult_history_key`.
    #[cfg(all(test, feature = "gemini-live-api"))]
    fn history_key_for_sender(&self) -> String {
        crate::orchestrator::conversation_history_key(&self.scoped_message(
            self.session_id().as_deref(),
            "_",
            "",
        ))
    }

    /// The conversation-history key a broker transcript for this alias
    /// would resolve to, computed the same way
    /// `Self::history_key_for_sender` is: through
    /// [`Self::scoped_message`]'s shared identity fields. PR1 scope: no
    /// transcript is actually routed into any history store yet (`Event::
    /// Transcript` handling and the store itself land with the audio-WS
    /// PR) — this exists only to prove the derived key is identical to the
    /// consult turn's, so that later wiring is pure plumbing, not a scoping
    /// decision.
    #[cfg(all(test, feature = "gemini-live-api"))]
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
    /// the agent works; the actual reply comes back later via `send()`).
    /// In this legacy driver other events (transcript, audio, etc.) only
    /// reset the idle timer; owned media uses `run_registered_media_session`.
    ///
    /// Three paths close the session, raced via `select!`:
    ///   1. **Model-initiated:** `Event::ToolCall{name:"end_session"}` — ack
    ///      it (so the model's turn is never left hanging), then break.
    ///   2. **Manual stop (authoritative):** [`Self::stop`] notifies
    ///      the attached call's stop signal; checked `biased` ahead of
    ///      the other arms.
    ///   3. **Idle-timeout backstop:** no session event within
    ///      `self.idle_timeout`; the sleep is rebuilt (and so reset) every
    ///      loop iteration, i.e. on every received event.
    ///
    /// The provider ending the stream itself (`Event::SessionClosed`, or
    /// `recv_event` returning `None` once reconnects are exhausted) also
    /// ends the loop gracefully. On any break, the active-session handle is
    /// cleared so a stale `send()` cannot relay into a dead session.
    #[cfg(feature = "gemini-live-api")]
    pub async fn run_session(
        &self,
        mut session: Session,
        tx: mpsc::Sender<ChannelMessage>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.owned_agent.is_none(),
            "owned route requires admitted media"
        );
        let attachment = self.attach_session(&session)?;
        // Acknowledgements enqueued but not yet decided by the driver, with
        // the tool call each answers.
        let mut acks: Vec<(String, ControlReceipt)> = Vec::new();
        loop {
            let idle = tokio::time::sleep(self.idle_timeout);
            tokio::select! {
                biased;

                // Manual stop is authoritative: check it first so a
                // simultaneously-ready event never gets processed ahead of
                // it.
                _ = attachment.stop.notified() => {
                    break;
                }

                // The driver decides a refused or discarded acknowledgement
                // while it is reconnecting, when no event follows to wake this
                // loop; wake on the oldest verdict so the loss is reported
                // then, not at the idle timeout.
                outcome = oldest_ack(&mut acks) => {
                    let (id, _) = acks.remove(0);
                    self.settle_ack(&id, outcome);
                }

                event = session.recv_event() => {
                    match event {
                        Some(Event::ToolCall { name, id, args }) => {
                            if name == "consult_agent" {
                                let prompt = args
                                    .get("prompt")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default();
                                let msg = self.consult_message(&attachment.id, prompt);
                                let dispatched = tokio::select! {
                                    biased;
                                    _ = attachment.stop.notified() => {
                                        self.note_lost_ack(&id, "call stopped before consult admission");
                                        break;
                                    }
                                    result = tx.send(msg) => result,
                                };
                                if dispatched.is_err() {
                                    // Orchestrator gone; nothing left to relay into.
                                    break;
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
                            let queued = tokio::select! {
                                biased;
                                _ = attachment.stop.notified() => {
                                    self.note_lost_ack(&id, "call stopped before acknowledgement admission");
                                    break;
                                }
                                result = session.send_tool_response(&id) => result,
                            };
                            match queued {
                                Ok(receipt) => acks.push((id.clone(), receipt)),
                                Err(e) => self.note_lost_ack(&id, &e.to_string()),
                            }
                            if name == "end_session" {
                                break;
                            }
                        }
                        Some(Event::SessionClosed { .. }) | None => {
                            // Provider-initiated close (terminal, or
                            // reconnects exhausted): nothing left to drive.
                            break;
                        }
                        Some(_other) => {
                            // Transcript/audio/affect/etc: no action here;
                            // looping restarts the idle timer above.
                        }
                    }
                }

                _ = idle => {
                    // No session activity within idle_timeout; treat the
                    // call as abandoned.
                    break;
                }
            }
            // One non-blocking pass over the acknowledgements in flight: the
            // driver decides them on its own schedule, and this loop is the
            // only thing that must not wait for it.
            self.settle_acks(&mut acks);
        }
        // Acknowledgements still undecided when the call ends are not lost
        // yet: the driver keeps draining its queue after the session handle
        // goes, and the model's last turn (the `end_session` acknowledgement)
        // is normally written right here. Release the session so the driver
        // can finish, wait for the verdicts within the same budget a reply
        // gets, and only then withdraw what the driver never started. A write
        // already in progress is of unknown outcome, not a confirmed loss.
        drop(session);
        self.drain_acks(acks).await;
        self.report_ended(attachment.detach());
        Ok(())
    }

    /// Start one exact named Gemini Live profile on an already admitted
    /// host-owned media pair. The host supplies the resolved broker persona
    /// and must authorize the current profile and media owner; the profile
    /// alone is not activation or permission. Standalone channel configuration
    /// remains separate. This connector does not support an applicable proxy.
    #[cfg(feature = "gemini-live-api")]
    pub async fn run_registered_named_gemini(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        persona: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            !zeroclaw_config::schema::websocket_requires_proxy(
                GEMINI_PROXY_SERVICE,
                GEMINI_ENDPOINT
            ),
            "named Gemini Live does not support the required proxy"
        );
        self.run_registered_named_gemini_with_connector(
            media,
            config,
            selected,
            persona,
            |client| async move {
                // Recheck the runtime/environment policy at the actual
                // connection boundary, without passing a credential-bearing URL.
                if zeroclaw_config::schema::websocket_requires_proxy(
                    GEMINI_PROXY_SERVICE,
                    GEMINI_ENDPOINT,
                ) {
                    return Err(SessionError::Closed);
                }
                Session::connect_once(client).await
            },
        )
        .await
    }

    /// The named selection uses the same exact media reservation and session
    /// driver as the real direct connector; the transport is injectable for
    /// the registered-dispatcher integration test.
    #[cfg(feature = "gemini-live-api")]
    pub(crate) async fn run_registered_named_gemini_with_connector<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        persona: &str,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce(ClientConfig) -> F,
        F: Future<Output = Result<Session, SessionError>>,
    {
        anyhow::ensure!(
            !(config.proxy.enabled
                && config.proxy.has_any_proxy_url()
                && (config.proxy.scope == zeroclaw_config::schema::ProxyScope::Environment
                    || config.proxy.should_apply_to_service(GEMINI_PROXY_SERVICE))),
            "named Gemini Live does not support the required proxy"
        );
        let Some(SpeechToSpeechProviderEntry::GeminiLive(profile)) =
            config.providers.speech_to_speech.find(selected)
        else {
            anyhow::bail!("exact Gemini Live profile required");
        };
        let key = profile
            .api_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| anyhow::Error::msg("named Gemini Live API key required"))?;
        anyhow::ensure!(
            profile
                .model
                .as_deref()
                .is_none_or(|model| !model.trim().is_empty())
                && profile
                    .voice
                    .as_deref()
                    .is_none_or(|voice| !voice.trim().is_empty())
                && profile.temperature.is_none_or(f32::is_finite),
            "invalid named Gemini Live model or voice setting"
        );
        let setup = build_broker_setup(
            &SpeechToSpeechConfig {
                model_kind: profile.model_kind,
                model: profile.model.clone().unwrap_or_default(),
                voice: profile.voice.clone(),
                language: profile.language.clone(),
                temperature: profile.temperature,
                ..Default::default()
            },
            persona,
        );
        let client = ClientConfig {
            model: setup.model,
            api_key: key.to_owned(),
            proxy: None,
            setup,
            max_reconnect_attempts: Some(0),
        };
        // The external call may only begin after the registered-media
        // reserve checks owner/generation, with no other route or provider.
        self.run_registered_media_session(media, move || connect(client))
            .await
    }

    /// Connect an explicit Grok API profile to the registered media owner.
    /// The host is responsible for current admission and authorization.
    #[cfg(feature = "grok-live-api")]
    pub async fn run_registered_named_grok(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        persona: &str,
        deadline: std::time::Instant,
    ) -> Result<()> {
        self.run_registered_named_grok_authorized(media, config, selected, persona, 1, deadline, || async { Ok(()) }).await
    }

    /// Recheck a trusted host's current grant immediately before the API upgrade.
    #[cfg(feature = "grok-live-api")]
    pub async fn run_registered_named_grok_authorized<F, Fut>(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        persona: &str,
        generation: u64,
        deadline: std::time::Instant,
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = Result<()>> + Send,
    {
        grok_live_ws::run_named_api(self, media, config, selected, persona, generation, deadline, authorize).await
    }

    #[cfg(feature = "grok-live-api")]
    pub fn named_grok_api_direct_available(model: zeroclaw_config::providers::GrokLiveModel) -> bool {
        grok_live_ws::direct_voice_available(model.as_str())
    }

    /// Start the exact Grok subscription sign-in selected by the trusted host.
    /// The binding is captured at consent; credential rotation requires reacceptance.
    #[cfg(feature = "grok-live-subscription")]
    pub async fn run_registered_named_grok_subscription(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        auth: &zeroclaw_providers::auth::AuthService,
        binding: &zeroclaw_providers::auth::grok_voice_subscription::GrokVoiceConsentBinding,
        persona: &str,
        deadline: std::time::Instant,
    ) -> Result<()> {
        self.run_registered_named_grok_subscription_authorized(
            media, config, selected, auth, binding, persona, 1, deadline, || async { Ok(()) },
        ).await
    }

    /// Recheck durable trusted host consent before mint, dial and upgrade.
    #[cfg(feature = "grok-live-subscription")]
    pub async fn run_registered_named_grok_subscription_authorized<A, AF>(
        &self,
        media: media::AdmittedCallMedia,
        config: &Config,
        selected: &SpeechToSpeechProviderRef,
        auth: &zeroclaw_providers::auth::AuthService,
        binding: &zeroclaw_providers::auth::grok_voice_subscription::GrokVoiceConsentBinding,
        persona: &str,
        generation: u64,
        deadline: std::time::Instant,
        authorize: A,
    ) -> Result<()>
    where
        A: Fn() -> AF,
        AF: std::future::Future<Output = Result<()>>,
    {
        grok_live_ws::subscription::run_named_subscription(
            self, media, config, selected, auth, binding, persona, generation, deadline, authorize,
        ).await
    }

    #[cfg(feature = "grok-live-subscription")]
    pub fn named_grok_subscription_direct_available() -> bool {
        grok_live_ws::subscription::direct_subscription_available(zeroclaw_config::providers::GrokLiveModel::Voice30.as_str())
    }

    /// Drive one already admitted call through the exact supervised broker
    /// listener. The connector is invoked only after the listener and call
    /// generation are reserved, and must return a single-connection Session.
    /// Provider selection and authorization belong to the trusted transport.
    #[cfg(feature = "gemini-live-api")]
    pub async fn run_registered_media_session<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce() -> F,
        F: Future<Output = Result<Session, SessionError>>,
    {
        self.run_owned_media(media, move |generation, observer| async move {
            let session = connect().await?;
            Ok(OwnedProvider::Gemini(GeminiOwnedSession::new(
                session, generation, observer,
            )?))
        })
        .await
    }

    fn reserve_owned_media(
        &self,
        media: &mut media::AdmittedCallMedia,
    ) -> Result<(mpsc::Sender<ChannelMessage>, SessionAttachment<'_>)> {
        anyhow::ensure!(
            self.owned_agent.is_some() && media.alias == self.alias && !media.stop.is_cancelled(),
            "media admission or alias mismatch"
        );
        anyhow::ensure!(
            match (&self.native_route, &media.native_route) {
                (None, None) => true,
                (Some(registered), Some(admitted)) => Arc::ptr_eq(registered, admitted),
                _ => false,
            },
            "media registration mismatch"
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
        #[cfg(any(test, feature = "channel-telegram-account"))]
        let attachment = {
            let mut attachment = attachment;
            if let Some(permit) = media.native_transcript.take() {
                let observation = media.observe_transcript()?;
                permit.begin_observation(&attachment.id, observation);
                attachment.native_transcript = Some(permit);
            }
            attachment
        };
        Ok((tx, attachment))
    }

    /// Offer exactly one active-generation receipt. Both the native-provider
    /// bridge and existing Gemini path use this same admission transition.
    fn offer_media_delegation(
        &self,
        session_id: &str,
        prompt: &str,
        provider_delegation: String,
    ) -> Result<Option<(ChannelMessage, CancellationToken)>> {
        let mut active = self.session();
        let Some(current) = active.as_mut().filter(|a| {
            a.id == session_id
                && a.media_stop
                    .as_ref()
                    .is_some_and(|stop| !stop.is_cancelled())
        }) else {
            return Ok(None);
        };
        anyhow::ensure!(
            current.media_receipt.is_none() && !prompt.trim().is_empty() && prompt.len() <= 16_384,
            "invalid or overlapping media delegation"
        );
        let Some(stop) = current.media_stop.as_ref().map(CancellationToken::child_token) else {
            return Ok(None);
        };
        let msg = self.consult_message(session_id, prompt);
        current.media_receipt = Some(MediaReceipt {
            message: msg.clone(),
            stage: MediaReceiptStage::Offered,
            provider_delegation,
            stop: stop.clone(),
        });
        Ok(Some((msg, stop)))
    }

    /// Trusted, already-admitted single-connection provider through the same
    /// owned listener, media and exact receipt lifecycle as Gemini. The
    /// provider receives only the call generation, never a dispatcher sender
    /// or an owner/route selector. Connector must use this generation for
    /// all provider control and event production.
    pub async fn run_registered_owned_provider<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce(CancellationToken) -> F,
        F: Future<Output = Result<OwnedVoiceSession>>,
    {
        self.run_registered_observed_provider(media, move |generation, _| connect(generation))
            .await
    }

    /// The optional observer belongs to this exact admitted generation.
    /// A trusted connector enables it only after validated provider readiness
    /// and sends normalized observations outside the control/PCM event queue.
    pub(crate) async fn run_registered_observed_provider<C, F>(
        &self,
        media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce(CancellationToken, Option<TranscriptObserver>) -> F,
        F: Future<Output = Result<OwnedVoiceSession>>,
    {
        self.run_owned_media(media, move |generation, observer| async move {
            connect(generation, observer)
                .await
                .map(OwnedProvider::External)
        })
        .await
    }

    async fn run_owned_media<C, F>(
        &self,
        mut media: media::AdmittedCallMedia,
        connect: C,
    ) -> Result<()>
    where
        C: FnOnce(CancellationToken, Option<TranscriptObserver>) -> F,
        F: Future<Output = Result<OwnedProvider>>,
    {
        let (tx, attachment) = self.reserve_owned_media(&mut media)?;
        let stop = media.stop.clone();
        let observer = media.transcript_observer();
        let mut provider = tokio::select! {
            biased;
            _ = attachment.stop.notified() => return Ok(()),
            _ = stop.cancelled() => return Ok(()),
            _ = tx.closed() => anyhow::bail!("owned dispatcher closed"),
            result = tokio::time::timeout(MEDIA_CONNECT_TIMEOUT, async { connect(stop.clone(), observer).await }) => {
                result.map_err(|_| anyhow::Error::msg("media provider connection timed out"))?
                    .map_err(|_| anyhow::Error::msg("media provider connection failed"))?
            }
        };
        {
            let mut active = self.session();
            let current = active
                .as_mut()
                .filter(|a| a.id == attachment.id && !stop.is_cancelled() && !tx.is_closed())
                .ok_or_else(|| anyhow::Error::msg("media admission closed"))?;
            current.sender = Some(ReplySender::Owned(provider.reply_sender()));
        }
        #[cfg(any(test, feature = "channel-telegram-account"))]
        let (mut ingress_ready, ingress) = if let Some(inbox) = media.live_text.take() {
            let sender = match &provider {
                #[cfg(feature = "gemini-live-api")]
                OwnedProvider::Gemini(session) =>
                    native_account_route::LiveTextWriter::Gemini(session.reply_sender()),
                OwnedProvider::External(session) =>
                    native_account_route::LiveTextWriter::Owned(session.control.clone()),
            };
            let (ready, opened) = tokio::sync::oneshot::channel();
            let stop = stop.clone();
            (Some(ready), Some(async move {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    result = opened => if result.is_err() { return; },
                }
                inbox.drive(sender, stop).await;
            }))
        } else {
            (None, None)
        };
        let mut ready = false;
        let mut interrupted = false;
        // Bound replay storage to this generation.
        const MAX_DELEGATIONS: usize = 4096;
        let mut seen = std::collections::HashSet::new();
        let mut idle = tokio::time::Instant::now() + self.idle_timeout;
        let driver = async {
            loop {
                tokio::select! {
                    biased;
                    _ = attachment.stop.notified() => return Ok(()),
                    _ = stop.cancelled() => return provider.cancelled_result(),
                    _ = tx.closed() => anyhow::bail!("owned dispatcher closed"),
                    event = provider.next_event(self) => {
                        idle = tokio::time::Instant::now() + self.idle_timeout;
                        let event = match event? {
                            #[cfg(feature = "gemini-live-api")]
                            Some(OwnedProviderEvent::Acknowledge(id)) => {
                                tokio::select! {
                                    biased;
                                    _ = stop.cancelled() => return provider.cancelled_result(),
                                    _ = attachment.stop.notified() => return Ok(()),
                                    _ = tx.closed() => anyhow::bail!("owned dispatcher closed"),
                                    ack = provider.acknowledge_tool(self, &id, None) => ack?,
                                }
                                continue;
                            }
                            Some(OwnedProviderEvent::Voice(event)) => Some(event),
                            None => None,
                        };
                        match event {
                            Some(OwnedVoiceEvent::Activity) => {},
                            Some(OwnedVoiceEvent::Ready) if !ready => {
                                ready = true;
                                #[cfg(any(test, feature = "channel-telegram-account"))]
                                if let Some(ready) = ingress_ready.take() {
                                    let _ = ready.send(());
                                }
                            },
                            Some(OwnedVoiceEvent::Consult { id, prompt }) if ready => {
                                anyhow::ensure!(!id.is_empty() && id.len() <= 512 && !id.contains('\0'), "invalid media delegation ID");
                                anyhow::ensure!(seen.len() < MAX_DELEGATIONS && seen.insert(id.clone()),
                                    "duplicate or excessive media delegation");
                                let Some((msg, receipt_stop)) = self.offer_media_delegation(&attachment.id, &prompt, id.clone())? else {
                                    return provider.cancelled_result();
                                };
                                // A Gemini ACK acknowledges admission of this exact
                                // consult to the dispatcher, not execution or delivery.
                                tokio::select! {
                                    biased;
                                    _ = stop.cancelled() => return provider.cancelled_result(),
                                    _ = attachment.stop.notified() => return Ok(()),
                                    sent = tx.send(msg) => sent.map_err(|_| anyhow::Error::msg("owned dispatcher closed"))?,
                                }
                                tokio::select! {
                                    biased;
                                    _ = stop.cancelled() => return provider.cancelled_result(),
                                    _ = attachment.stop.notified() => return Ok(()),
                                    _ = tx.closed() => anyhow::bail!("owned dispatcher closed"),
                                    ack = provider.acknowledge_tool(self, &id, Some(&receipt_stop)) => ack?,
                                }
                            }
                            Some(OwnedVoiceEvent::ConsultCancelled { ids }) if ready => {
                                let mut active = self.session();
                                let Some(current) = active.as_mut().filter(|a| a.id == attachment.id) else {
                                    return Ok(());
                                };
                                if current.media_receipt.as_ref().is_some_and(|r| ids.contains(&r.provider_delegation))
                                    && let Some(receipt) = current.media_receipt.take()
                                {
                                    receipt.stop.cancel();
                                }
                            }
                            Some(OwnedVoiceEvent::Audio(samples)) if ready => {
                                if !interrupted { media.output(&samples)?; }
                            }
                            Some(OwnedVoiceEvent::Interrupted) if ready => {
                                media.interrupt_from_provider()?;
                                interrupted = true;
                            }
                            Some(OwnedVoiceEvent::TurnComplete) if ready => {
                                media.finish_turn()?;
                                interrupted = false;
                            }
                            Some(OwnedVoiceEvent::TrackedInterrupted { purged }) if ready && !interrupted => {
                                media.interrupt_tracked(purged)?;
                            }
                            Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) if ready && !interrupted => {
                                media.finish_turn_tracked(consumed)?;
                            }
                            Some(OwnedVoiceEvent::EndRequested) if ready => {
                                {
                                    let active = self.session();
                                    if active.as_ref().is_some_and(|a|
                                        a.id == attachment.id && a.media_receipt.is_some()
                                    ) {
                                        anyhow::bail!("provider ended during media delegation");
                                    }
                                }
                                // Only the existing provider's terminal ACK;
                                // no more capture, agent work or playback input.
                                tokio::select! {
                                    biased;
                                    _ = stop.cancelled() => return provider.cancelled_result(),
                                    _ = attachment.stop.notified() => return Ok(()),
                                    _ = tx.closed() => anyhow::bail!("owned dispatcher closed"),
                                    terminal = provider.acknowledge_end(self) => terminal?,
                                }
                                return Ok(());
                            }
                            Some(OwnedVoiceEvent::Closed) | None => anyhow::bail!("media provider closed"),
                            _ => anyhow::bail!("invalid media provider event"),
                        }
                    }
                    _ = tokio::time::sleep_until(idle) => anyhow::bail!("media provider idle timeout"),
                    frame = media.capture.recv(), if ready => {
                        let Some((expires, samples)) = frame else { return provider.cancelled_result(); };
                        if std::time::Instant::now() >= expires { continue; }
                        tokio::select! {
                            biased;
                            _ = stop.cancelled() => return provider.cancelled_result(),
                            _ = attachment.stop.notified() => return Ok(()),
                            // Guarded queue admission, physical write, and proved
                            // unoffered expiry are distinct provider outcomes; no
                            // result implies remote hearing or triggers a retry.
                            result = provider.send_capture(samples, expires) => {
                                result.map_err(|_| anyhow::Error::msg("media provider capture write unconfirmed"))?;
                            }
                        }
                    }
                }
            }
        };
        #[cfg(any(test, feature = "channel-telegram-account"))]
        let result: Result<()> = if let Some(ingress) = ingress {
            let (result, ()) = tokio::join!(async {
                let result = driver.await;
                stop.cancel();
                result
            }, ingress);
            result
        } else {
            driver.await
        };
        #[cfg(not(any(test, feature = "channel-telegram-account")))]
        let result: Result<()> = driver.await;
        // Stop media and cancel the owned agent turn before draining the
        // original provider's bounded teardown. Keep the exact attachment
        // until its teardown bookkeeping is complete.
        drop(media);
        provider.finish(self).await;
        self.report_ended(attachment.detach());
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
                        provider_delegation = Some((
                            receipt.provider_delegation.clone(),
                            receipt.stop.clone(),
                        ));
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
            Some((
                ReplySender::Owned(sender),
                session_id,
                Some(stop),
                Some((delegation, receipt_stop)),
            )) => {
                // Cancellation/ambiguity seals this exact generation only if
                // the failed relay still owns its delegation receipt.
                let _release = MediaRelayGuard {
                    channel: self,
                    session_id: &session_id,
                    message_id: message.in_reply_to.as_deref().unwrap_or_default(),
                };
                let deadline = std::time::Instant::now() + CONTROL_ACK_TIMEOUT;
                sender
                    .send_reply(
                        &delegation,
                        &message.content,
                        deadline,
                        stop.clone(),
                        receipt_stop,
                        message.cancellation_token.clone(),
                    )
                    .await?;
                let mut active = self.session();
                let current = active
                    .as_mut()
                    .filter(|a| {
                        a.id == session_id
                            && !stop.is_cancelled()
                            && !message
                                .cancellation_token
                                .as_ref()
                                .is_some_and(CancellationToken::is_cancelled)
                            && a.media_receipt.as_ref().is_some_and(|r| {
                                r.stage == MediaReceiptStage::Relaying
                                    && r.provider_delegation == delegation
                                    && message.in_reply_to.as_deref() == Some(r.message.id.as_str())
                            })
                    })
                    .ok_or_else(|| anyhow::Error::msg("media call revoked; reply unconfirmed"))?;
                current.media_receipt = None;
                Ok(())
            }
            Some((ReplySender::Owned(_), _, stop, _)) => {
                if let Some(stop) = stop {
                    stop.cancel();
                }
                anyhow::bail!("invalid media delegation state")
            }
            #[cfg(feature = "gemini-live-api")]
            Some((ReplySender::LegacyGemini(sender), _, None, _)) => {
                // Keep one budget for queue admission and the connection
                // driver's verdict, including while it reconnects.
                let deadline = tokio::time::Instant::now() + CONTROL_ACK_TIMEOUT;
                let queued =
                    tokio::time::timeout_at(deadline, sender.send_client_text(&message.content))
                        .await;
                let mut receipt = match queued {
                    Err(_) => {
                        return Err(anyhow::Error::msg(format!(
                            "speech_to_speech.{}: the reply waited {}s for room in the \
                             provider's command queue; it will not be delivered",
                            self.alias,
                            CONTROL_ACK_TIMEOUT.as_secs()
                        )));
                    }
                    Ok(Ok(receipt)) => receipt,
                    Ok(Err(SessionError::Closed)) => {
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
                match tokio::time::timeout_at(deadline, receipt.wait()).await {
                    Ok(outcome) => self.reply_verdict(outcome),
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
                }
            }
            #[cfg(feature = "gemini-live-api")]
            Some((ReplySender::LegacyGemini(_), _, Some(stop), _)) => {
                stop.cancel();
                anyhow::bail!("invalid media delegation state")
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
    active
        .media_receipt
        .as_mut()
        .filter(|r| crate::speech_ingress::same_receipt_identity(&r.message, message))
}

async fn media_cancelled(stop: Option<&CancellationToken>) {
    match stop {
        Some(stop) => stop.cancelled().await,
        None => std::future::pending().await,
    }
}

impl ::zeroclaw_api::attribution::Attributable for SpeechToSpeechChannel {
    fn role(&self) -> ::zeroclaw_api::attribution::Role {
        ::zeroclaw_api::attribution::Role::Channel(if self.native_route.is_some() {
            ::zeroclaw_api::attribution::ChannelKind::TelegramAccount
        } else {
            ::zeroclaw_api::attribution::ChannelKind::SpeechToSpeech
        })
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
        if self.native_route.is_some() {
            crate::orchestrator::TELEGRAM_ACCOUNT_VOICE_KIND
        } else {
            "speech_to_speech"
        }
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
            || !crate::speech_ingress::is_plain_sender_scoped(message)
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

    fn inbound_authority_cancellation(
        &self,
        message: &ChannelMessage,
    ) -> Option<CancellationToken> {
        let mut active = self.session();
        let receipt = current_media_receipt(&mut active, message)?;
        if receipt.stage != MediaReceiptStage::Admitted {
            return None;
        }
        // This receipt and stop token belong to the same locked generation.
        // A child preserves the direction of cancellation: /stop must not
        // cancel another media owner by cancelling its agent turn token.
        Some(receipt.stop.child_token())
    }

    fn inbound_effect_guard<'a>(
        &'a self,
        message: &ChannelMessage,
    ) -> Option<Box<dyn zeroclaw_api::channel::InboundEffectGuard + 'a>> {
        let mut active = self.session();
        let receipt = current_media_receipt(&mut active, message)?;
        if receipt.stage != MediaReceiptStage::Bound || receipt.stop.is_cancelled() {
            return None;
        }
        // Hold the exact generation through synchronous effect admission.
        // Session teardown and provider cancellation take this same lock.
        Some(Box::new(active))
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

#[cfg(all(test, feature = "gemini-live-api"))]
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
    /// media hosts supply their admitted connector; this fixture only maps
    /// the legacy test configuration.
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

    #[tokio::test]
    async fn owned_media_tool_cancellation_withdraws_unwritten_ack_after_consult_receipt_ends() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let ch = SpeechToSpeechChannel::new_owned("desk", "owner").unwrap();
            let mut fake = FakeTransport::stalling_writes_after(1, true);
            fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
            fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"old-call","args":{"prompt":"previous request"}}]}}"#.to_vec());
            fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"unrelated_tool","id":"other-call","args":{}}]}}"#.to_vec());
            fake.push_data(br#"{"toolCallCancellation":{"ids":["old-call","unknown-call"]}}"#.to_vec());
            fake.push_data(br#"{"serverContent":{"turnComplete":true}}"#.to_vec());
            let sent = fake.sent.clone();
            let taken = fake.taken.clone();
            let stall = fake.stall.clone();
            let session = Session::connect_once_with_transport(client_config(&cfg()), fake)
                .await
                .unwrap();
            let mut adapter = GeminiOwnedSession::new(session, CancellationToken::new(), None).unwrap();
            assert!(matches!(adapter.next_event(&ch).await.unwrap(), Some(OwnedProviderEvent::Voice(OwnedVoiceEvent::Ready))));
            assert!(matches!(adapter.next_event(&ch).await.unwrap(), Some(OwnedProviderEvent::Voice(OwnedVoiceEvent::Consult { id, .. })) if id == "old-call"));
            assert!(matches!(adapter.next_event(&ch).await.unwrap(), Some(OwnedProviderEvent::Acknowledge(id)) if id == "other-call"));
            // Reading the following frame proves cancellation has been queued
            // for the adapter before the physical writer becomes blocked.
            while taken.load(std::sync::atomic::Ordering::Relaxed) < 5 {
                tokio::task::yield_now().await;
            }
            let sender = adapter.reply_sender();
            let blocker = sender.send_client_text("earlier control write").await.unwrap();
            assert!(wait_for_sent(&sent, "earlier control write").await);
            // Both controls are admitted to the real driver's queue. Neither
            // physical write has started, and the consult receipt no longer
            // exists. Consume the cancellation through the actual adapter.
            assert!(ch.session().is_none());
            adapter.acknowledge(&ch, "old-call", None).await.unwrap();
            adapter.acknowledge(&ch, "other-call", None).await.unwrap();
            assert!(adapter.next_event(&ch).await.unwrap().is_some());
            let barrier = sender.send_client_text("later control write").await.unwrap();
            stall.add_permits(4);
            assert_eq!(blocker.outcome().await.unwrap(), ControlOutcome::Written);
            assert_eq!(barrier.outcome().await.unwrap(), ControlOutcome::Written);
            let writes = sent.lock().unwrap();
            assert!(!writes.iter().any(|frame| frame.contains("old-call")));
            assert!(writes.iter().any(|frame| frame.contains("other-call")));
        })
        .await
        .unwrap();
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
    async fn owned_media_observes_gemini_transcript_without_affecting_control_or_pcm() {
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(br#"{"serverContent":{"inputTranscription":{"text":"ordinary question","finished":true}}}"#.to_vec());
        fake.push_data(br#"{"serverContent":{"outputTranscription":{"text":"interrupted text","finished":false}}}"#.to_vec());
        // Interrupted samples must not reach the transport. Ordered next-turn
        // chunks form one exact frame, not a padded frame per provider chunk.
        scripted_audio(&mut fake, &[1; 480]);
        fake.push_data(br#"{"serverContent":{"interrupted":true}}"#.to_vec());
        scripted_audio(&mut fake, &[2; 480]);
        fake.push_data(br#"{"serverContent":{"turnComplete":true}}"#.to_vec());
        fake.push_data(
            br#"{"serverContent":{"outputTranscription":{"text":"next ","finished":false}}}"#
                .to_vec(),
        );
        fake.push_data(
            br#"{"serverContent":{"outputTranscription":{"text":"answer","finished":true}}}"#
                .to_vec(),
        );
        // A long sequence of valid final provider observations runs past
        // the collector's row limit, before real PCM and delegation.
        for _ in 0..254 {
            fake.push_data(
                br#"{"serverContent":{"inputTranscription":{"text":"more caller speech","finished":true}}}"#.to_vec()
            );
        }
        scripted_audio(&mut fake, &[3; 240]);
        scripted_audio(&mut fake, &[4; 240]);
        fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"voice1","args":{"prompt":"ordinary question"}}]}}"#.to_vec());
        let sent = fake.sent.clone();
        let owner = CancellationToken::new();
        let (endpoint, mut media) = media::admitted_call_media("desk", &owner).unwrap();
        let mut observation = media.observe_transcript().unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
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
        let driver = {
            let ch = ch.clone();
            tokio::spawn(async move {
                ch.run_registered_media_session(media, || {
                    Session::connect_once_with_transport(client_config(&cfg()), fake)
                })
                .await
            })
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
        assert!(observation.take_snapshot().is_none());
        owner.cancel();
        assert!(endpoint.is_closed());
        assert!(!endpoint.capture([8; 320]));
        assert_eq!(endpoint.playback(), [0; 480]);
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let snapshot = observation.take_snapshot().expect("sealed observation");
        use voice_transcript::TranscriptRole;
        assert_eq!(snapshot.turns.len(), 256);
        assert!(snapshot.gap);
        let turns = snapshot
            .turns
            .iter()
            .take(3)
            .map(|row| (row.role, row.text.as_str(), row.finalized))
            .collect::<Vec<_>>();
        assert_eq!(
            turns,
            [
                (TranscriptRole::Caller, "ordinary question", true),
                (TranscriptRole::Assistant, "interrupted text", false),
                (TranscriptRole::Assistant, "next answer", true),
            ]
        );
        assert!(snapshot.interrupted);
        assert!(snapshot.coverage_unknown);
        assert!(observation.take_snapshot().is_none());
        assert!(!snapshot.missing_caller);
        assert!(!snapshot.missing_assistant);
        assert!(!ch.inbound_authority_current(&message).await.unwrap());
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn owned_gemini_ack_survives_capture_ready_under_wire_backpressure() {
        let owner = CancellationToken::new();
        let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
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

        let mut fake = FakeTransport::stalling_writes_after(1, true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"unknown","id":"blocked-ack","args":{}}]}}"#
                .to_vec(),
        );
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"end_session","id":"terminal-ack","args":{}}]}}"#
                .to_vec(),
        );
        let taken = fake.taken.clone();
        let sent = fake.sent.clone();
        let release = fake.stall.clone();
        let session = Session::connect_once_with_transport(client_config(&cfg()), fake)
            .await
            .unwrap();

        // Setup and both ToolCalls are buffered before a blocked physical write
        // stops the actual Gemini driver's command drain.
        tokio::time::timeout(Duration::from_secs(2), async {
            while taken.load(std::sync::atomic::Ordering::Relaxed) < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let held = fill_provider_queue(&session.text_sender()).await;
        assert!(endpoint.capture([7; 320]));
        let mut driver = Box::pin(ch.run_registered_media_session(media, || async { Ok(session) }));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(driver.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;

        // With capture ready and ACK admission pending, the old select
        // consumed the ToolCall then abandoned its ACK. Free the wire and
        // require its ACK before the terminal ACK finishes the call.
        release.add_permits(held.len() + 3);
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .unwrap()
            .unwrap();
        {
            let writes = sent.lock().unwrap();
            let unknown = writes.iter().position(|text| text.contains("blocked-ack"));
            let terminal = writes.iter().position(|text| text.contains("terminal-ack"));
            assert!(matches!((unknown, terminal), (Some(a), Some(b)) if a < b));
        }
        assert!(
            rx.try_recv().is_err(),
            "unknown function dispatched to agent"
        );
        assert!(endpoint.is_closed());
        drop(held);
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn owned_gemini_end_requires_no_pending_consult() {
        for pending in [false, true] {
            let owner = CancellationToken::new();
            let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
            let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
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

            let mut fake = FakeTransport::new(true);
            fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
            if pending {
                fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"consult","args":{"prompt":"check my calendar"}}]}}"#.to_vec());
            } else {
                fake.push_data(br#"{"toolCall":{"functionCalls":[{"name":"unknown","id":"unknown","args":{}}]}}"#.to_vec());
            }
            fake.push_data(
                br#"{"toolCall":{"functionCalls":[{"name":"end_session","id":"end","args":{}}]}}"#
                    .to_vec(),
            );
            let sent = fake.sent.clone();

            let result = tokio::time::timeout(
                Duration::from_secs(2),
                ch.run_registered_media_session(media, || {
                    Session::connect_once_with_transport(client_config(&cfg()), fake)
                }),
            )
            .await
            .unwrap();
            assert!(endpoint.is_closed());
            assert!(ch.session().is_none());
            let acknowledged = |id: &str| {
                let writes = sent.lock().unwrap();
                writes.iter().any(|text| {
                    serde_json::from_str::<serde_json::Value>(text)
                        .ok()
                        .and_then(|value| {
                            value
                                .pointer("/tool_response/functionResponses/0/id")
                                .and_then(serde_json::Value::as_str)
                                .map(|value| value == id)
                        })
                        .unwrap_or(false)
                })
            };
            if pending {
                assert!(result.is_err());
                assert!(!acknowledged("end"));
                let consult = rx.try_recv().unwrap();
                assert!(!ch.inbound_authority_current(&consult).await.unwrap());
            } else {
                assert!(result.is_ok());
                assert!(acknowledged("unknown"));
                assert!(acknowledged("end"));
                assert!(rx.try_recv().is_err());
            }
            listener.abort();
            assert!(listener.await.unwrap_err().is_cancelled());
        }
    }

    #[tokio::test]
    async fn owned_media_rejects_reconnecting_provider() {
        let owner = CancellationToken::new();
        let ch = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        let (tx, _rx) = mpsc::channel(1);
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
        let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        assert!(
            ch.run_registered_media_session(media, || Session::connect_with_transport(
                client_config(&cfg()),
                fake,
                no_reconnect()
            ))
            .await
            .is_err()
        );
        assert!(endpoint.is_closed());
        listener.abort();
        assert!(listener.await.unwrap_err().is_cancelled());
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
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session(None).await;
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
    async fn gated_reconnect_session(
        initial_frame: Option<&[u8]>,
    ) -> (
        Session,
        Arc<Mutex<Vec<String>>>,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let mut first = FakeTransport::new(false);
        first.push_data(br#"{"setupComplete":{}}"#.to_vec());
        if let Some(frame) = initial_frame {
            first.push_data(frame.to_vec());
        }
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
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session(None).await;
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
        let (session, second_sent, release_tx, entered_rx) = gated_reconnect_session(None).await;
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

    async fn fill_provider_queue(filler: &ClientTextSender) -> Vec<ControlReceipt> {
        // Fill the queue to its bound. Capacity is the crate's business, so
        // find the edge instead of naming it: push until one enqueue parks.
        // These receipts are held, not dropped, so nothing frees a slot.
        // Bounded: if a change ever lets the driver drain while it is parked,
        // an unbounded loop would spin and CI would report a timeout with no
        // diagnostic instead of naming the broken premise.
        let mut held = Vec::new();
        let mut full = false;
        for _ in 0..4096 {
            match tokio::time::timeout(
                std::time::Duration::from_millis(1),
                filler.send_client_text("filler"),
            )
            .await
            {
                Ok(outcome) => held.push(outcome.expect("the queue must still be open")),
                // That enqueue parked: the queue is full, and cancelling it
                // leaves nothing behind (no command was accepted).
                Err(_) => {
                    full = true;
                    break;
                }
            }
        }
        assert!(
            full && held.len() > 1,
            "the test only means anything with the queue actually full, got {} queued",
            held.len()
        );

        held
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_that_waits_for_queue_room_fails_inside_the_same_budget() {
        // The budget has to cover getting into the queue, not just the wait
        // for the write: with the queue full the reply has no deadline of its
        // own, and the orchestrator's relay would park there for as long as
        // the queue stayed full.
        let (session, _second_sent, _release_tx, entered_rx) = gated_reconnect_session(None).await;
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
        let _held = fill_provider_queue(&filler).await;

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
    async fn stop_releases_call_while_consult_admission_is_backpressured() {
        let mut fake = FakeTransport::new(true);
        fake.push_data(br#"{"setupComplete":{}}"#.to_vec());
        fake.push_data(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"c1","args":{"prompt":"blocked consult"}}]}}"#
                .to_vec(),
        );
        let taken = fake.taken.clone();
        let session = Session::connect_with_transport(client_config(&cfg()), fake, no_reconnect())
            .await
            .unwrap();
        let ch = SpeechToSpeechChannel::new("desk");
        let (tx, mut rx) = mpsc::channel(1);
        let permit = tx.clone().reserve_owned().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while taken.load(std::sync::atomic::Ordering::Relaxed) < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut driver = Box::pin(ch.run_session(session, tx));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(driver.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(ch.session_id().is_some());
        ch.stop().await;
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .expect("stop must not wait for dispatcher capacity")
            .unwrap();
        assert!(ch.session_id().is_none());
        assert!(rx.try_recv().is_err());
        drop(permit);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_releases_call_while_ack_admission_is_backpressured() {
        let (session, second_sent, release, entered) = gated_reconnect_session(Some(
            br#"{"toolCall":{"functionCalls":[{"name":"consult_agent","id":"blocked-ack","args":{"prompt":"real consult"}}]}}"#,
        )).await;
        let filler = session.text_sender();
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .unwrap()
            .unwrap();
        // The prior ToolCall is buffered before reconnect can start. Driver
        // cannot consume any command while the factory is gated.
        let held = fill_provider_queue(&filler).await;
        let ch = SpeechToSpeechChannel::new("desk");
        let (tx, mut rx) = mpsc::channel(1);
        let mut driver = Box::pin(ch.run_session(session, tx));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(driver.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        let consult = rx
            .try_recv()
            .expect("actual consult must be admitted before ACK can wait");
        assert_eq!(consult.content, "real consult");
        assert!(ch.session_id().is_some());
        ch.stop().await;
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .expect("stop must not wait for provider queue")
            .unwrap();
        assert!(ch.session_id().is_none());
        assert!(second_sent.lock().unwrap().is_empty());
        drop(held);
        drop(release);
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
