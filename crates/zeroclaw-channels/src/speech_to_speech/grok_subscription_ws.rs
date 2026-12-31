//! Fixed-host Grok subscription transport; explicit existing local OAuth only.
//! No automatic fallback or retry. Requires actual tracked media ownership.
#[cfg(test)]
mod guarded_tls;
mod owned;
use super::grok_live_contract::{Event, Fault, GrokContract};
use super::owned_provider::{CapturePacket, CaptureWaiter, CaptureWriteOutcome};
use super::websocket_upgrade_guard::BoundedUpgradeIo;
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};
use std::sync::Arc;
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
use zeroclaw_config::providers::GrokLiveSpeechProviderConfig;
use zeroclaw_providers::auth::AuthService;

const HOST: &str = "api.grok.com";
const MINT: &str = "https://api.grok.com/v1/realtime/client_secrets";
const MAX_GRANT: usize = 8192;
const MAX_WIRE: usize = 256 * 1024;

fn subscription_ws_url() -> String {
    format!(
        "wss://api.grok.com/v1/realtime?model={}",
        GrokLiveSpeechProviderConfig::SUBSCRIPTION_MODEL
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GrokFault {
    MissingSubscriptionProfile,
    EntitlementRefused,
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

fn bearer(token: &str) -> Result<HeaderValue> {
    if token.is_empty() || token.len() > 4096 || token.bytes().any(|b| !(0x21..=0x7e).contains(&b))
    {
        return Err(GrokFault::GrantRejected);
    }
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| GrokFault::GrantRejected)?;
    header.set_sensitive(true);
    Ok(header)
}

fn grant_payload(bytes: &[u8], now: u64) -> Result<HeaderValue> {
    if bytes.len() > MAX_GRANT {
        return Err(GrokFault::Limit);
    }
    let value =
        super::voice_wire_json::parse_unique(bytes).map_err(|_| GrokFault::GrantRejected)?;
    if value.get("client_secret").is_some()
        && (value.get("value").is_some() || value.get("expires_at").is_some())
    {
        return Err(GrokFault::GrantRejected);
    }
    let nested = value.get("client_secret").unwrap_or(&value);
    let token = nested
        .get("value")
        .and_then(Value::as_str)
        .ok_or(GrokFault::GrantRejected)?;
    let expiry = nested
        .get("expires_at")
        .and_then(Value::as_u64)
        .ok_or(GrokFault::GrantRejected)?;
    if expiry <= now || expiry > now.saturating_add(300) {
        return Err(GrokFault::GrantRejected);
    }
    bearer(token)
}

fn qualified_profile(profile: &str) -> bool {
    profile.strip_prefix("xai:").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 128
            && !name.contains(':')
            && !name.chars().any(|c| c.is_whitespace() || c.is_control())
    })
}

/// Fixed wire model and voice supported by this connector. A selected
/// subscription identifier is only preliminary eligibility, not entitlement.
pub fn supports_subscription_profile(
    model: Option<&str>,
    voice: Option<&str>,
    profile: &str,
) -> bool {
    qualified_profile(profile)
        && model.is_none_or(|model| model == GrokLiveSpeechProviderConfig::SUBSCRIPTION_MODEL)
        && voice.is_none_or(|voice| voice == GrokLiveSpeechProviderConfig::SUBSCRIPTION_VOICE)
}

/// No proxy support in this fixed direct TLS connector.
pub fn direct_subscription_available() -> bool {
    let ws = subscription_ws_url();
    !zeroclaw_config::schema::websocket_requires_proxy("channel.speech_to_speech", &ws)
        && !zeroclaw_config::schema::websocket_requires_proxy("model_provider.xai", &ws)
}

