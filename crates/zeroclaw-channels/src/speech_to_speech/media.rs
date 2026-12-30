//! Bounded PCM boundary for one locally admitted call, independent of its
//! downstream transport. The transport owns authorization and resampling.

use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub mod pcm48k;

/// A coarse signal-presence boolean, not speech detection. Never retain or
/// report samples, levels, timing per frame, transcript contents or IDs.
pub fn pcm_signal_present(samples: &[i16]) -> bool {
    let required = (samples.len() / 16).max(1);
    samples
        .iter()
        .filter(|sample| sample.unsigned_abs() >= 256)
        .take(required)
        .count()
        == required
}

/// Small per-call diagnostic counters. Fixed labels at each owning boundary;
/// no per-frame logging or allocation. Only the final owner-drop aggregate
/// is logged, after media cancellation/cleanup; never call the potentially
/// blocking log writer while pacing a real-time audio loop.
pub struct VoiceFlowMeter<const N: usize> {
    stage: &'static str,
    names: [&'static str; N],
    values: [u64; N],
}
impl<const N: usize> VoiceFlowMeter<N> {
    pub fn new(stage: &'static str, names: [&'static str; N]) -> Self {
        Self {
            stage,
            names,
            values: [0; N],
        }
    }

    pub fn inc(&mut self, index: usize) {
        self.values[index] = self.values[index].saturating_add(1);
    }

    pub fn set(&mut self, index: usize, value: u64) {
        self.values[index] = value;
    }

    pub fn pcm(&mut self, frames: usize, signal: usize, samples: &[i16]) {
        self.inc(frames);
        if pcm_signal_present(samples) {
            self.inc(signal);
        }
    }

    fn report(&self, final_snapshot: bool) {
        let counts: serde_json::Map<String, serde_json::Value> = self
            .names
            .iter()
            .zip(self.values)
            .map(|(name, value)| ((*name).into(), value.into()))
            .collect();
        ::zeroclaw_log::record!(
            INFO,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
                serde_json::json!({"stage": self.stage, "final": final_snapshot, "counts": counts})
            ),
            "Voice media flow"
        );
    }
}
impl<const N: usize> Drop for VoiceFlowMeter<N> {
    fn drop(&mut self) {
        self.report(true);
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn voice_signal_presence_distinguishes_silence_low_noise_and_synthetic_activity() {
        assert!(!pcm_signal_present(&[0; 480]));
        assert!(!pcm_signal_present(&[31; 480]));
        let mut click = [0; 480];
        click[0] = i16::MIN;
        assert!(!pcm_signal_present(&click));
        let signal = std::array::from_fn::<_, 480, _>(|i| {
            ((std::f64::consts::TAU * 400.0 * i as f64 / 48_000.0).sin() * 3000.0) as i16
        });
        assert!(pcm_signal_present(&signal));
        let mut meter = VoiceFlowMeter::new("fixture", ["frames", "signal_frames"]);
        meter.pcm(0, 1, &[0; 480]);
        meter.pcm(0, 1, &signal);
        assert_eq!(meter.values, [2, 1]);
    }
}

/// Shared end-to-end capture budget, measured from the original transport
/// capture time, including assembly, resampling and provider handoff.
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
    marker: Option<(usize, PlaybackMarker)>,
    // The marker remains live while held by the split frame or native
    // owner. No second fence can overtake an outstanding first fence.
    outstanding: Weak<()>,
    // One provider selects its completion semantics for this generation.
    tracked_turns: Option<bool>,
}

struct PlaybackMarker {
    consumed: oneshot::Sender<()>,
    alive: Arc<()>,
}

/// A provider PCM half issued to the native owner. If not actually
/// accepted at the native enqueue boundary, record loss without locking.
/// Untracked legacy consumers may disarm on handoff, but never get a fence.
struct PlaybackOffer {
    loss: Option<Arc<AtomicBool>>,
}
impl PlaybackOffer {
    fn accepted(mut self) {
        self.loss = None;
    }
}
impl Drop for PlaybackOffer {
    fn drop(&mut self) {
        if let Some(loss) = self.loss.take() {
            loss.store(true, Ordering::Release);
        }
    }
}

struct PlaybackFrame {
    samples: [i16; 480],
    epoch: u64,
    marker: Option<PlaybackMarker>,
}

