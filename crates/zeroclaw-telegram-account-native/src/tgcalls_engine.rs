//! Explicit local tgcalls ABI4 adapter. No native shim download or default link.
//! Intentional Gemini interruption purges only queued native TX, not capture,
//! signaling or audio already copied by Recorder.
use super::{
    VoiceEngine, VoiceEngineFactory, VoiceReady,
    call_wire::VOICE_VERSION,
    voice_call::{NativeInputRoute, PreparedInput, PreparedMedia},
};
use anyhow::{Result, ensure};
use std::{
    num::NonZeroU64,
    time::{Duration, Instant},
};
use tgcalls_native::{Call, Config, RtcServer, State, TxProgress as NativeTxProgress, TxReceipt};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::{
    speech_to_speech::media::{
        CAPTURE_AGE,
        pcm48k::{
            CaptureDisposition, NativePlaybackState, NativePurge, Pcm48kBridge,
            PlaybackConfirmation, PlaybackConsumption,
        },
    },
    speech_to_speech::native_account_route::NativeVoiceRoute,
    telegram_account::NativeCallLease,
};

const FRAME: Duration = Duration::from_millis(10);
const MAX_PURGE_MEASUREMENTS: usize = 16;
// Pinned native TX FIFO capacity; only actual recorder consumption frees slots.
const NATIVE_TX_CAPACITY: u64 = 32;
const NATIVE_TX_STALL: Duration = Duration::from_millis(250);
// Strict dequeue age cap; not the total shared capture-to-provider budget.
const NATIVE_CAPTURE_MAX_AGE: Duration = Duration::from_millis(20);
// Pinned InstanceV2ReferenceImpl uses a 20s disconnected-state timeout.
const NATIVE_INITIAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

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

/// Construct one exact admitted broker PCM bridge after the native owner
/// confirms the accepted lease and Ready handshake. The media connector
/// receives no negotiated keys or server credentials.
pub fn tgcalls_voice_factory<R, F>(ready: R, mut media: F) -> VoiceEngineFactory
where
    R: Fn() -> bool + Send + 'static,
    F: FnMut(&NativeCallLease) -> Result<Pcm48kBridge> + Send + 'static,
{
    VoiceEngineFactory::new(ready, move |ready, lease| {
        open_tgcalls(ready, lease, |lease| media(lease))
    })
}

fn registered_tgcalls_voice_factory<R, P, F>(
    ready: R,
    prepare: P,
    mut media: F,
) -> VoiceEngineFactory
where
    R: Fn() -> bool + Send + 'static,
    P: FnMut(&NativeCallLease) -> Result<PreparedInput> + Send + 'static,
    F: FnMut(&NativeCallLease, PreparedMedia) -> Result<Pcm48kBridge> + Send + 'static,
{
    VoiceEngineFactory::registered(ready, prepare, move |ready, lease, prepared| {
        open_tgcalls(ready, lease, |lease| media(lease, prepared))
    })
}

fn open_tgcalls(
    ready: VoiceReady,
    lease: &NativeCallLease,
    media: impl FnOnce(&NativeCallLease) -> Result<Pcm48kBridge>,
) -> Result<Box<dyn VoiceEngine>> {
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
    let port = match media(lease) {
        Ok(port) => port,
        Err(error) => {
            let _ = native_operation("stop_after_media_error", call.stop(Duration::from_secs(2)));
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
        pending_purge_ack: None,
        purge_measurements: Vec::with_capacity(MAX_PURGE_MEASUREMENTS),
        purge_measurements_omitted: 0,
        stopped: false,
    }))
}