async fn mint_subscription(
    auth: &AuthService,
    profile: &str,
    deadline: Instant,
) -> Result<HeaderValue> {
    // Exact provider-qualified profile only, never use an API key or active/default fallback.
    if !qualified_profile(profile) {
        return Err(GrokFault::MissingSubscriptionProfile);
    }
    let token = auth
        .get_xai_voice_oauth_access_only(profile)
        .await
        .map_err(|_| GrokFault::MissingSubscriptionProfile)?
        .ok_or(GrokFault::MissingSubscriptionProfile)?;
    // Refresh/re-enrolment happens only through the existing managed auth
    // entry point; never retry mint after an entitlement denial.
    if token.expires_at.is_none()
        || token.is_expiring_within(Duration::from_secs(30))
        || token
            .token_type
            .as_deref()
            .is_some_and(|kind| !kind.eq_ignore_ascii_case("Bearer"))
        || !token
            .scope
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|x| x == "api:access"))
    {
        return Err(GrokFault::MissingSubscriptionProfile);
    }
    let credential = bearer(&token.access_token)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| GrokFault::Transport)?;
    let response = timeout_at(
        deadline,
        client
            .post(MINT)
            .header(AUTHORIZATION, credential)
            .json(&json!({"expires_after":{"seconds":300}}))
            .send(),
    )
    .await
    .map_err(|_| GrokFault::Timeout)?
    .map_err(|_| GrokFault::Transport)?;
    if matches!(response.status().as_u16(), 401 | 403 | 429) {
        return Err(GrokFault::EntitlementRefused);
    }
    if !response.status().is_success() {
        return Err(GrokFault::GrantRejected);
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_GRANT as u64)
    {
        return Err(GrokFault::Limit);
    }
    let (body, truncated) = timeout_at(
        deadline,
        crate::util::read_response_body_capped(response, MAX_GRANT as u64),
    )
    .await
    .map_err(|_| GrokFault::Timeout)?
    .map_err(|_| GrokFault::Transport)?;
    if truncated {
        return Err(GrokFault::Limit);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| GrokFault::GrantRejected)?
        .as_secs();
    grant_payload(&body, now)
}

// Only a single owner drives this socket; external caller's reservation and
// cancellation are required before offering any operation to the provider.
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

