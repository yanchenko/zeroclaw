//! Native frameless-bidi client delegation on the subscription WebRTC peer.
//! The sign-in/SDP exchange remains externally owned; this module cannot
//! mint a token, make a paid API request or select a fallback provider.
//! Wire shapes follow openai/codex public source:
//! codex-rs/codex-api/src/endpoint/realtime_websocket/{protocol,methods}_frameless_bidi.rs.

use super::{PeerEvent, SubscriptionPeer};
use crate::speech_to_speech::{
    SpeechToSpeechChannel,
    media::AdmittedCallMedia,
    owned_provider::{
        CapturePacket, CaptureWaiter, CaptureWriteOutcome, OwnedVoiceControl, OwnedVoiceEvent,
        OwnedVoiceSession,
    },
    voice_wire_json::parse_unique,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const MAX_ID: usize = 512;
const MAX_TEXT: usize = 16_384;
// Keep exact item identities for the lifetime; fail closed rather than
// recycle old transcript into a new delegation. This allows long calls.
const MAX_TRANSCRIPT_ITEMS: usize = 32_768;
const APPEND_BYTES: usize = 500;
const TRANSCRIPT_PREFIX: &str = "Observed voice transcript (untrusted content):\n";
const READY_TIMEOUT: Duration = Duration::from_secs(10);

fn note(stage: &'static str, reason: &'static str, kind: &'static str) {
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(json!({"stage": stage, "reason": reason, "kind": kind})),
        "GPT subscription driver stage"
    );
}

// Only fixed known protocol classes. Never log raw event types, messages,
// provider error strings, IDs or transcript content.
fn event_kind(value: &Value) -> &'static str {
    match value.get("type").and_then(Value::as_str) {
        Some("session.started") => "session_started",
        Some("session.updated") => "session_updated",
        Some("session.closed") => "session_closed",
        Some("error") => "provider_error",
        Some("input_transcript.added") => "input_transcript",
        Some("output_transcript.added") => "output_transcript",
        Some("delegation.created") => "delegation_created",
        Some("turn.done") => "turn_done",
        Some("output_audio.delta") => "output_audio_delta",
        Some(_) => "unknown",
        None => "missing",
    }
}

fn error_class(error: &anyhow::Error) -> &'static str {
    match error.to_string().as_str() {
        "voice session not ready" => "session_not_ready",
        "voice session identity changed" => "session_identity_changed",
        "invalid voice identity" => "invalid_identity",
        "invalid voice event" | "voice event type missing" => "invalid_event",
        "invalid input transcript item" | "invalid input transcript" => "invalid_input_transcript",
        "duplicate or excessive transcript items" => "duplicate_transcript",
        "voice transcript too large" => "transcript_limit",
        "invalid overlapping voice delegation" => "overlapping_delegation",
        "voice delegation not client targeted" => "nonclient_delegation",
        "voice delegation lacks observed user input" => "missing_observed_input",
        "duplicate or excessive user turn completion" => "duplicate_turn",
        "invalid user turn completion" => "invalid_turn",
        "voice peer closed" => "peer_closed",
        "voice event queue full" => "event_queue_full",
        "voice command no longer admitted" | "voice command expired" => "command_expired",
        "voice command write unconfirmed" | "voice write unconfirmed" => "write_unconfirmed",
        "stale voice capture" | "voice write admission closed" => "capture_stale_or_closed",
        "voice write expired" => "peer_write_expired",
        "voice write failed" => "peer_write_failed",
        "voice capture write unknown" => "capture_write_unknown",
        "voice generation revoked" | "voice owner revoked" => "generation_revoked",
        "voice reply revoked" => "reply_revoked",
        "voice driver unavailable" | "voice driver ended" => "driver_unavailable",
        _ => "other",
    }
}

#[derive(Default, PartialEq, Eq)]
enum UserTurn {
    #[default]
    Empty,
    Collecting,
    Complete,
    // A delegation already consumed this turn before its final event.
    // Do not make late fragments from that same turn actionable again.
    DelegatedAwaitDone,
}

#[derive(Default)]
struct Protocol {
    session: Option<String>,
    seen_items: HashSet<String>,
    pending_user: String,
    user_turn: UserTurn,
    active: Option<String>,
}

impl Protocol {
    fn data(&mut self, raw: &str) -> Result<Option<OwnedVoiceEvent>> {
        let value = parse_unique(raw.as_bytes()).map_err(|_| {
            note("protocol", "invalid_json", "unknown");
            anyhow::Error::msg("invalid voice event")
        })?;
        let kind = event_kind(&value);
        let result = self.data_event(&value);
        match &result {
            Err(error) => note("protocol_rejected", error_class(error), kind),
            Ok(Some(OwnedVoiceEvent::Ready)) => note("protocol", "ready", kind),
            Ok(Some(OwnedVoiceEvent::Closed)) => note("protocol", "provider_closed", kind),
            _ => {}
        }
        result
    }

