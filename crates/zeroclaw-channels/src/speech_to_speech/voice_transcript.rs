//! Generation-local, bounded observation of provider-reported speech.
//! Neither a completed row nor a completed call proves anyone heard the audio.

use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

const MAX_BYTES: usize = 64 * 1024;
pub(super) const MAX_ROWS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TranscriptRole {
    Caller,
    Assistant,
}

#[derive(Clone, Copy)]
pub enum TranscriptUpdate {
    Fragment,
    /// Standalone validated fragment with no proven turn correlation.
    PartialFragment,
    FinalFragment,
    FinalSnapshot,
}

pub struct TranscriptTurn {
    pub role: TranscriptRole,
    pub text: String,
    pub finalized: bool,
    sequence: usize,
}

/// Provider observation order, not a complete conversation or delivery receipt.
pub struct VoiceTranscriptSnapshot {
    pub turns: Vec<TranscriptTurn>,
    pub gap: bool,
    pub interrupted: bool,
    pub missing_caller: bool,
    pub missing_assistant: bool,
    pub coverage_unknown: bool,
}

#[derive(Default)]
struct Collector {
    turns: Vec<TranscriptTurn>,
    pending: [Option<TranscriptTurn>; 2],
    bytes: usize,
    next: usize,
    interrupted: bool,
}

impl Collector {
    fn observe(&mut self, role: TranscriptRole, text: &str, update: TranscriptUpdate) -> bool {
        let index = usize::from(role == TranscriptRole::Assistant);
        let replace = matches!(update, TranscriptUpdate::FinalSnapshot);
        let old_bytes = if replace {
            self.pending[index].as_ref().map_or(0, |row| row.text.len())
        } else {
            0
        };
        if text.is_empty() && self.pending[index].is_none() {
            return true;
        }
        if (replace && text.is_empty()) || text.len() > MAX_BYTES - (self.bytes - old_bytes) {
            return false;
        }
        if self.pending[index].is_none() {
            if self.turns.len() + self.pending.iter().flatten().count() >= MAX_ROWS {
                return false;
            }
            self.pending[index] = Some(TranscriptTurn {
                role,
                text: String::new(),
                finalized: false,
                sequence: self.next,
            });
            self.next += 1;
        }
        let Some(pending) = self.pending[index].as_mut() else {
            return false;
        };
        if replace {
            pending.text = text.to_owned();
        } else {
            pending.text.push_str(text);
        }
        self.bytes = self.bytes - old_bytes + text.len();
        if !matches!(update, TranscriptUpdate::Fragment)
            && let Some(mut completed) = self.pending[index].take()
        {
            completed.finalized = !matches!(update, TranscriptUpdate::PartialFragment);
            self.turns.push(completed);
        }
        true
    }

    fn end_assistant(&mut self) {
        if let Some(turn) = self.pending[1].take() {
            self.turns.push(turn);
        }
    }

    fn finish(mut self, gap: bool) -> VoiceTranscriptSnapshot {
        self.turns.extend(self.pending.into_iter().flatten());
        self.turns.sort_by_key(|row| row.sequence);
        VoiceTranscriptSnapshot {
            gap,
            interrupted: self.interrupted,
            missing_caller: !self
                .turns
                .iter()
                .any(|row| row.role == TranscriptRole::Caller),
            missing_assistant: !self
                .turns
                .iter()
                .any(|row| row.role == TranscriptRole::Assistant),
            turns: self.turns,
            coverage_unknown: true,
        }
    }
}

struct CaptureState {
    capture: Mutex<Option<Collector>>,
    ready: AtomicBool,
    sealed: AtomicBool,
    gap: AtomicBool,
    caller_pending: AtomicBool,
}

/// Trusted host owns the data. Drop the handle to discard it; provider
/// callbacks hold only a weak reference and cannot extend its lifetime.
pub struct TranscriptObservation {
    state: Arc<CaptureState>,
}

impl TranscriptObservation {
    /// No live read, no shared slot, no reusable retained snapshot.
    pub fn take_snapshot(&mut self) -> Option<VoiceTranscriptSnapshot> {
        if !self.state.sealed.load(Ordering::Acquire) {
            return None;
        }
        let collector = self.state.capture.lock().ok()?.take()?;
        Some(collector.finish(
            self.state.gap.load(Ordering::Acquire)
                || self.state.caller_pending.load(Ordering::Acquire),
        ))
    }
}

/// Opaque producer bound to the admitted media's one cancellation token.
/// Observation loss never blocks or controls the provider/media session.
#[derive(Clone)]
pub struct TranscriptObserver {
    state: Weak<CaptureState>,
    stop: CancellationToken,
}

pub(super) fn capture(stop: &CancellationToken) -> (TranscriptObserver, TranscriptObservation) {
    let state = Arc::new(CaptureState {
        capture: Mutex::new(Some(Collector::default())),
        ready: AtomicBool::new(false),
        sealed: AtomicBool::new(false),
        gap: AtomicBool::new(false),
        caller_pending: AtomicBool::new(false),
    });
    (
        TranscriptObserver {
            state: Arc::downgrade(&state),
            stop: stop.clone(),
        },
        TranscriptObservation { state },
    )
}

impl TranscriptObserver {
    pub fn ready(&self) {
        if !self.stop.is_cancelled()
            && let Some(state) = self.state.upgrade()
            && !state.sealed.load(Ordering::Acquire)
        {
            state.ready.store(true, Ordering::Release);
        }
    }

