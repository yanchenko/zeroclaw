//! Fixed-host Grok voice transport for explicitly selected credentials.
//! No automatic fallback or retry. Requires actual tracked media ownership.
#[cfg(all(test, feature = "grok-live-api"))]
mod guarded_tls;
mod owned;
#[cfg(feature = "grok-live-subscription")]
pub(super) mod subscription;
use super::grok_live_contract::{Event, Fault, GrokContract};
use super::owned_provider::{
    CapturePacket, CaptureWaiter, CaptureWriteOutcome, OwnedVoiceTerminal,
};
use super::voice_transcript::{TranscriptObserver, TranscriptRole, TranscriptUpdate};
use super::websocket_upgrade_guard::BoundedUpgradeIo;
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot},
    time::{Instant, timeout_at},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;
use tokio_websockets::{ClientBuilder, Limits, Message, WebSocketStream};
#[cfg(test)]
use zeroclaw_config::providers::GrokLiveSpeechProviderConfig;
#[cfg(feature = "grok-live-api")]
use zeroclaw_config::providers::{GrokLiveModel, GrokLiveVoice};

const HOST: &str = "api.grok.com";
const MAX_WIRE: usize = 256 * 1024;

fn voice_ws_url(model: &str) -> String {
    format!("wss://api.grok.com/v1/realtime?model={model}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrokFault {
    InvalidKey,
    #[cfg(feature = "grok-live-subscription")]
    SubscriptionRefused,
    #[cfg(feature = "grok-live-subscription")]
    GrantRejected,
    ProxyRequired,
    Protocol,
    Limit,
    Closed,
    Busy,
    Timeout,
    Transport,
}
type Result<T> = std::result::Result<T, GrokFault>;

fn publish_terminal(
    terminal: &OnceLock<OwnedVoiceTerminal>,
    stop: &CancellationToken,
    result: &Result<OwnedVoiceTerminal>,
) {
    if !stop.is_cancelled() {
        let outcome = match result {
            Ok(outcome) => *outcome,
            Err(GrokFault::Closed) => OwnedVoiceTerminal::Closed,
            Err(GrokFault::Protocol) => OwnedVoiceTerminal::Failed("grok_protocol"),
            Err(GrokFault::Limit) => OwnedVoiceTerminal::Failed("grok_limit"),
            Err(GrokFault::Busy) => OwnedVoiceTerminal::Failed("grok_busy"),
            Err(GrokFault::Timeout) => OwnedVoiceTerminal::Failed("grok_timeout"),
            #[cfg(feature = "grok-live-subscription")]
            Err(GrokFault::SubscriptionRefused) => {
                OwnedVoiceTerminal::Failed("grok_subscription_refused")
            }
            Err(_) => OwnedVoiceTerminal::Failed("grok_transport"),
        };
        let _ = terminal.set(outcome);
    }
}

fn bearer(token: &str) -> Result<HeaderValue> {
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(GrokFault::InvalidKey);
    }
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| GrokFault::InvalidKey)?;
    header.set_sensitive(true);
    Ok(header)
}

const GROK_PROXY_SERVICE: &str = "model_provider.grok";

pub(super) fn direct_voice_available(model: &str) -> bool {
    !zeroclaw_config::schema::websocket_requires_proxy(GROK_PROXY_SERVICE, &voice_ws_url(model))
}

struct GrokSession<S> {
    socket: Option<WebSocketStream<BoundedUpgradeIo<S>>>,
    protocol: GrokContract,
    generation: u64,
    stop: CancellationToken,
    reported_done: Option<String>,
    pending_turn: Option<CancellationToken>,
}

enum GrokEvent {
    Audio(Vec<i16>),
    Transcript(String),
    Consult {
        response_id: String,
        call_id: String,
        prompt: String,
    },
    ResponseDone(String),
    Interrupted(String),
    EndSession {
        call_id: String,
    },
}

#[cfg(feature = "grok-live-api")]
impl GrokSession<TlsStream<TcpStream>> {
    async fn connect<F, Fut>(
        access: GrokApiAccess<'_, F>,
        generation: u64,
        instructions: &str,
        stop: CancellationToken,
        deadline: Instant,
    ) -> Result<Self>
    where
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = anyhow::Result<()>> + Send,
    {
        Self::connect_with(access, generation, instructions, stop, deadline, dial_tls()).await
    }
}

async fn dial_tls() -> Result<TlsStream<TcpStream>> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| GrokFault::Transport)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tcp = TcpStream::connect((HOST, 443))
        .await
        .map_err(|_| GrokFault::Transport)?;
    TlsConnector::from(Arc::new(config))
        .connect(
            rustls::pki_types::ServerName::try_from(HOST).map_err(|_| GrokFault::Transport)?,
            tcp,
        )
        .await
        .map_err(|_| GrokFault::Transport)
}

