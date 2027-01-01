//! Bounded PCM boundary for one locally admitted call, independent of its
//! downstream transport. The transport owns authorization and resampling.

use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub mod pcm48k;

use super::voice_transcript::{self, TranscriptObservation, TranscriptObserver};

/// Capture expires from local transport admission time, not from write.
pub const CAPTURE_AGE: Duration = Duration::from_millis(100);
// Bound buffered *future playout*, not total response or call duration.
// Models can generate speech faster than realtime. A stalled consumer, not
// the time a future sample was generated, determines whether a queue is stale.
const PLAYBACK_STALL: Duration = Duration::from_millis(250);
const PLAYBACK_CAPACITY: usize = 24_000 * 30;

type Capture = (Instant, [i16; 320]);

#[derive(Default)]
struct Playback {
    samples: VecDeque<i16>,
    last_progress: Option<Instant>,
    epoch: u64,
    pending_purge: Option<PurgeRequest>,
    purge_ack: Option<oneshot::Sender<()>>,
    marker: Option<(usize, PlaybackMarker)>,
    // The marker remains live while held by the split frame or native
    // owner. No second fence can overtake an outstanding first fence.
    outstanding: Weak<()>,
}

// The request remains under the same queue lock as samples and ACK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PurgeRequest {
    from_epoch: u64,
    to_epoch: u64,
    requested_at: Instant,
}

/// One immutable playback mode selected when the admitted pair is created.
/// It is not possible to convert an already used legacy endpoint to tracked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackMode {
    /// Provider completes turns without an exact native consumption fence.
    Legacy,
    /// Provider completion is tied to exact native playback consumption.
    Tracked,
}

struct PlaybackState {
    mode: PlaybackMode,
    queue: Mutex<Playback>,
    // A native callback records loss without waiting for the queue lock.
    lost_epoch: AtomicU64,
}

impl PlaybackState {
    // A late abandoned half of a deliberately retired epoch must not poison
    // a later response. Monotonic max also preserves a newer concurrent loss.
    fn record_loss(&self, epoch: u64) {
        self.lost_epoch
            .fetch_max(epoch.saturating_add(1), Ordering::AcqRel);
    }

    fn lost(&self, epoch: u64) -> bool {
        self.lost_epoch.load(Ordering::Acquire) >= epoch.saturating_add(1)
    }
}

enum MarkerConfirmation {
    Confirmed,
    RetiredByPurge,
    Pending(PlaybackMarker),
    Invalid,
}

struct PlaybackMarker {
    consumed: oneshot::Sender<()>,
    alive: Arc<()>,
}

/// A provider PCM half issued to the native owner. If not actually
/// accepted at the native enqueue boundary, record loss without locking.
struct PlaybackOffer {
    loss: Option<Arc<PlaybackState>>,
    epoch: u64,
}
impl PlaybackOffer {
    fn accepted(mut self) {
        self.loss = None;
    }
}
impl Drop for PlaybackOffer {
    fn drop(&mut self) {
        if let Some(loss) = self.loss.take() {
            loss.record_loss(self.epoch);
        }
    }
}

struct PlaybackFrame {
    samples: [i16; 480],
    epoch: u64,
    marker: Option<PlaybackMarker>,
}

impl Playback {
    fn clear_samples(&mut self) -> bool {
        let lost = !self.samples.is_empty() || self.marker.is_some();
        self.marker = None;
        self.samples.clear();
        self.last_progress = None;
        lost
    }

    fn clear(&mut self) -> bool {
        let lost = self.clear_samples();
        // Loss/expiry/shutdown is not a provider-authorized purge.
        self.pending_purge = None;
        self.purge_ack = None;
        // Invalidate even a downstream split frame no longer in this queue.
        self.epoch = self.epoch.saturating_add(1);
        lost
    }

    fn request_purge(&mut self, requested_at: Instant) -> Result<()> {
        if self.pending_purge.is_some() {
            // No new physical push can occur while pending. Coalesce the
            // physical cut, but discard any intervening new provider audio.
            self.clear_samples();
            return Ok(());
        }
        let from_epoch = self.epoch;
        let to_epoch = from_epoch
            .checked_add(1)
            .filter(|epoch| *epoch < u64::MAX)
            .ok_or_else(|| anyhow::Error::msg("native playback epoch exhausted"))?;
        self.clear_samples();
        self.epoch = to_epoch;
        self.pending_purge = Some(PurgeRequest {
            from_epoch,
            to_epoch,
            requested_at,
        });
        Ok(())
    }

