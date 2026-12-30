//! Experimental WebRTC media transport for an independently entitled GPT Live call.
//!
//! The transport owns the peer, not user login or a provider endpoint. The
//! embedding owner must supply an eligible, one-shot, subscription-only SDP
//! exchange. No API key, account-session discovery, endpoint, or fallback is
//! provided here. This transport is not yet a registered provider route.

pub mod driver;

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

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

const SETUP: Duration = Duration::from_secs(20);
const CONTROL: Duration = Duration::from_millis(250);
const MAX_SDP: usize = 64 * 1024;
const MAX_EVENT: usize = 64 * 1024;
const AUDIO_FRAME: Duration = Duration::from_millis(20);

// One queued audio frame, not a new media generation. Only the waiter or
// actual writer may retire Pending; once Claimed no timeout can prove the
// write did not happen. The original absolute capture deadline never moves.
#[derive(Default)]
struct CaptureAdmission(AtomicU8);
impl CaptureAdmission {
    const PENDING: u8 = 0;
    const CLAIMED: u8 = 1;
    const DROPPED: u8 = 2;

    fn drop_before_write(&self) -> bool {
        matches!(
            self.0.compare_exchange(
                Self::PENDING,
                Self::DROPPED,
                Ordering::AcqRel,
                Ordering::Acquire
            ),
            Ok(_) | Err(Self::DROPPED)
        )
    }

    fn claim(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::CLAIMED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn is_dropped(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::DROPPED
    }
}

fn peer_note(stage: &'static str, reason: &'static str) {
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(serde_json::json!({"stage": stage, "reason": reason})),
        "GPT subscription RTC stage"
    );
}

fn peer_cancel(stop: &CancellationToken, reason: &'static str) {
    if !stop.is_cancelled() {
        peer_note("peer_cancel", reason);
        stop.cancel();
    }
}

/// No credentials cross this boundary. The trusted embedding code owns
/// authorization and maps a refused/unsupported subscription to Err.
pub enum PeerEvent {
    Data(String),
    Audio {
        samples: Vec<i16>,
        // Local decode completion; not a claim about upstream packet age.
        received_at: Instant,
    },
}

/// A single negotiated peer and its single bounded event consumer. Dropping
/// or revoking the generation seals all future operations.
pub struct SubscriptionPeer {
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

impl SubscriptionPeer {
    /// Create a genuine Opus audio/ordered data-channel offer and call exactly
    /// one independently authorized exchange. A setup error closes the peer;
    /// no reconnect, alternate endpoint, or project API route is attempted.
    pub async fn connect<E, F>(owner: &CancellationToken, exchange: E) -> Result<Self>
    where
        E: FnOnce(String) -> F,
        F: Future<Output = Result<String>>,
    {
        Self::connect_with_settings(owner, exchange, SettingEngine::default()).await
    }

    async fn connect_with_settings<E, F>(
        owner: &CancellationToken,
        exchange: E,
        settings: SettingEngine,
    ) -> Result<Self>
    where
        E: FnOnce(String) -> F,
        F: Future<Output = Result<String>>,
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