// Same physical native call, never shared with another generation.
struct TxProgress {
    generation: u64,
    accepted: u64,
    consumed: u64,
    full_since: Option<Instant>,
}
impl Default for TxProgress {
    fn default() -> Self {
        Self {
            generation: 1,
            accepted: 0,
            consumed: 0,
            full_since: None,
        }
    }
}
impl TxProgress {
    fn accept(&mut self, generation: u64, sequence: u64) -> Result<NonZeroU64> {
        ensure!(
            generation == self.generation && self.accepted.checked_add(1) == Some(sequence),
            "native playback acceptance sequence invalid"
        );
        self.accepted = sequence;
        NonZeroU64::new(sequence)
            .ok_or_else(|| anyhow::Error::msg("native playback acceptance sequence invalid"))
    }
    fn observe(&mut self, generation: u64, consumed: u64) -> Result<()> {
        ensure!(
            generation == self.generation && self.consumed <= consumed && consumed <= self.accepted,
            "native playback consumption sequence invalid"
        );
        self.consumed = consumed;
        if self.accepted - self.consumed < NATIVE_TX_CAPACITY {
            self.full_since = None;
        }
        Ok(())
    }

    fn purged(&mut self, generation: u64, old_consumed: u64, discarded: u64) -> Result<()> {
        ensure!(
            self.generation.checked_add(1) == Some(generation)
                && self.consumed <= old_consumed
                && self.accepted.checked_sub(old_consumed) == Some(discarded),
            "native playback purge evidence invalid"
        );
        self.generation = generation;
        self.accepted = 0;
        self.consumed = 0;
        self.full_since = None;
        Ok(())
    }

    fn has_capacity(&mut self, now: Instant) -> Result<bool> {
        let pending = self.accepted - self.consumed;
        ensure!(
            pending <= NATIVE_TX_CAPACITY,
            "native playback capacity invariant violated"
        );
        if pending < NATIVE_TX_CAPACITY {
            return Ok(true);
        }
        let since = *self.full_since.get_or_insert(now);
        ensure!(
            now.saturating_duration_since(since) < NATIVE_TX_STALL,
            "native playback queue stalled"
        );
        Ok(false)
    }
}

