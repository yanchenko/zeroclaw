//! Explicit local tgcalls adapter. No native shim download or default link.
use super::{VoiceEngine, VoiceEngineFactory, VoiceReady, call_wire::VOICE_VERSION};
use anyhow::{Result, anyhow, ensure};
use std::time::{Duration, Instant};
use tgcalls_native::{Call, Config, PcmFrame, RtcServer, State};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::telegram_account::NativeIncomingCallLease;

const FRAME: Duration = Duration::from_millis(10);
const CAPTURE_FRESHNESS: Duration = Duration::from_millis(20);

fn capture_deadline(pop_started: Instant, queue_age: Duration) -> Result<Instant> {
    CAPTURE_FRESHNESS
        .checked_sub(queue_age)
        .and_then(|remaining| pop_started.checked_add(remaining))
        .ok_or_else(|| anyhow!("native capture freshness invalid"))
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
    fn playback_epoch(&self) -> Option<u64>;
    fn reset(&mut self);
    fn is_closed(&self) -> bool;
    fn close(&mut self);
}

/// Trusted connector constructs the exact owned broker media port only once
/// Ready and accepted lease checks have completed. It never receives keys
/// or server passwords. The native engine remains on this dedicated thread.
pub fn tgcalls_voice_factory<F>(mut media: F) -> VoiceEngineFactory
where
    F: FnMut(&NativeIncomingCallLease) -> Result<Box<dyn VoiceMediaPort>> + Send + 'static,
{
    Box::new(move |ready, lease| -> Result<Box<dyn VoiceEngine>> {
        ensure!(
            !lease.cancellation().is_cancelled(),
            "native voice lease revoked"
        );
        let mut port = media(lease)?;
        match TgCallsEngine::create_call(ready, lease, port.as_mut()) {
            Ok(call) => Ok(Box::new(TgCallsEngine {
                call,
                port,
                cancel: lease.cancellation(),
                next: Instant::now(),
                tick: 0,
                epoch: None,
                capture_sequence: None,
                stopped: false,
            })),
            Err(error) => {
                port.close();
                Err(error)
            }
        }
    })
}
struct TgCallsEngine {
    call: Call,
    port: Box<dyn VoiceMediaPort>,
    cancel: CancellationToken,
    next: Instant,
    tick: u64,
    epoch: Option<u64>,
    capture_sequence: Option<u64>,
    stopped: bool,
}
impl TgCallsEngine {
    fn create_call(
        ready: VoiceReady,
        lease: &NativeIncomingCallLease,
        port: &mut dyn VoiceMediaPort,
    ) -> Result<Call> {
        ensure!(
            !lease.cancellation().is_cancelled() && !port.is_closed(),
            "native voice lease/port closed"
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
            outgoing: false,
            enable_p2p: ready.enable_p2p,
            max_api_layer: ready.max_layer,
            servers: &servers,
        };
        // Authorization checked again immediately before the one native
        // engine creation. A subsequent revocation cannot recall prior I/O.
        ensure!(
            !lease.cancellation().is_cancelled() && !port.is_closed(),
            "native voice lease/port closed"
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
impl VoiceEngine for TgCallsEngine {
    fn receive_signaling(&mut self, bytes: &[u8]) -> Result<()> {
        self.check()?;
        Ok(self.call.receive_signaling(bytes)?)
    }
    fn pop_signaling(&mut self) -> Result<Option<Vec<u8>>> {
        self.check()?;
        Ok(self.call.pop_signaling()?)
    }
    fn tick(&mut self) -> Result<()> {
        self.check()?;
        let now = Instant::now();
        if now < self.next {
            return Ok(());
        }
        let missed = now.saturating_duration_since(self.next) >= FRAME;
        self.next = (if missed { now } else { self.next })
            .checked_add(FRAME)
            .ok_or_else(|| anyhow!("native voice tick overflow"))?;
        self.tick = self
            .tick
            .checked_add(if missed { 2 } else { 1 })
            .ok_or_else(|| anyhow!("native voice sequence exhausted"))?;
        if missed {
            // Delayed playout cannot be repaired or caught up with native
            // queues, even when capture age can be checked. Stop conservatively.
            self.port.reset();
            anyhow::bail!("native voice cadence overrun");
        }
        match self.call.state()? {
            State::Waiting | State::WaitingAck => return Ok(()),
            State::Established => {}
            State::Failed | State::Closed | State::Reconnecting => {
                anyhow::bail!("native voice unavailable")
            }
        }
        self.check()?;
        let pop_started = Instant::now();
        if let Some(capture) = self.call.pop_pcm_fresh(CAPTURE_FRESHNESS)? {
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
                self.port
                    .capture_remote(self.tick, capture.frame, deadline)?;
            } else {
                // Include elapsed FFI and handoff time, never re-stamp at pop.
                self.port.reset();
            }
        }
        self.check()?;
        let epoch = self
            .port
            .playback_epoch()
            .ok_or_else(|| anyhow!("voice media epoch absent"))?;
        if self.epoch.is_some_and(|previous| previous != epoch) {
            // Wrapper cannot flush already accepted native audio safely.
            // Stop this call rather than pretend physical playout retraction.
            anyhow::bail!("native voice playback epoch changed");
        }
        self.epoch = Some(epoch);
        let frame = self.port.playback_local(self.tick)?.unwrap_or([0; 480]);
        self.check()?;
        ensure!(
            self.port.playback_epoch() == Some(epoch),
            "voice media epoch changed"
        );
        self.call.push_pcm(&frame)?;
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
        Ok(self.call.stop(Duration::from_secs(2))?)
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
    fn native_queue_age_and_elapsed_pop_share_one_capture_deadline() {
        let before_pop = Instant::now();
        let deadline = capture_deadline(before_pop, Duration::from_millis(15)).unwrap();
        assert!(before_pop + Duration::from_millis(4) < deadline);
        assert_eq!(before_pop + Duration::from_millis(5), deadline);
        assert!(capture_deadline(before_pop, Duration::from_millis(21)).is_err());
    }
}
