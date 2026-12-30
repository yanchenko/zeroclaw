//! Explicit local tgcalls adapter. No native shim download or default link.
use super::{VoiceEngine, VoiceEngineFactory, VoiceReady, call_wire::VOICE_VERSION};
use anyhow::{Result, ensure};
use std::{
    num::NonZeroU64,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tgcalls_native::{Call, Config, PcmFrame, RtcServer, State};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::{
    speech_to_speech::{
        SpeechToSpeechChannel, build_broker_setup,
        media::{
            CAPTURE_AGE, VoiceFlowMeter, admitted_call_media,
            pcm48k::{CaptureDisposition, NativePlayback48k, Pcm48kBridge, PlaybackConsumption},
        },
        resolve_persona,
    },
    telegram_account::NativeCallLease,
};
use zeroclaw_config::schema::SpeechToSpeechConfig;
use zeroclaw_gemini_live::session::{ClientConfig, Session};

const FRAME: Duration = Duration::from_millis(10);
// Strict dequeue age cap; not the total shared capture-to-provider budget.
const NATIVE_CAPTURE_MAX_AGE: Duration = Duration::from_millis(20);
// Pinned InstanceV2ReferenceImpl uses a 20s disconnected-state timeout.
const NATIVE_INITIAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
// Local experimental session cap, not a provider-imposed limit.
const GROK_SESSION_CAP: Duration = Duration::from_secs(15 * 60);

fn media_slot_missed(
    state: State,
    media_started: &mut bool,
    now: Instant,
    next: Instant,
    initial_deadline: Instant,
) -> Result<Option<bool>> {
    match state {
        State::Failed => anyhow::bail!("native voice failed"),
        State::Closed => anyhow::bail!("native voice closed state"),
        // The reference engine emits Reconnecting as its initial baseline
        // before any ICE connection. This is not loss of established media.
        State::Waiting | State::WaitingAck | State::Reconnecting if !*media_started => {
            ensure!(
                now < initial_deadline,
                "native voice initial connect timeout"
            );
            Ok(None)
        }
        State::Established if !*media_started => {
            ensure!(
                now < initial_deadline,
                "native voice initial connect timeout"
            );
            *media_started = true;
            Ok(Some(false))
        }
        State::Established => Ok(Some(now.saturating_duration_since(next) >= FRAME)),
        State::Reconnecting => anyhow::bail!("native voice reconnecting after establishment"),
        State::Waiting | State::WaitingAck => {
            anyhow::bail!("native voice waiting after establishment")
        }
    }
}

// Native ABI error is an enum of fixed public status classes. Never emit
// raw errors from a provider or negotiated native state.
fn native_operation<T>(
    operation: &'static str,
    result: std::result::Result<T, tgcalls_native::Error>,
) -> Result<T> {
    result.map_err(|error| {
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
                serde_json::json!({"operation": operation, "status": format!("{error:?}")})
            ),
            "Telegram native media ABI operation failed"
        );
        error.into()
    })
}

fn media_operation<T>(operation: &'static str, result: Result<T>) -> Result<T> {
    if result.is_err() {
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_attrs(serde_json::json!({"operation": operation})),
            "Telegram media bridge operation failed"
        );
    }
    result
}

fn capture_deadline(pop_started: Instant, queue_age: Duration) -> Result<Instant> {
    ensure!(
        queue_age <= NATIVE_CAPTURE_MAX_AGE,
        "native capture freshness invalid"
    );
    // Native age measured at pop includes original enqueue age. Starting
    // from before the pop is conservative, and pairing cannot renew it.
    CAPTURE_AGE
        .checked_sub(queue_age)
        .and_then(|remaining| pop_started.checked_add(remaining))
        .ok_or_else(|| anyhow::Error::msg("native capture freshness invalid"))
}

/// Try-lock contention is not evidence of an interruption. A definite
/// changed epoch, however, cannot be repaired by this native queue API.
fn current_playback_epoch(previous: Option<u64>, current: Option<u64>) -> Result<Option<u64>> {
    let Some(epoch) = current else {
        return Ok(None);
    };
    ensure!(
        previous.is_none_or(|old| old == epoch),
        "native voice playback epoch changed"
    );
    Ok(Some(epoch))
}

/// Exact admitted media endpoint adapter. The existing speech broker's
/// concrete PCM bridge supplies this port after shared dispatcher integration.
/// No separate agent loop. Epoch changes invalidate cached local playout.
pub trait VoiceMediaPort {
    /// The deadline includes native queue age and full pop FFI time. The
    /// concrete bridge must preserve it through pairing/conversion and check
    /// before enqueuing the corresponding audio into the voice broker.
    fn capture_remote(&mut self, tick: u64, frame: PcmFrame, deadline: Instant) -> Result<()>;
    fn playback_local(&mut self, tick: u64) -> Result<Option<PcmFrame>>;
    /// Only an explicitly tracked provider uses the ABI3 receipt path.
    fn tracked_playback(&self) -> bool {
        false
    }
    fn playback_local_tracked(&mut self, _tick: u64) -> Result<Option<NativePlayback48k>> {
        anyhow::bail!("tracked native playback unavailable")
    }
    fn confirm_playback(&self, _receipt: PlaybackConsumption, _consumed: u64) -> bool {
        false
    }