struct TgCallsEngine {
    call: Call,
    port: Pcm48kBridge,
    cancel: CancellationToken,
    next: Instant,
    initial_deadline: Instant,
    media_started: bool,
    tick: u64,
    epoch: Option<u64>,
    capture_sequence: Option<u64>,
    tx_progress: TxProgress,
    pending_consumption: Option<(TxReceipt, PlaybackConsumption)>,
    pending_purge_ack: Option<NativePurge>,
    purge_measurements: Vec<(u128, u64, u64, u64)>,
    purge_measurements_omitted: usize,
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
    fn reset_capture(&mut self) {
        if self.port.is_tracked() {
            self.port.reset_capture();
        } else {
            self.port.reset();
        }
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
    fn pause_if_full(&mut self, epoch: u64) -> Result<bool> {
        if self.tx_progress.has_capacity(Instant::now())? {
            return Ok(false);
        }
        self.check()?;
        self.port.pause_native_playback(self.tick, epoch);
        self.check()?;
        Ok(true)
    }

    // Only this existing physical owner may purge the native FIFO. A
    // contended broker acknowledgement retries only the ACK, never purge.
    fn playback_epoch_for_tick(&mut self) -> Result<Option<u64>> {
        self.check()?;
        if let Some(ack) = self.pending_purge_ack.as_ref() {
            if !self.port.acknowledge_native_purge(ack)? {
                return Ok(None);
            }
            self.pending_purge_ack = None;
        }
        match self.port.native_playback_state() {
            None => Ok(None),
            Some(NativePlaybackState::Ready(epoch)) => {
                current_playback_epoch(self.epoch, Some(epoch))
            }
            Some(NativePlaybackState::Purge(request)) => {
                ensure!(
                    self.epoch == Some(request.from_epoch())
                        || (self.epoch.is_none()
                            && request.from_epoch() == 0
                            && self.tx_progress.accepted == 0),
                    "native playback purge epoch mismatch"
                );
                self.check()?;
                let evidence =
                    native_operation("tx_purge", self.call.purge_tx(self.tx_progress.generation))?;
                media_operation(
                    "tx_progress_purge",
                    self.tx_progress.purged(
                        evidence.generation,
                        evidence.previous_consumed,
                        evidence.discarded,
                    ),
                )?;
                // The old native receipt is not evidence of successful
                // drain after this cut. Drop only after physical purge.
                drop(self.pending_consumption.take());
                self.epoch = Some(request.to_epoch());
                if self.purge_measurements.len() < MAX_PURGE_MEASUREMENTS {
                    self.purge_measurements.push((
                        request.requested_at().elapsed().as_millis(),
                        evidence.previous_consumed,
                        evidence.discarded,
                        evidence.generation,
                    ));
                } else {
                    self.purge_measurements_omitted =
                        self.purge_measurements_omitted.saturating_add(1);
                }
                self.check()?;
                if !self.port.acknowledge_native_purge(&request)? {
                    self.pending_purge_ack = Some(request);
                }
                // The next tick sees the exact acknowledged epoch and
                // existing bridge discards its old FIR/split frame.
                Ok(None)
            }
        }
    }

    fn tick_tracked(&mut self, epoch: u64, progress: NativeTxProgress) -> Result<()> {
        self.check()?;
        if self
            .pending_consumption
            .as_ref()
            .is_some_and(|(receipt, _)| progress.has_consumed(*receipt))
        {
            self.check()?;
            let (native_receipt, receipt) = self
                .pending_consumption
                .take()
                .ok_or_else(|| anyhow::Error::msg("native playback fence absent"))?;
            match self.port.try_confirm_consumed(receipt, progress.sequence()) {
                PlaybackConfirmation::Confirmed => {}
                PlaybackConfirmation::RetiredByPurge => return Ok(()),
                PlaybackConfirmation::Pending(receipt) => {
                    self.pending_consumption = Some((native_receipt, receipt));
                    self.tx_progress.has_capacity(Instant::now())?;
                    return Ok(());
                }
                PlaybackConfirmation::Invalid => {
                    anyhow::bail!("native playback fence retired or lost")
                }
            }
        }
        if self.pause_if_full(epoch)? {
            return Ok(());
        }
        let rendered = self.port.playback_local(self.tick);
        let Some(frame) = self.port.take_current_tracked(rendered) else {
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
        let pushed = self
            .call
            .push_pcm_tagged(self.tx_progress.generation, &frame.samples);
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
        let native_receipt = native_operation("push_pcm_tagged", pushed)?;
        let sequence = media_operation(
            "tx_progress_accept",
            self.tx_progress
                .accept(native_receipt.generation(), native_receipt.sequence()),
        )?;
        if let Some(receipt) = frame.mark_enqueued(sequence) {
            ensure!(
                self.pending_consumption.is_none(),
                "overlapping native playback fences"
            );
            self.pending_consumption = Some((native_receipt, receipt));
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
                // Native overflow/stale discard gaps cannot be paired as
                // consecutive source frames by the local resampler.
                self.reset_capture();
            }
            let deadline = capture_deadline(pop_started, capture.age)?;
            self.check()?;
            if Instant::now() < deadline {
                ensure!(
                    self.port.capture_remote(self.tick, capture.frame, deadline)
                        != CaptureDisposition::Closed,
                    "owned speech media closed"
                );
            } else {
                // Include elapsed FFI and handoff time, never re-stamp at pop.
                self.reset_capture();
            }
        }
        self.check()?;
        let epoch = self.playback_epoch_for_tick()?;
        let progress = native_operation("tx_progress", self.call.tx_progress())?;
        media_operation(
            "tx_progress_observe",
            self.tx_progress
                .observe(progress.generation(), progress.sequence()),
        )?;
        let Some(epoch) = epoch else {
            // Unknown broker state cannot authorize a continuity-preserving pause.
            self.tx_progress.has_capacity(Instant::now())?;
            self.check()?;
            return Ok(());
        };
        self.epoch = Some(epoch);
        if self.port.is_tracked() {
            return self.tick_tracked(epoch, progress);
        }
        if self.pause_if_full(epoch)? {
            return Ok(());
        }
        let rendered = self.port.playback_local(self.tick);
        let Some(frame) = self.port.take_current_provider_audio(rendered) else {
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
        let receipt = native_operation(
            "push_pcm_tagged",
            self.call
                .push_pcm_tagged(self.tx_progress.generation, &frame),
        )?;
        media_operation(
            "tx_progress_accept",
            self.tx_progress
                .accept(receipt.generation(), receipt.sequence()),
        )?;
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
        self.pending_purge_ack = None;
        self.port.close();
        // The wrapper clears queues and waits for native completion; it
        // documents that Drop may still wait and cannot guarantee a hard
        // wall-clock stop. The host reports uncertainty, never reuses call.
        let stopped = native_operation("stop_call", self.call.stop(Duration::from_secs(2)));
        if !self.purge_measurements.is_empty() {
            let purges = self
                .purge_measurements
                .iter()
                .map(|(latency, consumed, discarded, generation)| {
                    serde_json::json!({
                        "interrupt_to_native_purge_ms": latency,
                        "previous_consumed_frames": consumed,
                        "discarded_frames": discarded,
                        "native_tx_generation": generation
                    })
                })
                .collect::<Vec<_>>();
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(serde_json::json!({
                        "purges": purges,
                        "omitted": self.purge_measurements_omitted
                    })),
                "Telegram native playback purge measurements"
            );
        }
        stopped
    }
}
impl Drop for TgCallsEngine {
    fn drop(&mut self) {
        self.port.close();
    }
}

/// A trusted per-call authorization check executed inside the broker's
/// cancellable provider-connect future, before any external request.
pub(super) type ProviderAuthorization = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

pub(super) fn programmatic_provider_authorization() -> ProviderAuthorization {
    std::sync::Arc::new(|| Box::pin(async { Ok(()) }))
}

/// Explicit Gemini-only connector. The trusted registration has already
/// resolved the named provider; the maker creates a fresh single-connection
/// client config for each accepted native generation, never a fallback.
pub(super) fn registered_gemini_voice<M>(
    route: NativeVoiceRoute,
    runtime: tokio::runtime::Handle,
    mut make_config: M,
    authorize: ProviderAuthorization,
) -> VoiceEngineFactory
where
    M: FnMut() -> Result<zeroclaw_gemini_live::session::ClientConfig> + Send + 'static,
{
    use zeroclaw_gemini_live::session::Session;
    let readiness = route.clone();
    let preparation = route.clone();
    registered_tgcalls_voice_factory(
        move || {
            readiness.is_ready()
                && !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://generativelanguage.googleapis.com/",
                )
        },
        move |lease| {
            let (endpoint, media, ingress) = preparation.admit_live_text_media_now(lease)?;
            Ok(PreparedInput::registered(
                endpoint,
                media,
                NativeInputRoute::Text(ingress),
            ))
        },
        move |lease, PreparedMedia { endpoint, media }| {
            route.recheck_prepared_media_now(lease, &media)?;
            ensure!(
                !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://generativelanguage.googleapis.com/",
                ),
                "native Gemini voice does not support the required proxy"
            );
            let config = make_config()?;
            let broker = route.broker().clone();
            let authorize = authorize.clone();
            ensure!(
                Instant::now() < lease.deadline()
                    && route.is_ready()
                    && !lease.cancellation().is_cancelled()
                    && !endpoint.is_closed(),
                "native voice lease/port closed"
            );
            {
                let _enter = runtime.enter();
                let _task = ::zeroclaw_spawn::spawn!(async move {
                    let _ = broker
                        .run_registered_media_session(media, move || async move {
                            authorize()
                                .await
                                .map_err(|_| zeroclaw_gemini_live::session::SessionError::Closed)?;
                            if zeroclaw_config::schema::websocket_requires_proxy(
                                "channel.speech_to_speech",
                                "wss://generativelanguage.googleapis.com/",
                            ) {
                                return Err(zeroclaw_gemini_live::session::SessionError::Closed);
                            }
                            Session::connect_once(config).await
                        })
                        .await;
                });
            }
            Ok(Pcm48kBridge::new(endpoint))
        },
    )
}

