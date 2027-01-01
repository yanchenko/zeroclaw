//! Shared WebRTC media and control transport for a single GPT Live session.

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub mod driver;

use super::owned_provider::CaptureWriteOutcome;
use anyhow::{Result, ensure};
use opus::{Application, Channels, Decoder, Encoder};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use webrtc::{
    api::{APIBuilder, media_engine::MediaEngine, setting_engine::SettingEngine},
    data_channel::{RTCDataChannel, data_channel_state::RTCDataChannelState},
    media::Sample,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};
use zeroclaw_api::write_admission::WriteAdmission;

const SETUP: Duration = Duration::from_secs(20);
const CONTROL: Duration = Duration::from_millis(250);
const API_FINALIZE: Duration = Duration::from_secs(2);
const MAX_SDP: usize = 64 * 1024;
const MAX_EVENT: usize = 64 * 1024;
const AUDIO_FRAME: Duration = Duration::from_millis(20);

fn peer_note(stage: &'static str, reason: &'static str) {
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(serde_json::json!({"stage": stage, "reason": reason})),
        "GPT Live RTC stage"
    );
}

fn peer_cancel(stop: &CancellationToken, reason: &'static str) {
    if !stop.is_cancelled() {
        peer_note("peer_cancel", reason);
        stop.cancel();
    }
}

/// Media and ordered control events from the negotiated peer.
enum PeerEvent {
    Data(String),
    Audio {
        samples: Vec<i16>,
        // Local decode completion; not a claim about upstream packet age.
        received_at: Instant,
    },
}

/// A single negotiated peer and its single bounded event consumer. Dropping
/// or revoking the generation seals all future operations.
struct GptLivePeer {
    lifetime: PeerLifetime,
    data: Arc<RTCDataChannel>,
    track: Arc<TrackLocalStaticSample>,
    encoder: Encoder,
    events: mpsc::Receiver<PeerEvent>,
    stop: CancellationToken,
}

fn opus_codec() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: "audio/opus".into(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        ..Default::default()
    }
}

fn enqueue(tx: &mpsc::Sender<PeerEvent>, stop: &CancellationToken, event: PeerEvent) {
    let overflow = match &event {
        PeerEvent::Data(_) => "data_queue_unavailable",
        PeerEvent::Audio { .. } => "audio_queue_unavailable",
    };
    if !stop.is_cancelled() && tx.try_send(event).is_err() {
        peer_cancel(stop, overflow);
    }
}

async fn receive_audio(
    track: Arc<TrackRemote>,
    tx: mpsc::Sender<PeerEvent>,
    stop: CancellationToken,
) -> Result<()> {
    ensure!(
        track
            .codec()
            .capability
            .mime_type
            .eq_ignore_ascii_case("audio/opus"),
        "invalid voice codec"
    );
    let mut decoder = Decoder::new(24_000, Channels::Mono)?;
    let mut samples = [0i16; 2_880]; // Opus packet maximum 120 ms at 24 kHz.
    let mut previous = None::<u16>;
    loop {
        let (packet, _) = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            result = track.read_rtp() => result.map_err(|_| anyhow::Error::msg("voice RTP read failed"))?,
        };
        let seq = packet.header.sequence_number;
        if let Some(last) = previous {
            let delta = seq.wrapping_sub(last);
            if delta == 0 || delta > 0x8000 {
                continue; // late/repeated packet: never replay old samples
            }
            if delta != 1 {
                // Do not use later packets as exact continuity after a gap.
                decoder = Decoder::new(24_000, Channels::Mono)?;
            }
        }
        previous = Some(seq);
        ensure!(!packet.payload.is_empty(), "empty voice RTP payload");
        let count = decoder.decode(&packet.payload, &mut samples, false)?;
        enqueue(
            &tx,
            &stop,
            PeerEvent::Audio {
                samples: samples[..count].to_vec(),
                received_at: Instant::now(),
            },
        );
    }
}