    fn playback_epoch(&self) -> Option<u64>;
    fn reset(&mut self);
    fn reset_capture(&mut self) {
        self.reset();
    }
    fn is_closed(&self) -> bool;
    fn close(&mut self);
}

/// Trusted connector constructs the exact owned broker media port only once
/// Ready and accepted lease checks have completed. It never receives keys
/// or server passwords. The native engine remains on this dedicated thread.
pub fn tgcalls_voice_factory<R, F>(ready: R, mut media: F) -> VoiceEngineFactory
where
    R: Fn() -> bool + Send + 'static,
    F: FnMut(&NativeCallLease) -> Result<Box<dyn VoiceMediaPort>> + Send + 'static,
{
    VoiceEngineFactory::new(ready, move |ready, lease| -> Result<Box<dyn VoiceEngine>> {
        ensure!(
            !lease.cancellation().is_cancelled(),
            "native voice lease revoked"
        );
        let mut call = TgCallsEngine::create_call(ready, lease)?;
        // Native construction can take time; do not start the media/provider
        // if this exact lease was revoked while constructing it.
        if lease.cancellation().is_cancelled() {
            let _ = native_operation("stop_after_revocation", call.stop(Duration::from_secs(2)));
            anyhow::bail!("native voice lease revoked");
        }
        let initial_deadline = Instant::now() + NATIVE_INITIAL_CONNECT_TIMEOUT;
        let mut port = match media(lease) {
            Ok(port) => port,
            Err(error) => {
                let _ =
                    native_operation("stop_after_media_error", call.stop(Duration::from_secs(2)));
                return Err(error);
            }
        };
        if lease.cancellation().is_cancelled() || port.is_closed() {
            port.close();
            let _ = native_operation("stop_after_revocation", call.stop(Duration::from_secs(2)));
            anyhow::bail!("native voice lease/port closed");
        }
        let now = Instant::now();
        Ok(Box::new(TgCallsEngine {
            call,
            port,
            cancel: lease.cancellation(),
            next: now,
            initial_deadline,
            media_started: false,
            tick: 0,
            epoch: None,
            capture_sequence: None,
            tx_progress: TxProgress::default(),
            pending_consumption: None,
            flow: native_flow_meter(),
            stopped: false,
        }))
    })
}
/// The transport uses the exact owned speech channel and its existing
/// supervised dispatcher, not a second agent loop or arbitrary Sender.
struct RegisteredBrokerPort {
    bridge: Pcm48kBridge,
    tracked: bool,
    flow: VoiceFlowMeter<8>,
}
impl RegisteredBrokerPort {
    fn new(bridge: Pcm48kBridge, tracked: bool) -> Self {
        Self {
            bridge,
            tracked,
            flow: VoiceFlowMeter::new(
                "native_capture_bridge",
                [
                    "input_10ms_frames",
                    "input_signal_frames",
                    "buffered_halves",
                    "submitted_20ms_pairs",
                    "dropped",
                    "closed",
                    "pending_half_expired",
                    "pending_half_nonadjacent",
                ],
            ),
        }
    }
}
impl VoiceMediaPort for RegisteredBrokerPort {
    fn capture_remote(&mut self, tick: u64, frame: PcmFrame, deadline: Instant) -> Result<()> {
        self.flow.pcm(0, 1, &frame);
        let disposition = self.bridge.capture_remote(tick, frame, deadline);
        self.flow.inc(match disposition {
            CaptureDisposition::Buffered => 2,
            CaptureDisposition::Submitted => 3,
            CaptureDisposition::Dropped => 4,
            CaptureDisposition::Closed => 5,
        });
        match disposition {
            CaptureDisposition::Closed => anyhow::bail!("owned speech media closed"),
            // A stale/full capture is dropped, never retried or restamped.
            CaptureDisposition::Buffered
            | CaptureDisposition::Submitted
            | CaptureDisposition::Dropped => Ok(()),
        }
    }
    fn playback_local(&mut self, tick: u64) -> Result<Option<PcmFrame>> {
        let frame = self.bridge.playback_local(tick);
        Ok(self.bridge.take_current_provider_audio(frame))
    }
    fn tracked_playback(&self) -> bool {
        self.tracked
    }
    fn playback_local_tracked(&mut self, tick: u64) -> Result<Option<NativePlayback48k>> {
        ensure!(self.tracked, "tracked playback required");
        let frame = self.bridge.playback_local(tick);
        Ok(self.bridge.take_current_tracked(frame))
    }
    fn confirm_playback(&self, receipt: PlaybackConsumption, consumed: u64) -> bool {
        self.tracked && self.bridge.confirm_consumed(receipt, consumed)
    }
    fn playback_epoch(&self) -> Option<u64> {
        self.bridge.playback_epoch()
    }
    fn reset(&mut self) {
        self.bridge.reset();
    }
    fn reset_capture(&mut self) {
        if self.tracked {
            self.bridge.reset_capture();
        } else {
            self.bridge.reset(); // preserve legacy Gemini discontinuity policy
        }
    }
    fn is_closed(&self) -> bool {
        self.bridge.is_closed()
    }
    fn close(&mut self) {
        let (expired, nonadjacent) = self.bridge.capture_half_losses();
        self.flow.set(6, expired);
        self.flow.set(7, nonadjacent);
        self.bridge.close();
    }
}

