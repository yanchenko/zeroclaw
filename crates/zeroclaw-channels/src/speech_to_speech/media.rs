//! Bounded direct-rate PCM for one locally admitted media generation.
use anyhow::{Result, ensure};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Capture expires from the local transport admission time, not from write.
pub const CAPTURE_AGE: Duration = Duration::from_millis(100);
const PLAYBACK_STALL: Duration = Duration::from_millis(250);
const PLAYBACK_CAPACITY: usize = 24_000 * 30;
type Capture = (Instant, [i16; 320]);
#[derive(Default)]
struct Playback {
    samples: VecDeque<i16>,
    last_progress: Option<Instant>,
}
impl Playback {
    fn clear(&mut self) {
        self.samples.clear();
        self.last_progress = None;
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
/// Transport-owned 20ms mono PCM16/16k capture, and 20ms PCM16/24k output.
/// The transport must pace playback; a frame already handed off cannot be recalled.
pub struct MediaEndpoint {
    capture: mpsc::Sender<Capture>,
    playback: Arc<Mutex<Playback>>,
    stop: CancellationToken,
}
/// Unique broker-driving half, never reused by a replacement call.
pub struct AdmittedCallMedia {
    pub(super) alias: String,
    pub(super) capture: mpsc::Receiver<Capture>,
    playback: Arc<Mutex<Playback>>,
    pub(super) stop: CancellationToken,
}
/// Only an independently authorized transport owner may create this pair.
/// This does not itself grant access; the child token follows owner revocation.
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
    /// False is not admitted (full or closed); never retry stale audio.
    pub fn capture(&self, frame: [i16; 320]) -> bool {
        !self.stop.is_cancelled()
            && self
                .capture
                .try_send((Instant::now() + CAPTURE_AGE, frame))
                .is_ok()
    }
    /// Pull one frame or silence without waiting behind the producer.
    pub fn playback(&self) -> [i16; 480] {
        if self.stop.is_cancelled() {
            return [0; 480];
        }
        let Ok(mut queue) = self.playback.try_lock() else {
            return [0; 480];
        };
        queue.discard_expired();
        if queue.samples.len() < 480 || self.stop.is_cancelled() {
            return [0; 480];
        }
        let mut samples = [0; 480];
        for (slot, sample) in samples.iter_mut().zip(queue.samples.drain(..480)) {
            *slot = sample;
        }
        queue.last_progress = (!queue.samples.is_empty()).then(Instant::now);
        if self.stop.is_cancelled() {
            [0; 480]
        } else {
            samples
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
    pub(super) fn output(&self, samples: &[i16]) -> Result<()> {
        ensure!(!self.stop.is_cancelled(), "media admission closed");
        let mut queue = self
            .playback
            .lock()
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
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
            .map_err(|_| anyhow::Error::msg("media queue unavailable"))?;
        let tail = queue.samples.len() % 480;
        if tail != 0 {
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