    async fn negotiate<E, F>(lifetime: PeerLifetime, exchange: E) -> Result<Self>
    where
        E: FnOnce(String) -> F,
        F: Future<Output = Result<String>>,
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
        data.on_message(Box::new({
            let stop = stop.clone();
            move |message| {
                match std::str::from_utf8(&message.data) {
                    Ok(body)
                        if message.is_string && !body.is_empty() && body.len() <= MAX_EVENT =>
                    {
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
            "GPT subscription local offer ready"
        );
        let answer = exchange(offer).await;
        ::zeroclaw_log::record!(
            INFO,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_attrs(serde_json::json!({"exchange_succeeded": answer.is_ok()})),
            "GPT subscription exchange completed"
        );
        let answer = answer.map_err(|_| anyhow::Error::msg("subscription voice offer refused"))?;
        ensure!(
            !answer.is_empty() && answer.len() <= MAX_SDP && !stop.is_cancelled(),
            "voice answer unavailable"
        );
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
        Ok(Self {
            lifetime,
            data,
            track,
            events,
            stop,
            encoder: Encoder::new(16_000, Channels::Mono, Application::Voip)?,
        })
    }

    /// Input is the broker's exact 20ms/16kHz frame. The public raw
    /// transport keeps its original Written-only result contract.
    pub async fn send_pcm(&mut self, pcm: [i16; 320], deadline: Instant) -> Result<()> {
        let admission = CaptureAdmission::default();
        match self.send_capture(pcm, deadline, &admission).await? {
            CaptureWriteOutcome::Written => Ok(()),
            CaptureWriteOutcome::DroppedBeforeWrite => anyhow::bail!("stale voice capture"),
        }
    }

    async fn send_capture(
        &mut self,
        pcm: [i16; 320],
        deadline: Instant,
        admission: &CaptureAdmission,
    ) -> Result<CaptureWriteOutcome> {
        ensure!(!self.stop.is_cancelled(), "voice owner revoked");
        if Instant::now() >= deadline || admission.is_dropped() {
            ensure!(admission.drop_before_write(), "voice capture write unknown");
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
        if Instant::now() >= deadline || admission.is_dropped() {
            ensure!(admission.drop_before_write(), "voice capture write unknown");
            self.encoder.reset_state()?;
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        if !admission.claim() {
            ensure!(admission.is_dropped(), "voice capture write unknown");
            self.encoder.reset_state()?;
            return Ok(CaptureWriteOutcome::DroppedBeforeWrite);
        }
        guarded_write(&self.stop, deadline, self.track.write_sample(&sample)).await?;
        Ok(CaptureWriteOutcome::Written)
    }

    /// Ordered control delivery is only a local SCTP write, not provider
    /// acceptance. The caller must correlate provider acknowledgement.
    pub async fn send_control(&mut self, body: String) -> Result<()> {
        ensure!(
            !body.is_empty() && body.len() <= MAX_EVENT && !self.stop.is_cancelled(),
            "voice control denied"
        );
        guarded_write(
            &self.stop,
            Instant::now() + CONTROL,
            self.data.send_text(body),
        )
        .await
        .map(|_| ())
    }

    pub async fn receive(&mut self) -> Option<PeerEvent> {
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

    pub async fn close(mut self) -> Result<()> {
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

struct PeerLifetime {
    peer: Arc<RTCPeerConnection>,
    stop: CancellationToken,
    closed: oneshot::Receiver<bool>,
}

impl PeerLifetime {
    fn new(peer: Arc<RTCPeerConnection>, stop: CancellationToken) -> Self {
        let (done, closed) = oneshot::channel();
        // This sole close task is installed before the offer exchange. Owner
        // revocation closes the underlying peer even with a retained handle,
        // and Drop never needs a runtime context or races another close.
        {
            let peer = peer.clone();
            let stop = stop.clone();
            ::zeroclaw_spawn::spawn!(async move {
                stop.cancelled().await;
                let _ = done.send(peer.close().await.is_ok());
            });
        }
        Self { peer, stop, closed }
    }

    async fn wait_closed(&mut self) -> Result<()> {
        let closed = tokio::time::timeout(CONTROL, &mut self.closed).await;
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

#[cfg(any(test, feature = "test-util"))]
fn local_settings() -> SettingEngine {
    let mut settings = SettingEngine::default();
    settings.set_include_loopback_candidate(true);
    settings.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    settings
}

#[cfg(any(test, feature = "test-util"))]
async fn answer_peer() -> Arc<RTCPeerConnection> {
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
    Arc::new(
        APIBuilder::new()
            .with_media_engine(engine)
            .with_setting_engine(local_settings())
            .build()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap(),
    )
}

/// Native integration tests may own this strictly local synthetic peer.
/// No production endpoint, auth, token, or network server can be supplied.
#[cfg(feature = "test-util")]
pub mod test_util {
    use super::*;
    use crate::speech_to_speech::owned_provider::OwnedVoiceSession;

    pub struct LoopbackConnector(Arc<RTCPeerConnection>);

    impl LoopbackConnector {
        pub async fn connect(self, stop: CancellationToken) -> Result<OwnedVoiceSession> {
            let remote = self.0;
            let peer = SubscriptionPeer::connect_with_settings(
                &stop,
                move |offer| async move {
                    remote
                        .set_remote_description(RTCSessionDescription::offer(offer)?)
                        .await?;
                    let answer = remote.create_answer(None).await?;
                    let mut gathered = remote.gathering_complete_promise().await;
                    remote.set_local_description(answer).await?;
                    let _ = gathered.recv().await;
                    remote
                        .local_description()
                        .await
                        .map(|d| d.sdp)
                        .ok_or_else(|| anyhow::Error::msg("loopback answer missing"))
                },
                local_settings(),
            )
            .await?;
            Ok(driver::start(peer, stop))
        }
    }

    pub struct LoopbackProbe {
        remote: Arc<RTCPeerConnection>,
        track: Arc<TrackLocalStaticSample>,
        ready: mpsc::Receiver<Arc<RTCDataChannel>>,
        channel: Option<Arc<RTCDataChannel>>,
        audio: mpsc::Receiver<[i16; 320]>,
        received: mpsc::Receiver<String>,
        encoder: Encoder,
    }

    impl LoopbackProbe {
        pub async fn new() -> Result<(LoopbackConnector, Self)> {
            let remote = answer_peer().await;
            let track = Arc::new(TrackLocalStaticSample::new(
                opus_codec(),
                "fixture".into(),
                "local".into(),
            ));
            remote.add_track(track.clone()).await?;
            let (audio_tx, audio) = mpsc::channel(32);
            remote.on_track(Box::new(move |track, _, _| {
                let audio_tx = audio_tx.clone();
                Box::pin(async move {
                    ::zeroclaw_spawn::spawn!(async move {
                        let Ok(mut decoder) = Decoder::new(16_000, Channels::Mono) else {
                            return;
                        };
                        while let Ok((packet, _)) = track.read_rtp().await {
                            let mut pcm = [0; 320];
                            if let Ok(320) = decoder.decode(&packet.payload, &mut pcm, false) {
                                if audio_tx.send(pcm).await.is_err() {
                                    break;
                                }
                            }
                        }
                    });
                })
            }));
            let (opened_tx, ready) = mpsc::channel(1);
            let (received_tx, received) = mpsc::channel(4);
            remote.on_data_channel(Box::new(move |channel| {
                let opened = channel.clone();
                let opened_tx = opened_tx.clone();
                channel.on_open(Box::new(move || {
                    Box::pin(async move {
                        if opened
                            .send_text(
                                r#"{"type":"session.started","session":{"id":"fixture-session"}}"#,
                            )
                            .await
                            .is_ok()
                        {
                            let _ = opened_tx.send(opened).await;
                        }
                    })
                }));
                let received_tx = received_tx.clone();
                channel.on_message(Box::new(move |message| {
                    let received_tx = received_tx.clone();
                    Box::pin(async move {
                        if let Ok(raw) = String::from_utf8(message.data.to_vec()) {
                            let _ = received_tx.send(raw).await;
                        }
                    })
                }));
                Box::pin(async {})
            }));
            Ok((
                LoopbackConnector(remote.clone()),
                Self {
                    remote,
                    track,
                    ready,
                    channel: None,
                    audio,
                    received,
                    encoder: Encoder::new(24_000, Channels::Mono, Application::Voip)?,
                },
            ))
        }

        pub async fn wait_ready(&mut self) -> Result<()> {
            self.channel = Some(
                self.ready
                    .recv()
                    .await
                    .ok_or_else(|| anyhow::Error::msg("loopback channel absent"))?,
            );
            Ok(())
        }

        pub async fn capture(&mut self) -> Option<[i16; 320]> {
            self.audio.recv().await
        }

        pub async fn send_event(&self, raw: &str) -> Result<()> {
            self.channel
                .as_ref()
                .ok_or_else(|| anyhow::Error::msg("loopback not ready"))?
                .send_text(raw.to_owned())
                .await?;
            Ok(())
        }

        pub async fn receive_reply(&mut self) -> Option<String> {
            self.received.recv().await
        }

        pub async fn audio_frame(&mut self, pcm: [i16; 480]) -> Result<()> {
            let encoded = self.encoder.encode_vec(&pcm, 1275)?;
            self.track
                .write_sample(&Sample {
                    data: encoded.into(),
                    duration: AUDIO_FRAME,
                    ..Default::default()
                })
                .await?;
            Ok(())
        }

        pub async fn close(self) -> Result<()> {
            self.remote.close().await?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn gpt_subscription_rtc_actual_loopback_opus_and_control() {
        let owner = CancellationToken::new();
        let remote = answer_peer().await;
        let remote_track = Arc::new(TrackLocalStaticSample::new(
            opus_codec(),
            "reply".into(),
            "test".into(),
        ));
        remote.add_track(remote_track.clone()).await.unwrap();
        let (received_audio, mut audio) = mpsc::channel(1);
        remote.on_track(Box::new(move |track, _, _| {
            let received_audio = received_audio.clone();
            Box::pin(async move {
                ::zeroclaw_spawn::spawn!(async move {
                    let (packet, _) = track.read_rtp().await.unwrap();
                    let mut decoder = Decoder::new(16_000, Channels::Mono).unwrap();
                    let mut pcm = [0; 320];
                    let n = decoder.decode(&packet.payload, &mut pcm, false).unwrap();
                    received_audio.send((n, pcm)).await.unwrap();
                });
            })
        }));
        remote.on_data_channel(Box::new(move |channel| {
            assert_eq!(channel.label(), "oai-events");
            let answer_channel = channel.clone();
            channel.on_message(Box::new(move |message| {
                let answer_channel = answer_channel.clone();
                Box::pin(async move {
                    assert!(message.is_string);
                    answer_channel
                        .send_text(String::from_utf8(message.data.to_vec()).unwrap())
                        .await
                        .unwrap();
                })
            }));
            Box::pin(async {})
        }));
        let calls = AtomicUsize::new(0);
        let mut peer = SubscriptionPeer::connect_with_settings(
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
                    Ok(remote.local_description().await.unwrap().sdp)
                }
            },
            local_settings(),
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        peer.send_control(r#"{"type":"test.control"}"#.into())
            .await
            .unwrap();
        let echo = tokio::time::timeout(Duration::from_secs(3), peer.receive())
            .await
            .unwrap();
        assert!(
            matches!(echo, Some(PeerEvent::Data(body)) if body == r#"{"type":"test.control"}"#)
        );

        let pcm = std::array::from_fn(|i| if i % 32 < 16 { 5_000 } else { -5_000 });
        peer.send_pcm(pcm, Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        let (n, pcm) = tokio::time::timeout(Duration::from_secs(3), audio.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n, 320);
        assert!(pcm.iter().any(|&sample| sample != 0));

        let mut encoder = Encoder::new(24_000, Channels::Mono, Application::Voip).unwrap();
        let pcm = std::array::from_fn::<_, 480, _>(|i| if i % 48 < 24 { 5_000 } else { -5_000 });
        let encoded = encoder.encode_vec(&pcm, 1275).unwrap();
        remote_track
            .write_sample(&Sample {
                data: encoded.into(),
                duration: AUDIO_FRAME,
                ..Default::default()
            })
            .await
            .unwrap();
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
    async fn gpt_subscription_frameless_driver_real_data_channel_delegation() {
        use crate::speech_to_speech::{SpeechToSpeechChannel, media};
        use zeroclaw_api::channel::{Channel, SendMessage};
        let owner = CancellationToken::new();
        let remote = answer_peer().await;
        let (sent, mut received) = mpsc::channel(4);
        remote.on_data_channel(Box::new(move |channel| {
            let opened = channel.clone();
            channel.on_open(Box::new(move || Box::pin(async move {
                for raw in [
                    r#"{"type":"session.started","session":{"id":"s1"}}"#,
                    r#"{"type":"input_transcript.added","item":{"id":"t1","type":"input_transcript","text":"actual request"}}"#,
                    r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client","content":[{"type":"input_text","text":"not authority"}]}}"#,
                ] {
                    opened.send_text(raw).await.unwrap();
                }
            })));
            let sent = sent.clone();
            channel.on_message(Box::new(move |message| {
                let sent = sent.clone();
                Box::pin(async move { sent.send(String::from_utf8(message.data.to_vec()).unwrap()).await.unwrap(); })
            }));
            Box::pin(async {})
        }));
        // Real loopback exchange through the same owned broker connector
        // used by the native Telegram media factory, not a direct test reply.
        let broker = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        let (tx, mut ingress) = mpsc::channel(1);
        let listener = {
            let broker = broker.clone();
            ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while !broker.registered_media_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let (endpoint, media) = media::admitted_call_media("desk", &owner).unwrap();
        let remote_for_exchange = remote.clone();
        let exchanges = Arc::new(AtomicUsize::new(0));
        let driver_task = {
            let broker = broker.clone();
            let exchanges = exchanges.clone();
            ::zeroclaw_spawn::spawn!(async move {
                broker
                    .run_registered_owned_provider(media, move |stop| async move {
                        let peer = SubscriptionPeer::connect_with_settings(
                            &stop,
                            |offer| async move {
                                exchanges.fetch_add(1, Ordering::SeqCst);
                                remote_for_exchange
                                    .set_remote_description(RTCSessionDescription::offer(offer)?)
                                    .await?;
                                let answer = remote_for_exchange.create_answer(None).await?;
                                let mut gathered =
                                    remote_for_exchange.gathering_complete_promise().await;
                                remote_for_exchange.set_local_description(answer).await?;
                                let _ = gathered.recv().await;
                                Ok(remote_for_exchange.local_description().await.unwrap().sdp)
                            },
                            local_settings(),
                        )
                        .await?;
                        Ok(driver::start(peer, stop))
                    })
                    .await
            })
        };
        let message = tokio::time::timeout(Duration::from_secs(5), ingress.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            message.content.contains("actual request")
                && !message.content.contains("not authority")
        );
        assert_eq!(exchanges.load(Ordering::SeqCst), 1);
        assert!(broker.admit_inbound(&message).await.unwrap());
        let history = crate::orchestrator::conversation_history_key(&message);
        broker
            .inbound_runtime_bound(&message, "owner", &history)
            .await
            .unwrap();
        let mut reply = SendMessage::new("correct answer", &message.reply_target);
        reply.in_reply_to = Some(message.id.clone());
        broker.send_final(&reply).await.unwrap();
        assert!(broker.send_final(&reply).await.is_err());
        let raw = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        let event: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(event["type"], "delegation.context.append");
        assert_eq!(event["delegation_item_id"], "d1");
        assert_eq!(event["content"][0]["text"], "correct answer");
        owner.cancel();
        assert!(endpoint.is_closed());
        tokio::time::timeout(Duration::from_secs(2), driver_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        listener.abort();
        remote.close().await.unwrap();
    }

    #[tokio::test]
    async fn gpt_subscription_rtc_dropped_write_seals_generation() {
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
    async fn gpt_subscription_rtc_refusal_and_revoked_owner_do_not_retry() {
        let owner = CancellationToken::new();
        let calls = AtomicUsize::new(0);
        let refused = SubscriptionPeer::connect_with_settings(
            &owner,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                async { Err(anyhow::Error::msg("subscription refused")) }
            },
            local_settings(),
        )
        .await;
        assert!(refused.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        owner.cancel();
        let denied = SubscriptionPeer::connect_with_settings(
            &owner,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                async { Err(anyhow::Error::msg("must not execute")) }
            },
            local_settings(),
        )
        .await;
        assert!(denied.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