impl GptLivePeer {
    async fn connect_with_metadata<E, F, M>(
        owner: &CancellationToken,
        exchange: E,
        settings: SettingEngine,
    ) -> Result<(Self, M)>
    where
        E: FnOnce(String) -> F,
        F: Future<Output = Result<(String, M)>>,
        M: PeerMetadata,
    {
        ensure!(!owner.is_cancelled(), "voice owner revoked");
        let stop = owner.child_token();
        let mut engine = MediaEngine::default();
        engine.register_codec(
            RTCRtpCodecParameters {
                capability: opus_codec(),
                payload_type: 111,
                ..Default::default()
            },
            RTPCodecType::Audio,
        )?;
        // The authenticated exchange provides the answer; no public STUN/TURN
        // service or credential source is implicitly selected here.
        let peer = Arc::new(
            APIBuilder::new()
                .with_media_engine(engine)
                .with_setting_engine(settings)
                .build()
                .new_peer_connection(RTCConfiguration::default())
                .await?,
        );
        let lifetime = PeerLifetime::new(peer, stop.clone());
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(anyhow::Error::msg("voice owner revoked")),
            result = tokio::time::timeout(SETUP, Self::negotiate(lifetime, exchange)) =>
                result.unwrap_or_else(|_| Err(anyhow::Error::msg("voice negotiation timed out"))),
        }
    }

    async fn negotiate<E, F, M>(lifetime: PeerLifetime, exchange: E) -> Result<(Self, M)>
    where
        E: FnOnce(String) -> F,
        F: Future<Output = Result<(String, M)>>,
        M: PeerMetadata,
    {
        let peer = lifetime.peer.clone();
        let stop = lifetime.stop.clone();
        let (tx, events) = mpsc::channel(32);
        peer.on_peer_connection_state_change(Box::new({
            let stop = stop.clone();
            move |state| {
                match state {
                    RTCPeerConnectionState::Connected => peer_note("connection", "connected"),
                    RTCPeerConnectionState::Failed => peer_cancel(&stop, "peer_failed"),
                    RTCPeerConnectionState::Disconnected => peer_cancel(&stop, "peer_disconnected"),
                    RTCPeerConnectionState::Closed => peer_cancel(&stop, "peer_closed"),
                    _ => {}
                }
                Box::pin(async {})
            }
        }));
        let seen_track = Arc::new(AtomicBool::new(false));
        peer.on_track(Box::new({
            let stop = stop.clone();
            let tx = tx.clone();
            move |track, _, _| {
                let stop = stop.clone();
                let tx = tx.clone();
                let duplicate = seen_track.swap(true, Ordering::AcqRel);
                Box::pin(async move {
                    if duplicate {
                        peer_cancel(&stop, "duplicate_remote_track");
                    } else {
                        peer_note("remote_track", "received");
                        // Reading RTP must not block the peer's own callback loop.
                        ::zeroclaw_spawn::spawn!(async move {
                            if let Err(error) = receive_audio(track, tx, stop.clone()).await {
                                let reason = match error.to_string().as_str() {
                                    "invalid voice codec" => "remote_codec_invalid",
                                    "voice RTP read failed" => "rtp_read_failed",
                                    "empty voice RTP payload" => "rtp_empty",
                                    _ => "rtp_decode_failed",
                                };
                                peer_cancel(&stop, reason);
                            }
                        });
                    }
                })
            }
        }));
        // This protocol uses one locally created channel; do not accept a
        // second remote-selected application channel.
        peer.on_data_channel(Box::new({
            let stop = stop.clone();
            move |_| {
                peer_cancel(&stop, "unexpected_remote_data_channel");
                Box::pin(async {})
            }
        }));

        let track = Arc::new(TrackLocalStaticSample::new(
            opus_codec(),
            "voice".into(),
            "call".into(),
        ));
        let sender = peer.add_track(track.clone()).await?;
        // Drain RTCP so sender state and peer feedback continue to progress.
        {
            let stop = stop.clone();
            ::zeroclaw_spawn::spawn!(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        result = sender.read_rtcp() => if result.is_err() { peer_cancel(&stop, "rtcp_read_failed"); break; }
                    }
                }
            });
        }

        let data = peer.create_data_channel("oai-events", None).await?;
        let opened = Arc::new(Notify::new());
        data.on_open(Box::new({
            let opened = opened.clone();
            move || {
                peer_note("data_channel", "open");
                opened.notify_one();
                Box::pin(async {})
            }
        }));
        data.on_close(Box::new({
            let stop = stop.clone();
            move || {
                peer_cancel(&stop, "data_channel_closed");
                Box::pin(async {})
            }
        }));
        let terminal_observer = Arc::new(Mutex::new(None::<ApiTerminalObserver>));
        data.on_message(Box::new({
            let stop = stop.clone();
            let terminal_observer = terminal_observer.clone();
            move |message| {
                match std::str::from_utf8(&message.data) {
                    Ok(body)
                        if message.is_string && !body.is_empty() && body.len() <= MAX_EVENT =>
                    {
                        // The sole paid finalization observer survives media cancellation;
                        // it never dispatches work or accepts another audio frame.
                        if let Ok(mut observer) = terminal_observer.lock()
                            && let Some(observer) = observer.as_mut()
                        {
                            observer.observe(body);
                        }
                        enqueue(&tx, &stop, PeerEvent::Data(body.to_owned()))
                    }
                    _ => peer_cancel(&stop, "invalid_data_message_type_or_size"),
                }
                Box::pin(async {})
            }
        }));

        let offer = peer.create_offer(None).await?;
        let mut gathered = peer.gathering_complete_promise().await;
        peer.set_local_description(offer).await?;
        let _ = gathered.recv().await;
        let offer = peer
            .local_description()
            .await
            .ok_or_else(|| anyhow::Error::msg("voice offer missing"))?
            .sdp;
        ensure!(
            !offer.is_empty() && offer.len() <= MAX_SDP && !stop.is_cancelled(),
            "voice offer unavailable"
        );
        ::zeroclaw_log::record!(
            INFO,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note),
            "GPT Live local offer ready"
        );
        let answer = exchange(offer).await;
        ::zeroclaw_log::record!(
            INFO,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_attrs(serde_json::json!({"exchange_succeeded": answer.is_ok()})),
            "GPT Live exchange completed"
        );
        let (answer, metadata) =
            answer.map_err(|_| anyhow::Error::msg("GPT Live voice offer refused"))?;
        ensure!(
            !answer.is_empty() && answer.len() <= MAX_SDP && !stop.is_cancelled(),
            "voice answer unavailable"
        );
        if let Some(session_id) = metadata.api_session_id() {
            let (terminal, receipt) = oneshot::channel();
            *terminal_observer
                .lock()
                .map_err(|_| anyhow::Error::msg("voice API finalization unavailable"))? =
                Some(ApiTerminalObserver {
                    session_id: session_id.to_owned(),
                    terminal: Some(terminal),
                    latest_seconds: None,
                });
            lifetime.install_api_close(ApiClosePlan {
                data: data.clone(),
                receipt,
            })?;
        }
        let answer = RTCSessionDescription::answer(answer)
            .map_err(|_| anyhow::Error::msg("invalid voice SDP answer"))?;
        peer.set_remote_description(answer)
            .await
            .map_err(|_| anyhow::Error::msg("voice SDP answer rejected"))?;
        peer_note("remote_description", "accepted");
        if data.ready_state() != RTCDataChannelState::Open {
            opened.notified().await;
        }
        ensure!(
            !stop.is_cancelled() && data.ready_state() == RTCDataChannelState::Open,
            "voice channel closed"
        );
        Ok((
            Self {
                lifetime,
                data,
                track,
                events,
                stop,
                encoder: Encoder::new(16_000, Channels::Mono, Application::Voip)?,
            },
            metadata,
        ))
    }

    /// Input is the broker's exact 20ms/16kHz frame. The public raw
    /// transport keeps its original Written-only result contract.
    #[cfg(test)]
    async fn send_pcm(&mut self, pcm: [i16; 320], deadline: Instant) -> Result<()> {
        let admission = WriteAdmission::default();
        match self.send_capture(pcm, deadline, &admission).await? {
            CaptureWriteOutcome::Written => Ok(()),
            CaptureWriteOutcome::DroppedBeforeWrite | CaptureWriteOutcome::QueuedGuarded => {
                anyhow::bail!("voice capture not written")
            }
        }
    }

    async fn send_capture(
        &mut self,
        pcm: [i16; 320],
        deadline: Instant,
        admission: &WriteAdmission,
    ) -> Result<CaptureWriteOutcome> {
        ensure!(!self.stop.is_cancelled(), "voice owner revoked");
        if Instant::now() >= deadline || admission.is_expired() {
            ensure!(admission.expire_unwritten(), "voice capture write unknown");
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        let mut payload = [0u8; 1275];
        let len = self.encoder.encode(&pcm, &mut payload)?;
        ensure!(!self.stop.is_cancelled(), "voice owner revoked");
        let sample = Sample {
            data: payload[..len].to_vec().into(),
            duration: AUDIO_FRAME,
            ..Default::default()
        };
        // This is the actual RTP writer claim, after all preparation. A
        // competing expiry may retire Pending; no later packet can use it.
        if Instant::now() >= deadline || admission.is_expired() {
            ensure!(admission.expire_unwritten(), "voice capture write unknown");
            self.encoder.reset_state()?;
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        if !admission.claim() {
            ensure!(admission.is_expired(), "voice capture write unknown");
            self.encoder.reset_state()?;
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        guarded_write(&self.stop, deadline, self.track.write_sample(&sample)).await?;
        Ok(CaptureWriteOutcome::Written)
    }

    /// Ordered control delivery is only a local SCTP write, not provider
    /// acceptance. The caller must correlate provider acknowledgement.
    async fn send_control(&mut self, body: String) -> Result<()> {
        self.send_control_at(body, Instant::now() + CONTROL).await
    }

    /// Preserve the absolute caller/control deadline at physical SCTP write.
    async fn send_control_at(&mut self, body: String, deadline: Instant) -> Result<()> {
        ensure!(
            !body.is_empty() && body.len() <= MAX_EVENT && !self.stop.is_cancelled(),
            "voice control denied"
        );
        guarded_write(
            &self.stop,
            deadline.min(Instant::now() + CONTROL),
            self.data.send_text(body),
        )
        .await
        .map(|_| ())
    }

    async fn receive(&mut self) -> Option<PeerEvent> {
        let event = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return None,
            event = self.events.recv() => event?,
        };
        if self.stop.is_cancelled()
            || matches!(&event, PeerEvent::Audio { received_at, .. } if received_at.elapsed() >= CONTROL)
        {
            peer_cancel(&self.stop, "decoded_event_stale");
            return None;
        }
        Some(event)
    }

    async fn close(mut self) -> Result<()> {
        self.stop.cancel();
        self.lifetime.wait_closed().await
    }
}

// A cancelled borrowed send future may have offered a partial packet. The
// guard revokes the peer even if the caller drops the future before this
// function returns; only an exact successful local write disarms it.
async fn guarded_write<T, E>(
    stop: &CancellationToken,
    deadline: Instant,
    write: impl Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    ensure!(
        !stop.is_cancelled() && Instant::now() < deadline,
        "voice write admission closed"
    );
    let guard = stop.clone().drop_guard();
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Err(anyhow::Error::msg("voice owner revoked")),
        result = tokio::time::timeout_at(deadline.into(), write) =>
            result.map_err(|_| anyhow::Error::msg("voice write expired")).and_then(|r| r.map_err(|_| anyhow::Error::msg("voice write failed"))),
    };
    if result.is_ok() {
        guard.disarm();
    } else {
        let reason = match result.as_ref().err().map(ToString::to_string).as_deref() {
            Some("voice owner revoked") => "write_owner_revoked",
            Some("voice write expired") => "write_expired",
            _ => "write_failed",
        };
        peer_note("guarded_write", reason);
    }
    result
}