pub(super) fn registered_gemini_voice(
    broker: Arc<SpeechToSpeechChannel>,
    account: Arc<zeroclaw_channels::telegram_account::TelegramAccountChannel>,
    alias: String,
    profile: SpeechToSpeechConfig,
    workspace: PathBuf,
    runtime: tokio::runtime::Handle,
) -> VoiceEngineFactory {
    let readiness = broker.clone();
    tgcalls_voice_factory(
        move || {
            readiness.registered_media_ready()
                && !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://generativelanguage.googleapis.com/",
                )
        },
        move |lease| -> Result<Box<dyn VoiceMediaPort>> {
            ensure!(
                !lease.cancellation().is_cancelled() && broker.registered_media_ready(),
                "native call or exact owned broker unavailable"
            );
            ensure!(
                !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://generativelanguage.googleapis.com/"
                ),
                "native Gemini voice does not support the required proxy"
            );
            let persona = resolve_persona(&profile, &workspace)?;
            let setup = build_broker_setup(&profile, &persona);
            let config = ClientConfig {
                model: setup.model,
                api_key: profile
                    .api_key
                    .clone()
                    .ok_or_else(|| anyhow::Error::msg("Gemini key absent"))?,
                proxy: None,
                setup,
                max_reconnect_attempts: Some(0),
            };
            let (endpoint, media) = admitted_call_media(alias.clone(), &lease.cancellation())?;
            let broker = broker.clone();
            let account = account.clone();
            let authority = lease.authority();
            // Enter only for the task spawn, not for native receive/FFI.
            // The broker reserves its exact listener before invoking connect,
            // and dropping media closes the native endpoint on provider error.
            {
                let _enter = runtime.enter();
                let _task = ::zeroclaw_spawn::spawn!(async move {
                    let _ = broker
                        .run_registered_native_media_session(
                            media,
                            move || Session::connect_once(config),
                            account,
                            authority,
                        )
                        .await;
                });
            }
            Ok(Box::new(RegisteredBrokerPort::new(
                Pcm48kBridge::new(endpoint),
                false,
            )))
        },
    )
}

/// Only the explicit named subscription profile and the operator's separate
/// verified-entitlement attestation reach this factory. No API-key fallback.
pub(super) fn registered_grok_voice(
    broker: Arc<SpeechToSpeechChannel>,
    alias: String,
    profile: SpeechToSpeechConfig,
    auth: zeroclaw_providers::auth::AuthService,
    profile_name: String,
    workspace: PathBuf,
    runtime: tokio::runtime::Handle,
) -> VoiceEngineFactory {
    use zeroclaw_channels::speech_to_speech::grok_subscription_ws::GrokSession;
    let readiness = broker.clone();
    tgcalls_voice_factory(
        move || {
            readiness.registered_media_ready()
                && !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://api.grok.com/",
                )
        },
        move |lease| -> Result<Box<dyn VoiceMediaPort>> {
            ensure!(
                !lease.cancellation().is_cancelled()
                    && broker.registered_media_ready()
                    && lease.generation() != 0,
                "native call or exact owned broker unavailable"
            );
            ensure!(
                !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://api.grok.com/",
                ),
                "native Grok voice does not support required proxy"
            );
            let persona = resolve_persona(&profile, &workspace)?;
            let instructions = build_broker_setup(&profile, &persona).system_instruction;
            let generation = lease.generation();
            // The lease deadline is only the original acceptance offer TTL.
            // Start one fixed active-provider lifetime at exact Ready.
            let deadline = Instant::now()
                .checked_add(GROK_SESSION_CAP)
                .ok_or_else(|| anyhow::Error::msg("native Grok session deadline overflow"))?;
            let (endpoint, media) = admitted_call_media(alias.clone(), &lease.cancellation())?;
            let broker = broker.clone();
            let auth = auth.clone();
            let profile_name = profile_name.clone();
            {
                let _enter = runtime.enter();
                let _task = ::zeroclaw_spawn::spawn!(async move {
                    let _ = broker
                        .run_registered_owned_provider(media, move |stop| async move {
                            let session = GrokSession::connect_subscription(
                                &auth,
                                &profile_name,
                                generation,
                                &instructions,
                                stop,
                                deadline.into(),
                            )
                            .await
                            .map_err(|_| {
                                anyhow::Error::msg("Grok subscription voice unavailable")
                            })?;
                            session.into_owned(deadline).map_err(|_| {
                                anyhow::Error::msg("Grok subscription voice unavailable")
                            })
                        })
                        .await;
                });
            }
            Ok(Box::new(RegisteredBrokerPort::new(
                Pcm48kBridge::new_tracked(endpoint),
                true,
            )))
        },
    )
}