    fn discard_expired(&mut self) -> bool {
        if self
            .last_progress
            .is_some_and(|t| t.elapsed() >= PLAYBACK_STALL)
        {
            self.clear()
        } else {
            false
        }
    }
}

/// Transport-owned endpoint. Capture is one 20 ms mono PCM16/16 kHz frame;
/// playback is one 20 ms mono PCM16/24 kHz frame. Native callbacks never
/// block waiting for a provider or for a full queue.
pub struct MediaEndpoint {
    capture: mpsc::Sender<Capture>,
    playback: Arc<PlaybackState>,
    stop: CancellationToken,
}

/// The unique driving half. It cannot be reused for a replacement call.
pub struct AdmittedCallMedia {
    pub(super) alias: String,
    pub(super) capture: mpsc::Receiver<Capture>,
    playback: Arc<PlaybackState>,
    pub(super) stop: CancellationToken,
    transcript: Option<TranscriptObserver>,
    pub(super) native_route: Option<Arc<()>>,
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(super) native_generation: Option<u64>,
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(super) live_text: Option<super::native_account_route::LiveTextInbox>,
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(super) native_transcript: Option<super::voice_transcript::TranscriptPermit>,

}

/// Called only by an already admitted transport owner, with its current
/// revocation token. This is not a caller-authorization API: the transport
/// must independently validate the owner/call, and revoke that token when
/// admission changes. Each endpoint is scoped to a fresh child token.
pub fn admitted_call_media(
    alias: impl Into<String>,
    owner_revocation: &CancellationToken,
) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
    admitted_media(alias, owner_revocation, PlaybackMode::Legacy)
}

/// Only a transport with an actual ordered consumption boundary may own
/// tracked playback. Selection happens before any PCM can be issued.
pub fn admitted_tracked_call_media(
    alias: impl Into<String>,
    owner_revocation: &CancellationToken,
) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
    admitted_media(alias, owner_revocation, PlaybackMode::Tracked)
}

#[cfg(any(test, feature = "channel-telegram-account"))]
pub(super) fn admitted_native_call_media(
    alias: &str,
    owner_revocation: &CancellationToken,
    mode: PlaybackMode,
    route: Arc<()>,
    generation: u64,
) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
    let (endpoint, mut media) = admitted_media(alias, owner_revocation, mode)?;
    media.native_route = Some(route);
    media.native_generation = Some(generation);
    Ok((endpoint, media))
}

fn admitted_media(
    alias: impl Into<String>,
    owner_revocation: &CancellationToken,
    mode: PlaybackMode,
) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
    let alias = alias.into();
    ensure!(
        !alias.is_empty() && !owner_revocation.is_cancelled(),
        "media admission closed"
    );
    let stop = owner_revocation.child_token();
    let (capture, input) = mpsc::channel(4);
    let playback = Arc::new(PlaybackState {
        mode,
        queue: Mutex::new(Playback::default()),
        lost_epoch: AtomicU64::new(0),
    });
    Ok((
        MediaEndpoint {
            capture,
            playback: playback.clone(),
            stop: stop.clone(),
        },
        AdmittedCallMedia {
            alias,
            capture: input,
            playback,
            stop,
            transcript: None,
            native_route: None,
            #[cfg(any(test, feature = "channel-telegram-account"))]
            native_generation: None,
            #[cfg(any(test, feature = "channel-telegram-account"))]
            live_text: None,
            #[cfg(any(test, feature = "channel-telegram-account"))]
            native_transcript: None,

        },
    ))
}

impl MediaEndpoint {
    fn is_tracked(&self) -> bool {
        self.playback.mode == PlaybackMode::Tracked
    }

    /// Returns false when the frame was not admitted (closed or full).
    /// The caller must not retry stale audio.
    pub fn capture(&self, frame: [i16; 320]) -> bool {
        self.capture_until(frame, Instant::now() + CAPTURE_AGE)
    }

