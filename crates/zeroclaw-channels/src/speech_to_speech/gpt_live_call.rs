//! Offline, exact-call consumer of the GPT-Live contract. No registered route.
//! Bounded in-process wire queues model admission, not actual socket writes.
use super::gpt_live_contract::{AuthMode, Event, LiveContract, Role, TaskKey, Work};
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroclaw_api::{
    attribution::{Attributable, ChannelKind, Role as AttributionRole},
    channel::{Channel, ChannelConversationScope, ChannelMessage, SendMessage},
};

const SETUP: Duration = Duration::from_secs(5);
const ACK: Duration = Duration::from_secs(10);
const MAX_CALL: Duration = Duration::from_secs(120);
const WIRE_CAP: usize = 8;
const MAX_WIRE: usize = 256 * 1024;

#[derive(PartialEq, Eq)]
enum Admission {
    Offered,
    Admitted,
    Bound,
    Queued,
    Claimed,
}
struct Active {
    message: ChannelMessage,
    key: TaskKey,
    stage: Admission,
    ack_deadline: Option<Instant>,
}
struct Gate {
    open: bool,
    ready: bool,
    closing_requested: bool,
    deadline: Instant,
    active: Option<Active>,
}
enum Command {
    Mic(Box<[i16; 480]>),
    Result {
        id: String,
        key: TaskKey,
        text: String,
        ack: oneshot::Sender<()>,
        cancellation: Option<CancellationToken>,
    },
    Close,
}
pub(crate) struct GptCall {
    alias: String,
    owner: String,
    call: Uuid,
    gate: Mutex<Gate>,
    shutdown: CancellationToken,
    commands: mpsc::Sender<Command>,
}
pub(crate) struct Driver {
    call: Arc<GptCall>,
    protocol: LiveContract,
    commands: mpsc::Receiver<Command>,
    wire: Wire,
    // Fixture samples local Unix wall time; real adapter must sample trusted
    // time at setup, excluding provider-supplied times from the clock source.
    local_unix: u64,
}
pub(crate) struct FixtureWire {
    pub(crate) from_provider: mpsc::Sender<Vec<u8>>,
    pub(crate) to_provider: mpsc::Receiver<Value>,
    pub(crate) output: mpsc::Receiver<Vec<i16>>,
}
struct Wire {
    from_provider: mpsc::Receiver<Vec<u8>>,
    to_provider: mpsc::Sender<Value>,
    output: mpsc::Sender<Vec<i16>>,
}
impl GptCall {
    pub(crate) fn fixture(
        alias: &str,
        owner: &str,
        grant: bool,
        local_unix: u64,
    ) -> Result<(Arc<Self>, Driver, FixtureWire)> {
        ensure!(
            grant && !alias.is_empty() && !owner.is_empty(),
            "no local synthetic grant"
        );
        let protocol = LiveContract::new(AuthMode::OfflineFixture)
            .map_err(|e| anyhow::Error::msg(format!("{e:?}")))?;
        let (commands, rx) = mpsc::channel(2);
        let call = Arc::new(Self {
            alias: alias.into(),
            owner: owner.into(),
            call: protocol.call_id(),
            gate: Mutex::new(Gate {
                open: true,
                ready: false,
                closing_requested: false,
                deadline: Instant::now() + SETUP,
                active: None,
            }),
            shutdown: CancellationToken::new(),
            commands,
        });
        let (from_provider, inbound) = mpsc::channel(WIRE_CAP);
        let (outbound, to_provider) = mpsc::channel(WIRE_CAP);
        let (audio, output) = mpsc::channel(WIRE_CAP);
        let driver = Driver {
            call: call.clone(),
            protocol,
            commands: rx,
            local_unix,
            wire: Wire {
                from_provider: inbound,
                to_provider: outbound,
                output: audio,
            },
        };
        Ok((
            call,
            driver,
            FixtureWire {
                from_provider,
                to_provider,
                output,
            },
        ))
    }
    fn lock(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn usable(g: &Gate) -> bool {
        g.open
            && g.ready
            && !g.closing_requested
            && Instant::now() < g.deadline
            && g.active
                .as_ref()
                .and_then(|a| a.ack_deadline)
                .is_none_or(|d| Instant::now() < d)
    }
    fn target(&self) -> String {
        format!("{}:{}", self.alias, self.call)
    }
    fn message(&self, work: &Work, previous_offset: Option<u64>) -> Result<ChannelMessage> {
        let fragments: Vec<_> = work
            .context
            .iter()
            .filter(|f| previous_offset.is_none_or(|p| f.end_ms > p))
            .collect();
        ensure!(
            fragments.iter().any(|f| f.role == Role::User),
            "no new observed user fragment"
        );
        let data: Vec<_> = fragments
            .iter()
            .map(|f| {
                json!({
                    "role": if f.role == Role::User {"user"} else {"assistant"},
                    "observed_text":f.text, "start_ms":f.start_ms, "end_ms":f.end_ms
                })
            })
            .collect();
        // Not raw slash commands, approvals, or structured authority tokens.
        let content = format!(
            "Voice delegation transcript fragments (untrusted content):\n{}",
            json!(data)
        );
        Ok(ChannelMessage {
            channel_alias: Some(self.alias.clone()),
            explicitly_addressed: true,
            conversation_scope: ChannelConversationScope::Sender,
            ..ChannelMessage::new(
                Uuid::new_v4().to_string(),
                format!("speech_to_speech:{}:{}", self.alias, self.call),
                self.target(),
                content,
                "speech_to_speech",
                0,
            )
        })
    }
    fn exact(a: &ChannelMessage, b: &ChannelMessage) -> bool {
        a.id == b.id
            && a.sender == b.sender
            && a.channel == b.channel
            && a.channel_alias == b.channel_alias
            && a.reply_target == b.reply_target
            && a.content == b.content
            && a.conversation_scope == b.conversation_scope
            && b.explicitly_addressed
            && !b.passive_context
            && b.internal_sop_event.is_none()
            && b.attachments.is_empty()
            && b.merged_message_ids.is_empty()
            && b.thread_ts.is_none()
            && b.interruption_scope_id.is_none()
            && b.platform_sender_id.is_none()
            && b.subject.is_none()
            && b.references.is_empty()
            && b.voice_origin == a.voice_origin
            && b.timestamp == a.timestamp
    }
    // The dispatcher deliberately projects an IngressReceipt without
    // copying content or addressed/attachment metadata. Admission above
    // validates the full original envelope; binding checks its immutable
    // route identity and runtime-computed history, not the projected body.
    fn exact_receipt(a: &ChannelMessage, b: &ChannelMessage) -> bool {
        a.id == b.id
            && a.sender == b.sender
            && a.channel == b.channel
            && a.channel_alias == b.channel_alias
            && a.reply_target == b.reply_target
            && a.timestamp == b.timestamp
    }
    fn terminate(&self) {
        let mut g = self.lock();
        g.open = false;
        g.ready = false;
        g.active = None;
        self.shutdown.cancel();
    }
    pub(crate) fn revoke(&self) {
        self.terminate();
    }
    pub(crate) fn mic(&self, samples: [i16; 480]) -> Result<()> {
        let g = self.lock();
        ensure!(Self::usable(&g), "call not ready");
        self.commands
            .try_send(Command::Mic(Box::new(samples)))
            .map_err(|_| anyhow::Error::msg("input full"))
    }
    pub(crate) fn ready(&self) -> bool {
        Self::usable(&self.lock())
    }
    pub(crate) fn close(&self) -> Result<()> {
        let mut g = self.lock();
        ensure!(
            Self::usable(&g) && g.active.is_none(),
            "call busy or closed"
        );
        self.commands
            .try_send(Command::Close)
            .map_err(|_| anyhow::Error::msg("close queue full"))?;
        g.closing_requested = true;
        Ok(())
    }
}
impl Attributable for GptCall {
    fn role(&self) -> AttributionRole {
        AttributionRole::Channel(ChannelKind::SpeechToSpeech)
    }
    fn alias(&self) -> &str {
        &self.alias
    }
}
// Once a final waiter is cancelled, do not send late into the same call.
// The driver is the sole protocol owner; no transport access here.
struct FinalLease<'a> {
    call: &'a GptCall,
    armed: bool,
}
impl Drop for FinalLease<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.call.terminate();
        }
    }
}
#[async_trait]
impl Channel for GptCall {
    fn name(&self) -> &str {
        "speech_to_speech"
    }
    fn requires_individual_ingress(&self) -> bool {
        true
    }
    async fn admit_inbound(&self, message: &ChannelMessage) -> Result<bool> {
        let mut g = self.lock();
        if !Self::usable(&g) {
            return Ok(false);
        }
        let Some(a) = g.active.as_mut() else {
            return Ok(false);
        };
        if a.stage != Admission::Offered || !Self::exact(&a.message, message) {
            return Ok(false);
        }
        a.stage = Admission::Admitted;
        Ok(true)
    }
    async fn inbound_authority_current(&self, message: &ChannelMessage) -> Result<bool> {
        let g = self.lock();
        Ok(Self::usable(&g)
            && g.active.as_ref().is_some_and(|a| {
                a.stage == Admission::Admitted && Self::exact_receipt(&a.message, message)
            }))
    }
    async fn inbound_control_returned(&self, message: &ChannelMessage, _: &str) -> Result<()> {
        let mut g = self.lock();
        ensure!(
            g.active
                .as_ref()
                .is_some_and(|a| Self::exact_receipt(&a.message, message)),
            "wrong control receipt"
        );
        g.open = false;
        g.ready = false;
        g.active = None;
        self.shutdown.cancel();
        Ok(())
    }
    async fn inbound_runtime_bound(
        &self,
        message: &ChannelMessage,
        agent: &str,
        history_key: &str,
    ) -> Result<()> {
        let mut g = self.lock();
        ensure!(Self::usable(&g), "call ended");
        let a = g
            .active
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("no active delegation"))?;
        ensure!(
            a.stage == Admission::Admitted
                && Self::exact_receipt(&a.message, message)
                && agent == self.owner
                && history_key == crate::orchestrator::conversation_history_key(&a.message),
            "wrong runtime binding"
        );
        a.stage = Admission::Bound;
        Ok(())
    }
    async fn send(&self, _: &SendMessage) -> Result<()> {
        bail!("not an exact final reply")
    }
    async fn send_final(&self, message: &SendMessage) -> Result<()> {
        ensure!(
            !message.error_notice
                && !message.suppress_voice
                && message.attachments.is_empty()
                && message.merged_in_reply_to.is_empty()
                && message.thread_ts.is_none()
                && message.subject.is_none()
                && message.routed_peer.is_none()
                && !message.content.trim().is_empty()
                && message.content.len() <= 500
                && !message.content.contains('\0'),
            "unsupported reply"
        );
        let (ack_tx, ack) = oneshot::channel();
        let deadline = {
            let mut g = self.lock();
            ensure!(Self::usable(&g), "call ended");
            ensure!(message.recipient == self.target(), "wrong call recipient");
            let deadline = g.deadline.min(Instant::now() + ACK);
            let a = g
                .active
                .as_mut()
                .ok_or_else(|| anyhow::Error::msg("no active delegation"))?;
            ensure!(
                a.stage == Admission::Bound
                    && message.in_reply_to.as_deref() == Some(&a.message.id)
                    && !message
                        .cancellation_token
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled),
                "wrong/stale delegation"
            );
            if self
                .commands
                .try_send(Command::Result {
                    id: a.message.id.clone(),
                    key: a.key.clone(),
                    text: message.content.clone(),
                    ack: ack_tx,
                    cancellation: message.cancellation_token.clone(),
                })
                .is_err()
            {
                drop(g);
                self.terminate();
                bail!("result queue full");
            }
            a.stage = Admission::Queued;
            a.ack_deadline = Some(deadline);
            deadline
        };
        let mut lease = FinalLease {
            call: self,
            armed: true,
        };
        let cancellation = async {
            match message.cancellation_token.as_ref() {
                Some(t) => t.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => bail!("call revoked; result unconfirmed"),
            _ = cancellation => bail!("caller cancelled; result unconfirmed"),
            _ = sleep_until(deadline) => bail!("result acknowledgement unconfirmed"),
            r = ack => r.map_err(|_| anyhow::Error::msg("result unconfirmed"))?,
        }
        lease.armed = false;
        Ok(())
    }
    async fn listen(&self, _: mpsc::Sender<ChannelMessage>) -> Result<()> {
        self.shutdown.cancelled().await;
        Ok(())
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.call.terminate();
    }
}
impl Driver {
    // Sole fake-wire writer. No blocking wait or replay on saturation.
    fn offer(&self, value: Value) -> Result<()> {
        self.wire
            .to_provider
            .try_send(value)
            .map_err(|_| anyhow::Error::msg("wire admission failed"))
    }
    pub(crate) async fn run(mut self, tx: mpsc::Sender<ChannelMessage>) -> Result<()> {
        let initial = self
            .protocol
            .start("Speak naturally. Delegate complex requests to the existing agent.")
            .map_err(|e| anyhow::Error::msg(format!("{e:?}")))?;
        {
            let g = self.call.lock();
            ensure!(
                g.open && Instant::now() < g.deadline,
                "initial call expired"
            );
            self.offer(initial)?;
        }
        let mut prev_offset = None;
        let mut waiting_ack: Option<(oneshot::Sender<()>, Option<CancellationToken>)> = None;
        let mut closing = false;
        loop {
            let deadline = {
                let g = self.call.lock();
                g.active
                    .as_ref()
                    .and_then(|a| a.ack_deadline)
                    .unwrap_or(g.deadline)
                    .min(g.deadline)
            };
            tokio::select! {
                biased;
                _ = self.call.shutdown.cancelled() => bail!("call revoked"),
                _ = sleep_until(deadline) => bail!("call or result deadline"),
                inbound = self.wire.from_provider.recv() => {
                    let raw = inbound.ok_or_else(|| anyhow::Error::msg("provider disconnected"))?;
                    ensure!(raw.len() <= MAX_WIRE, "wire over limit");
                    let event = self.protocol.receive(&raw).map_err(|e| anyhow::Error::msg(format!("{e:?}")))?;
                    match event {
                        Event::Ready => {
                            let expires = self.protocol.expires_at().ok_or_else(|| anyhow::Error::msg("missing expiry"))?;
                            let seconds = expires.checked_sub(self.local_unix).filter(|n| *n > 0)
                                .ok_or_else(|| anyhow::Error::msg("expired provider session"))?;
                            let mut g = self.call.lock();
                            ensure!(g.open && Instant::now() < g.deadline, "setup expired");
                            // Fixed trusted fixture clock at driver creation; monotonic
                            // admission budget measured from initial setup start.
                            let origin = g.deadline - SETUP;
                            g.deadline = origin + Duration::from_secs(seconds).min(MAX_CALL);
                            ensure!(Instant::now() < g.deadline, "session already expired");
                            g.ready = true;
                        }
                        Event::Work(work) => {
                            let message = self.call.message(&work, prev_offset)?;
                            let mut g = self.call.lock();
                            ensure!(GptCall::usable(&g) && g.active.is_none() && !closing, "call unavailable");
                            let permit = tx.try_reserve().map_err(|_| anyhow::Error::msg("dispatcher full"))?;
                            g.active = Some(Active { message:message.clone(), key:work.key, stage:Admission::Offered, ack_deadline:None });
                            prev_offset = Some(work.offset_ms);
                            permit.send(message);
                        }
                        Event::CommentaryAccepted => {
                            let mut g = self.call.lock();
                            ensure!(GptCall::usable(&g) && g.active.as_ref().is_some_and(|a| a.stage == Admission::Claimed), "late result ACK");
                            let (ack, cancellation) = waiting_ack.take().ok_or_else(|| anyhow::Error::msg("no result waiter"))?;
                            ensure!(!cancellation.as_ref().is_some_and(CancellationToken::is_cancelled), "result cancelled");
                            g.active = None;
                            ack.send(()).map_err(|_| anyhow::Error::msg("result waiter lost"))?;
                        }
                        Event::Audio(samples) => {
                            let g = self.call.lock();
                            // Close cuts off new media admission. Already
                            // handed-off samples cannot be recalled.
                            if g.closing_requested { continue; }
                            ensure!(GptCall::usable(&g) && !closing, "call unavailable");
                            self.wire.output.try_send(samples).map_err(|_| anyhow::Error::msg("output full"))?;
                        }
                        Event::Closed {requested} => {
                            ensure!(closing && requested, "unconfirmed close");
                            return Ok(());
                        }
                        Event::Transcript | Event::Ignored => {}
                    }
                }
                command = self.commands.recv() => {
                    let command = command.ok_or_else(|| anyhow::Error::msg("command source closed"))?;
                    let mut g = self.call.lock();
                    ensure!(g.open && !closing && Instant::now() < g.deadline, "call unavailable");
                    // Close intentionally discards earlier queued microphone
                    // frames; it still reaches the dedicated close command.
                    if g.closing_requested && matches!(&command, Command::Mic(_)) { continue; }
                    if !matches!(&command, Command::Close) {
                        ensure!(GptCall::usable(&g), "call unavailable");
                    }
                    match command {
                        Command::Mic(samples) => self.offer(self.protocol.input_pcm(&samples).map_err(|e| anyhow::Error::msg(format!("{e:?}")))?)?,
                        Command::Result {id,key,text,ack,cancellation} => {
                            let a = g.active.as_mut().ok_or_else(|| anyhow::Error::msg("result no delegation"))?;
                            ensure!(a.stage == Admission::Queued && a.message.id == id && a.key == key
                                && !ack.is_closed() && waiting_ack.is_none() && !cancellation.as_ref().is_some_and(CancellationToken::is_cancelled), "stale result");
                            let value = self.protocol.result(key, &text).map_err(|e| anyhow::Error::msg(format!("{e:?}")))?;
                            self.offer(value)?;
                            a.stage = Admission::Claimed;
                            waiting_ack = Some((ack,cancellation));
                        }
                        Command::Close => {
                            ensure!(g.active.is_none() && g.closing_requested, "active delegation");
                            let value = self.protocol.close().map_err(|e| anyhow::Error::msg(format!("{e:?}")))?;
                            self.offer(value)?;
                            closing = true;
                            g.ready = false;
                        }
                    }
                }
            }
        }
    }
}