/// Exactly one host-authorized SDP exchange per distinct admitted Ready
/// generation. The trusted maker supplies a fresh bearer-free transport
/// callback; no profile discovery, retry, or provider fallback.
#[cfg(feature = "gpt-subscription-rtc")]
pub(super) fn registered_gpt_subscription_voice<M, E, F>(
    broker: Arc<SpeechToSpeechChannel>,
    alias: String,
    profile: SpeechToSpeechConfig,
    workspace: PathBuf,
    runtime: tokio::runtime::Handle,
    mut make_exchange: M,
) -> VoiceEngineFactory
where
    M: FnMut() -> Result<E> + Send + 'static,
    E: FnOnce(String, String, Option<String>) -> F + Send + 'static,
    F: std::future::Future<Output = Result<String>> + Send + 'static,
{
    use super::voice_call::claim_gpt_exchange;
    use zeroclaw_channels::speech_to_speech::gpt_subscription_rtc::driver;
    let readiness = broker.clone();
    let mut last_generation = 0;
    tgcalls_voice_factory(
        move || readiness.registered_media_ready(),
        move |lease| -> Result<Box<dyn VoiceMediaPort>> {
            ensure!(
                !lease.cancellation().is_cancelled()
                    && broker.registered_media_ready()
                    && lease.generation() != 0,
                "native call or exact owned broker unavailable"
            );
            let persona = resolve_persona(&profile, &workspace)?;
            let instructions = build_broker_setup(&profile, &persona).system_instruction;
            let voice = profile.voice.clone();
            let (endpoint, media) = admitted_call_media(alias.clone(), &lease.cancellation())?;
            let exchange = claim_gpt_exchange(lease, &mut last_generation, &mut make_exchange)?;
            ensure!(
                !lease.cancellation().is_cancelled(),
                "native voice lease revoked"
            );
            let broker = broker.clone();
            {
                let _enter = runtime.enter();
                let _task = ::zeroclaw_spawn::spawn!(async move {
                    let _ = broker
                        .run_registered_owned_provider(media, move |stop| async move {
                            driver::connect(stop, move |offer| exchange(offer, instructions, voice))
                                .await
                                .map_err(|_| {
                                    anyhow::Error::msg("GPT subscription voice unavailable")
                                })
                        })
                        .await;
                });
            }
            Ok(Box::new(RegisteredBrokerPort::new(
                Pcm48kBridge::new_tracked(endpoint),
                true,
            )))
        },
    )
}

// Same physical native call, never shared with another generation.
#[derive(Default)]
struct TxProgress {
    accepted: u64,
    consumed: u64,
}
impl TxProgress {
    fn accept(&mut self, sequence: u64) -> Result<NonZeroU64> {
        ensure!(
            self.accepted.checked_add(1) == Some(sequence),
            "native playback acceptance sequence invalid"
        );
        self.accepted = sequence;
        NonZeroU64::new(sequence)
            .ok_or_else(|| anyhow::Error::msg("native playback acceptance sequence invalid"))
    }
    fn observe(&mut self, consumed: u64) -> Result<()> {
        ensure!(
            self.consumed <= consumed && consumed <= self.accepted,
            "native playback consumption sequence invalid"
        );
        self.consumed = consumed;
        Ok(())
    }
}

fn native_flow_meter() -> VoiceFlowMeter<8> {
    VoiceFlowMeter::new(
        "telegram_native",
        [
            "capture_10ms_frames",
            "capture_signal_frames",
            "capture_expired",
            "capture_sequence_gaps",
            "tracked_playback_10ms_enqueued",
            "tracked_playback_signal_frames",
            "tracked_native_accepted",
            "tracked_native_consumed_observed",
        ],
    )
}