    fn active(&self, state: &CaptureState) -> bool {
        !self.stop.is_cancelled()
            && state.ready.load(Ordering::Acquire)
            && !state.sealed.load(Ordering::Acquire)
    }

    fn update(&self, f: impl FnOnce(&mut Collector) -> bool) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        if !self.active(&state) {
            return;
        }
        let Ok(mut capture) = state.capture.try_lock() else {
            state.gap.store(true, Ordering::Release);
            return;
        };
        if self.active(&state)
            && let Some(collector) = capture.as_mut()
            && !f(collector)
        {
            state.gap.store(true, Ordering::Release);
        }
    }

    pub fn observe(&self, role: TranscriptRole, text: &str, update: TranscriptUpdate) {
        self.update(|collector| collector.observe(role, text, update));
    }

    pub fn interrupted(&self) {
        self.update(|collector| {
            collector.interrupted = true;
            collector.end_assistant();
            true
        });
    }

    pub fn turn_complete(&self) {
        self.update(|collector| {
            collector.end_assistant();
            true
        });
    }

    // Provider-owned item correlation stays in the protocol. This is just
    // the coverage projection at snapshot time, including cancellation with
    // an unresolved committed caller item.
    #[cfg(feature = "grok-live-transport")]
    pub(super) fn set_caller_pending(&self, pending: bool) {
        if let Some(state) = self.state.upgrade()
            && self.active(&state)
        {
            state.caller_pending.store(pending, Ordering::Release);
        }
    }

    pub fn gap(&self) {
        if let Some(state) = self.state.upgrade()
            && self.active(&state)
        {
            state.gap.store(true, Ordering::Release);
        }
    }

    pub(super) fn seal(&self) {
        if let Some(state) = self.state.upgrade() {
            state.sealed.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_marks_separate_row_and_byte_limits_and_never_waits_on_writer() {
        let stop = CancellationToken::new();
        let (observer, mut observation) = capture(&stop);
        observer.ready();
        for _ in 0..MAX_ROWS {
            observer.observe(TranscriptRole::Caller, "x", TranscriptUpdate::FinalFragment);
        }
        observer.observe(
            TranscriptRole::Caller,
            "overflow",
            TranscriptUpdate::FinalFragment,
        );
        observer.seal();
        let snapshot = observation.take_snapshot().unwrap();
        assert_eq!(snapshot.turns.len(), MAX_ROWS);
        assert!(snapshot.gap);

        let (observer, mut observation) = capture(&stop);
        observer.ready();
        let text = "é".repeat(MAX_BYTES / 2);
        observer.observe(TranscriptRole::Assistant, &text, TranscriptUpdate::Fragment);
        observer.observe(
            TranscriptRole::Assistant,
            "overflow",
            TranscriptUpdate::FinalFragment,
        );
        observer.seal();
        let snapshot = observation.take_snapshot().unwrap();
        assert_eq!(snapshot.turns[0].text.len(), MAX_BYTES);
        assert!(!snapshot.turns[0].finalized);
        assert!(snapshot.gap);

        let (observer, mut observation) = capture(&stop);
        observer.ready();
        {
            // A concurrently held collector must not stall the provider's
            // media/control loop; dropping observation is explicitly lossy.
            let _held = observation.state.capture.lock().unwrap();
            observer.observe(
                TranscriptRole::Caller,
                "lost",
                TranscriptUpdate::FinalFragment,
            );
        }
        observer.observe(
            TranscriptRole::Assistant,
            "still observing",
            TranscriptUpdate::FinalFragment,
        );
        observer.seal();
        let snapshot = observation.take_snapshot().unwrap();
        assert_eq!(snapshot.turns.len(), 1);
        assert!(snapshot.gap);
    }

    #[test]
    fn shorter_final_snapshots_release_large_partial_allocations() {
        let stop = CancellationToken::new();
        let (observer, mut observation) = capture(&stop);
        observer.ready();
        let partial = "x".repeat(MAX_BYTES / 2);
        for _ in 0..4 {
            observer.observe(
                TranscriptRole::Assistant,
                &partial,
                TranscriptUpdate::Fragment,
            );
            observer.observe(
                TranscriptRole::Assistant,
                "final",
                TranscriptUpdate::FinalSnapshot,
            );
        }
        observer.seal();
        let snapshot = observation.take_snapshot().unwrap();
        assert_eq!(snapshot.turns.len(), 4);
        assert!(
            snapshot
                .turns
                .iter()
                .all(|row| row.text == "final" && row.finalized)
        );
        assert!(!snapshot.gap);
        // The budget must bound retained text allocation, not only its
        // logical length after provider snapshots replace large partials.
        assert!(
            snapshot
                .turns
                .iter()
                .map(|row| row.text.capacity())
                .sum::<usize>()
                <= MAX_BYTES
        );
    }

    #[test]
    fn dropping_host_observation_discards_capture_even_with_stale_provider_handle() {
        let stop = CancellationToken::new();
        let (observer, observation) = capture(&stop);
        observer.ready();
        observer.observe(
            TranscriptRole::Caller,
            "not retained",
            TranscriptUpdate::FinalFragment,
        );
        drop(observation);
        assert!(observer.state.upgrade().is_none());
        observer.observe(
            TranscriptRole::Caller,
            "late",
            TranscriptUpdate::FinalFragment,
        );
        assert!(observer.state.upgrade().is_none());
    }
}