fn protocol_fault(fault: Fault) -> GrokFault {
    match fault {
        Fault::Limit => GrokFault::Limit,
        Fault::Busy => GrokFault::Busy,
        Fault::Closed => GrokFault::Closed,
        _ => GrokFault::Protocol,
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> GrokSession<S> {
    #[cfg(feature = "grok-live-api")]
    async fn connect_with<F, Fut>(
        access: GrokApiAccess<'_, F>,
        generation: u64,
        instructions: &str,
        stop: CancellationToken,
        deadline: Instant,
        dial: impl std::future::Future<Output = Result<S>> + Send,
    ) -> Result<Self>
    where
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = anyhow::Result<()>> + Send,
    {
        if generation == 0 || stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        if !direct_voice_available(access.model) {
            return Err(GrokFault::ProxyRequired);
        }
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(GrokFault::Closed),
            result = timeout_at(deadline, async {
                if !GrokLiveVoice::supports(access.voice)
                    || !GrokLiveModel::supports(access.model) {
                    return Err(GrokFault::Protocol);
                }
                let authorization = bearer(access.key)?;
                let io = dial.await?;
                (access.authorize)().await.map_err(|_| GrokFault::Closed)?;
                if !direct_voice_available(access.model) {
                    return Err(GrokFault::ProxyRequired);
                }
                Self::handshake(io, authorization, access.model, access.voice, generation, instructions, stop.clone(), deadline).await
            }) => result.map_err(|_| GrokFault::Timeout)?,
        }
    }

    async fn handshake(
        io: S,
        authorization: HeaderValue,
        model: &str,
        voice: &str,
        generation: u64,
        instructions: &str,
        stop: CancellationToken,
        deadline: Instant,
    ) -> Result<Self> {
        if stop.is_cancelled() || Instant::now() >= deadline || generation == 0 {
            return Err(GrokFault::Closed);
        }
        let builder = ClientBuilder::new()
            .uri(&voice_ws_url(model))
            .map_err(|_| GrokFault::Transport)?
            .add_header(AUTHORIZATION, authorization)
            .map_err(|_| GrokFault::Transport)?
            .limits(Limits::default().max_payload_len(Some(MAX_WIRE)));
        let (socket, _) = tokio::select! {
            biased;
            _ = stop.cancelled() => return Err(GrokFault::Closed),
            r = timeout_at(deadline, builder.connect_on(BoundedUpgradeIo::new(io))) =>
                r.map_err(|_| GrokFault::Timeout)?.map_err(|_| GrokFault::Transport)?,
        };
        let mut session = Self {
            socket: Some(socket),
            protocol: GrokContract::with_model(generation, model),
            generation,
            stop,
            reported_done: None,
            pending_turn: None,
        };
        while !session.protocol.can_setup() {
            if !matches!(session.receive_wire(deadline).await?, Event::Ignored) {
                return Err(GrokFault::Protocol);
            }
        }
        let setup = session
            .protocol
            .setup(instructions, voice)
            .map_err(protocol_fault)?;
        session.send_wire(setup, deadline).await?;
        if session.receive_wire(deadline).await? != Event::Ready {
            return Err(GrokFault::Protocol);
        }
        Ok(session)
    }

    async fn send_wire(&mut self, value: Value, deadline: Instant) -> Result<()> {
        let text = serde_json::to_string(&value).map_err(|_| GrokFault::Protocol)?;
        let mut socket = self.socket.take().ok_or(GrokFault::Closed)?;
        if text.is_empty() || text.len() > MAX_WIRE {
            return Err(GrokFault::Limit);
        }
        if Instant::now() >= deadline {
            return Err(GrokFault::Timeout);
        }
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(GrokFault::Closed),
            r = timeout_at(deadline, socket.send(Message::text(text))) =>
                r.map_err(|_| GrokFault::Timeout)?.map_err(|_| GrokFault::Transport)?,
        };
        if self.stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        self.socket = Some(socket);
        Ok(())
    }

    async fn receive_wire(&mut self, deadline: Instant) -> Result<Event> {
        let mut socket = self.socket.take().ok_or(GrokFault::Closed)?;
        if Instant::now() >= deadline {
            return Err(GrokFault::Timeout);
        }
        let stop = self.stop.clone();
        let bytes = tokio::select! {
            biased;
            _ = stop.cancelled() => return Err(GrokFault::Closed),
            result = timeout_at(deadline, async {
                loop {
                    let msg = socket.next().await.ok_or(GrokFault::Closed)?.map_err(|_| GrokFault::Transport)?;
                    if msg.is_close() { return Err(GrokFault::Closed); }
                    if msg.is_ping() {
                        socket.flush().await.map_err(|_| GrokFault::Transport)?;
                    } else if !msg.is_pong() {
                        let text = msg.as_text().ok_or(GrokFault::Protocol)?;
                        if text.is_empty() || text.len() > MAX_WIRE { return Err(GrokFault::Limit); }
                        return Ok(text.as_bytes().to_vec());
                    }
                }
            }) => result.map_err(|_| GrokFault::Timeout)??,
        };
        let event = self.protocol.receive(&bytes).map_err(protocol_fault)?;
        self.socket = Some(socket);
        Ok(event)
    }

    fn event(&mut self, event: Event) -> Result<Option<GrokEvent>> {
        Ok(match event {
            Event::Ignored | Event::ObservationGap => self
                .protocol
                .completed_response()
                .filter(|id| self.reported_done.as_deref() != Some(*id))
                .map(|id| {
                    self.reported_done = Some(id.to_owned());
                    GrokEvent::ResponseDone(id.to_owned())
                }),
            Event::Audio(pcm) => Some(GrokEvent::Audio(
                pcm.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| i16::from_le_bytes(*p))
                    .collect(),
            )),
            Event::Transcript(s) => Some(GrokEvent::Transcript(s)),
            Event::CallerCommitted | Event::CallerTranscript(_) => None,
            Event::Interrupted(id) => Some(GrokEvent::Interrupted(id)),
            Event::Consult {
                response_id,
                call_id,
                prompt,
            } => Some(GrokEvent::Consult {
                response_id,
                call_id,
                prompt,
            }),
            Event::EndSession { call_id } => Some(GrokEvent::EndSession { call_id }),
            Event::Ready => return Err(GrokFault::Protocol),
        })
    }

    /// Full duplex single-owner driver. Polling the underlying Stream is
    /// cancellation-safe: partial frame state remains inside the socket;
    /// unlike send_wire no partially-written frame is ever retried.
    #[cfg(test)]
    fn start(self) -> (GrokHandle, tokio::task::JoinHandle<Result<()>>)
    where
        S: Send + 'static,
    {
        self.start_with_terminal(Arc::new(OnceLock::new()), None)
    }

    fn start_with_terminal(
        mut self,
        terminal: Arc<OnceLock<OwnedVoiceTerminal>>,
        observer: Option<TranscriptObserver>,
    ) -> (GrokHandle, tokio::task::JoinHandle<Result<()>>)
    where
        S: Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel(8);
        let (events, output) = mpsc::channel(16);
        let stop = self.stop.clone();
        let task_terminal = terminal.clone();
        let task = ::zeroclaw_spawn::spawn!(level = DEBUG, async move {
            // Retain the mailbox until the terminal outcome is published and
            // the generation sealed. A fresh queued capture cannot observe a
            // closed mailbox before the actor records its exact exit.
            let result = self.drive(&mut rx, &events, observer.as_ref()).await;
            publish_terminal(&task_terminal, &self.stop, &result);
            if task_terminal.get() == Some(&OwnedVoiceTerminal::Completed)
                && let Some(observer) = &observer
            {
                observer.mark_graceful_end();
            }
            self.stop.cancel();
            result.map(|_| ())
        });
        (
            GrokHandle {
                control: GrokControl {
                    commands: tx,
                    stop,
                    terminal,
                },
                events: output,
            },
            task,
        )
    }

    async fn drive(
        &mut self,
        commands: &mut mpsc::Receiver<Command>,
        events: &mpsc::Sender<GrokEvent>,
        observer: Option<&TranscriptObserver>,
    ) -> Result<OwnedVoiceTerminal> {
        enum Work {
            Incoming(Option<std::result::Result<Message, tokio_websockets::Error>>),
            Command(Option<Command>),
        }
        loop {
            let mut socket = self.socket.take().ok_or(GrokFault::Closed)?;
            let pending_turn = self.pending_turn.clone();
            let work = tokio::select! {
                _ = self.stop.cancelled() => return Ok(OwnedVoiceTerminal::Closed),
                _ = async {
                    match pending_turn {
                        Some(turn) => turn.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => return Err(GrokFault::Closed),
                command = commands.recv() => Work::Command(command),
                incoming = socket.next() => Work::Incoming(incoming),
            };
            self.socket = Some(socket);
            if self.stop.is_cancelled() {
                return Ok(OwnedVoiceTerminal::Closed);
            }
            if self
                .pending_turn
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                return Err(GrokFault::Closed);
            }
            match work {
                Work::Command(None) => return Ok(OwnedVoiceTerminal::Closed),
                Work::Command(Some(Command::Capture(packet, deadline, mut reply))) => {
                    // Decide whether the protocol admits this 20ms PCM frame
                    // before claiming it for the writer. A pending consultation
                    // refuses capture; no bytes have been offered to the socket.
                    let pcm: Vec<_> = packet
                        .frame
                        .into_iter()
                        .flat_map(i16::to_le_bytes)
                        .collect();
                    let event = self.protocol.microphone(&pcm);
                    if Instant::now() >= deadline
                        || packet.admission.is_expired()
                        || matches!(&event, Err(Fault::Busy))
                    {
                        if !packet.admission.expire_unwritten() {
                            return Err(GrokFault::Closed);
                        }
                        let _ = reply.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                        continue;
                    }
                    let event = event.map_err(protocol_fault)?;
                    if self.stop.is_cancelled()
                        || reply.is_closed()
                        || self
                            .pending_turn
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled)
                    {
                        return Err(GrokFault::Closed);
                    }
                    if !packet.admission.claim() {
                        if !packet.admission.is_expired() {
                            return Err(GrokFault::Closed);
                        }
                        let _ = reply.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                        continue;
                    }
                    let verdict = tokio::select! {
                        biased;
                        _ = reply.closed() => return Err(GrokFault::Closed),
                        r = self.send_wire(event, deadline) => r,
                    };
                    let _ = reply.send(verdict.map(|()| CaptureWriteOutcome::Written));
                    verdict?;
                }
                Work::Command(Some(Command::Complete(
                    call,
                    result,
                    deadline,
                    cancellation,
                    mut reply,
                ))) => {
                    if reply.is_closed()
                        || cancellation.is_cancelled()
                        || Instant::now() >= deadline
                    {
                        return Err(GrokFault::Closed);
                    }
                    // Preserve exact revocation through later drain/continuation,
                    // not merely until the tool output has been written.
                    self.pending_turn = Some(cancellation.clone());
                    let verdict = tokio::select! {
                        biased;
                        _ = cancellation.cancelled() => Err(GrokFault::Closed),
                        _ = reply.closed() => Err(GrokFault::Closed),
                        r = self.complete(&call, &result, deadline) => r,
                    };
                    reply.send(verdict).map_err(|_| GrokFault::Closed)?;
                    verdict?;
                    if self.protocol.is_closed() {
                        return Ok(OwnedVoiceTerminal::Completed);
                    }
                }
                Work::Command(Some(Command::Playback(response, report, deadline, mut reply))) => {
                    if reply.is_closed() || Instant::now() >= deadline {
                        return Err(GrokFault::Timeout);
                    }
                    let verdict = tokio::select! {
                        biased;
                        _ = reply.closed() => Err(GrokFault::Closed),
                        r = self.settle_playback(&response, report, deadline) => r,
                    };
                    reply.send(verdict).map_err(|_| GrokFault::Closed)?;
                    verdict?;
                    if self.protocol.is_closed() {
                        return Ok(OwnedVoiceTerminal::Completed);
                    }
                }
                Work::Incoming(None) => return Err(GrokFault::Closed),
                Work::Incoming(Some(Err(_))) => return Err(GrokFault::Transport),
                Work::Incoming(Some(Ok(msg))) => {
                    if msg.is_close() {
                        return Err(GrokFault::Closed);
                    }
                    if msg.is_ping() {
                        let mut socket = self.socket.take().ok_or(GrokFault::Closed)?;
                        let deadline = Instant::now() + Duration::from_secs(2);
                        tokio::select! {
                            biased;
                            _ = self.stop.cancelled() => return Ok(OwnedVoiceTerminal::Closed),
                            r = timeout_at(deadline, socket.flush()) =>
                                r.map_err(|_| GrokFault::Timeout)?.map_err(|_| GrokFault::Transport)?,
                        }
                        self.socket = Some(socket);
                    } else if !msg.is_pong() {
                        let text = msg.as_text().ok_or(GrokFault::Protocol)?;
                        if text.is_empty() || text.len() > MAX_WIRE {
                            return Err(GrokFault::Limit);
                        }
                        let event = self
                            .protocol
                            .receive(text.as_bytes())
                            .map_err(protocol_fault)?;
                        // Observe validated provider-reported finals, apart
                        // from media/control. Caller text is observation-only;
                        // no transcript can imply remote hearing.
                        if let Some(observer) = observer {
                            match &event {
                                Event::Transcript(text) => observer.observe(
                                    TranscriptRole::Assistant,
                                    text,
                                    TranscriptUpdate::FinalSnapshot,
                                ),
                                Event::CallerTranscript(text) => observer.observe(
                                    TranscriptRole::Caller,
                                    text,
                                    TranscriptUpdate::FinalSnapshot,
                                ),
                                Event::ObservationGap => observer.gap(),
                                Event::Interrupted(_) => observer.interrupted(),
                                _ => {}
                            }
                            if matches!(
                                event,
                                Event::CallerCommitted
                                    | Event::CallerTranscript(_)
                                    | Event::ObservationGap
                            ) {
                                observer.set_caller_pending(self.protocol.has_pending_caller());
                            }
                        }
                        if let Some(event) = self.event(event)? {
                            // Bounded queue; a stuck consumer closes rather than
                            // retaining audio, permission or stale agent requests.
                            events.try_send(event).map_err(|_| GrokFault::Limit)?;
                        }
                    }
                }
            }
        }
    }

    async fn complete(&mut self, call_id: &str, result: &str, deadline: Instant) -> Result<()> {
        let output = self
            .protocol
            .complete(self.generation, call_id, result)
            .map_err(protocol_fault)?;
        self.send_wire(output, deadline).await?;
        self.protocol
            .output_sent(self.generation, call_id)
            .map_err(protocol_fault)?;
        self.continue_if_ready(deadline).await
    }

    async fn settle_playback(
        &mut self,
        response_id: &str,
        report: PlaybackReport,
        deadline: Instant,
    ) -> Result<PlaybackVerdict> {
        match report {
            PlaybackReport::Drained => {
                if !self
                    .protocol
                    .playback_drained(self.generation, response_id)
                    .map_err(protocol_fault)?
                {
                    return Ok(PlaybackVerdict::SupersededByInterruption);
                }
                self.continue_if_ready(deadline).await?;
            }
            PlaybackReport::Purged => self
                .protocol
                .playback_purged(self.generation, response_id)
                .map_err(protocol_fault)?,
        }
        Ok(PlaybackVerdict::Applied)
    }

    async fn continue_if_ready(&mut self, deadline: Instant) -> Result<()> {
        if self
            .pending_turn
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(GrokFault::Closed);
        }
        if let Some(next) = self.protocol.continuation() {
            let cancellation = self.pending_turn.clone().ok_or(GrokFault::Protocol)?;
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(GrokFault::Closed),
                written = self.send_wire(next, deadline) => written?,
            }
            self.pending_turn = None;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackReport {
    Drained,
    Purged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackVerdict {
    Applied,
    SupersededByInterruption,
}

enum Command {
    Capture(
        Arc<CapturePacket>,
        Instant,
        oneshot::Sender<Result<CaptureWriteOutcome>>,
    ),
    Complete(
        String,
        String,
        Instant,
        CancellationToken,
        oneshot::Sender<Result<()>>,
    ),
    Playback(
        String,
        PlaybackReport,
        Instant,
        oneshot::Sender<Result<PlaybackVerdict>>,
    ),
}

// Cloneable submission half; the sole socket actor still serializes writes.
#[derive(Clone)]
struct GrokControl {
    commands: mpsc::Sender<Command>,
    stop: CancellationToken,
    terminal: Arc<OnceLock<OwnedVoiceTerminal>>,
}
impl GrokControl {
    /// Success means the PCM append was actually written, not merely queued.
    /// A stale capture is discarded, never re-stamped or replayed.
    async fn send_capture(
        &self,
        samples: [i16; 320],
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        let completed = || self.terminal.get() == Some(&OwnedVoiceTerminal::Completed);
        if self.stop.is_cancelled() || completed() {
            return if completed() {
                Ok(CaptureWriteOutcome::DroppedBeforeWrite)
            } else {
                Err(GrokFault::Closed)
            };
        }
        if Instant::now() >= deadline {
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let packet = Arc::new(CapturePacket::new(samples));
        let mut waiter = CaptureWaiter::new(packet.clone(), self.stop.clone(), deadline.into_std());
        let (tx, mut rx) = oneshot::channel();
        if self
            .commands
            .try_send(Command::Capture(packet.clone(), deadline, tx))
            .is_err()
        {
            if completed() && packet.admission.expire_unwritten() {
                waiter.disarm();
                return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
            }
            return Err(GrokFault::Busy);
        }
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => {
                if completed() {
                    // The actor may have terminated with capture still in
                    // its mailbox. Only a proved unclaimed packet is dropped
                    // successfully; a claimed write needs its actual receipt.
                    if packet.admission.expire_unwritten() {
                        Ok(CaptureWriteOutcome::DroppedBeforeWrite)
                    } else {
                        rx.try_recv().map_err(|_| GrokFault::Closed)?
                    }
                } else {
                    Err(GrokFault::Closed)
                }
            },
            received = timeout_at(deadline, &mut rx) => match received {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(GrokFault::Closed),
                Err(_) if packet.admission.expire_unwritten() => Ok(CaptureWriteOutcome::DroppedBeforeWrite),
                Err(_) => Err(GrokFault::Timeout),
            }
        };
        // The receive branch can also see a dropped queued reply if the
        // actor completes between polling the stop branch and the receipt.
        let result = match result {
            Err(_) if completed() && packet.admission.expire_unwritten() => {
                Ok(CaptureWriteOutcome::DroppedBeforeWrite)
            }
            result => result,
        };
        if result.is_ok() {
            waiter.disarm();
        }
        result
    }

    /// Legacy local capture helper: preserve the existing Result<()> contract.
    async fn send_pcm(&self, samples: [i16; 320], deadline: Instant) -> Result<()> {
        match self.send_capture(samples, deadline).await? {
            CaptureWriteOutcome::Written => Ok(()),
            CaptureWriteOutcome::DroppedBeforeWrite => Err(GrokFault::Timeout),
            // Grok returns only a physical write or a proved drop.
            CaptureWriteOutcome::QueuedGuarded => Err(GrokFault::Protocol),
        }
    }
    /// Success is local WebSocket write completion, not provider ACK.
    /// Timeout/closed after enqueue is unknown; revoke the session and never replay.
    async fn complete(
        &self,
        call: String,
        result: String,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> Result<()> {
        let cancellation = cancellation.unwrap_or_default();
        if call.is_empty()
            || call.len() > 512
            || result.trim().is_empty()
            || result.len() > 16 * 1024
        {
            return Err(GrokFault::Limit);
        }
        if self.stop.is_cancelled() || cancellation.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(Command::Complete(
                call,
                result,
                deadline,
                cancellation.clone(),
                tx,
            ))
            .map_err(|_| GrokFault::Busy)?;
        // Dropping the waiting future after enqueue is an unknown write
        // outcome, exactly like a returned timeout. Seal this generation even
        // when the actor has already sent its local confirmation.
        let wait = self.stop.clone().drop_guard();
        let r = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(GrokFault::Closed),
            r = timeout_at(deadline, rx) => r.map_err(|_| GrokFault::Timeout)
                .and_then(|r|r.map_err(|_|GrokFault::Closed)).and_then(|r|r),
        };
        if r.is_ok() {
            wait.disarm();
        }
        r
    }
    async fn settle_playback(
        &self,
        response: String,
        report: PlaybackReport,
        deadline: Instant,
    ) -> Result<PlaybackVerdict> {
        if response.is_empty() || response.len() > 512 {
            return Err(GrokFault::Limit);
        }
        if self.stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(Command::Playback(response, report, deadline, tx))
            .map_err(|_| GrokFault::Busy)?;
        let wait = self.stop.clone().drop_guard();
        let r = timeout_at(deadline, rx)
            .await
            .map_err(|_| GrokFault::Timeout)
            .and_then(|r| r.map_err(|_| GrokFault::Closed))
            .and_then(|r| r);
        if r.is_ok() {
            wait.disarm();
        }
        r
    }
}
/// Unique runtime event consumer for one call; no raw provider credentials.
struct GrokHandle {
    control: GrokControl,
    events: mpsc::Receiver<GrokEvent>,
}
impl GrokHandle {
    #[cfg(test)]
    async fn send_pcm(&self, samples: [i16; 320], deadline: Instant) -> Result<()> {
        self.control.send_pcm(samples, deadline).await
    }
    async fn event(&mut self) -> Option<GrokEvent> {
        tokio::select! {
            biased;
            _ = self.control.stop.cancelled() => None,
            event = self.events.recv() => event,
        }
    }
    async fn complete(
        &self,
        call: String,
        result: String,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> Result<()> {
        self.control
            .complete(call, result, deadline, cancellation)
            .await
    }
    #[cfg(test)]
    async fn playback_drained(
        &self,
        response: String,
        deadline: Instant,
    ) -> Result<PlaybackVerdict> {
        self.control
            .settle_playback(response, PlaybackReport::Drained, deadline)
            .await
    }
    fn close(&self) {
        self.control.stop.cancel();
    }
}
impl Drop for GrokHandle {
    fn drop(&mut self) {
        self.close();
    }
}

impl<S> Drop for GrokSession<S> {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
pub(crate) async fn registered_grok_loopback(
    broker: &crate::speech_to_speech::SpeechToSpeechChannel,
    media: crate::speech_to_speech::media::AdmittedCallMedia,
    io: tokio::io::DuplexStream,
    deadline: std::time::Instant,
) -> anyhow::Result<()> {
    broker
        .run_registered_observed_provider(media, move |stop, observer| async move {
            GrokSession::handshake(
                io,
                HeaderValue::from_static("Bearer synthetic"),
                GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
                GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
                1,
                "Delegate to the agent",
                stop,
                deadline.into(),
            )
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok test handshake: {e:?}")))?
            .into_owned(deadline, observer)
            .map_err(|e| anyhow::Error::msg(format!("Grok test attach: {e:?}")))
        })
        .await
}

/// Credentials for one selected official API profile, checked after dial and before upgrade.
#[cfg(feature = "grok-live-api")]
struct GrokApiAccess<'a, F> {
    key: &'a str,
    model: &'a str,
    voice: &'a str,
    authorize: F,
}

#[cfg(feature = "grok-live-api")]
pub(super) async fn run_named_api<F, Fut>(
    broker: &super::SpeechToSpeechChannel,
    media: super::media::AdmittedCallMedia,
    config: &zeroclaw_config::schema::Config,
    selected: &zeroclaw_config::providers::SpeechToSpeechProviderRef,
    persona: &str,
    generation: u64,
    deadline: std::time::Instant,
    authorize: F,
) -> anyhow::Result<()>
where
    F: FnOnce() -> Fut + Send,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send,
{
    use zeroclaw_config::{providers::SpeechToSpeechProviderEntry, schema::ProxyScope};
    let Some(SpeechToSpeechProviderEntry::GrokLive(profile)) =
        config.providers.speech_to_speech.find(selected)
    else {
        anyhow::bail!("exact Grok Live profile required");
    };
    let (key, model, voice) = profile
        .api_credentials()
        .ok_or_else(|| anyhow::Error::msg("invalid Grok Live API key, model or voice"))?;
    anyhow::ensure!(
        !(config.proxy.enabled
            && config.proxy.has_any_proxy_url()
            && (config.proxy.scope == ProxyScope::Environment
                || config.proxy.should_apply_to_service(GROK_PROXY_SERVICE)))
            && direct_voice_available(model),
        "Grok Live does not support the required proxy"
    );
    run_registered_voice_checked(
        broker,
        media,
        GrokApiAccess {
            key,
            model,
            voice,
            authorize,
        },
        generation,
        persona,
        deadline,
    )
    .await
}

fn validate_admitted_media(
    media: &super::media::AdmittedCallMedia,
    generation: u64,
    deadline: std::time::Instant,
) -> anyhow::Result<()> {
    anyhow::ensure!(media.is_tracked(), "Grok requires tracked playback");
    anyhow::ensure!(
        generation != 0
            && std::time::Instant::now() < deadline
            && deadline.saturating_duration_since(std::time::Instant::now())
                <= Duration::from_secs(15 * 60),
        "Grok call deadline invalid"
    );
    Ok(())
}

/// Connect the selected official API key after media admission.
#[cfg(feature = "grok-live-api")]
async fn run_registered_voice_checked<F, Fut>(
    broker: &crate::speech_to_speech::SpeechToSpeechChannel,
    media: crate::speech_to_speech::media::AdmittedCallMedia,
    access: GrokApiAccess<'_, F>,
    generation: u64,
    instructions: &str,
    deadline: std::time::Instant,
) -> anyhow::Result<()>
where
    F: FnOnce() -> Fut + Send,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send,
{
    validate_admitted_media(&media, generation, deadline)?;
    broker
        .run_registered_observed_provider(media, move |stop, observer| async move {
            let session =
                GrokSession::connect(access, generation, instructions, stop, deadline.into())
                    .await
                    .map_err(|e| {
                        anyhow::Error::msg(format!("Grok voice connection unavailable: {e:?}"))
                    })?;
            session.into_owned(deadline, observer).map_err(|e| {
                anyhow::Error::msg(format!("Grok voice attachment unavailable: {e:?}"))
            })
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
    use tokio_websockets::ServerBuilder;

    async fn header(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
        let mut data = Vec::new();
        while data.len() < 4096 {
            data.push(stream.read_u8().await.unwrap());
            if data.ends_with(b"\r\n\r\n") {
                return data;
            }
        }
        panic!("fixture header exceeded bound");
    }

    #[tokio::test]
    async fn grok_guarded_handshake_rejects_wrong_nonce_and_missing_upgrade() {
        for wrong_nonce in [true, false] {
            let (client, mut relay_client) = duplex(4096);
            let (mut relay_server, server) = duplex(4096);
            let deadline = Instant::now() + Duration::from_secs(3);
            let client = GrokSession::handshake(
                client,
                HeaderValue::from_static("Bearer synthetic"),
                GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
                GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
                1,
                "synthetic broker",
                CancellationToken::new(),
                deadline,
            );
            let peer = async {
                let (_, _socket) = ServerBuilder::new().accept(server).await.unwrap();
            };
            let relay = async {
                let request = header(&mut relay_client).await;
                relay_server.write_all(&request).await.unwrap();
                let response = String::from_utf8(header(&mut relay_server).await).unwrap();
                let altered = if wrong_nonce {
                    let old = response
                        .lines()
                        .find_map(|line| line.strip_prefix("Sec-WebSocket-Accept: "))
                        .unwrap();
                    let replacement = if old == "AAAAAAAAAAAAAAAAAAAAAAAAAAA=" {
                        "AQAAAAAAAAAAAAAAAAAAAAAAAAA="
                    } else {
                        "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
                    };
                    response.replace(old, replacement)
                } else {
                    assert!(response.contains("Upgrade: websocket\r\n"));
                    response.replace("Upgrade: websocket\r\n", "")
                };
                relay_client.write_all(altered.as_bytes()).await.unwrap();
            };
            let (outcome, (), ()) = tokio::time::timeout(Duration::from_secs(4), async {
                tokio::join!(client, peer, relay)
            })
            .await
            .unwrap();
            assert!(matches!(outcome, Err(GrokFault::Transport)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn grok_guarded_handshake_rejects_incomplete_oversize_before_deadline() {
        let (client, mut peer) = duplex(32 * 1024);
        let client = GrokSession::handshake(
            client,
            HeaderValue::from_static("Bearer synthetic"),
            GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
            GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
            1,
            "synthetic broker",
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(3),
        );
        let service = async {
            let _request = header(&mut peer).await;
            let mut data = b"HTTP/1.1 101 Switching Protocols\r\nX-fixture: ".to_vec();
            data.resize(16 * 1024, b'x');
            peer.write_all(&data).await.unwrap();
            std::future::pending::<()>().await;
        };
        tokio::pin!(service);
        let result = tokio::select! {
            result = tokio::time::timeout(Duration::from_millis(100), client) => result,
            _ = &mut service => unreachable!(),
        };
        assert!(matches!(result, Ok(Err(GrokFault::Transport))));
    }

    #[tokio::test]
    async fn grok_actual_websocket_pcm_and_exact_tool_reply() {
        run_tool_session(false, false).await;
    }

    #[tokio::test]
    async fn grok_cancel_after_tool_write_before_drain_never_continues() {
        run_tool_session(true, false).await;
    }

    #[tokio::test]
    async fn grok_end_session_waits_for_drain_never_continues() {
        run_tool_session(false, true).await;
    }

    async fn run_tool_session(cancel_before_drain: bool, end_session: bool) {
        let (client, server) = tokio::io::duplex(32 * 1024);
        let deadline = Instant::now() + Duration::from_secs(5);
        let send = |value: Value| Message::text(value.to_string());
        let (no_early_continue, observed) = oneshot::channel();
        let peer = ::zeroclaw_spawn::spawn!(async move {
            let (req, mut ws) = tokio_websockets::ServerBuilder::new()
                .accept(server)
                .await
                .unwrap();
            assert_eq!(req.uri().query(), Some("model=grok-voice-latest"));
            assert_eq!(
                req.headers().get(AUTHORIZATION).unwrap(),
                "Bearer synthetic"
            );
            ws.send(send(
                json!({"type":"session.created","event_id":"s","session":{"id":"s"}}),
            ))
            .await
            .unwrap();
            ws.send(send(
                json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}),
            ))
            .await
            .unwrap();
            let update: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            let mut session = update["session"].clone();
            session["id"] = json!("s");
            ws.send(send(
                json!({"type":"session.updated","event_id":"ready","session":session}),
            ))
            .await
            .unwrap();
            let input: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(input["type"], "input_audio_buffer.append");
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            assert_eq!(
                STANDARD.decode(input["audio"].as_str().unwrap()).unwrap(),
                [7, 0].repeat(320)
            );
            ws.send(send(
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
            ))
            .await
            .unwrap();
            ws.send(send(json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":"BwA="}))).await.unwrap();
            ws.send(send(json!({"type":"response.output_audio_transcript.done","event_id":"t","response_id":"r","transcript":"spoken"}))).await.unwrap();
            let (name, arguments) = if end_session {
                ("end_session", "{}")
            } else {
                ("consult_agent", r#"{"prompt":"hello"}"#)
            };
            ws.send(send(json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":name,"arguments":arguments}))).await.unwrap();
            ws.send(send(json!({"type":"response.done","event_id":"d","response":{"id":"r","status":"completed"}}))).await.unwrap();
            let reply: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(reply["item"]["call_id"], "call");
            assert_eq!(reply["item"]["output"], r#"{"result":"exact reply"}"#);
            assert!(
                tokio::time::timeout(Duration::from_millis(30), ws.next())
                    .await
                    .is_err()
            );
            no_early_continue.send(()).unwrap();
            if cancel_before_drain || end_session {
                // No follow-up can be written after the exact tool turn revokes.
                let ended = ws.next().await;
                assert!(
                    ended.is_none()
                        || ended.is_some_and(|m| m.is_err() || m.is_ok_and(|m| m.is_close()))
                );
            } else {
                let next: Value =
                    serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap())
                        .unwrap();
                assert_eq!(next["type"], "response.create");
            }
        });
        let session = GrokSession::handshake(
            client,
            HeaderValue::from_static("Bearer synthetic"),
            GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
            GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
            1,
            "Delegate to the agent",
            CancellationToken::new(),
            deadline,
        )
        .await
        .unwrap();
        let (mut handle, task) = session.start();
        handle.send_pcm([7; 320], deadline).await.unwrap();
        assert!(
            matches!(timeout_at(deadline,handle.event()).await.unwrap(),Some(GrokEvent::Audio(samples)) if samples==vec![7])
        );
        assert!(
            matches!(timeout_at(deadline,handle.event()).await.unwrap(), Some(GrokEvent::Transcript(s)) if s=="spoken")
        );
        let tool = timeout_at(deadline, handle.event()).await.unwrap();
        if end_session {
            assert!(matches!(tool, Some(GrokEvent::EndSession { call_id }) if call_id=="call"));
        } else {
            assert!(
                matches!(tool, Some(GrokEvent::Consult {response_id,call_id,prompt}) if response_id=="r" && call_id=="call" && prompt=="hello")
            );
        }
        assert!(
            matches!(timeout_at(deadline,handle.event()).await.unwrap(),Some(GrokEvent::ResponseDone(id)) if id=="r")
        );
        let turn = CancellationToken::new();
        handle
            .complete(
                "call".into(),
                "exact reply".into(),
                deadline,
                Some(turn.clone()),
            )
            .await
            .unwrap();
        timeout_at(deadline, observed).await.unwrap().unwrap();
        if cancel_before_drain {
            turn.cancel();
            assert!(handle.playback_drained("r".into(), deadline).await.is_err());
        } else {
            // Protocol-only injected drain. No native consumption is claimed.
            handle.playback_drained("r".into(), deadline).await.unwrap();
        }
        timeout_at(deadline, peer).await.unwrap().unwrap();
        handle.close();
        let outcome = timeout_at(deadline, task).await.unwrap().unwrap();
        assert!(matches!(
            outcome,
            Ok(()) | Err(GrokFault::Closed | GrokFault::Transport)
        ));
    }

    async fn ready_pair(
        capacity: usize,
    ) -> (
        GrokSession<DuplexStream>,
        tokio_websockets::WebSocketStream<DuplexStream>,
    ) {
        let (client, server) = duplex(capacity);
        let client = GrokSession::handshake(
            client,
            HeaderValue::from_static("Bearer synthetic"),
            GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
            GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
            1,
            "synthetic broker",
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(3),
        );
        let server = async {
            let (_, mut ws) = ServerBuilder::new().accept(server).await.unwrap();
            let send = |value: Value| Message::text(value.to_string());
            ws.send(send(
                json!({"type":"session.created","event_id":"s","session":{"id":"s"}}),
            ))
            .await
            .unwrap();
            ws.send(send(
                json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}),
            ))
            .await
            .unwrap();
            let update: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            let mut session = update["session"].clone();
            session["id"] = json!("s");
            ws.send(send(
                json!({"type":"session.updated","event_id":"ready","session":session}),
            ))
            .await
            .unwrap();
            ws
        };
        let (client, server) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(client, server)
        })
        .await
        .unwrap();
        (client.unwrap(), server)
    }

    #[tokio::test]
    async fn grok_wire_vad_during_tracked_drain_retires_marker_without_continuation() {
        use crate::speech_to_speech::owned_provider::OwnedVoiceEvent;

        let (client, mut peer) = ready_pair(4096).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut session = client.into_owned(deadline.into_std(), None).unwrap();
        let send = |value: Value| Message::text(value.to_string());
        assert!(matches!(
            session.events.recv().await,
            Some(OwnedVoiceEvent::Ready)
        ));
        peer.send(send(
            json!({"type":"response.created","event_id":"r","response":{"id":"old"}}),
        ))
        .await
        .unwrap();
        peer.send(send(json!({"type":"response.done","event_id":"done-old","response":{"id":"old","status":"completed"}}))).await.unwrap();
        let Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) =
            timeout_at(deadline, session.events.recv()).await.unwrap()
        else {
            panic!("old response fence missing");
        };
        peer.send(send(
            json!({"type":"input_audio_buffer.speech_started","event_id":"vad"}),
        ))
        .await
        .unwrap();
        let Some(OwnedVoiceEvent::TrackedInterrupted { purged }) =
            timeout_at(deadline, session.events.recv()).await.unwrap()
        else {
            panic!("VAD hidden behind old physical drain");
        };
        // The native hardware may have consumed the old marker before it
        // observed the cut. The receiver must remain alive until purge ACK.
        consumed.send(()).unwrap();
        purged.send(()).unwrap();
        // A real capture command is a wire barrier; no response.create
        // preceding it should be emitted by the retired response.
        let (write, wire) = timeout_at(deadline, async {
            tokio::join!(
                session.control.send_pcm([0; 320], deadline.into_std()),
                peer.next()
            )
        })
        .await
        .unwrap();
        write.unwrap();
        let message: Value =
            serde_json::from_str(wire.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(message["type"], "input_audio_buffer.append");
    }

    #[tokio::test]
    async fn grok_wire_native_broker_cut_retires_old_fence_without_drain() {
        use crate::speech_to_speech::{
            SpeechToSpeechChannel,
            media::{
                PlaybackMode, admitted_native_call_media,
                pcm48k::{NativePlaybackState, Pcm48kBridge, PlaybackConfirmation},
            },
        };
        use std::num::NonZeroU64;
        use zeroclaw_api::channel::Channel;

        timeout_at(Instant::now() + Duration::from_secs(5), async {
            let owner = CancellationToken::new();
            let route = Arc::new(());
            let (endpoint, media) = admitted_native_call_media("desk", &owner, PlaybackMode::Tracked, route.clone(), 1).unwrap();
            let mut bridge = Pcm48kBridge::new(endpoint);
            let broker = Arc::new(SpeechToSpeechChannel::new_native_owned("desk".into(), "owner".into(), route).unwrap());
            let (tx, _rx) = mpsc::channel(1);
            let listener = {
                let broker = broker.clone();
                tokio::spawn(async move { broker.listen(tx).await })
            };
            while !broker.registered_media_ready() { tokio::task::yield_now().await; }
            let (client, server) = tokio::io::duplex(32 * 1024);
            let deadline = Instant::now() + Duration::from_secs(4);
            let driver = {
                let broker = broker.clone();
                let future = async move { registered_grok_loopback(&broker, media, client, deadline.into_std()).await };
                ::zeroclaw_spawn::spawn!(future)
            };
            let (_, mut peer) = ServerBuilder::new().accept(server).await.unwrap();
            let send = |value: Value| Message::text(value.to_string());
            peer.send(send(json!({"type":"session.created","event_id":"s","session":{"id":"s"}}))).await.unwrap();
            peer.send(send(json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}))).await.unwrap();
            let update:Value = serde_json::from_str(peer.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            let mut session = update["session"].clone();
            session["id"] = json!("s");
            peer.send(send(json!({"type":"session.updated","event_id":"ready","session":session}))).await.unwrap();
            peer.send(send(json!({"type":"response.created","event_id":"r","response":{"id":"old"}}))).await.unwrap();
            peer.send(send(json!({"type":"response.done","event_id":"d","response":{"id":"old","status":"completed"}}))).await.unwrap();
            let mut tick = 0u64;
            let fence = loop {
                tick += 1;
                let frame = bridge.playback_local(tick);
                if let Some(offer) = bridge.take_current_tracked(frame)
                    && let Some(fence) = offer.mark_enqueued(NonZeroU64::new(tick).unwrap()) {
                    break fence;
                }
                tokio::task::yield_now().await;
            };
            peer.send(send(json!({"type":"input_audio_buffer.speech_started","event_id":"vad"}))).await.unwrap();
            let request = loop {
                if let Some(NativePlaybackState::Purge(request)) = bridge.native_playback_state() { break request; }
                tokio::task::yield_now().await;
            };
            // Exact local native-confirmation race: same receipt is retired,
            // not consumed. Hardware purge itself is tested by ABI4 wrapper.
            assert!(matches!(bridge.try_confirm_consumed(fence, tick), PlaybackConfirmation::RetiredByPurge));
            assert!(bridge.acknowledge_native_purge(&request).unwrap());
            assert_eq!(bridge.playback_epoch(), Some(1));
            assert!(!bridge.is_closed());
            assert!(!driver.is_finished());
            owner.cancel();
            driver.await.unwrap().unwrap();
            listener.abort();
            let _ = listener.await;
        }).await.unwrap();
    }

    #[tokio::test]
    async fn grok_capture_expires_unoffered_while_real_socket_is_busy() {
        use crate::speech_to_speech::owned_provider::CaptureWriteOutcome;
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let (client, mut server) = ready_pair(128).await;
        let (handle, task) = client.start();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut first = Box::pin(handle.control.send_capture([7; 320], deadline));
        assert!(futures_util::poll!(&mut first).is_pending());
        // The first command has left the queue and its actual masked PCM
        // frame cannot fit into the pipe until the peer reads it.
        timeout_at(deadline, async {
            while handle.control.commands.capacity() != handle.control.commands.max_capacity() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let expired = handle
            .control
            .send_capture([8; 320], Instant::now() + Duration::from_millis(50))
            .await
            .unwrap();
        assert_eq!(expired, CaptureWriteOutcome::DroppedBeforeWrite);
        assert!(!handle.control.stop.is_cancelled());

        let (written, wire) = timeout_at(deadline, async { tokio::join!(first, server.next()) })
            .await
            .unwrap();
        assert_eq!(written.unwrap(), CaptureWriteOutcome::Written);
        let input: Value = serde_json::from_str(wire.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(input["type"], "input_audio_buffer.append");
        assert_eq!(
            STANDARD.decode(input["audio"].as_str().unwrap()).unwrap(),
            [7, 0].repeat(320)
        );

        // The command behind the dropped frame must still be written.
        let (written, wire) = timeout_at(deadline, async {
            tokio::join!(
                handle.control.send_capture([9; 320], deadline),
                server.next()
            )
        })
        .await
        .unwrap();
        assert_eq!(written.unwrap(), CaptureWriteOutcome::Written);
        let input: Value = serde_json::from_str(wire.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(input["type"], "input_audio_buffer.append");
        assert_eq!(
            STANDARD.decode(input["audio"].as_str().unwrap()).unwrap(),
            [9, 0].repeat(320)
        );
        assert!(!handle.control.stop.is_cancelled());
        handle.close();
        let _ = timeout_at(deadline, task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn grok_capture_during_consult_is_dropped_without_sealing_socket() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let (client, mut server) = ready_pair(8192).await;
        let (mut handle, task) = client.start();
        let deadline = Instant::now() + Duration::from_secs(5);
        for event in [
            json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
            json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"hello\"}"}),
            json!({"type":"response.done","event_id":"d","response":{"id":"r","status":"completed"}}),
        ] {
            server.send(Message::text(event.to_string())).await.unwrap();
        }
        assert!(matches!(
            timeout_at(deadline, handle.event()).await.unwrap(),
            Some(GrokEvent::Consult { call_id, .. }) if call_id == "call"
        ));
        assert!(matches!(
            timeout_at(deadline, handle.event()).await.unwrap(),
            Some(GrokEvent::ResponseDone(id)) if id == "r"
        ));

        for samples in [[0; 320], [8; 320]] {
            assert_eq!(
                handle
                    .control
                    .send_capture(samples, deadline)
                    .await
                    .unwrap(),
                CaptureWriteOutcome::DroppedBeforeWrite
            );
            assert!(!handle.control.stop.is_cancelled());
        }
        handle
            .complete("call".into(), "exact reply".into(), deadline, None)
            .await
            .unwrap();
        let reply = timeout_at(deadline, server.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(reply.as_text().unwrap()).unwrap();
        assert_eq!(reply["type"], "conversation.item.create");
        assert_eq!(reply["item"]["call_id"], "call");
        assert_eq!(reply["item"]["output"], r#"{"result":"exact reply"}"#);

        // Even after output is written, the exact turn is still pending
        // until the host confirms its drain. No capture may sneak onto wire.
        assert_eq!(
            handle
                .control
                .send_capture([10; 320], deadline)
                .await
                .unwrap(),
            CaptureWriteOutcome::DroppedBeforeWrite
        );
        handle.playback_drained("r".into(), deadline).await.unwrap();
        let continuation = timeout_at(deadline, server.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let continuation: Value = serde_json::from_str(continuation.as_text().unwrap()).unwrap();
        assert_eq!(continuation["type"], "response.create");

        assert_eq!(
            handle
                .control
                .send_capture([9; 320], deadline)
                .await
                .unwrap(),
            CaptureWriteOutcome::Written
        );
        let input = timeout_at(deadline, server.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let input: Value = serde_json::from_str(input.as_text().unwrap()).unwrap();
        assert_eq!(input["type"], "input_audio_buffer.append");
        assert_eq!(
            STANDARD.decode(input["audio"].as_str().unwrap()).unwrap(),
            [9, 0].repeat(320)
        );
        assert!(!handle.control.stop.is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), server.next())
                .await
                .is_err()
        );
        handle.close();
        assert!(timeout_at(deadline, task).await.unwrap().unwrap().is_ok());
    }

    #[tokio::test]
    async fn grok_capture_claimed_by_real_socket_expires_and_seals_generation() {
        let (client, server) = ready_pair(128).await;
        let (handle, task) = client.start();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut write = Box::pin(
            handle
                .control
                .send_capture([7; 320], Instant::now() + Duration::from_millis(100)),
        );
        assert!(futures_util::poll!(&mut write).is_pending());
        timeout_at(deadline, async {
            while handle.control.commands.capacity() != handle.control.commands.max_capacity() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(write.await.is_err());
        assert!(handle.control.stop.is_cancelled());
        let _ = timeout_at(deadline, task).await.unwrap().unwrap();
        let mut raw = server.into_inner();
        let mut bytes = Vec::new();
        timeout_at(deadline, raw.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !bytes.is_empty(),
            "actual socket may have emitted partial frame bytes"
        );
        assert!(
            handle
                .control
                .send_capture([9; 320], deadline)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn grok_guarded_transport_binary_ping_close_and_frame_bounds() {
        let (client, mut server) = ready_pair(8192).await;
        let (mut handle, task) = client.start();
        server.send(Message::binary(vec![1, 2, 3])).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(GrokFault::Protocol)
        );
        assert!(handle.event().await.is_none());

        let (client, mut server) = ready_pair(8192).await;
        let (mut handle, task) = client.start();
        server.send(Message::ping(vec![9])).await.unwrap();
        let pong = tokio::time::timeout(Duration::from_secs(2), server.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(pong.is_pong());
        assert_eq!(&pong.as_payload()[..], &[9u8]);
        server.send(Message::close(None, "")).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(GrokFault::Closed)
        );
        assert!(handle.event().await.is_none());

        let (client, server) = ready_pair(8192).await;
        let (mut handle, task) = client.start();
        let mut raw = server.into_inner();
        let mut header = vec![0x81, 127];
        header.extend_from_slice(&((super::MAX_WIRE as u64) + 1).to_be_bytes());
        raw.write_all(&header).await.unwrap();
        // Keep the peer open with no frame body; an outer timeout must not
        // be the reason for rejecting the oversized length.
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(GrokFault::Transport)
        );
        assert!(handle.event().await.is_none());

        let (client, server) = ready_pair(super::MAX_WIRE * 2).await;
        let (mut handle, task) = client.start();
        let mut raw = server.into_inner();
        let part = super::MAX_WIRE / 2 + 1;
        for opcode in [0x01u8, 0x80] {
            let mut frame = vec![opcode, 127];
            frame.extend_from_slice(&(part as u64).to_be_bytes());
            frame.resize(frame.len() + part, b'x');
            raw.write_all(&frame).await.unwrap();
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(GrokFault::Transport)
        );
        assert!(handle.event().await.is_none());
    }

    #[tokio::test]
    async fn grok_dropped_reply_and_drain_waiters_seal_real_socket() {
        const CAPACITY: usize = 1024;
        for drop_drain in [false, true] {
            let (client, mut server) = ready_pair(CAPACITY).await;
            let (mut handle, task) = client.start();
            let deadline = Instant::now() + Duration::from_secs(5);
            for event in [
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
                json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"hello\"}"}),
                json!({"type":"response.done","event_id":"d","response":{"id":"r","status":"completed"}}),
            ] {
                server.send(Message::text(event.to_string())).await.unwrap();
            }
            assert!(matches!(
                timeout_at(deadline, handle.event()).await.unwrap(),
                Some(GrokEvent::Consult { call_id, .. }) if call_id == "call"
            ));
            assert!(matches!(
                timeout_at(deadline, handle.event()).await.unwrap(),
                Some(GrokEvent::ResponseDone(id)) if id == "r"
            ));
            let stop = handle.control.stop.clone();
            if drop_drain {
                // Fill the real client→peer pipe exactly with a confirmed tool
                // result. The next response.create cannot write a single byte.
                // A client-masked WS frame of this length has an 8-byte header.
                let empty_output = json!({"type":"conversation.item.create","item":{
                    "type":"function_call_output","call_id":"call",
                    "output":json!({"result":""}).to_string()
                }})
                .to_string();
                let result = "x".repeat(CAPACITY - 8 - empty_output.len());
                handle
                    .complete("call".into(), result, deadline, None)
                    .await
                    .unwrap();
                let mut raw = server.into_inner();
                let mut waiter = Box::pin(handle.playback_drained("r".into(), deadline));
                assert!(futures_util::poll!(&mut waiter).is_pending());
                // Single-threaded test: the socket actor has dequeued the drain
                // and yielded on its blocked actual continuation write.
                timeout_at(deadline, async {
                    while handle.control.commands.capacity()
                        != handle.control.commands.max_capacity()
                    {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                drop(waiter);
                assert!(stop.is_cancelled());
                let stopped = timeout_at(deadline, task).await.unwrap().unwrap();
                assert!(matches!(stopped, Ok(()) | Err(GrokFault::Closed)));
                let mut bytes = Vec::new();
                timeout_at(deadline, raw.read_to_end(&mut bytes))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    bytes.len(),
                    CAPACITY,
                    "no continuation bytes after dropped drain"
                );
                assert_eq!(bytes[0], 0x81);
            } else {
                // The actual wire output is visible, but its waiting future
                // has never polled the local confirmation. Dropping it must
                // seal the generation, not leave a pending turn live.
                let mut waiter =
                    Box::pin(handle.complete("call".into(), "exact reply".into(), deadline, None));
                assert!(futures_util::poll!(&mut waiter).is_pending());
                let reply = timeout_at(deadline, server.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let reply: Value = serde_json::from_str(reply.as_text().unwrap()).unwrap();
                assert_eq!(reply["item"]["call_id"], "call");
                assert_eq!(reply["item"]["output"], r#"{"result":"exact reply"}"#);
                drop(waiter);
                assert!(stop.is_cancelled());
                let stopped = timeout_at(deadline, task).await.unwrap().unwrap();
                assert!(matches!(stopped, Ok(()) | Err(GrokFault::Closed)));
                let ended = timeout_at(deadline, server.next()).await.unwrap();
                assert!(
                    ended.is_none()
                        || ended.is_some_and(|m| m.is_err() || m.is_ok_and(|m| m.is_close()))
                );
            }
            assert!(handle.event().await.is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn grok_guarded_transport_idle_close_and_partial_result_never_replays() {
        let (client, _server) = ready_pair(1024).await;
        let (mut handle, task) = client.start();
        handle.close();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Ok(())
        );
        assert!(handle.event().await.is_none());

        for cancel_during_write in [false, true] {
            let (client, mut server) = ready_pair(1024).await;
            let (mut handle, task) = client.start();
            let send = |value: Value| Message::text(value.to_string());
            server
                .send(send(
                    json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
                ))
                .await
                .unwrap();
            server.send(send(json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"hello\"}"}))).await.unwrap();
            assert!(
                matches!(handle.event().await, Some(super::GrokEvent::Consult {call_id, ..}) if call_id=="call")
            );
            let deadline = Instant::now() + Duration::from_secs(2);
            let cancellation = CancellationToken::new();
            let mut raw = server.into_inner();
            let mut partial = Vec::new();
            let result = if cancel_during_write {
                let reply = handle.complete(
                    "call".into(),
                    "x".repeat(4096),
                    deadline,
                    Some(cancellation.clone()),
                );
                let (reply, first) = tokio::join!(reply, async {
                    let first = raw.read_u8().await.unwrap();
                    cancellation.cancel();
                    first
                });
                partial.push(first);
                reply
            } else {
                // No reader: this actual function result exceeds pipe capacity.
                handle
                    .complete("call".into(), "x".repeat(4096), deadline, None)
                    .await
            };
            assert!(matches!(
                result,
                Err(GrokFault::Timeout | GrokFault::Closed)
            ));
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(GrokFault::Timeout | GrokFault::Closed)
            ));
            assert!(handle.event().await.is_none());
            tokio::time::timeout(Duration::from_secs(2), raw.read_to_end(&mut partial))
                .await
                .unwrap()
                .unwrap();
            assert!(
                !partial.is_empty() && partial.len() <= 1025,
                "expected one truncated result frame, not a replay"
            );
            assert_eq!(partial[0], 0x81); // single text frame starts
            assert!(
                handle
                    .complete(
                        "call".into(),
                        "cannot replay".into(),
                        Instant::now() + Duration::from_secs(2),
                        None
                    )
                    .await
                    .is_err()
            );
        }
    }
}