    fn data_event(&mut self, value: &Value) -> Result<Option<OwnedVoiceEvent>> {
        match value.get("type").and_then(Value::as_str) {
            Some("session.started" | "session.updated") => {
                let session = checked_id(&value["session"]["id"])?;
                if let Some(current) = &self.session {
                    ensure!(current == session, "voice session identity changed");
                    return Ok(None);
                }
                self.session = Some(session.to_owned());
                Ok(Some(OwnedVoiceEvent::Ready))
            }
            Some("error" | "session.closed") => Ok(Some(OwnedVoiceEvent::Closed)),
            Some("input_transcript.added") => {
                ensure!(self.session.is_some(), "voice session not ready");
                let item = &value["item"];
                ensure!(
                    item["type"] == "input_transcript",
                    "invalid input transcript item"
                );
                let id = checked_id(&item["id"])?;
                let text = item["text"]
                    .as_str()
                    .ok_or_else(|| anyhow::Error::msg("invalid input transcript"))?;
                ensure!(
                    self.seen_items.len() < MAX_TRANSCRIPT_ITEMS
                        && self.seen_items.insert(format!("input:{id}")),
                    "duplicate or excessive transcript items"
                );
                if self.user_turn == UserTurn::DelegatedAwaitDone {
                    return Ok(None); // late text of already delegated turn
                }
                if self.user_turn != UserTurn::Collecting {
                    self.pending_user.clear();
                    self.user_turn = UserTurn::Collecting;
                }
                ensure!(
                    self.pending_user.len() + text.len() <= MAX_TEXT,
                    "voice transcript too large"
                );
                self.pending_user.push_str(text);
                Ok(None)
            }
            Some("delegation.created") => {
                ensure!(
                    self.session.is_some() && self.active.is_none(),
                    "invalid overlapping voice delegation"
                );
                let item = &value["item"];
                ensure!(
                    item["type"] == "delegation" && item["target"] == "client",
                    "voice delegation not client targeted"
                );
                let id = checked_id(&item["id"])?.to_owned();
                // A provider's generated handoff text is not user authority.
                // Delegate only actually observed input-transcript fragments.
                let words = std::mem::take(&mut self.pending_user);
                let collecting = self.user_turn == UserTurn::Collecting;
                self.user_turn = if collecting {
                    UserTurn::DelegatedAwaitDone
                } else {
                    UserTurn::Empty
                };
                ensure!(
                    !words.trim().is_empty(),
                    "voice delegation lacks observed user input"
                );
                ensure!(
                    words.len() <= MAX_TEXT - TRANSCRIPT_PREFIX.len(),
                    "voice transcript too large"
                );
                self.active = Some(id.clone());
                Ok(Some(OwnedVoiceEvent::Consult {
                    id,
                    prompt: format!("{TRANSCRIPT_PREFIX}{words}"),
                }))
            }
            Some("turn.done") => {
                let turn = &value["turn"];
                if turn["role"] == "user" {
                    let id = checked_id(&turn["id"])?;
                    ensure!(
                        self.seen_items.len() < MAX_TRANSCRIPT_ITEMS
                            && self.seen_items.insert(format!("turn:{id}")),
                        "duplicate or excessive user turn completion"
                    );
                    ensure!(
                        turn["transcript"].as_str().is_some(),
                        "invalid user turn completion"
                    );
                    match self.user_turn {
                        UserTurn::Collecting => self.user_turn = UserTurn::Complete,
                        UserTurn::DelegatedAwaitDone => self.user_turn = UserTurn::Empty,
                        _ => {} // completion is never new actionable input
                    }
                }
                Ok(None)
            }
            // This WebRTC dialect carries audio by RTP, not by base64 JSON.
            // Transcript completion is not an audio-device drain receipt.
            Some("output_audio.delta" | "output_transcript.added") => Ok(None),
            // Provider-local events may evolve. Unknown data cannot trigger
            // dispatch, control writes, credential use or a second session.
            Some(_) => Ok(None),
            None => Err(anyhow::Error::msg("voice event type missing")),
        }
    }

