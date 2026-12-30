//! Explicit local tgcalls adapter. No native shim download or default link.
use super::{VoiceEngine, VoiceEngineFactory, VoiceReady, call_wire::VOICE_VERSION};
use anyhow::{Result, ensure};
use std::time::{Duration, Instant};
use tgcalls_native::{Call, Config, PcmFrame, RtcServer, State};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::telegram_account::NativeCallLease;

const FRAME: Duration = Duration::from_millis(10);
const CAPTURE_FRESHNESS: Duration = Duration::from_millis(20);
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
    CAPTURE_FRESHNESS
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
    /// None means no provider frame; native recorder supplies idle silence.
    /// Some all-zero samples still represent a real provider frame.
    fn playback_local(&mut self, tick: u64) -> Result<Option<PcmFrame>>;
    fn playback_epoch(&self) -> Option<u64>;
    fn reset(&mut self);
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
            stopped: false,
        }))
    })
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
    stopped: bool,
}
impl TgCallsEngine {
    fn create_call(ready: VoiceReady, lease: &NativeCallLease) -> Result<Call> {
        ensure!(
            !lease.cancellation().is_cancelled(),
            "native voice lease revoked"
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
            "native voice lease revoked"
        );
        native_operation("create_call", Call::new(config))
    }
    fn check(&self) -> Result<()> {
        ensure!(
            !self.stopped && !self.cancel.is_cancelled() && !self.port.is_closed(),
            "native voice closed"
        );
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
        if let Some(capture) =
            native_operation("pop_pcm_fresh", self.call.pop_pcm_fresh(CAPTURE_FRESHNESS))?
        {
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
                self.port.reset();
            }
            let deadline = capture_deadline(pop_started, capture.age)?;
            self.check()?;
            if Instant::now() < deadline {
                media_operation(
                    "capture_remote",
                    self.port.capture_remote(self.tick, capture.frame, deadline),
                )?;
            } else {
                // Include elapsed FFI and handoff time, never re-stamp at pop.
                self.port.reset();
            }
        }
        self.check()?;
        let Some(epoch) = current_playback_epoch(self.epoch, self.port.playback_epoch())? else {
            self.check()?; // transient contention; no frame or replay
            return Ok(());
        };
        self.epoch = Some(epoch);
        let Some(frame) = media_operation("playback_local", self.port.playback_local(self.tick))?
        else {
            self.check()?;
            // Native recorder already generates silence on empty FIFO. Do
            // not enqueue guardless idle filler into its independently
            // paced bounded queue. A real Some(silent frame) is preserved.
            return Ok(());
        };
        self.check()?;
        if current_playback_epoch(Some(epoch), self.port.playback_epoch())?.is_none() {
            self.check()?;
            return Ok(()); // drop unhanded frame, never replay
        }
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
        assert!(before_pop + Duration::from_millis(4) < deadline);
        assert_eq!(before_pop + Duration::from_millis(5), deadline);
        assert!(capture_deadline(before_pop, Duration::from_millis(21)).is_err());
    }
}