struct TgCallsEngine {
    call: Call,
    port: Box<dyn VoiceMediaPort>,
    cancel: CancellationToken,
    next: Instant,
    initial_deadline: Instant,
    media_started: bool,
    tick: u64,
    epoch: Option<u64>,
    capture_sequence: Option<u64>,
    tx_progress: TxProgress,
    pending_consumption: Option<(NonZeroU64, PlaybackConsumption)>,
    flow: VoiceFlowMeter<8>,
    stopped: bool,
}
impl TgCallsEngine {
    fn create_call(ready: VoiceReady, lease: &NativeCallLease) -> Result<Call> {
        ensure!(
            !lease.cancellation().is_cancelled(),
            "native voice lease closed"
        );
        let servers = ready
            .servers
            .iter()
            .map(|server| RtcServer {
                id: server.id,
                host: &server.host,
                port: server.port,
                login: &server.login,
                password: &server.password,
                is_turn: server.is_turn,
                is_tcp: server.is_tcp,
            })
            .collect::<Vec<_>>();
        let config = Config {
            version: VOICE_VERSION,
            key: ready.key(),
            outgoing: lease.outgoing(),
            enable_p2p: ready.enable_p2p,
            max_api_layer: ready.max_layer,
            servers: &servers,
        };
        // Authorization checked again immediately before the one native
        // engine creation. A subsequent revocation cannot recall prior I/O.
        ensure!(
            !lease.cancellation().is_cancelled(),
            "native voice lease closed"
        );
        Ok(Call::new(config)?)
    }
    fn check(&self) -> Result<()> {
        ensure!(
            !self.stopped && !self.cancel.is_cancelled() && !self.port.is_closed(),
            "native voice closed"
        );
        Ok(())
    }
}
impl TgCallsEngine {
    fn tick_tracked(&mut self, epoch: u64) -> Result<()> {
        self.check()?;
        let consumed = native_operation("tx_consumed_sequence", self.call.tx_consumed_sequence())?;
        media_operation("tx_progress_observe", self.tx_progress.observe(consumed))?;
        self.flow.set(7, consumed);
        if self
            .pending_consumption
            .as_ref()
            .is_some_and(|(seq, _)| consumed >= seq.get())
        {
            self.check()?;
            if current_playback_epoch(Some(epoch), self.port.playback_epoch())?.is_none() {
                return Ok(()); // no authority to consume the fence on contention
            }
            let (_, receipt) = self
                .pending_consumption
                .take()
                .ok_or_else(|| anyhow::Error::msg("native playback fence absent"))?;
            ensure!(
                self.port.confirm_playback(receipt, consumed),
                "native playback fence retired or lost"
            );
        }
        let Some(frame) = media_operation(
            "playback_local_tracked",
            self.port.playback_local_tracked(self.tick),
        )?
        else {
            self.check()?;
            return Ok(());
        };
        self.check()?;
        if current_playback_epoch(Some(epoch), self.port.playback_epoch())?.is_none() {
            return Ok(()); // dropping the unoffered frame records provider loss
        }
        // The native recorder already returns zeroes on an empty FIFO.
        // Do not enqueue our guardless idle filler into its independently
        // paced bounded queue. Real provider silence/fences still require
        // the exact native receipt and retain their existing error policy.
        if !frame.needs_native_enqueue() {
            return Ok(());
        }
        // The frame's RAII guard records loss if submission fails. Mark it
        // only after this exact native call accepts the physical 10 ms slot.
        let pushed = self.call.push_pcm_tracked(&frame.samples);
        if matches!(pushed, Err(tgcalls_native::Error::Full)) {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(serde_json::json!({
                        "accepted_frames": self.tx_progress.accepted,
                        "observed_consumed_frames": self.tx_progress.consumed,
                        "last_observed_pending": self.tx_progress.accepted - self.tx_progress.consumed,
                        "provider_or_fence": frame.needs_native_enqueue(),
                        "consumption_fence": frame.has_consumption_fence()
                    })),
                "Telegram native playback queue full"
            );
        }
        let native_sequence = native_operation("push_pcm_tracked", pushed)?;
        let sequence = media_operation(
            "tx_progress_accept",
            self.tx_progress.accept(native_sequence),
        )?;
        self.flow.pcm(4, 5, &frame.samples);
        self.flow.set(6, self.tx_progress.accepted);
        if let Some(receipt) = frame.mark_enqueued(sequence) {
            ensure!(
                self.pending_consumption.is_none(),
                "overlapping native playback fences"
            );
            self.pending_consumption = Some((sequence, receipt));
        }
        Ok(())
    }
}