trait PeerMetadata {
    fn api_session_id(&self) -> Option<&str>;
}
#[cfg(any(feature = "gpt-live-api", test))]
struct ApiSessionMetadata {
    session_id: String,
    model: String,
}
#[cfg(any(feature = "gpt-live-api", test))]
impl PeerMetadata for ApiSessionMetadata {
    fn api_session_id(&self) -> Option<&str> {
        Some(&self.session_id)
    }
}
#[cfg(feature = "gpt-live-subscription")]
struct SubscriptionSessionMetadata {
    call_id: String,
}
#[cfg(feature = "gpt-live-subscription")]
impl PeerMetadata for SubscriptionSessionMetadata {
    fn api_session_id(&self) -> Option<&str> {
        None
    }
}
#[cfg(test)]
impl PeerMetadata for () {
    fn api_session_id(&self) -> Option<&str> {
        None
    }
}

#[derive(Debug, PartialEq)]
struct ApiFinalUsage {
    seconds: f64,
    active_seconds: Option<f64>,
    paused_seconds: Option<f64>,
    video_seconds: Option<f64>,
    reason: &'static str,
}
fn api_final_usage(
    value: &serde_json::Value,
    expected_id: &str,
    running_seconds: Option<f64>,
) -> Result<ApiFinalUsage> {
    ensure!(
        value["type"] == "session.closed"
            && value["session"]["id"] == expected_id
            && value["event_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && id.len() <= 512 && !id.contains('\0')),
        "voice API session identity changed"
    );
    let seconds = api_usage_seconds(value, running_seconds)?;
    let reason = match value["reason"].as_str() {
        Some("close_requested") => "close_requested",
        Some("remote_hangup") => "remote_hangup",
        Some("expired") => "expired",
        Some("content") => "content",
        Some("connection_lost") => "connection_lost",
        _ => anyhow::bail!("invalid voice API close reason"),
    };
    let optional_seconds = |key: &str| -> Result<Option<f64>> {
        let Some(value) = value["usage"].get(key) else {
            return Ok(None);
        };
        Ok(Some(
            value
                .as_f64()
                .filter(|s| s.is_finite() && *s >= 0.0)
                .ok_or_else(|| anyhow::Error::msg("invalid voice API usage component"))?,
        ))
    };
    Ok(ApiFinalUsage {
        seconds,
        active_seconds: optional_seconds("active_seconds")?,
        paused_seconds: optional_seconds("paused_seconds")?,
        video_seconds: optional_seconds("video_seconds")?,
        reason,
    })
}
fn api_usage_seconds(value: &serde_json::Value, previous: Option<f64>) -> Result<f64> {
    value["usage"]["seconds"]
        .as_f64()
        .filter(|s| s.is_finite() && *s >= 0.0 && previous.is_none_or(|p| *s >= p))
        .ok_or_else(|| anyhow::Error::msg("invalid voice API cumulative usage"))
}
struct ApiTerminalObserver {
    session_id: String,
    terminal: Option<oneshot::Sender<ApiFinalUsage>>,
    latest_seconds: Option<f64>,
}
impl ApiTerminalObserver {
    fn observe(&mut self, body: &str) {
        let Ok(value) = super::voice_wire_json::parse_unique(body.as_bytes()) else {
            return;
        };
        match value["type"].as_str() {
            Some("session.usage.updated") => {
                if let Ok(seconds) = api_usage_seconds(&value, self.latest_seconds) {
                    self.latest_seconds = Some(seconds);
                }
            }
            Some("session.closed") => {
                if let Ok(final_usage) =
                    api_final_usage(&value, &self.session_id, self.latest_seconds)
                    && let Some(terminal) = self.terminal.take()
                {
                    let _ = terminal.send(final_usage);
                }
            }
            _ => {}
        }
    }
}
struct ApiClosePlan {
    data: Arc<RTCDataChannel>,
    receipt: oneshot::Receiver<ApiFinalUsage>,
}
impl ApiClosePlan {
    async fn finish(mut self) {
        // Existing connection only; after owner cancellation the sole extra
        // write is session.close, never new audio or a replacement session.
        let usage = match self.receipt.try_recv() {
            Ok(usage) => Some(usage),
            Err(oneshot::error::TryRecvError::Empty) => {
                if self.data.ready_state() == RTCDataChannelState::Open {
                    let body = serde_json::json!({"type":"session.close", "event_id": uuid::Uuid::new_v4().to_string()}).to_string();
                    // A failed/unknown local close write is never retried.
                    let _ = tokio::time::timeout(CONTROL, self.data.send_text(body)).await;
                }
                tokio::time::timeout(API_FINALIZE, self.receipt)
                    .await
                    .ok()
                    .and_then(Result::ok)
            }
            Err(_) => None,
        };
        if let Some(usage) = usage {
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(serde_json::json!({"seconds":usage.seconds,"active_seconds":usage.active_seconds,"paused_seconds":usage.paused_seconds,"video_seconds":usage.video_seconds,"reason":usage.reason})),
                "GPT Live API final cumulative usage"
            );
        } else {
            peer_note("api_finalization", "unconfirmed");
        }
    }
}

