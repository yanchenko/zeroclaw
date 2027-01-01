//! Provider-neutral event and control boundary for one externally admitted
//! voice generation. The provider driver serializes its own wire transport;
//! the existing broker owns dispatch, receipt identity, and media lifetime.

use anyhow::Result;
use async_trait::async_trait;
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub enum OwnedVoiceEvent {
    Ready,
    /// Provider activity without actionable input (e.g. Gemini transcript/ACK).
    Activity,
    Consult {
        id: String,
        prompt: String,
    },
    /// Exact previously issued provider delegation IDs withdrawn by the model.
    ConsultCancelled {
        ids: Vec<String>,
    },
    Audio(Vec<i16>),
    Interrupted,
    /// A tracked response cancellation requires a physical purge receipt.
    TrackedInterrupted { purged: tokio::sync::oneshot::Sender<()> },
    TurnComplete,
    /// One-use receipt from the exact host PCM consumption boundary.
    TurnCompleteTracked {
        consumed: tokio::sync::oneshot::Sender<()>,
    },
    /// Provider requests normal end; its adapter may owe a terminal ACK.
    EndRequested,
    Closed,
}

/// Distinguish a physical write, a guarded queue admission, and a proved drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureWriteOutcome {
    Written,
    /// Enqueued into a deadline/owner-guarded lossy audio transport.
    /// This is not a physical write receipt.
    QueuedGuarded,
    DroppedBeforeWrite,
}

/// Share one allocation between the command and its waiting caller.
pub struct CapturePacket {
    pub frame: [i16; 320],
    pub admission: zeroclaw_api::write_admission::WriteAdmission,
}

impl CapturePacket {
    pub fn new(frame: [i16; 320]) -> Self {
        Self {
            frame,
            admission: zeroclaw_api::write_admission::WriteAdmission::default(),
        }
    }
}

/// Seal the exact generation on an abandoned/uncertain capture. At the
/// original deadline only a successful Pending→Dropped transition (or an
/// already dropped packet) can preserve the call.
pub struct CaptureWaiter {
    packet: Arc<CapturePacket>,
    stop: CancellationToken,
    deadline: Instant,
    armed: bool,
}

impl CaptureWaiter {
    pub fn new(packet: Arc<CapturePacket>, stop: CancellationToken, deadline: Instant) -> Self {
        Self {
            packet,
            stop,
            deadline,
            armed: true,
        }
    }

    /// The caller observed a definite successful local write or proved drop.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CaptureWaiter {
    fn drop(&mut self) {
        if self.armed
            && !(Instant::now() >= self.deadline && self.packet.admission.expire_unwritten())
        {
            self.stop.cancel();
        }
    }
}

/// Implementations share the exact generation cancellation received from
/// the broker connector. Before actually offering a queued command to the
/// wire, check owner, deadline and reply cancellation again; never replay.
/// Success is a completed local write, not remote acknowledgement or hearing.
#[async_trait]
pub trait OwnedVoiceControl: Send + Sync {
    async fn send_pcm(&self, frame: [i16; 320], deadline: Instant) -> Result<()>;

    /// Default retains the original fail-closed deadline behavior. A
    /// transport may override only if its writer and waiting caller share a
    /// bounded, atomic admission proving a stale frame was never offered.
    async fn send_capture(
        &self,
        frame: [i16; 320],
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        tokio::time::timeout_at(deadline.into(), self.send_pcm(frame, deadline))
            .await
            .map_err(|_| anyhow::Error::msg("media provider capture write unconfirmed"))??;
        Ok(CaptureWriteOutcome::Written)
    }

    /// Verified caller input as same-session context. This is not a
    /// provider user-turn acknowledgement or independent tool authority.
    /// Unsupported providers must not offer the text to the wire.
    async fn send_user_context(
        &self,
        _text: &str,
        _deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        Ok(CaptureWriteOutcome::DroppedBeforeWrite)
    }

    async fn send_reply(
        &self,
        delegation_id: &str,
        reply: &str,
        deadline: Instant,
        cancellation: Option<CancellationToken>,
    ) -> Result<()>;
}

/// A provider termination, published before sealing the exact
/// generation. Ordinary caller revocation leaves this status unset.
/// Failure categories are static and contain no provider payload or secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedVoiceTerminal {
    /// The exact provider-directed end transition completed locally.
    Completed,
    Closed,
    Failed(&'static str),
}

/// The sole bounded event consumer returned by a trusted provider connector.
/// The connector uses the exact broker-supplied generation for the driver and
/// this handle, never a replacement token. Producers seal it on overflow,
/// failure or disconnection. TurnComplete is a provider event, not proof of
/// playback consumption; tracked providers must supply an exact one-use fence.
pub struct OwnedVoiceSession {
    pub(super) events: mpsc::Receiver<OwnedVoiceEvent>,
    pub(super) control: Arc<dyn OwnedVoiceControl>,
    pub(super) terminal: Arc<OnceLock<OwnedVoiceTerminal>>,
    stop: CancellationToken,
}

impl OwnedVoiceSession {
    pub fn new(
        events: mpsc::Receiver<OwnedVoiceEvent>,
        control: Arc<dyn OwnedVoiceControl>,
        generation: CancellationToken,
    ) -> Self {
        Self {
            events,
            control,
            terminal: Arc::new(OnceLock::new()),
            stop: generation,
        }
    }

    /// The producer records a terminal cause before cancelling
    /// its still-live generation. A caller stop must not be rewritten as a
    /// provider failure during teardown.
    pub fn terminal_status(&self) -> Arc<OnceLock<OwnedVoiceTerminal>> {
        self.terminal.clone()
    }
}

impl Drop for OwnedVoiceSession {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn capture_admission_preserves_only_proved_unoffered_expiration() {
        let now = Instant::now();
        let stop = CancellationToken::new();
        let packet = Arc::new(CapturePacket::new([1; 320]));
        let waiter = CaptureWaiter::new(packet.clone(), stop.clone(), now);
        drop(waiter);
        assert!(!stop.is_cancelled());
        assert!(packet.admission.is_expired());

        let stop = CancellationToken::new();
        let packet = Arc::new(CapturePacket::new([1; 320]));
        let waiter = CaptureWaiter::new(packet.clone(), stop.clone(), now);
        assert!(packet.admission.claim());
        drop(waiter);
        assert!(stop.is_cancelled());
        assert!(!packet.admission.expire_unwritten());

        let stop = CancellationToken::new();
        let packet = Arc::new(CapturePacket::new([1; 320]));
        let waiter =
            CaptureWaiter::new(packet.clone(), stop.clone(), now + Duration::from_secs(60));
        drop(waiter);
        assert!(stop.is_cancelled());

        let stop = CancellationToken::new();
        let packet = Arc::new(CapturePacket::new([1; 320]));
        let mut waiter = CaptureWaiter::new(packet.clone(), stop.clone(), now);
        assert!(packet.admission.claim());
        waiter.disarm();
        drop(waiter);
        assert!(!stop.is_cancelled());
    }
}