    // Preserve the transport's earlier admission deadline. Resampling or
    // assembling a provider frame must never extend the original budget.
    fn capture_until(&self, frame: [i16; 320], deadline: Instant) -> bool {
        let now = Instant::now();
        let deadline = deadline.min(now + CAPTURE_AGE);
        !self.stop.is_cancelled()
            && now < deadline
            && self.capture.try_send((deadline, frame)).is_ok()
    }

    /// Pull exactly one frame or silence. Samples handed to native code
    /// cannot be recalled. Unhanded samples are flushed on interruption.
    pub fn playback(&self) -> [i16; 480] {
        if self.is_tracked() {
            // Legacy dequeue cannot prove tracked native consumption.
            self.stop.cancel();
            return [0; 480];
        }
        self.pull_playback().map_or([0; 480], |frame| frame.samples)
    }

    // The downstream transport may split the frame. Both halves carry the
    // queue's exact epoch; a later interruption invalidates the unhanded half.
    fn pull_playback(&self) -> Option<PlaybackFrame> {
        if self.stop.is_cancelled() {
            return None;
        }
        let mut queue = self.playback.queue.try_lock().ok()?;
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        if queue.pending_purge.is_some() || queue.samples.len() < 480 || self.stop.is_cancelled() {
            return None;
        }
        let mut samples = [0; 480];
        for (slot, sample) in samples.iter_mut().zip(queue.samples.drain(..480)) {
            *slot = sample;
        }
        queue.last_progress = (!queue.samples.is_empty()).then(Instant::now);
        let marker = if let Some((remaining, _)) = queue.marker.as_mut() {
            *remaining -= 480;
            if *remaining == 0 {
                queue.marker.take().map(|(_, marker)| marker)
            } else {
                None
            }
        } else {
            None
        };
        (!self.stop.is_cancelled()).then_some(PlaybackFrame {
            samples,
            epoch: queue.epoch,
            marker,
        })
    }

    // Try-lock only: an unavailable/currently-mutating queue cannot authorize
    // stale playback on a native callback thread.
    fn playback_epoch(&self) -> Option<u64> {
        let (epoch, pending) = self.native_playback_state()?;
        pending.is_none().then_some(epoch)
    }

    fn native_playback_state(&self) -> Option<(u64, Option<PurgeRequest>)> {
        if self.stop.is_cancelled() {
            return None;
        }
        let mut queue = self.playback.queue.try_lock().ok()?;
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        (!self.stop.is_cancelled()).then_some((queue.epoch, queue.pending_purge))
    }

    fn acknowledge_native_purge(&self, request: PurgeRequest) -> Result<bool> {
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = match self.playback.queue.try_lock() {
            Ok(queue) => queue,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(std::sync::TryLockError::Poisoned(_)) => anyhow::bail!("media queue unavailable"),
        };
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        ensure!(
            !self.stop.is_cancelled()
                && queue.pending_purge == Some(request)
                && queue.epoch == request.to_epoch,
            "native playback purge retired"
        );
        ensure!(
            queue.outstanding.upgrade().is_none(),
            "native purge has a live playback fence"
        );
        ensure!(
            !self.playback.lost(queue.epoch),
            "native playback lost during purge"
        );
        queue.pending_purge = None;
        if let Some(ack) = queue.purge_ack.take() {
            ensure!(ack.send(()).is_ok(), "native purge recipient retired");
        }
        Ok(true)
    }

    fn playback_offer(&self, epoch: u64) -> PlaybackOffer {
        PlaybackOffer {
            loss: Some(self.playback.clone()),
            epoch,
        }
    }

    fn note_playback_loss(&self, epoch: u64) {
        // Native callback must not wait behind the provider. If uncertain,
        // seal rather than falsely signal a tracked response was consumed.
        if let Ok(mut queue) = self.playback.queue.try_lock() {
            if queue.epoch != epoch {
                return; // old split half; the queue already invalidated it
            }
            self.playback.record_loss(queue.epoch);
            if queue.outstanding.upgrade().is_some() {
                queue.clear(); // revoke a tracked fence already in flight
                self.playback.record_loss(queue.epoch);
            }
        } else {
            // Do not change untracked Gemini/GPT playback; record the
            // uncertainty without blocking and disallow any fence.
            self.playback.record_loss(epoch);
        }
    }