struct PeerLifetime {
    peer: Arc<RTCPeerConnection>,
    stop: CancellationToken,
    closed: oneshot::Receiver<bool>,
    api_close: Arc<Mutex<Option<ApiClosePlan>>>,
    has_api_close: AtomicBool,
}

impl PeerLifetime {
    fn new(peer: Arc<RTCPeerConnection>, stop: CancellationToken) -> Self {
        let (done, closed) = oneshot::channel();
        let api_close = Arc::new(Mutex::new(None::<ApiClosePlan>));
        // This sole close task is installed before the offer exchange. Owner
        // revocation closes the underlying peer even with a retained handle,
        // and Drop never needs a runtime context or races another close.
        {
            let peer = peer.clone();
            let stop = stop.clone();
            let api_close = api_close.clone();
            ::zeroclaw_spawn::spawn!(async move {
                stop.cancelled().await;
                let plan = api_close.lock().ok().and_then(|mut plan| plan.take());
                if let Some(plan) = plan {
                    plan.finish().await;
                }
                let _ = done.send(peer.close().await.is_ok());
            });
        }
        Self {
            peer,
            stop,
            closed,
            api_close,
            has_api_close: AtomicBool::new(false),
        }
    }

    fn install_api_close(&self, plan: ApiClosePlan) -> Result<()> {
        let mut slot = self
            .api_close
            .lock()
            .map_err(|_| anyhow::Error::msg("voice API finalization unavailable"))?;
        ensure!(
            !self.stop.is_cancelled() && slot.is_none(),
            "voice API peer no longer admitted"
        );
        *slot = Some(plan);
        self.has_api_close.store(true, Ordering::Release);
        Ok(())
    }