impl GrokSession<TlsStream<TcpStream>> {
    /// Deliberate subscription-only connection. Current provider docs describe
    /// API-key-backed mint; existing Hermes demonstrates an OAuth path, but
    /// this profile's entitlement and billing have not been verified live.
    /// The trusted transport owner must explicitly select this capability.
    async fn connect_subscription(
        auth: &AuthService,
        profile: &str,
        generation: u64,
        instructions: &str,
        stop: CancellationToken,
        deadline: Instant,
    ) -> Result<Self> {
        if generation == 0 || stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        if !direct_subscription_available() {
            return Err(GrokFault::ProxyRequired);
        }
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(GrokFault::Closed),
            result = timeout_at(deadline, async {
                let authorization = mint_subscription(auth, profile, deadline).await?;
                let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                    .with_safe_default_protocol_versions().map_err(|_| GrokFault::Transport)?
                    .with_root_certificates(roots).with_no_client_auth();
                let tcp = TcpStream::connect((HOST, 443)).await.map_err(|_| GrokFault::Transport)?;
                let tls = TlsConnector::from(Arc::new(config)).connect(
                    rustls::pki_types::ServerName::try_from(HOST).map_err(|_| GrokFault::Transport)?, tcp
                ).await.map_err(|_| GrokFault::Transport)?;
                Self::handshake(tls, authorization, generation, instructions, stop.clone(), deadline).await
            }) => result.map_err(|_| GrokFault::Timeout)?,
        }
    }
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
    async fn handshake(
        io: S,
        authorization: HeaderValue,
        generation: u64,
        instructions: &str,
        stop: CancellationToken,
        deadline: Instant,
    ) -> Result<Self> {
        if stop.is_cancelled() || Instant::now() >= deadline || generation == 0 {
            return Err(GrokFault::Closed);
        }
        let builder = ClientBuilder::new()
            .uri(&subscription_ws_url())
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
            protocol: GrokContract::new(generation),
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
            .setup(instructions)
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

    /// Signed 16 kHz mono PCM for one 20ms capture frame. The caller supplies
    /// its original deadline; stale or cancelled frames are never retried.
    async fn capture(&mut self, samples: [i16; 320], deadline: Instant) -> Result<()> {
        let pcm: Vec<_> = samples.into_iter().flat_map(i16::to_le_bytes).collect();
        let event = self.protocol.microphone(&pcm).map_err(protocol_fault)?;
        self.send_wire(event, deadline).await
    }

    fn event(&mut self, event: Event) -> Result<Option<GrokEvent>> {
        Ok(match event {
            Event::Ignored => self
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
    fn start(self) -> (GrokHandle, tokio::task::JoinHandle<Result<()>>)
    where
        S: Send + 'static,
    {
        let (tx, rx) = mpsc::channel(8);
        let (events, output) = mpsc::channel(16);
        let stop = self.stop.clone();
        let task = ::zeroclaw_spawn::spawn!(level = DEBUG, self.drive(rx, events));
        (
            GrokHandle {
                control: GrokControl { commands: tx, stop },
                events: output,
            },
            task,
        )
    }

    async fn drive(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        events: mpsc::Sender<GrokEvent>,
    ) -> Result<()> {
        enum Work {
            Incoming(Option<std::result::Result<Message, tokio_websockets::Error>>),
            Command(Option<Command>),
        }
        loop {
            let mut socket = self.socket.take().ok_or(GrokFault::Closed)?;
            let pending_turn = self.pending_turn.clone();
            let work = tokio::select! {
                _ = self.stop.cancelled() => return Ok(()),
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
                return Ok(());
            }
            if self
                .pending_turn
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                return Err(GrokFault::Closed);
            }
            match work {
                Work::Command(None) => return Ok(()),
                Work::Command(Some(Command::Capture(packet, deadline, mut reply))) => {
                    // Only a frame that has never been claimed by the actual
                    // writer can expire without revoking the generation.
                    if Instant::now() >= deadline || packet.admission.is_expired() {
                        if !packet.admission.expire_unwritten() {
                            return Err(GrokFault::Closed);
                        }
                        let _ = reply.send(Ok(CaptureWriteOutcome::DroppedBeforeWrite));
                        continue;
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
                        r = self.capture(packet.frame, deadline) => r,
                    };
                    let _ = reply.send(verdict.map(|()| CaptureWriteOutcome::Written));
                    match verdict {
                        Ok(()) | Err(GrokFault::Busy) => {}
                        Err(error) => return Err(error),
                    }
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
                        return Ok(());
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
                        return Ok(());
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
                            _ = self.stop.cancelled() => return Ok(()),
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
        } else if self.protocol.is_closed() {
            self.close();
        }
        Ok(())
    }

    fn close(&mut self) {
        self.protocol.close();
        self.socket = None;
        self.stop.cancel();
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
}
impl GrokControl {
    /// Success means the PCM append was actually written, not merely queued.
    /// A stale capture is discarded, never re-stamped or replayed.
    async fn send_capture(
        &self,
        samples: [i16; 320],
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        if self.stop.is_cancelled() {
            return Err(GrokFault::Closed);
        }
        if Instant::now() >= deadline {
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let packet = Arc::new(CapturePacket::new(samples));
        let mut waiter = CaptureWaiter::new(packet.clone(), self.stop.clone(), deadline.into_std());
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(Command::Capture(packet.clone(), deadline, tx))
            .map_err(|_| GrokFault::Busy)?;
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(GrokFault::Closed),
            received = timeout_at(deadline, rx) => match received {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(GrokFault::Closed),
                Err(_) if packet.admission.expire_unwritten() => Ok(CaptureWriteOutcome::DroppedBeforeWrite),
                Err(_) => Err(GrokFault::Timeout),
            }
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
        .run_registered_owned_provider(media, move |stop| async move {
            GrokSession::handshake(
                io,
                HeaderValue::from_static("Bearer synthetic"),
                1,
                "Delegate to the agent",
                stop,
                deadline.into(),
            )
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok test handshake: {e:?}")))?
            .into_owned(deadline)
            .map_err(|e| anyhow::Error::msg(format!("Grok test attach: {e:?}")))
        })
        .await
}

/// Connect one explicitly selected subscription profile through the existing
/// owned broker. Only a trusted transport with tracked native consumption
/// can invoke this; no route or credentials are acquired before admission.
pub async fn run_registered_subscription(
    broker: &crate::speech_to_speech::SpeechToSpeechChannel,
    media: crate::speech_to_speech::media::AdmittedCallMedia,
    auth: &AuthService,
    profile: &str,
    generation: u64,
    instructions: &str,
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
    broker
        .run_registered_owned_provider(media, move |stop| async move {
            let session = GrokSession::connect_subscription(
                auth,
                profile,
                generation,
                instructions,
                stop,
                deadline.into(),
            )
            .await
            .map_err(|e| {
                anyhow::Error::msg(format!("Grok subscription connection unavailable: {e:?}"))
            })?;
            session.into_owned(deadline).map_err(|e| {
                anyhow::Error::msg(format!("Grok subscription attachment unavailable: {e:?}"))
            })
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn grok_registered_connection_refuses_untracked_or_expired_media_before_auth() {
        use crate::speech_to_speech::{
            SpeechToSpeechChannel,
            media::{admitted_call_media, admitted_tracked_call_media},
        };
        let broker = SpeechToSpeechChannel::new_owned("grok-gate", "owner").unwrap();
        let owner = CancellationToken::new();
        let temp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(temp.path(), false);
        let (_endpoint, media) = admitted_call_media("grok-gate", &owner).unwrap();
        let error = run_registered_subscription(
            &broker,
            media,
            &auth,
            "xai:absent",
            1,
            "",
            std::time::Instant::now() + Duration::from_secs(10),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "Grok requires tracked playback");
        let (_endpoint, media) = admitted_tracked_call_media("grok-gate", &owner).unwrap();
        let error = run_registered_subscription(
            &broker,
            media,
            &auth,
            "xai:absent",
            2,
            "",
            std::time::Instant::now(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "Grok call deadline invalid");
    }

    #[test]
    fn grok_subscription_grant_rejects_ambiguous_expired_or_oversized() {
        assert!(
            grant_payload(br#"{"value":"sample","expires_at":110}"#, 100)
                .unwrap()
                .is_sensitive()
        );
        for raw in [
            br#"{"value":"sample","expires_at":100}"#.as_slice(),
            br#"{"value":"sample","expires_at":401}"#,
            br#"{"value":"sample","value":"other","expires_at":110}"#,
            br#"{"value":"sample\r\n","expires_at":110}"#,
        ] {
            assert!(grant_payload(raw, 100).is_err());
        }
        assert!(grant_payload(&vec![0; MAX_GRANT + 1], 100).is_err());
    }
    #[tokio::test]
    async fn grok_subscription_profile_is_exact_local_oauth_no_fallback() {
        use zeroclaw_providers::auth::profiles::TokenSet;
        let temporary = tempfile::tempdir().unwrap();
        let auth = AuthService::new(temporary.path(), false);
        let tokens = TokenSet {
            access_token: "synthetic-owner".into(),
            refresh_token: Some("synthetic-refresh".into()),
            id_token: Some("synthetic-id".into()),
            expires_at: Some(chrono::Utc::now() + chrono::Duration::minutes(5)),
            token_type: Some("Bearer".into()),
            scope: Some("api:access".into()),
            dpop_private_key_pkcs8: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        };
        auth.store_xai_tokens("owner", tokens, None, true)
            .await
            .unwrap();
        auth.store_model_provider_token(
            "xai",
            "api",
            "synthetic-plain-key",
            Default::default(),
            true,
        )
        .await
        .unwrap();
        let selected = auth
            .get_xai_voice_oauth_access_only("xai:owner")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(selected.access_token, "synthetic-owner");
        assert!(selected.refresh_token.is_none() && selected.id_token.is_none());
        for omitted in [
            "owner",
            "xai:api",
            "xai:missing",
            "openai-codex:owner",
            "xai:",
        ] {
            assert!(
                auth.get_xai_voice_oauth_access_only(omitted)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }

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
            assert_eq!(req.uri().query(), Some("model=grok-voice-3.0"));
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
        let mut session = client.into_owned(deadline.into_std()).unwrap();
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