    fn confirm_playback(&self, epoch: u64, marker: PlaybackMarker) -> MarkerConfirmation {
        let mut queue = match self.playback.queue.try_lock() {
            Ok(queue) => queue,
            Err(std::sync::TryLockError::WouldBlock) => return MarkerConfirmation::Pending(marker),
            Err(std::sync::TryLockError::Poisoned(_)) => return MarkerConfirmation::Invalid,
        };
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        if self.stop.is_cancelled()
            || self.playback.lost(queue.epoch)
            || !queue
                .outstanding
                .upgrade()
                .is_some_and(|active| Arc::ptr_eq(&active, &marker.alive))
        {
            return MarkerConfirmation::Invalid;
        }
        if queue
            .pending_purge
            .is_some_and(|request| request.from_epoch == epoch)
        {
            // Retire the actual marker without sending a consumption receipt.
            return MarkerConfirmation::RetiredByPurge;
        }
        if queue.epoch == epoch && marker.consumed.send(()).is_ok() {
            MarkerConfirmation::Confirmed
        } else {
            MarkerConfirmation::Invalid
        }
    }

    pub fn is_closed(&self) -> bool {
        self.stop.is_cancelled()
    }

    pub fn close(&self) {
        self.stop.cancel();
    }
}

impl Drop for MediaEndpoint {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl AdmittedCallMedia {
    /// Explicit host opt-in before this unique admitted half is driven.
    /// Admission, provider readiness and consent belong to the trusted host.
    pub fn observe_transcript(&mut self) -> Result<TranscriptObservation> {
        ensure!(
            self.transcript.is_none() && !self.stop.is_cancelled(),
            "transcript observation unavailable"
        );
        let (observer, observation) = voice_transcript::capture(&self.stop);
        self.transcript = Some(observer);
        Ok(observation)
    }

    pub(super) fn transcript_observer(&self) -> Option<TranscriptObserver> {
        self.transcript.clone()
    }

    pub(super) fn is_tracked(&self) -> bool {
        self.playback.mode == PlaybackMode::Tracked
    }
    pub(super) fn output(&self, samples: &[i16]) -> Result<()> {
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = self
            .playback
            .queue
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        ensure!(
            samples.len() <= PLAYBACK_CAPACITY - queue.samples.len(),
            "playback capacity exceeded"
        );
        if !samples.is_empty() {
            queue.last_progress.get_or_insert_with(Instant::now);
            queue.samples.extend(samples.iter().copied());
        }
        Ok(())
    }

    pub(super) fn finish_turn(&self) -> Result<()> {
        let mut queue = self
            .playback
            .queue
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        ensure!(
            self.playback.mode == PlaybackMode::Legacy,
            "tracked playback requires a consumption fence"
        );
        let tail = queue.samples.len() % 480;
        if tail != 0 {
            // Capacity is a whole number of frames.
            queue.samples.extend(std::iter::repeat_n(0, 480 - tail));
        }
        self.playback.lost_epoch.store(0, Ordering::Release);
        Ok(())
    }

    /// Fence a completed response at the actual PCM queue tail. Append one
    /// silence frame after padding: it flushes filter history and works even
    /// when the final response samples were already issued to the transport.
    /// Only downstream native consumption of that exact fence can signal it.
    pub(super) fn finish_turn_tracked(&self, consumed: oneshot::Sender<()>) -> Result<()> {
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = self
            .playback
            .queue
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        ensure!(
            self.is_tracked(),
            "untracked playback cannot become tracked"
        );
        ensure!(
            !self.playback.lost(queue.epoch)
                && queue.pending_purge.is_none()
                && queue.outstanding.upgrade().is_none(),
            "tracked playback lost or overlapping"
        );
        let padding = (480 - queue.samples.len() % 480) % 480 + 480;
        ensure!(
            padding <= PLAYBACK_CAPACITY - queue.samples.len(),
            "playback fence capacity exceeded"
        );
        queue.samples.extend(std::iter::repeat_n(0, padding));
        queue.last_progress.get_or_insert_with(Instant::now);
        let alive = Arc::new(());
        queue.outstanding = Arc::downgrade(&alive);
        let remaining = queue.samples.len();
        queue.marker = Some((remaining, PlaybackMarker { consumed, alive }));
        Ok(())
    }