    async fn wait_closed(&mut self) -> Result<()> {
        let limit = if self.has_api_close.load(Ordering::Acquire) {
            API_FINALIZE + CONTROL + CONTROL
        } else {
            CONTROL
        };
        let closed = tokio::time::timeout(limit, &mut self.closed).await;
        ensure!(
            matches!(closed, Ok(Ok(true))),
            "voice peer closure not confirmed"
        );
        Ok(())
    }
}

impl Drop for PeerLifetime {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
fn local_settings() -> SettingEngine {
    use webrtc::{
        ice::{mdns::MulticastDnsMode, network_type::NetworkType},
        util::vnet::{interface::Interface, net::Net},
    };

    // Give ICE the fixture's known IPv4 loopback interface explicitly. Net::Ifs
    // still binds real UDP sockets; this does not require host interface discovery.
    let loopback = Interface::convert(
        "127.0.0.1:0".parse().unwrap(),
        Some("255.0.0.0:0".parse().unwrap()),
    )
    .unwrap();
    let mut settings = SettingEngine::default();
    settings.set_include_loopback_candidate(true);
    settings.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    settings.set_network_types(vec![NetworkType::Udp4]);
    settings.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    settings.set_vnet(Some(Arc::new(Net::Ifs(vec![Interface::new(
        "lo".into(),
        vec![loopback],
    )]))));
    settings
}

#[cfg(test)]
pub(crate) struct LoopbackAnswerPeer {
    pub peer: Arc<RTCPeerConnection>,
    reply_track: Arc<TrackLocalStaticSample>,
    pub capture: mpsc::Receiver<(usize, [i16; 320])>,
}

#[cfg(test)]
impl LoopbackAnswerPeer {
    pub async fn send_audio(&self) {
        let mut encoder = Encoder::new(24_000, Channels::Mono, Application::Voip).unwrap();
        let pcm = std::array::from_fn::<_, 480, _>(|i| if i % 48 < 24 { 5_000 } else { -5_000 });
        let encoded = encoder.encode_vec(&pcm, 1275).unwrap();
        self.reply_track
            .write_sample(&Sample {
                data: encoded.into(),
                duration: AUDIO_FRAME,
                ..Default::default()
            })
            .await
            .unwrap();
    }
}

#[cfg(test)]
pub(crate) async fn answer_peer() -> LoopbackAnswerPeer {
    let mut engine = MediaEngine::default();
    engine
        .register_codec(
            RTCRtpCodecParameters {
                capability: opus_codec(),
                payload_type: 111,
                ..Default::default()
            },
            RTPCodecType::Audio,
        )
        .unwrap();
    let peer = Arc::new(
        APIBuilder::new()
            .with_media_engine(engine)
            .with_setting_engine(local_settings())
            .build()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap(),
    );
    let reply_track = Arc::new(TrackLocalStaticSample::new(
        opus_codec(),
        "reply".into(),
        "test".into(),
    ));
    peer.add_track(reply_track.clone()).await.unwrap();
    let (send_capture, capture) = mpsc::channel(1);
    peer.on_track(Box::new(move |track, _, _| {
        let send_capture = send_capture.clone();
        Box::pin(async move {
            ::zeroclaw_spawn::spawn!(async move {
                let (packet, _) = track.read_rtp().await.unwrap();
                let mut decoder = Decoder::new(16_000, Channels::Mono).unwrap();
                let mut pcm = [0; 320];
                let n = decoder.decode(&packet.payload, &mut pcm, false).unwrap();
                send_capture.send((n, pcm)).await.unwrap();
            });
        })
    }));
    LoopbackAnswerPeer {
        peer,
        reply_track,
        capture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn official_api_close_waits_for_delayed_final_usage_before_physical_teardown() {
        let owner = CancellationToken::new();
        let answer = answer_peer().await;
        let remote = answer.peer.clone();
        let (observed, mut received) = mpsc::channel(1);
        remote.on_data_channel(Box::new(move |channel| {
            let observed=observed.clone(); let answer_channel=channel.clone();
            channel.on_message(Box::new(move |message| {
                let observed=observed.clone(); let answer_channel=answer_channel.clone();
                Box::pin(async move {
                    let event:serde_json::Value=serde_json::from_slice(&message.data).unwrap();
                    assert_eq!(event["type"],"session.close");
                    tokio::time::sleep(CONTROL + Duration::from_millis(100)).await;
                    answer_channel.send_text(serde_json::json!({"type":"session.closed","event_id":"final","session":{"id":"live_fixture"},"reason":"close_requested","usage":{"seconds":13,"active_seconds":10,"paused_seconds":3}}).to_string()).await.unwrap();
                    observed.send(()).await.unwrap();
                })
            }));
            Box::pin(async {})
        }));
        let (peer, _) = GptLivePeer::connect_with_metadata(
            &owner,
            move |offer| async move {
                remote
                    .set_remote_description(RTCSessionDescription::offer(offer)?)
                    .await?;
                let answer = remote.create_answer(None).await?;
                let mut gathered = remote.gathering_complete_promise().await;
                remote.set_local_description(answer).await?;
                let _ = gathered.recv().await;
                Ok((
                    remote.local_description().await.unwrap().sdp,
                    ApiSessionMetadata {
                        session_id: "live_fixture".into(),
                        model: "gpt-live-1.2".into(),
                    },
                ))
            },
            local_settings(),
        )
        .await
        .unwrap();
        peer.close().await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), received.recv())
                .await
                .unwrap()
                .is_some()
        );
        let _ = answer.peer.close().await;
    }

    #[test]
    fn official_api_final_usage_receipt_rejects_wrong_session_and_decreasing_totals() {
        let (terminal, mut receipt) = oneshot::channel();
        let mut observer = ApiTerminalObserver {
            session_id: "live_fixture".into(),
            terminal: Some(terminal),
            latest_seconds: None,
        };
        observer.observe(r#"{"type":"session.usage.updated","usage":{"seconds":12}}"#);
        observer.observe(r#"{"type":"session.closed","event_id":"wrong","reason":"close_requested","session":{"id":"another"},"usage":{"seconds":13}}"#);
        observer.observe(r#"{"type":"session.closed","event_id":"decrease","reason":"close_requested","session":{"id":"live_fixture"},"usage":{"seconds":8}}"#);
        assert!(matches!(
            receipt.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        observer.observe(r#"{"type":"session.closed","event_id":"final","reason":"connection_lost","session":{"id":"live_fixture"},"usage":{"seconds":13,"active_seconds":10,"paused_seconds":3}}"#);
        assert_eq!(
            receipt.try_recv().unwrap(),
            ApiFinalUsage {
                seconds: 13.,
                active_seconds: Some(10.),
                paused_seconds: Some(3.),
                video_seconds: None,
                reason: "connection_lost"
            }
        );
    }

    #[tokio::test]
    async fn gpt_live_rtc_actual_loopback_opus_and_control() {
        let owner = CancellationToken::new();
        let mut answer = answer_peer().await;
        let remote = answer.peer.clone();
        remote.on_data_channel(Box::new(move |channel| {
            assert_eq!(channel.label(), "oai-events");
            let answer_channel = channel.clone();
            channel.on_message(Box::new(move |message| {
                let answer_channel = answer_channel.clone();
                Box::pin(async move {
                    assert!(message.is_string);
                    let raw = String::from_utf8(message.data.to_vec()).unwrap();
                    let response = if serde_json::from_str::<serde_json::Value>(&raw)
                        .ok().is_some_and(|value| value["type"] == "session.close") {
                        serde_json::json!({"type":"session.closed","event_id":"closed","reason":"close_requested",
                            "session":{"id":"live_fixture"},"usage":{"seconds":1}}).to_string()
                    } else { raw };
                    answer_channel
                        .send_text(response)
                        .await
                        .unwrap();
                })
            }));
            Box::pin(async {})
        }));
        let calls = AtomicUsize::new(0);
        let (mut peer, _) = GptLivePeer::connect_with_metadata(
            &owner,
            |offer| {
                calls.fetch_add(1, Ordering::Relaxed);
                let remote = remote.clone();
                async move {
                    remote
                        .set_remote_description(RTCSessionDescription::offer(offer)?)
                        .await?;
                    let answer = remote.create_answer(None).await?;
                    let mut gathered = remote.gathering_complete_promise().await;
                    remote.set_local_description(answer).await?;
                    let _ = gathered.recv().await;
                    Ok((
                        remote.local_description().await.unwrap().sdp,
                        ApiSessionMetadata {
                            session_id: "live_fixture".into(),
                            model: "gpt-live-1.2".into(),
                        },
                    ))
                }
            },
            local_settings(),
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(
            peer.send_control_at(
                r#"{"type":"expired.control"}"#.into(),
                Instant::now() - Duration::from_millis(1)
            )
            .await
            .is_err()
        );
        peer.send_control(r#"{"type":"test.control"}"#.into())
            .await
            .unwrap();
        let echo = tokio::time::timeout(Duration::from_secs(3), peer.receive())
            .await
            .unwrap();
        assert!(
            matches!(echo, Some(PeerEvent::Data(body)) if body == r#"{"type":"test.control"}"#)
        );

        let expired = WriteAdmission::default();
        assert_eq!(
            peer.send_capture([0; 320], Instant::now(), &expired)
                .await
                .unwrap(),
            CaptureWriteOutcome::DroppedBeforeWrite
        );
        assert!(expired.is_expired());
        assert!(!owner.is_cancelled());

        let pcm = std::array::from_fn(|i| if i % 32 < 16 { 5_000 } else { -5_000 });
        peer.send_pcm(pcm, Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        let (n, pcm) = tokio::time::timeout(Duration::from_secs(3), answer.capture.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n, 320);
        assert!(pcm.iter().any(|&sample| sample != 0));

        answer.send_audio().await;
        let event = tokio::time::timeout(Duration::from_secs(3), peer.receive())
            .await
            .unwrap();
        assert!(
            matches!(event, Some(PeerEvent::Audio { samples, .. }) if samples.len() == 480 && samples.iter().any(|&s| s != 0))
        );

        owner.cancel();
        assert!(peer.receive().await.is_none());
        assert!(peer.send_control("denied".into()).await.is_err());
        assert!(
            peer.send_pcm([0; 320], Instant::now() + Duration::from_secs(1))
                .await
                .is_err()
        );
        // Revocation must start physical peer closure while we still hold it.
        tokio::time::timeout(Duration::from_secs(3), async {
            while peer.lifetime.peer.connection_state() != RTCPeerConnectionState::Closed {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        peer.close().await.unwrap();
        remote.close().await.unwrap();
    }

    #[tokio::test]
    async fn gpt_live_rtc_dropped_write_seals_generation() {
        let stop = CancellationToken::new();
        // Poll the exact guarded send primitive to its stalled transport
        // future, then simulate an external owner cancelling that await.
        let reached = AtomicBool::new(false);
        let mut write = Box::pin(guarded_write(
            &stop,
            Instant::now() + Duration::from_secs(1),
            async {
                reached.store(true, Ordering::Release);
                std::future::pending::<std::result::Result<(), ()>>().await
            },
        ));
        assert!(futures_util::poll!(&mut write).is_pending());
        assert!(reached.load(Ordering::Acquire));
        drop(write);
        assert!(stop.is_cancelled());
        assert!(
            guarded_write(&stop, Instant::now() + CONTROL, async { Ok::<_, ()>(()) })
                .await
                .is_err()
        );

        let stop = CancellationToken::new();
        assert!(
            guarded_write(&stop, Instant::now() + CONTROL, async { Ok::<_, ()>(()) })
                .await
                .is_ok()
        );
        assert!(!stop.is_cancelled());
    }

    #[tokio::test]
    async fn gpt_live_rtc_refusal_and_revoked_owner_do_not_retry() {
        let owner = CancellationToken::new();
        let calls = AtomicUsize::new(0);
        let refused = GptLivePeer::connect_with_metadata(
            &owner,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                async { Err::<(String, ()), _>(anyhow::Error::msg("session refused")) }
            },
            local_settings(),
        )
        .await;
        assert!(refused.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        owner.cancel();
        let denied = GptLivePeer::connect_with_metadata(
            &owner,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                async { Err::<(String, ()), _>(anyhow::Error::msg("must not execute")) }
            },
            local_settings(),
        )
        .await;
        assert!(denied.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