/// One native media adapter for the non-Gemini registered provider modes.
/// The host must select and authorize the exact canonical connector. Its
/// ingress remains metadata-only until a provider has an authorized input route.
#[cfg(any(
    feature = "gpt-live-api",
    feature = "gpt-subscription-rtc",
    feature = "grok-live-api",
    feature = "grok-subscription-ws"
))]
pub(super) fn registered_other_voice<R, F, Fut>(
    route: NativeVoiceRoute,
    runtime: tokio::runtime::Handle,
    direct_available: R,
    live_text: bool,
    mut run: F,
) -> VoiceEngineFactory
where
    R: Fn() -> bool + Send + Sync + 'static,
    F: FnMut(
            std::sync::Arc<zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel>,
            zeroclaw_channels::speech_to_speech::media::AdmittedCallMedia,
            u64,
            Instant,
        ) -> Result<Fut>
        + Send
        + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let readiness = route.clone();
    let preparation = route.clone();
    let direct = std::sync::Arc::new(direct_available);
    let ready_direct = direct.clone();
    registered_tgcalls_voice_factory(
        move || readiness.is_ready() && ready_direct() && native_direct_available(),
        move |lease| {
            if live_text {
                let (endpoint, media, ingress) = preparation.admit_live_text_media_now(lease)?;
                Ok(PreparedInput::registered(
                    endpoint,
                    media,
                    NativeInputRoute::Text(ingress),
                ))
            } else {
                let (endpoint, media, permit) = preparation.admit_unsupported_media_now(lease)?;
                Ok(PreparedInput::registered(
                    endpoint,
                    media,
                    NativeInputRoute::Unsupported(permit),
                ))
            }
        },
        move |lease, PreparedMedia { endpoint, media }| {
            route.recheck_prepared_media_now(lease, &media)?;
            ensure!(
                direct() && native_direct_available(),
                "native voice does not support the required proxy"
            );
            let generation = lease.generation();
            let deadline = Instant::now()
                .checked_add(Duration::from_secs(15 * 60))
                .ok_or_else(|| anyhow::Error::msg("native voice session deadline overflow"))?;
            ensure!(
                Instant::now() < lease.deadline()
                    && route.is_ready()
                    && !lease.cancellation().is_cancelled()
                    && !endpoint.is_closed(),
                "native voice lease/port closed"
            );
            let future = run(route.broker().clone(), media, generation, deadline)?;
            {
                let _enter = runtime.enter();
                let _task = ::zeroclaw_spawn::spawn!(async move {
                    let _ = future.await;
                });
            }
            Ok(Pcm48kBridge::new(endpoint))
        },
    )
}

