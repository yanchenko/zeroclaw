//! Bounded PCM boundary for one locally admitted call, independent of its
//! downstream transport. The transport owns authorization and resampling.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub mod pcm48k;

const CAPTURE_AGE: Duration = Duration::from_millis(100);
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
}

struct PlaybackFrame {
    samples: [i16; 480],
    epoch: u64,
}

impl Playback {
    fn clear(&mut self) {
        self.samples.clear();
        self.last_progress = None;
        // Invalidate even a downstream split frame no longer in this queue.
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn discard_expired(&mut self) {
        if self
            .last_progress
            .is_some_and(|t| t.elapsed() >= PLAYBACK_STALL)
        {
            self.clear();
        }
    }
}

/// Transport-owned endpoint. Capture is one 20 ms mono PCM16/16 kHz frame;
/// playback is one 20 ms mono PCM16/24 kHz frame. Native callbacks never
/// block waiting for a provider or for a full queue.
pub struct MediaEndpoint {
    capture: mpsc::Sender<Capture>,
    playback: Arc<Mutex<Playback>>,
    stop: CancellationToken,
}

/// The unique driving half. It cannot be reused for a replacement call.
pub struct AdmittedCallMedia {
    pub(super) alias: String,
    pub(super) capture: mpsc::Receiver<Capture>,
    playback: Arc<Mutex<Playback>>,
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
        queue.discard_expired();
        if queue.samples.len() < 480 || self.stop.is_cancelled() {
            return None;
        }
        let mut samples = [0; 480];
        for (slot, sample) in samples.iter_mut().zip(queue.samples.drain(..480)) {
            *slot = sample;
        }
        queue.last_progress = (!queue.samples.is_empty()).then(Instant::now);
        (!self.stop.is_cancelled()).then_some(PlaybackFrame {
            samples,
            epoch: queue.epoch,
        })
    }

    // Try-lock only: an unavailable/currently-mutating queue cannot authorize
    // stale playback on a native callback thread.
    fn playback_epoch(&self) -> Option<u64> {
        if self.stop.is_cancelled() {
            return None;
        }
        let mut queue = self.playback.try_lock().ok()?;
        queue.discard_expired();
        (!self.stop.is_cancelled()).then_some(queue.epoch)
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
            .map_err(|_| anyhow::anyhow!("media queue unavailable"))?;
        queue.discard_expired();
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
            .map_err(|_| anyhow::anyhow!("media queue unavailable"))?;
        let tail = queue.samples.len() % 480;
        if tail != 0 {
            // Capacity is a whole number of frames.
            queue.samples.extend(std::iter::repeat_n(0, 480 - tail));
        }
        Ok(())
    }

    pub(super) fn interrupt(&self) {
        if let Ok(mut queue) = self.playback.lock() {
            queue.clear();
        }
    }
}

impl Drop for AdmittedCallMedia {
    fn drop(&mut self) {
        self.stop.cancel();
        self.interrupt();
    }
}