impl VoiceEngine for TgCallsEngine {
    fn receive_signaling(&mut self, bytes: &[u8]) -> Result<()> {
        self.check()?;
        native_operation("receive_signaling", self.call.receive_signaling(bytes))
    }
    fn pop_signaling(&mut self) -> Result<Option<Vec<u8>>> {
        self.check()?;
        native_operation("pop_signaling", self.call.pop_signaling())
    }
    fn tick(&mut self) -> Result<()> {
        self.check()?;
        let now = Instant::now();
        if now < self.next {
            return Ok(());
        }
        // Waiting for native negotiation does not consume PCM slots. Start
        // the cadence at the first actual Established media slot.
        let first_media = !self.media_started;
        let state = native_operation("state", self.call.state())?;
        let Some(missed) = media_slot_missed(
            state,
            &mut self.media_started,
            now,
            self.next,
            self.initial_deadline,
        )?
        else {
            self.next = now
                .checked_add(FRAME)
                .ok_or_else(|| anyhow::Error::msg("native voice tick overflow"))?;
            return Ok(());
        };
        if first_media {
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note),
                "Telegram native media established"
            );
        }
        self.next = (if missed || first_media {
            now
        } else {
            self.next
        })
        .checked_add(FRAME)
        .ok_or_else(|| anyhow::Error::msg("native voice tick overflow"))?;
        self.tick = self
            .tick
            .checked_add(if missed { 2 } else { 1 })
            .ok_or_else(|| anyhow::Error::msg("native voice sequence exhausted"))?;
        if missed {
            // Delayed playout cannot be repaired or caught up with native
            // queues, even when capture age can be checked. Stop conservatively.
            self.port.reset();
            anyhow::bail!("native voice cadence overrun");
        }
        self.check()?;
        let pop_started = Instant::now();
        if let Some(capture) = native_operation(
            "pop_pcm_fresh",
            self.call.pop_pcm_fresh(NATIVE_CAPTURE_MAX_AGE),
        )? {
            self.flow.pcm(0, 1, &capture.frame);
            ensure!(
                capture.sequence != 0
                    && self
                        .capture_sequence
                        .is_none_or(|previous| capture.sequence > previous),
                "native capture sequence invalid"
            );
            let discontinuity = self
                .capture_sequence
                .is_some_and(|previous| previous.checked_add(1) != Some(capture.sequence));
            self.capture_sequence = Some(capture.sequence);
            if discontinuity {
                self.flow.inc(3);
                // Native overflow/stale discard gaps cannot be paired as
                // consecutive source frames by the local resampler.
                self.port.reset_capture();
            }
            let deadline = capture_deadline(pop_started, capture.age)?;
            self.check()?;
            if Instant::now() < deadline {
                media_operation(
                    "capture_remote",
                    self.port.capture_remote(self.tick, capture.frame, deadline),
                )?;
            } else {
                self.flow.inc(2);
                // Include elapsed FFI and handoff time, never re-stamp at pop.
                self.port.reset_capture();
            }
        }
        self.check()?;
        let Some(epoch) = current_playback_epoch(self.epoch, self.port.playback_epoch())? else {
            // A busy broker queue cannot authorize a frame. Skip this
            // handoff; the native engine supplies silence on underrun.
            self.check()?;
            return Ok(());
        };
        self.epoch = Some(epoch);
        if self.port.tracked_playback() {
            return self.tick_tracked(epoch);
        }
        let Some(frame) = media_operation("playback_local", self.port.playback_local(self.tick))?
        else {
            self.check()?;
            // Native recorder already emits underrun silence. Only actual provider frames enter the FIFO.
            return Ok(());
        };
        self.check()?;
        let Some(_) = current_playback_epoch(Some(epoch), self.port.playback_epoch())? else {
            // Do not replay a rendered frame after temporary contention.
            self.check()?;
            return Ok(());
        };
        native_operation("push_pcm", self.call.push_pcm(&frame))?;
        Ok(())
    }
    fn is_closed(&self) -> bool {
        self.stopped || self.cancel.is_cancelled() || self.port.is_closed()
    }
    fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        drop(self.pending_consumption.take());
        self.port.close();
        // The wrapper clears queues and waits for native completion; it
        // documents that Drop may still wait and cannot guarantee a hard
        // wall-clock stop. The host reports uncertainty, never reuses call.
        native_operation("stop_call", self.call.stop(Duration::from_secs(2)))
    }
}
impl Drop for TgCallsEngine {
    fn drop(&mut self) {
        self.port.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "gpt-subscription-rtc", unix))]
    #[tokio::test]
    #[ignore = "real native + local WebRTC integration; run separately with process watchdog"]
    async fn native_gpt_subscription_loopback_audio_delegation_and_revoke() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::sync::{mpsc, oneshot};
        use zeroclaw_api::channel::{Channel, SendMessage};
        use zeroclaw_channels::{
            speech_to_speech::gpt_subscription_rtc::test_util::LoopbackProbe,
            telegram_account::{AccountEnrollment, TelegramAccountChannel, VerifiedIdentity},
        };

        fn tone<const N: usize>(frequency: f64, sample_rate: f64, frame: usize) -> [i16; N] {
            std::array::from_fn(|i| {
                ((std::f64::consts::TAU * frequency * (frame * N + i) as f64 / sample_rate).sin()
                    * 4000.0) as i16
            })
        }
        fn energy(samples: &[i16], frequency: f64, sample_rate: f64) -> f64 {
            let (mut sin, mut cos) = (0.0, 0.0);
            for (i, sample) in samples.iter().enumerate() {
                let p = std::f64::consts::TAU * frequency * i as f64 / sample_rate;
                sin += f64::from(*sample) * p.sin();
                cos += f64::from(*sample) * p.cos();
            }
            (sin * sin + cos * cos).sqrt() / samples.len() as f64
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (account, _outbound) = TelegramAccountChannel::open(
            "fixture".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let ticket = account.begin_authorization().await.unwrap();
        let identity = account
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        let chat = account.prepare_native_chat_consent().await.unwrap();
        account.grant_native_chat_consent(chat).await.unwrap();
        let voice = account.prepare_native_voice_consent().await.unwrap();
        account.grant_native_voice_consent(voice).await.unwrap();
        let observation = account
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            account
                .record_native_incoming_call(observation, 42, 7, 9)
                .await
                .unwrap()
        );
        let offer = account
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        account.accept_native_incoming_call(offer).await.unwrap();
        let lease = account
            .take_native_incoming_call(identity)
            .await
            .unwrap()
            .unwrap();
        account
            .check_native_call(identity, lease.authority())
            .await
            .unwrap();

        let stop = lease.cancellation();
        let _cancel_on_failure = stop.clone().drop_guard();
        let broker = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        let (tx, mut ingress) = mpsc::channel(4);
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

        let (endpoint, media) = admitted_call_media("desk", &stop).unwrap();
        let (connector, mut probe) = LoopbackProbe::new().await.unwrap();
        let (started_tx, started_rx) = oneshot::channel();
        let (idle_tx, idle_rx) = oneshot::channel();
        let (heard_tx, heard_rx) = oneshot::channel();
        // Native Call cannot cross owning thread. Create both real ABI3 peers
        // inside the single dedicated blocking thread; relay only local frames.
        let native = tokio::task::spawn_blocking(move || -> Result<(bool, bool)> {
            let key = [17u8; 256];
            let call = TgCallsEngine::create_call(VoiceReady::local_fixture(key), &lease)?;
            let mut engine = TgCallsEngine {
                call,
                port: Box::new(RegisteredBrokerPort::new(
                    Pcm48kBridge::new_tracked(endpoint),
                    true,
                )),
                cancel: lease.cancellation(),
                next: Instant::now(),
                initial_deadline: Instant::now() + NATIVE_INITIAL_CONNECT_TIMEOUT,
                media_started: false,
                tick: 0,
                epoch: None,
                capture_sequence: None,
                tx_progress: TxProgress::default(),
                pending_consumption: None,
                flow: native_flow_meter(),
                stopped: false,
            };
            // The actual reference engine emits Reconnecting before the
            // first ICE negotiation; prove this before relaying remote SDP.
            let baseline = Instant::now() + Duration::from_secs(1);
            loop {
                let native_state = engine.call.state()?;
                engine.tick()?;
                if native_state == State::Reconnecting {
                    assert!(!engine.media_started);
                    break;
                }
                ensure!(
                    Instant::now() < baseline,
                    "native initial state not observed"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut caller = Call::new(Config {
                version: VOICE_VERSION,
                key: &key,
                outgoing: true,
                enable_p2p: true,
                max_api_layer: crate::call_wire::MAX_LAYER,
                servers: &[],
            })?;
            let _ = started_tx.send(());
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut next = Instant::now();
            let mut frame = 0usize;
            let mut both_established = false;
            let mut heard = false;
            let mut heard_tx = Some(heard_tx);
            let mut idle_tx = Some(idle_tx);
            while !lease.cancellation().is_cancelled() {
                let step = (|| -> Result<()> {
                    ensure!(Instant::now() < deadline, "native fixture deadline");
                    while let Some(signal) = caller.pop_signaling()? {
                        engine.receive_signaling(&signal)?;
                    }
                    while let Some(signal) = engine.pop_signaling()? {
                        caller.receive_signaling(&signal)?;
                    }
                    both_established |= engine.call.state()? == State::Established
                        && caller.state()? == State::Established;
                    engine.tick()?;
                    // Actual native Established ticks for longer than the
                    // ABI3 32-frame capacity, with no provider playback yet.
                    if both_established && engine.tick >= 40 && idle_tx.is_some() {
                        assert_eq!(engine.tx_progress.accepted, 0);
                        assert_eq!(engine.tx_progress.consumed, 0);
                        if let Some(tx) = idle_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    let now = Instant::now();
                    if now >= next && both_established {
                        next = now + FRAME;
                        caller.push_pcm(&tone::<480>(400.0, 48_000.0, frame))?;
                        frame += 1;
                    }
                    while let Some(capture) = caller.pop_pcm_fresh(Duration::from_millis(100))? {
                        if energy(&capture.frame, 700.0, 48_000.0) > 200.0
                            && energy(&capture.frame, 700.0, 48_000.0)
                                > 3.0 * energy(&capture.frame, 400.0, 48_000.0)
                        {
                            // Reverse audio and the native recorder watermark
                            // both prove an actual data path, not a tracked GPT
                            // turn-completion receipt.
                            assert!(engine.tx_progress.consumed > 0);
                            assert!(engine.tx_progress.consumed <= engine.tx_progress.accepted);
                            heard = true;
                            if let Some(tx) = heard_tx.take() {
                                let _ = tx.send(());
                            }
                        }
                    }
                    Ok(())
                })();
                if lease.cancellation().is_cancelled() {
                    break;
                }
                step?;
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(engine.is_closed());
            engine.stop()?;
            caller.stop(Duration::from_secs(2))?;
            Ok((both_established, heard))
        });
        tokio::time::timeout(Duration::from_secs(3), started_rx)
            .await
            .unwrap()
            .unwrap();
        let driver = {
            let broker = broker.clone();
            ::zeroclaw_spawn::spawn!(async move {
                broker
                    .run_registered_owned_provider(media, |stop| connector.connect(stop))
                    .await
            })
        };

        tokio::time::timeout(Duration::from_secs(10), async {
            probe.wait_ready().await.unwrap();
            idle_rx.await.expect("native idle interval was not observed");
            // No direct broker injection: actual native caller tone must
            // traverse its peer, TgCallsEngine, Pcm48kBridge and real RTP.
            loop {
                let pcm = probe.capture().await.expect("remote RTP closed");
                if energy(&pcm, 400.0, 16_000.0) > 200.0
                    && energy(&pcm, 400.0, 16_000.0) > 3.0 * energy(&pcm, 700.0, 16_000.0) {
                    break;
                }
            }
            // Fake speech recognition only. Send the real provider wire event
            // after the causal audio evidence, not a fabricated ChannelMessage.
            probe.send_event(r#"{"type":"input_transcript.added","item":{"id":"t1","type":"input_transcript","text":"native fixture request"}}"#).await.unwrap();
            probe.send_event(r#"{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client"}}"#).await.unwrap();
            // Real owned broker receipt and its actual channel hooks. This
            // is not a full dispatcher/model integration test.
            let msg = ingress.recv().await.expect("owned broker closed");
            assert!(msg.content.contains("native fixture request"));
            assert!(broker.admit_inbound(&msg).await.unwrap());
            let history = zeroclaw_channels::orchestrator::conversation_history_key(&msg);
            broker.inbound_runtime_bound(&msg, "owner", &history).await.unwrap();
            let mut reply = SendMessage::new("fixture answer", &msg.reply_target);
            reply.in_reply_to = Some(msg.id.clone());
            broker.send_final(&reply).await.unwrap();
            let raw = probe.receive_reply().await.expect("provider reply absent");
            let event: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(event["type"], "delegation.context.append");
            assert_eq!(event["delegation_item_id"], "d1");
            assert_eq!(event["content"][0]["text"], "fixture answer");
            // Actual provider RTP in the reverse direction with distinct
            // frequency. Native peer, not sink mock, must decode it.
            for frame in 0..15 {
                probe.audio_frame(tone::<480>(700.0, 24_000.0, frame)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            heard_rx.await.unwrap();
            account.revoke_native_voice_consent().await.unwrap();
            assert!(stop.is_cancelled());
            assert!(broker.send_final(&reply).await.is_err());
        }).await.expect("local end-to-end deadline");

        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), native)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            (true, true)
        );
        tokio::time::timeout(Duration::from_secs(3), driver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        probe.close().await.unwrap();
        listener.abort();
        account.close().await.unwrap();
    }

    #[test]
    fn native_voice_cadence_begins_with_first_established_media_slot() {
        let now = Instant::now();
        let earlier = now - Duration::from_millis(50);
        let deadline = now + NATIVE_INITIAL_CONNECT_TIMEOUT;
        let mut started = false;
        for state in [State::Waiting, State::WaitingAck, State::Reconnecting] {
            assert_eq!(
                media_slot_missed(state, &mut started, now, earlier, deadline).unwrap(),
                None
            );
        }
        assert!(!started);
        assert_eq!(
            media_slot_missed(State::Failed, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice failed"
        );
        assert_eq!(
            media_slot_missed(State::Closed, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice closed state"
        );
        assert_eq!(
            media_slot_missed(
                State::Reconnecting,
                &mut started,
                deadline,
                earlier,
                deadline
            )
            .unwrap_err()
            .to_string(),
            "native voice initial connect timeout"
        );
        assert_eq!(
            media_slot_missed(State::Established, &mut started, now, earlier, deadline).unwrap(),
            Some(false)
        );
        assert!(started);
        assert_eq!(
            media_slot_missed(State::Established, &mut started, now, earlier, deadline).unwrap(),
            Some(true)
        );
        assert_eq!(
            media_slot_missed(State::Reconnecting, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice reconnecting after establishment"
        );
    }

    #[test]
    fn native_tx_progress_requires_contiguous_acceptance_and_bounded_consumption() {
        let mut progress = TxProgress::default();
        assert!(progress.observe(1).is_err());
        assert_eq!(progress.accept(1).unwrap().get(), 1);
        assert!(progress.accept(3).is_err());
        assert!(progress.observe(0).is_ok());
        assert_eq!(progress.accept(2).unwrap().get(), 2);
        progress.observe(2).unwrap();
        assert!(progress.observe(1).is_err());
        assert!(progress.observe(3).is_err());
    }

    #[test]
    fn transient_playback_contention_does_not_authorize_or_end_current_epoch() {
        assert_eq!(current_playback_epoch(None, None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), Some(7)).unwrap(), Some(7));
        assert!(current_playback_epoch(Some(7), Some(8)).is_err());
    }

    #[tokio::test]
    async fn native_capture_phase_pairs_with_absolute_budget_without_revival() {
        let stop = CancellationToken::new();
        let (old_endpoint, _old_driver) = admitted_call_media("fixture", &stop).unwrap();
        let (endpoint, _driver) = admitted_call_media("fixture", &stop).unwrap();
        let mut old = Pcm48kBridge::new_tracked(old_endpoint);
        let mut bridge = Pcm48kBridge::new_tracked(endpoint);
        // Realistic 15ms native dequeue age on both 10ms host slots. The old
        // total budget equaled the dequeue cap, leaving just 5ms to pair.
        let age = Duration::from_millis(15);
        let first = Instant::now();
        assert_eq!(
            old.capture_remote(1, [1000; 480], first + NATIVE_CAPTURE_MAX_AGE - age),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(1, [1000; 480], capture_deadline(first, age).unwrap()),
            CaptureDisposition::Buffered
        );
        tokio::time::sleep_until((first + FRAME).into()).await;
        let second = Instant::now();
        assert_eq!(
            old.capture_remote(2, [1000; 480], second + NATIVE_CAPTURE_MAX_AGE - age),
            CaptureDisposition::Buffered
        );
        assert_eq!(old.capture_half_losses(), (1, 0));
        assert_eq!(
            bridge.capture_remote(2, [1000; 480], capture_deadline(second, age).unwrap()),
            CaptureDisposition::Submitted
        );
        assert_eq!(bridge.capture_half_losses(), (0, 0));
        // A missing slot still retires an old unsubmitted half.
        let now = Instant::now();
        assert_eq!(
            bridge.capture_remote(3, [1000; 480], capture_deadline(now, age).unwrap()),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(5, [1000; 480], capture_deadline(now, age).unwrap()),
            CaptureDisposition::Buffered
        );
        assert_eq!(bridge.capture_half_losses(), (0, 1));
        // Stale native frames still cannot enter even if the shared budget remains.
        assert!(capture_deadline(now, Duration::from_millis(21)).is_err());
    }

    #[test]
    fn native_queue_age_and_elapsed_pop_share_one_capture_deadline() {
        let before_pop = Instant::now();
        let deadline = capture_deadline(before_pop, Duration::from_millis(15)).unwrap();
        assert_eq!(
            before_pop + CAPTURE_AGE - Duration::from_millis(15),
            deadline
        );
        assert!(before_pop + FRAME < deadline);
        assert!(capture_deadline(before_pop, Duration::from_millis(21)).is_err());
    }
}