#[cfg(any(
    feature = "gpt-live-api",
    feature = "gpt-subscription-rtc",
    feature = "grok-live-api",
    feature = "grok-subscription-ws"
))]
pub(super) fn native_direct_available() -> bool {
    let proxy = zeroclaw_config::schema::runtime_proxy_config();
    !(proxy.enabled && proxy.has_any_proxy_url())
}

/// Retain the native ABI fixture's actual local SDP negotiation, with no
/// vendor transport. The channel-side fixture is only exposed by test-util.
#[cfg(all(test, feature = "gpt-subscription-rtc"))]
pub(super) fn registered_gpt_voice<M, E, F>(
    route: NativeVoiceRoute,
    runtime: tokio::runtime::Handle,
    mut make_exchange: M,
) -> VoiceEngineFactory
where
    M: FnMut() -> Result<E> + Send + 'static,
    E: FnOnce(String) -> F + Send + 'static,
    F: std::future::Future<Output = Result<String>> + Send + 'static,
{
    registered_other_voice(
        route,
        runtime,
        native_direct_available,
        true,
        move |broker, media, _, _| {
            let exchange = make_exchange()?;
            Ok(async move {
                zeroclaw_channels::speech_to_speech::gpt_live_rtc::driver::run_registered_test_gpt_offer(
                    &broker, media, move |offer| async move {
                        ensure!(native_direct_available(), "native GPT voice does not support configured proxy");
                        exchange(offer).await
                    },
                ).await
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn native_tx_capacity_reopens_on_actual_consumption_and_times_out_when_stalled() {
        let mut progress = TxProgress::default();
        let now = Instant::now();
        for sequence in 1..=NATIVE_TX_CAPACITY {
            assert!(progress.has_capacity(now).unwrap());
            progress.accept(1, sequence).unwrap();
        }
        assert!(!progress.has_capacity(now).unwrap());
        assert!(
            !progress
                .has_capacity(now + NATIVE_TX_STALL - Duration::from_millis(1))
                .unwrap()
        );
        progress.observe(1, 1).unwrap();
        assert!(progress.has_capacity(now + NATIVE_TX_STALL).unwrap());
        progress.accept(1, NATIVE_TX_CAPACITY + 1).unwrap();
        let full = now + NATIVE_TX_STALL;
        assert!(!progress.has_capacity(full).unwrap());
        assert!(progress.has_capacity(full + NATIVE_TX_STALL).is_err());
    }

    #[test]
    fn native_tx_progress_requires_contiguous_acceptance_and_bounded_consumption() {
        let mut progress = TxProgress::default();
        assert!(progress.observe(1, 1).is_err());
        assert_eq!(progress.accept(1, 1).unwrap().get(), 1);
        assert!(progress.accept(1, 3).is_err());
        assert!(progress.observe(1, 0).is_ok());
        assert_eq!(progress.accept(1, 2).unwrap().get(), 2);
        progress.observe(1, 2).unwrap();
        assert!(progress.observe(1, 1).is_err());
        assert!(progress.observe(1, 3).is_err());
    }

    #[test]
    fn native_tx_purge_requires_exact_receipt_and_reopens_capacity_for_new_generation() {
        let mut progress = TxProgress::default();
        let now = Instant::now();
        for sequence in 1..=NATIVE_TX_CAPACITY {
            progress.accept(1, sequence).unwrap();
        }
        assert!(!progress.has_capacity(now).unwrap());
        progress.observe(1, 1).unwrap();
        progress.accept(1, NATIVE_TX_CAPACITY + 1).unwrap();
        assert!(!progress.has_capacity(now).unwrap());
        assert!(progress.purged(3, 1, NATIVE_TX_CAPACITY).is_err());
        assert!(progress.purged(2, 1, NATIVE_TX_CAPACITY - 1).is_err());
        assert!(progress.purged(2, 0, NATIVE_TX_CAPACITY + 1).is_err());
        progress.purged(2, 1, NATIVE_TX_CAPACITY).unwrap();
        assert!(progress.observe(1, 1).is_err());
        assert!(progress.accept(1, 1).is_err());
        assert!(progress.has_capacity(now + NATIVE_TX_STALL).unwrap());
        progress.accept(2, 1).unwrap();
        progress.observe(2, 1).unwrap();
        assert!(progress.has_capacity(now + NATIVE_TX_STALL).unwrap());
    }

    #[test]
    fn transient_playback_contention_does_not_authorize_or_end_current_epoch() {
        assert_eq!(current_playback_epoch(None, None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), Some(7)).unwrap(), Some(7));
        assert!(current_playback_epoch(Some(7), Some(8)).is_err());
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