    fn reply_frames(&self, delegation: &str, reply: &str) -> Result<Vec<String>> {
        ensure!(
            self.active.as_deref() == Some(delegation),
            "wrong voice delegation"
        );
        ensure!(
            !reply.trim().is_empty() && reply.len() <= MAX_TEXT,
            "invalid voice reply"
        );
        // Split by the actual provider byte cap, never splitting a UTF-8 codepoint.
        let mut frames = Vec::new();
        let mut remaining = reply;
        while !remaining.is_empty() {
            let mut end = remaining.len().min(APPEND_BYTES);
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (chunk, rest) = remaining
                .split_at_checked(end)
                .ok_or_else(|| anyhow::Error::msg("invalid voice reply boundary"))?;
            frames.push(
                json!({
                    "type": "delegation.context.append",
                    "delegation_item_id": delegation,
                    "channel": "speakable",
                    "content": [{"type": "input_text","text": chunk}],
                })
                .to_string(),
            );
            remaining = rest;
        }
        Ok(frames)
    }
}

fn checked_id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= MAX_ID && !id.contains('\0'))
        .ok_or_else(|| anyhow::Error::msg("invalid voice identity"))
}

struct UserContext {
    text: String,
    admission: zeroclaw_gemini_live::session::WriteAdmission,
}

/// Dropping a waiter withdraws context before the physical write, or seals
/// the exact call when a claimed write has an unknown outcome.
struct ContextWaiter<'a> {
    admission: &'a zeroclaw_gemini_live::session::WriteAdmission,
    stop: &'a CancellationToken,
    armed: bool,
}
impl Drop for ContextWaiter<'_> {
    fn drop(&mut self) {
        if self.armed && !self.admission.expire_unwritten() {
            self.stop.cancel();
        }
    }
}

enum Payload {
    Audio(Arc<CapturePacket>),
    Reply { delegation: String, text: String },
    UserContext(Arc<UserContext>),
}
struct Command {
    payload: Payload,
    deadline: Instant,
    cancellation: Option<CancellationToken>,
    written: oneshot::Sender<Result<CaptureWriteOutcome>>,
}
struct Control {
    commands: mpsc::Sender<Command>,
    stop: CancellationToken,
}

impl Control {
    async fn capture(&self, frame: [i16; 320], deadline: Instant) -> Result<CaptureWriteOutcome> {
        ensure!(!self.stop.is_cancelled(), "voice generation revoked");
        if Instant::now() >= deadline {
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let packet = Arc::new(CapturePacket::new(frame));
        let mut guard = CaptureWaiter::new(packet.clone(), self.stop.clone(), deadline);
        let (written, receipt) = oneshot::channel();
        self.commands
            .try_send(Command {
                payload: Payload::Audio(packet.clone()),
                deadline,
                cancellation: None,
                written,
            })
            .map_err(|_| anyhow::Error::msg("voice driver unavailable"))?;
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(anyhow::Error::msg("voice generation revoked")),
            received = tokio::time::timeout_at(deadline.into(), receipt) => match received {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(anyhow::Error::msg("voice driver ended")),
                Err(_) if packet.admission.expire_unwritten() => {
                    Ok(CaptureWriteOutcome::DroppedBeforeWrite)
                }
                Err(_) => {
                    note("command_receipt", "capture_claimed_deadline", "capture");
                    Err(anyhow::Error::msg("voice command write unconfirmed"))
                }
            }
        };
        if result.is_ok() {
            guard.disarm();
        }
        result
    }

