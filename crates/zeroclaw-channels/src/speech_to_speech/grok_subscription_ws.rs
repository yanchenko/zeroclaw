//! Direct Grok Voice transport. A single explicit existing OAuth profile is
//! the only credential source. No API key, credential import, alternate
//! endpoint, reconnect, or automatic fallback. Subscription entitlement
//! is provider-controlled and is not established by this offline test.
//!
//! https://docs.grok.com/developers/model-capabilities/audio/ephemeral-tokens
//! https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech
use super::grok_live_contract::{Event, Fault, GrokContract};
use super::websocket_upgrade_guard::BoundedUpgradeIo;
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{mpsc, oneshot},
    time::{Instant, timeout_at},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;
use tokio_websockets::{ClientBuilder, Limits, Message, WebSocketStream};
use zeroclaw_providers::auth::AuthService;

#[cfg(all(test, target_pointer_width = "64"))]
mod guarded_tls;
mod owned;

const HOST: &str = "api.grok.com";
const MINT: &str = "https://api.grok.com/v1/realtime/client_secrets";
const WS: &str = "wss://api.grok.com/v1/realtime?model=grok-voice-3.0";
const MAX_WIRE: usize = 256 * 1024;
const MAX_GRANT: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrokFault {
    MissingSubscriptionProfile,
    EntitlementRefused,
    GrantRejected,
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

async fn mint_subscription(
    auth: &AuthService,
    profile: &str,
    deadline: Instant,
) -> Result<HeaderValue> {
    // Exact provider-qualified profile only, never use an API key or active/default fallback.
    if !profile.starts_with("xai:") || profile.len() <= 4 {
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
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = timeout_at(deadline, stream.next())
        .await
        .map_err(|_| GrokFault::Timeout)?
    {
        let chunk = chunk.map_err(|_| GrokFault::Transport)?;
        if chunk.len() > MAX_GRANT - body.len() {
            return Err(GrokFault::Limit);
        }
        body.extend_from_slice(&chunk);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| GrokFault::GrantRejected)?
        .as_secs();
    grant_payload(&body, now)
}

// Only a single owner drives this socket; external caller's reservation and
// cancellation are required before offering any operation to the provider.
pub struct GrokSession<S = TlsStream<TcpStream>> {
    socket: Option<WebSocketStream<BoundedUpgradeIo<S>>>,
    protocol: GrokContract,
    generation: u64,
    stop: CancellationToken,
    reported_done: Option<String>,
    pending_turn: Option<CancellationToken>,
}

pub enum GrokEvent {
    Audio(Vec<i16>),
    Transcript(String),
    Consult {
        response_id: String,
        call_id: String,
        prompt: String,
    },
    ResponseDone(String),
    EndSession {
        call_id: String,
    },
}

impl GrokSession {
    /// Deliberate subscription-only connection. Current provider docs describe
    /// API-key-backed mint; existing Hermes demonstrates an OAuth path, but
    /// this profile's entitlement and billing have not been verified live.
    /// The actual channel registration remains unavailable pending that gate.
    pub async fn connect_subscription(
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
            .uri(WS)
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
                pcm.chunks_exact(2)
                    .map(|p| i16::from_le_bytes([p[0], p[1]]))
                    .collect(),
            )),
            Event::Transcript(s) => Some(GrokEvent::Transcript(s)),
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
    pub fn start(self) -> (GrokHandle, tokio::task::JoinHandle<Result<()>>)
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
                Work::Command(Some(Command::Capture(samples, deadline, mut reply))) => {
                    if reply.is_closed() || Instant::now() >= deadline {
                        let _ = reply.send(Err(GrokFault::Timeout));
                        continue;
                    }
                    let verdict = tokio::select! {
                        biased;
                        _ = reply.closed() => return Err(GrokFault::Closed),
                        r = self.capture(samples, deadline) => r,
                    };
                    let _ = reply.send(verdict);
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
                    let _ = reply.send(verdict);
                    verdict?;
                    if self.protocol.is_closed() {
                        return Ok(());
                    }
                }
                Work::Command(Some(Command::Drain(response, deadline, reply))) => {
                    if reply.is_closed() || Instant::now() >= deadline {
                        return Err(GrokFault::Timeout);
                    }
                    let verdict = self.playback_drained(&response, deadline).await;
                    let _ = reply.send(verdict);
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

    async fn playback_drained(&mut self, response_id: &str, deadline: Instant) -> Result<()> {
        self.protocol
            .playback_drained(self.generation, response_id)
            .map_err(protocol_fault)?;
        self.continue_if_ready(deadline).await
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

    pub fn close(&mut self) {
        self.protocol.close();
        self.socket = None;
        self.stop.cancel();
    }
}

enum Command {
    Capture([i16; 320], Instant, oneshot::Sender<Result<()>>),
    Complete(
        String,
        String,
        Instant,
        CancellationToken,
        oneshot::Sender<Result<()>>,
    ),
    Drain(String, Instant, oneshot::Sender<Result<()>>),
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
    async fn send_pcm(&self, samples: [i16; 320], deadline: Instant) -> Result<()> {
        if self.stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Timeout);
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(Command::Capture(samples, deadline, tx))
            .map_err(|_| GrokFault::Busy)?;
        timeout_at(deadline, rx)
            .await
            .map_err(|_| GrokFault::Timeout)?
            .map_err(|_| GrokFault::Closed)?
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
        let r = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(GrokFault::Closed),
            r = timeout_at(deadline, rx) => r.map_err(|_| GrokFault::Timeout)
                .and_then(|r|r.map_err(|_|GrokFault::Closed)).and_then(|r|r),
        };
        if r.is_err() {
            self.stop.cancel();
        }
        r
    }
    async fn playback_drained(&self, response: String, deadline: Instant) -> Result<()> {
        if response.is_empty() || response.len() > 512 {
            return Err(GrokFault::Limit);
        }
        if self.stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(Command::Drain(response, deadline, tx))
            .map_err(|_| GrokFault::Busy)?;
        let r = timeout_at(deadline, rx)
            .await
            .map_err(|_| GrokFault::Timeout)
            .and_then(|r| r.map_err(|_| GrokFault::Closed))
            .and_then(|r| r);
        if r.is_err() {
            self.stop.cancel();
        }
        r
    }
}
/// Unique runtime event consumer for one call; no raw provider credentials.
pub struct GrokHandle {
    control: GrokControl,
    events: mpsc::Receiver<GrokEvent>,
}
impl GrokHandle {
    pub async fn send_pcm(&self, samples: [i16; 320], deadline: Instant) -> Result<()> {
        self.control.send_pcm(samples, deadline).await
    }
    pub async fn event(&mut self) -> Option<GrokEvent> {
        tokio::select! {
            biased;
            _ = self.control.stop.cancelled() => None,
            event = self.events.recv() => event,
        }
    }
    pub async fn complete(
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
    pub async fn playback_drained(&self, response: String, deadline: Instant) -> Result<()> {
        self.control.playback_drained(response, deadline).await
    }
    pub fn close(&self) {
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
mod tests {
    use super::*;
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

    #[tokio::test]
    async fn grok_subscription_actual_websocket_pcm_and_exact_tool_reply() {
        run_tool_session(false).await;
    }

    #[tokio::test]
    async fn grok_subscription_cancel_after_tool_write_before_drain_never_continues() {
        run_tool_session(true).await;
    }

    async fn run_tool_session(cancel_before_drain: bool) {
        let (client, server) = tokio::io::duplex(32 * 1024);
        let deadline = Instant::now() + Duration::from_secs(5);
        let send = |value: Value| Message::text(value.to_string());
        let (no_early_continue, observed) = oneshot::channel();
        let peer = tokio::spawn(async move {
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
                vec![7, 0].repeat(320)
            );
            ws.send(send(
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
            ))
            .await
            .unwrap();
            ws.send(send(json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":"BwA="}))).await.unwrap();
            ws.send(send(json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"hello\"}"}))).await.unwrap();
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
            if cancel_before_drain {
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
            bearer("synthetic").unwrap(),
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
            matches!(timeout_at(deadline,handle.event()).await.unwrap(),Some(GrokEvent::Consult {call_id,prompt,..}) if call_id=="call" && prompt=="hello")
        );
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
            handle.playback_drained("r".into(), deadline).await.unwrap();
        }
        timeout_at(deadline, peer).await.unwrap().unwrap();
        handle.close();
        let outcome = timeout_at(deadline, task).await.unwrap().unwrap();
        assert!(matches!(
            outcome,
            Ok(()) | Err(GrokFault::Closed | GrokFault::Transport)
        ));
        if cancel_before_drain {
            assert!(matches!(outcome, Err(GrokFault::Closed)));
        }
    }
}