impl Playback {
    fn clear(&mut self) -> bool {
        let lost = !self.samples.is_empty() || self.marker.is_some();
        self.marker = None;
        self.samples.clear();
        self.last_progress = None;
        // Invalidate even a downstream split frame no longer in this queue.
        self.epoch = self.epoch.wrapping_add(1);
        lost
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
    playback: Arc<Mutex<Playback>>,
    // Native callbacks can record a discontinuity without blocking on the
    // provider queue lock. This is the single loss fact for tracked fences.
    lost_since_turn: Arc<AtomicBool>,
    stop: CancellationToken,
}

/// The unique driving half. It cannot be reused for a replacement call.
pub struct AdmittedCallMedia {
    pub(super) alias: String,
    pub(super) capture: mpsc::Receiver<Capture>,
    playback: Arc<Mutex<Playback>>,
    lost_since_turn: Arc<AtomicBool>,
    pub(super) stop: CancellationToken,
}

/// Called only by an already admitted transport owner, with its current
/// revocation token. This is not a caller-authorization API: the transport
/// must independently validate the owner/call, and revoke that token when
/// admission changes. Each endpoint is scoped to a fresh child token.
pub fn admitted_call_media(
    alias: impl Into<String>,
    owner_revocation: &CancellationToken,
) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
    let alias = alias.into();
    ensure!(
        !alias.is_empty() && !owner_revocation.is_cancelled(),
        "media admission closed"
    );
    let stop = owner_revocation.child_token();
    let (capture, input) = mpsc::channel(4);
    let playback = Arc::new(Mutex::new(Playback::default()));
    let lost_since_turn = Arc::new(AtomicBool::new(false));
    Ok((
        MediaEndpoint {
            capture,
            playback: playback.clone(),
            lost_since_turn: lost_since_turn.clone(),
            stop: stop.clone(),
        },
        AdmittedCallMedia {
            alias,
            capture: input,
            playback,
            lost_since_turn,
            stop,
        },
    ))
}

impl MediaEndpoint {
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
        self.pull_playback().map_or([0; 480], |frame| frame.samples)
    }

    // The downstream transport may split the frame. Both halves carry the
    // queue's exact epoch; a later interruption invalidates the unhanded half.
    fn pull_playback(&self) -> Option<PlaybackFrame> {
        if self.stop.is_cancelled() {
            return None;
        }
        let mut queue = self.playback.try_lock().ok()?;
        if queue.discard_expired() {
            self.lost_since_turn.store(true, Ordering::Release);
        }
        if queue.samples.len() < 480 || self.stop.is_cancelled() {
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
        if self.stop.is_cancelled() {
            return None;
        }
        let mut queue = self.playback.try_lock().ok()?;
        if queue.discard_expired() {
            self.lost_since_turn.store(true, Ordering::Release);
        }
        (!self.stop.is_cancelled()).then_some(queue.epoch)
    }

    fn playback_offer(&self) -> PlaybackOffer {
        PlaybackOffer {
            loss: Some(self.lost_since_turn.clone()),
        }
    }

    fn note_playback_loss(&self, epoch: u64) {
        // Native callback must not wait behind the provider. If uncertain,
        // seal rather than falsely signal a tracked response was consumed.
        if let Ok(mut queue) = self.playback.try_lock() {
            if queue.epoch != epoch {
                return; // old split half; the queue already invalidated it
            }
            self.lost_since_turn.store(true, Ordering::Release);
            if queue.outstanding.upgrade().is_some() {
                queue.clear(); // revoke a tracked fence already in flight
            }
        } else {
            // Do not change untracked Gemini/GPT playback; record the
            // uncertainty without blocking and disallow any fence.
            self.lost_since_turn.store(true, Ordering::Release);
        }
    }

    fn confirm_playback(&self, epoch: u64, marker: PlaybackMarker) -> bool {
        let Ok(mut queue) = self.playback.try_lock() else {
            return false;
        };
        if queue.discard_expired() {
            self.lost_since_turn.store(true, Ordering::Release);
        }
        !self.stop.is_cancelled()
            && queue.epoch == epoch
            && !self.lost_since_turn.load(Ordering::Acquire)
            && queue
                .outstanding
                .upgrade()
                .is_some_and(|active| Arc::ptr_eq(&active, &marker.alive))
            && marker.consumed.send(()).is_ok()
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
    pub(super) fn output(&self, samples: &[i16]) -> Result<()> {
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = self
            .playback
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        if queue.discard_expired() {
            self.lost_since_turn.store(true, Ordering::Release);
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
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        ensure!(
            queue.tracked_turns != Some(true),
            "tracked playback requires a consumption fence"
        );
        queue.tracked_turns = Some(false);
        let tail = queue.samples.len() % 480;
        if tail != 0 {
            // Capacity is a whole number of frames.
            queue.samples.extend(std::iter::repeat_n(0, 480 - tail));
        }
        self.lost_since_turn.store(false, Ordering::Release);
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
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        if queue.discard_expired() {
            self.lost_since_turn.store(true, Ordering::Release);
        }
        ensure!(
            queue.tracked_turns != Some(false),
            "untracked playback cannot become tracked"
        );
        ensure!(
            !self.lost_since_turn.load(Ordering::Acquire) && queue.outstanding.upgrade().is_none(),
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
        queue.tracked_turns = Some(true);
        queue.marker = Some((remaining, PlaybackMarker { consumed, alive }));
        Ok(())
    }

    pub(super) fn interrupt(&self) {
        if let Ok(mut queue) = self.playback.lock() {
            queue.clear();
            self.lost_since_turn.store(true, Ordering::Release);
        }
    }
}

impl Drop for AdmittedCallMedia {
    fn drop(&mut self) {
        self.stop.cancel();
        self.interrupt();
    }
}