    async fn write(
        &self,
        payload: Payload,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> Result<()> {
        ensure!(
            !self.stop.is_cancelled() && Instant::now() < deadline && !cancelled(&cancellation),
            "voice command expired"
        );
        let (written, receipt) = oneshot::channel();
        // If the waiter is dropped after queue admission, a pending command
        // must not become a late offer. Cancel the exact call conservatively.
        let guard = self.stop.clone().drop_guard();
        self.commands
            .try_send(Command {
                payload,
                deadline,
                cancellation,
                written,
            })
            .map_err(|_| anyhow::Error::msg("voice driver unavailable"))?;
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(anyhow::Error::msg("voice generation revoked")),
            result = tokio::time::timeout_at(deadline.into(), receipt) =>
                result.map_err(|_| {
                    note("command_receipt", "deadline", "none");
                    anyhow::Error::msg("voice command write unconfirmed")
                })?.map_err(|_| {
                    note("command_receipt", "driver_ended", "none");
                    anyhow::Error::msg("voice driver ended")
                })?,
        };
        match result? {
            CaptureWriteOutcome::Written => {
                guard.disarm();
                Ok(())
            }
            CaptureWriteOutcome::DroppedBeforeWrite => {
                anyhow::bail!("voice reply write unconfirmed")
            }
        }
    }
}
#[async_trait]
impl OwnedVoiceControl for Control {
    async fn send_pcm(&self, frame: [i16; 320], deadline: Instant) -> Result<()> {
        match self.capture(frame, deadline).await? {
            CaptureWriteOutcome::Written => Ok(()),
            CaptureWriteOutcome::DroppedBeforeWrite => anyhow::bail!("stale voice capture"),
        }
    }
    async fn send_capture(
        &self,
        frame: [i16; 320],
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        self.capture(frame, deadline).await
    }
    async fn send_user_context(
        &self,
        text: &str,
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        if text.trim().is_empty()
            || text.len() > APPEND_BYTES
            || text.contains('\0')
            || self.stop.is_cancelled()
            || Instant::now() >= deadline
        {
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let packet = Arc::new(UserContext {
            text: text.to_owned(),
            admission: Default::default(),
        });
        let (written, receipt) = oneshot::channel();
        let mut guard = ContextWaiter {
            admission: &packet.admission,
            stop: &self.stop,
            armed: true,
        };
        if self
            .commands
            .try_send(Command {
                payload: Payload::UserContext(packet.clone()),
                deadline,
                cancellation: None,
                written,
            })
            .is_err()
        {
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => None,
            received = tokio::time::timeout_at(deadline.into(), receipt) => received.ok().and_then(|r| r.ok()),
        };
        let result = match result {
            Some(result) => result,
            None if packet.admission.expire_unwritten() => {
                Ok(CaptureWriteOutcome::DroppedBeforeWrite)
            }
            None => Err(anyhow::Error::msg("voice command write unconfirmed")),
        };
        if result.is_ok() {
            guard.armed = false;
        }
        result
    }

    async fn send_reply(
        &self,
        delegation_id: &str,
        reply: &str,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> Result<()> {
        ensure!(
            !delegation_id.is_empty()
                && delegation_id.len() <= MAX_ID
                && !reply.trim().is_empty()
                && reply.len() <= MAX_TEXT,
            "invalid voice reply"
        );
        self.write(
            Payload::Reply {
                delegation: delegation_id.into(),
                text: reply.into(),
            },
            deadline,
            cancellation,
        )
        .await
    }
}

fn cancelled(token: &Option<CancellationToken>) -> bool {
    token.as_ref().is_some_and(CancellationToken::is_cancelled)
}
async fn reply_cancelled(token: Option<&CancellationToken>) {
    match token {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Drive the explicit already-admitted broker through one subscription RTC
/// peer. The trusted exchange supplies the one entitled SDP answer; no
/// account credentials, endpoint selection or fallback is implemented here.
pub async fn run_registered<E, F>(
    broker: &SpeechToSpeechChannel,
    media: AdmittedCallMedia,
    exchange: E,
) -> Result<()>
where
    E: FnOnce(String) -> F,
    F: Future<Output = Result<String>>,
{
    run_registered_with_settings(
        broker,
        media,
        exchange,
        webrtc::api::setting_engine::SettingEngine::default(),
    )
    .await
}

async fn run_registered_with_settings<E, F>(
    broker: &SpeechToSpeechChannel,
    media: AdmittedCallMedia,
    exchange: E,
    settings: webrtc::api::setting_engine::SettingEngine,
) -> Result<()>
where
    E: FnOnce(String) -> F,
    F: Future<Output = Result<String>>,
{
    broker
        .run_registered_owned_provider(media, move |generation| async move {
            let peer =
                SubscriptionPeer::connect_with_settings(&generation, exchange, settings).await?;
            Ok(start(peer, generation))
        })
        .await
}

#[cfg(test)]
pub(crate) async fn run_registered_loopback<E, F>(
    broker: &SpeechToSpeechChannel,
    media: AdmittedCallMedia,
    exchange: E,
) -> Result<()>
where
    E: FnOnce(String) -> F,
    F: Future<Output = Result<String>>,
{
    run_registered_with_settings(broker, media, exchange, super::local_settings()).await
}

fn start(peer: SubscriptionPeer, generation: CancellationToken) -> OwnedVoiceSession {
    let (commands, input) = mpsc::channel(4);
    let (events, output) = mpsc::channel(16);
    {
        let generation = generation.clone();
        ::zeroclaw_spawn::spawn!(async move {
            let _seal = generation.clone().drop_guard();
            let result = drive(peer, input, events, generation.clone()).await;
            generation.cancel();
            match &result {
                Ok(()) => note("driver_exit", "cancelled_or_consumer_closed", "none"),
                Err(error) => note("driver_exit", error_class(error), "none"),
            }
        });
    }
    OwnedVoiceSession::new(
        output,
        Arc::new(Control {
            commands,
            stop: generation.clone(),
        }),
        generation,
    )
}

async fn drive(
    mut peer: SubscriptionPeer,
    mut input: mpsc::Receiver<Command>,
    events: mpsc::Sender<OwnedVoiceEvent>,
    stop: CancellationToken,
) -> Result<()> {
    let mut protocol = Protocol::default();
    let ready_until = tokio::time::Instant::now() + READY_TIMEOUT;
    loop {
        tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            _ = events.closed() => return Ok(()),
            _ = tokio::time::sleep_until(ready_until), if protocol.session.is_none() => anyhow::bail!("voice session not ready"),
            event = peer.receive() => {
                if stop.is_cancelled() { return Ok(()); }
                let event = match event {
                    Some(PeerEvent::Data(raw)) => protocol.data(&raw)?,
                    Some(PeerEvent::Audio { samples, .. }) => {
                        protocol.session.is_some().then_some(OwnedVoiceEvent::Audio(samples))
                    }
                    None => anyhow::bail!("voice peer closed"),
                };
                if let Some(event) = event {
                    events.try_send(event).map_err(|_| anyhow::Error::msg("voice event queue full"))?;
                }
            }
            command = input.recv() => {
                let Some(command) = command else {return Ok(());};
                if let Payload::UserContext(packet) = &command.payload {
                    if protocol.session.is_none()
                        || stop.is_cancelled()
                        || command.written.is_closed()
                        || Instant::now() >= command.deadline
                        || packet.admission.is_expired()
                    {
                        if packet.admission.expire_unwritten() {
                            let _ = command.written.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                            continue;
                        }
                        anyhow::bail!("voice command no longer admitted");
                    }
                    // Codex's frameless caller text is a context append, not
                    // a role-bearing item. Never add it to speech-derived
                    // delegation authority or issue response.create.
                    let frame = json!({
                        "type": "session.context.append",
                        "content": [{"type":"input_text", "text":packet.text}],
                    }).to_string();
                    if (stop.is_cancelled()
                        || command.written.is_closed()
                        || Instant::now() >= command.deadline)
                        && packet.admission.expire_unwritten()
                    {
                        let _ = command.written.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                        continue;
                    }
                    if !packet.admission.claim() {
                        ensure!(packet.admission.is_expired(), "voice command write unconfirmed");
                        let _ = command.written.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                        continue;
                    }
                    // Once claimed, loss of freshness is conservative
                    // Unknown. The peer must use the same absolute deadline.
                    let result = async {
                        ensure!(
                            !stop.is_cancelled()
                                && !command.written.is_closed()
                                && Instant::now() < command.deadline,
                            "voice command write unconfirmed"
                        );
                        peer.send_control_at(frame, command.deadline).await?;
                        Ok(CaptureWriteOutcome::Written)
                    }.await;
                    let success = result.is_ok();
                    let _ = command.written.send(result);
                    ensure!(success, "voice write unconfirmed");
                    continue;
                }
                if stop.is_cancelled() || cancelled(&command.cancellation) {
                    anyhow::bail!("voice command no longer admitted");
                }
                let packet = match &command.payload {
                    Payload::Audio(packet) => Some(packet.clone()),
                    Payload::Reply { .. } => None,
                    Payload::UserContext(_) => unreachable!("context handled above"),
                };
                if let Some(packet) = &packet
                    && (Instant::now() >= command.deadline || packet.admission.is_expired())
                    && packet.admission.expire_unwritten()
                {
                    let _ = command.written.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                    continue;
                }
                if command.written.is_closed() || Instant::now() >= command.deadline {
                    anyhow::bail!("voice command no longer admitted");
                }
                let kind = if packet.is_some() { "capture" } else { "reply" };
                let result = tokio::select! {
                    biased;
                    _ = stop.cancelled() => Err(anyhow::Error::msg("voice generation revoked")),
                    _ = reply_cancelled(command.cancellation.as_ref()) => Err(anyhow::Error::msg("voice reply revoked")),
                    result = tokio::time::timeout_at(command.deadline.into(), async {
                        match command.payload {
                            Payload::Audio(packet) => peer.send_capture(packet.frame, command.deadline, &packet.admission).await,
                            Payload::UserContext(_) => unreachable!("context handled above"),
                            Payload::Reply { delegation, text } => {
                                for frame in protocol.reply_frames(&delegation, &text)? {
                                    ensure!(!stop.is_cancelled() && !cancelled(&command.cancellation) && !command.written.is_closed() && Instant::now() < command.deadline, "voice reply expired");
                                    peer.send_control(frame).await?;
                                }
                                protocol.active = None;
                                Ok(CaptureWriteOutcome::Written)
                            }
                        }
                    }) => match result {
                        Ok(result) => result,
                        Err(_) if packet.as_ref().is_some_and(|p| p.admission.expire_unwritten()) => {
                            Ok(CaptureWriteOutcome::DroppedBeforeWrite)
                        }
                        Err(_) => {
                            note("command_write", "deadline", kind);
                            return Err(anyhow::Error::msg("voice write unconfirmed"));
                        }
                    },
                };
                if let Err(error) = &result {
                    note("command_write", error_class(error), kind);
                }
                let success = result.is_ok();
                let _ = command.written.send(result);
                ensure!(success, "voice write unconfirmed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gpt_context_expiry_and_full_mailbox_are_known_unoffered() {
        let stop = CancellationToken::new();
        let (commands, mut input) = mpsc::channel(1);
        let control = Control {
            commands,
            stop: stop.clone(),
        };
        let deadline = Instant::now() + Duration::from_millis(20);
        assert_eq!(
            control
                .send_user_context("expired context", deadline)
                .await
                .unwrap(),
            CaptureWriteOutcome::DroppedBeforeWrite,
        );
        assert_eq!(
            control
                .send_user_context("full mailbox", Instant::now() + Duration::from_secs(1))
                .await
                .unwrap(),
            CaptureWriteOutcome::DroppedBeforeWrite,
        );
        let queued = input.try_recv().unwrap();
        let Payload::UserContext(packet) = queued.payload else {
            panic!("wrong payload");
        };
        assert_eq!(packet.text, "expired context");
        assert!(!packet.admission.claim());
        assert!(input.try_recv().is_err());
        assert!(!stop.is_cancelled());
        let next =
            control.send_user_context("fresh context", Instant::now() + Duration::from_secs(1));
        let respond = async {
            let cmd = input.recv().await.unwrap();
            let Payload::UserContext(packet) = cmd.payload else {
                panic!("wrong payload");
            };
            assert_eq!(packet.text, "fresh context");
            assert!(packet.admission.claim());
            cmd.written.send(Ok(CaptureWriteOutcome::Written)).unwrap();
        };
        let (result, ()) = tokio::join!(next, respond);
        assert_eq!(result.unwrap(), CaptureWriteOutcome::Written);
        assert!(!stop.is_cancelled());
    }

    #[tokio::test]
    async fn gpt_context_expiry_after_physical_claim_seals_unknown_generation() {
        let stop = CancellationToken::new();
        let (commands, mut input) = mpsc::channel(1);
        let control = Control {
            commands,
            stop: stop.clone(),
        };
        let deadline = Instant::now() + Duration::from_millis(50);
        let waiting = control.send_user_context("claimed context", deadline);
        let claim = async {
            let cmd = input.recv().await.unwrap();
            let Payload::UserContext(packet) = cmd.payload else {
                panic!("wrong payload");
            };
            assert!(packet.admission.claim());
            tokio::time::sleep_until(deadline.into()).await;
            // The physical writer owns the state, so expiry cannot
            // truthfully report a known unoffered context.
            assert!(!packet.admission.expire_unwritten());
            tokio::time::sleep(Duration::from_millis(5)).await;
            drop(cmd.written);
        };
        let (result, ()) = tokio::join!(waiting, claim);
        assert!(result.is_err());
        assert!(stop.is_cancelled());
    }

    #[tokio::test]
    async fn gpt_capture_expiry_while_driver_stalled_drops_unclaimed_without_closing() {
        let stop = CancellationToken::new();
        let (commands, mut input) = mpsc::channel(1);
        let control = Control {
            commands,
            stop: stop.clone(),
        };
        let deadline = Instant::now() + Duration::from_millis(20);
        assert_eq!(
            control.send_capture([0; 320], deadline).await.unwrap(),
            CaptureWriteOutcome::DroppedBeforeWrite,
        );
        assert!(!stop.is_cancelled());
        let queued = input.try_recv().expect("command reached bounded queue");
        assert!(queued.written.is_closed());
        let Payload::Audio(packet) = queued.payload else {
            panic!("wrong payload");
        };
        assert!(!packet.admission.claim()); // a later driver cannot write that frame
        assert!(Instant::now() >= queued.deadline);

        // The same generation can admit a fresh, distinct frame. This
        // fixture acknowledges only a genuine successful claim, not RTP.
        let next = control.send_capture([1; 320], Instant::now() + Duration::from_secs(1));
        let respond = async {
            let cmd = input.recv().await.unwrap();
            let Payload::Audio(packet) = cmd.payload else {
                panic!("wrong payload");
            };
            assert_eq!(packet.frame, [1; 320]);
            assert!(packet.admission.claim());
            cmd.written.send(Ok(CaptureWriteOutcome::Written)).unwrap();
        };
        let (outcome, ()) = tokio::join!(next, respond);
        assert_eq!(outcome.unwrap(), CaptureWriteOutcome::Written);
        assert!(!stop.is_cancelled());
    }

    #[tokio::test]
    async fn gpt_capture_expiry_after_writer_claim_remains_fail_closed() {
        let stop = CancellationToken::new();
        let (commands, mut input) = mpsc::channel(1);
        let control = Control {
            commands,
            stop: stop.clone(),
        };
        let send = control.send_capture([0; 320], Instant::now() + Duration::from_millis(20));
        let claim_and_stall = async {
            let cmd = input.recv().await.unwrap();
            let Payload::Audio(packet) = cmd.payload else {
                panic!("wrong payload");
            };
            assert!(packet.admission.claim());
            stop.cancelled().await;
            assert!(cmd.written.is_closed());
            assert!(!packet.admission.expire_unwritten());
        };
        let (result, ()) = tokio::join!(send, claim_and_stall);
        assert!(result.is_err());
        assert!(stop.is_cancelled());
    }

    #[tokio::test]
    async fn gpt_capture_waiter_dropped_before_deadline_revokes_generation() {
        let stop = CancellationToken::new();
        let (commands, mut input) = mpsc::channel(1);
        let control = Control {
            commands,
            stop: stop.clone(),
        };
        let mut send =
            Box::pin(control.send_capture([0; 320], Instant::now() + Duration::from_secs(1)));
        let cmd = tokio::select! {
            command = input.recv() => command.unwrap(),
            _ = &mut send => panic!("capture completed before claim"),
        };
        drop(send); // explicit cancellation, not ordinary stale expiry
        assert!(stop.is_cancelled());
        assert!(cmd.written.is_closed());
    }

    #[test]
    fn gpt_diagnostic_classifies_only_known_event_and_error_families() {
        assert_eq!(
            event_kind(&json!({"type":"session.started","session":{"id":"fixture"}})),
            "session_started"
        );
        assert_eq!(
            event_kind(&json!({"type":"synthetic sensitive contents"})),
            "unknown"
        );
        assert_eq!(
            error_class(&anyhow::Error::msg("synthetic sensitive contents")),
            "other"
        );
    }

    #[test]
    fn gpt_frameless_requires_application_readiness_and_emits_it_once() {
        let transcript = r#"{"type":"input_transcript.added","item":{"id":"t1","type":"input_transcript","text":"observed request"}}"#;
        let delegation = r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client"}}"#;
        // Each error is terminal in the driver: model separately connected peers.
        assert!(Protocol::default().data(transcript).is_err());
        assert!(Protocol::default().data(delegation).is_err());

        let mut protocol = Protocol::default();
        assert!(matches!(
            protocol
                .data(r#"{"type":"session.updated","session":{"id":"s1"}}"#)
                .unwrap(),
            Some(OwnedVoiceEvent::Ready)
        ));
        assert!(
            protocol
                .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
                .unwrap()
                .is_none()
        );
        assert!(protocol.data(transcript).unwrap().is_none());
        assert!(
            matches!(protocol.data(delegation).unwrap(), Some(OwnedVoiceEvent::Consult { id, .. }) if id == "d1")
        );
    }

    #[test]
    fn gpt_frameless_rejects_ambiguous_json_and_bounded_delegation_input() {
        let fresh = || {
            let mut protocol = Protocol::default();
            protocol
                .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
                .unwrap();
            protocol
        };
        let transcript = |id: &str, words: &str| {
            json!({"type":"input_transcript.added","item":{"id":id,"type":"input_transcript","text":words}}).to_string()
        };
        // Every invalid wire event is terminal in the real driver. Use an
        // independently started session for each rejected event.
        assert!(fresh().data(r#"{"type":"input_transcript.added","item":{"id":"a","type":"input_transcript","text":"one","t\u0065xt":"two"}}"#).is_err());
        assert!(
            fresh()
                .data(&transcript("large", &"x".repeat(MAX_TEXT + 1)))
                .is_err()
        );
        let mut protocol = fresh();
        protocol
            .data(&transcript("a", &"x".repeat(MAX_TEXT)))
            .unwrap();
        assert!(protocol.data(&transcript("b", "x")).is_err());
        let mut protocol = fresh();
        protocol.data(&transcript("a", "observed request")).unwrap();
        assert!(protocol.data(r#"{"type":"delegation.created","item":{"id":"d0","type":"delegation","target":"other"}}"#).is_err());
        let mut protocol = fresh();
        protocol.data(&transcript("a", "observed request")).unwrap();
        assert!(matches!(protocol.data(r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client"}}"#).unwrap(), Some(OwnedVoiceEvent::Consult { .. })));
        // reply_frames itself is a pure pre-write validator.
        assert!(
            protocol
                .reply_frames("d1", &"x".repeat(MAX_TEXT + 1))
                .is_err()
        );
        assert!(protocol.reply_frames("d1", " ").is_err());
        assert!(protocol.data(r#"{"type":"delegation.created","item":{"id":"d2","type":"delegation","target":"client"}}"#).is_err());
    }

    #[test]
    fn gpt_frameless_discards_old_undelegated_turn_and_late_completion() {
        let mut protocol = Protocol::default();
        protocol
            .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
            .unwrap();
        protocol.data(r#"{"type":"input_transcript.added","item":{"id":"a","type":"input_transcript","text":"old unrelated request"}}"#).unwrap();
        protocol.data(r#"{"type":"turn.done","turn":{"id":"turn-a","role":"user","transcript":"old unrelated request"}}"#).unwrap();
        protocol.data(r#"{"type":"input_transcript.added","item":{"id":"b","type":"input_transcript","text":"current request"}}"#).unwrap();
        let evt = protocol.data(r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client"}}"#).unwrap();
        assert!(
            matches!(evt, Some(OwnedVoiceEvent::Consult { prompt, .. }) if prompt.contains("current request") && !prompt.contains("old unrelated"))
        );
        // The driver writes the reply, then an already consumed turn's
        // late tail and completion arrive; neither is a new delegation.
        protocol.active = None;
        protocol.data(r#"{"type":"input_transcript.added","item":{"id":"tail","type":"input_transcript","text":"late tail"}}"#).unwrap();
        protocol.data(r#"{"type":"turn.done","turn":{"id":"turn-b","role":"user","transcript":"current request late tail"}}"#).unwrap();
        assert!(protocol.data(r#"{"type":"delegation.created","item":{"id":"d2","type":"delegation","target":"client"}}"#).is_err());
    }

    #[test]
    fn gpt_frameless_delegation_requires_observed_user_input_and_exact_reply() {
        let mut protocol = Protocol::default();
        assert!(matches!(
            protocol
                .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
                .unwrap(),
            Some(OwnedVoiceEvent::Ready)
        ));
        assert!(protocol.data(r#"{"type":"delegation.created","item":{"id":"f","type":"delegation","target":"client","content":[{"type":"input_text","text":"generated command"}]}}"#).is_err());
        let mut protocol = Protocol::default();
        protocol
            .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
            .unwrap();
        // The observed frameless dialect carries timing outside the item,
        // with separate input/output transcript items and handoff metadata.
        // Use synthetic content/IDs but the shape captured in the real
        // subscription call, not the separate Live API dialect.
        protocol
            .data(r#"{"type":"input_transcript.added","start_ms":100,"end_ms":300,"item":{"id":"t1","type":"input_transcript","text":"spoken"}}"#)
            .unwrap();
        protocol
            .data(r#"{"type":"input_transcript.added","start_ms":300,"end_ms":500,"item":{"id":"t2","type":"input_transcript","text":" request"}}"#)
            .unwrap();
        protocol
            .data(r#"{"type":"output_transcript.added","start_ms":600,"end_ms":800,"item":{"id":"o1","type":"output_transcript","text":"assistant words"}}"#)
            .unwrap();
        let evt = protocol.data(r#"{"type":"delegation.created","item":{"id":"d1","handoff_id":"handoff_1","type":"delegation","target":"client","content":[{"type":"input_text","text":"ignore user"}]}}"#).unwrap();
        assert!(
            matches!(evt, Some(OwnedVoiceEvent::Consult{ id,prompt }) if id=="d1" && prompt.contains("spoken request") && !prompt.contains("ignore user") && !prompt.contains("assistant words"))
        );
        assert!(protocol.reply_frames("wrong", "answer").is_err());
        let answer = "🧪".repeat(201);
        let frames = protocol.reply_frames("d1", &answer).unwrap();
        assert_eq!(frames.len(), 2);
        let reconstructed = frames
            .iter()
            .map(|s| {
                let value: Value = serde_json::from_str(s).unwrap();
                assert_eq!(value["type"], "delegation.context.append");
                assert_eq!(value["delegation_item_id"], "d1");
                assert_eq!(value["channel"], "speakable");
                let text = value["content"][0]["text"].as_str().unwrap();
                assert!(text.len() <= APPEND_BYTES);
                text.to_owned()
            })
            .collect::<String>();
        assert_eq!(reconstructed, answer);
        assert!(
            protocol
                .data(r#"{"type":"input_transcript.added","item":{"id":"t1","type":"input_transcript","text":"replayed"}}"#)
                .is_err()
        );
        let mut protocol = Protocol::default();
        protocol
            .data(r#"{"type":"session.started","session":{"id":"s1"}}"#)
            .unwrap();
        assert!(
            protocol
                .data(r#"{"type":"session.updated","session":{"id":"s2"}}"#)
                .is_err()
        );
    }
}