    /// An actual provider interruption may request a recoverable local
    /// native purge only on the explicitly registered legacy native route.
    /// Tracked providers require a separate proven response-cancel protocol.
    pub(super) fn interrupt_from_provider(&self) -> Result<()> {
        if self.native_route.is_none() || self.is_tracked() {
            self.interrupt();
            return Ok(());
        }
        let requested_at = Instant::now();
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = self
            .playback
            .queue
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        // A stale buffered queue is loss, not a recoverable explicit cut.
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
            anyhow::bail!("native playback lost before interruption");
        }
        queue.request_purge(requested_at)
    }

    pub(super) fn interrupt_tracked(&self, purged: oneshot::Sender<()>) -> Result<()> {
        ensure!(
            self.native_route.is_some() && self.is_tracked() && !self.stop.is_cancelled(),
            "tracked interruption requires admitted native transport"
        );
        let mut queue = self
            .playback
            .queue
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        if queue.discard_expired() {
            self.playback.record_loss(queue.epoch);
        }
        ensure!(
            !self.stop.is_cancelled()
                && !self.playback.lost(queue.epoch)
                && queue.pending_purge.is_none(),
            "tracked playback lost or overlapping interruption"
        );
        queue.request_purge(Instant::now())?;
        queue.purge_ack = Some(purged);
        Ok(())
    }

    pub(super) fn interrupt(&self) {
        if let Ok(mut queue) = self.playback.queue.lock() {
            queue.clear();
            self.playback.record_loss(queue.epoch);
        }
    }
}

impl Drop for AdmittedCallMedia {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(observer) = &self.transcript {
            observer.seal();
        }
        self.interrupt();
    }
}

#[cfg(test)]
mod transcript_tests {
    use super::*;
    use voice_transcript::{TranscriptRole, TranscriptUpdate};

    #[test]
    fn admitted_media_observation_defaults_off_and_retires_exact_generation() {
        let owner = CancellationToken::new();
        let (_endpoint, mut first) = admitted_call_media("desk", &owner).unwrap();
        assert!(first.transcript.is_none());
        let mut first_observation = first.observe_transcript().unwrap();
        assert!(first.observe_transcript().is_err());
        let stale = first.transcript.as_ref().unwrap().clone();
        stale.observe(
            TranscriptRole::Caller,
            "before ready",
            TranscriptUpdate::FinalFragment,
        );
        stale.ready();
        stale.observe(
            TranscriptRole::Caller,
            "first call",
            TranscriptUpdate::FinalFragment,
        );
        assert!(first_observation.take_snapshot().is_none());
        first.stop.cancel();
        stale.observe(
            TranscriptRole::Assistant,
            "after revoke",
            TranscriptUpdate::FinalFragment,
        );
        drop(first);

        let (_replacement_endpoint, mut second) = admitted_call_media("desk", &owner).unwrap();
        assert!(second.transcript.is_none());
        let mut second_observation = second.observe_transcript().unwrap();
        let observer = second.transcript.as_ref().unwrap();
        observer.ready();
        observer.observe(
            TranscriptRole::Assistant,
            "replacement",
            TranscriptUpdate::FinalFragment,
        );
        stale.observe(
            TranscriptRole::Assistant,
            "stale callback",
            TranscriptUpdate::FinalFragment,
        );
        assert!(!second.stop.is_cancelled());
        drop(second);

        let first_snapshot = first_observation.take_snapshot().unwrap();
        assert_eq!(first_snapshot.turns.len(), 1);
        assert_eq!(first_snapshot.turns[0].text, "first call");
        assert!(first_snapshot.missing_assistant);
        assert!(first_observation.take_snapshot().is_none());
        let second_snapshot = second_observation.take_snapshot().unwrap();
        assert_eq!(second_snapshot.turns.len(), 1);
        assert_eq!(second_snapshot.turns[0].text, "replacement");
        assert!(second_snapshot.missing_caller);
    }
}
