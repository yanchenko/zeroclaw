//! Bounded, owner-local voice transcript observation. This is not model
//! context, an audit log, or proof that generated speech was heard.

use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const MAX_BYTES: usize = 64 * 1024;
const MAX_ROWS: usize = 256;
const RETENTION: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRole {
    Caller,
    Assistant,
}

#[derive(Clone, Copy)]
pub enum TranscriptUpdate {
    Fragment,
    FinalFragment,
    FinalSnapshot,
}

#[derive(Clone, serde::Serialize)]
pub struct TranscriptTurn {
    pub role: TranscriptRole,
    pub text: String,
    pub finalized: bool,
    sequence: usize,
}

/// A bounded capture, in provider observation order, not a proof of audio
/// delivery. Missing roles, partial turns, interruption and loss are explicit.
#[derive(Clone, serde::Serialize)]
pub struct VoiceTranscriptSnapshot {
    pub call_id: String,
    pub turns: Vec<TranscriptTurn>,
    pub gap: bool,
    pub interrupted: bool,
    pub missing_caller: bool,
    pub missing_assistant: bool,
    /// Provider observations are not proof of a complete conversation.
    pub coverage_unknown: bool,
    pub summary_attempt: Option<VoiceSummaryAttempt>,
}

#[derive(Clone, serde::Serialize)]
pub struct VoiceSummaryAttempt {
    pub provider_ref: String,
    pub model: String,
    pub in_flight: bool,
    pub result: Option<String>,
}

#[derive(Clone, Default, serde::Serialize)]
pub struct VoiceTranscriptCaptureStatus {
    pub enabled: bool,
    pub last_call_id: Option<String>,
}

#[derive(serde::Serialize)]
pub struct VoiceTranscriptStatus {
    pub enabled: bool,
    pub last: Option<VoiceTranscriptSnapshot>,
    pub expires_in_secs: u64,
}

struct CaptureKey {
    enabled: Arc<CancellationToken>,
    call_stop: CancellationToken,
    ready: AtomicBool,
    gap: AtomicBool,
}

struct ActiveCapture {
    key: Arc<CaptureKey>,
    call_id: String,
    turns: Vec<TranscriptTurn>,
    pending: [Option<TranscriptTurn>; 2],
    bytes: usize,
    next: usize,
    seen_finals: HashSet<(TranscriptRole, String)>,
    interrupted: bool,
}

impl ActiveCapture {
    fn observe(&mut self, role: TranscriptRole, text: &str, update: TranscriptUpdate) {
        let index = usize::from(role == TranscriptRole::Assistant);
        if text.is_empty() && self.pending[index].is_none() {
            return;
        }
        if self.pending[index].is_none() {
            if self.turns.len() + self.pending.iter().flatten().count() >= MAX_ROWS {
                self.key.gap.store(true, Ordering::Release);
                return;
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
            return;
        };
        let replace = matches!(update, TranscriptUpdate::FinalSnapshot);
        let old_bytes = if replace { pending.text.len() } else { 0 };
        let remaining = MAX_BYTES - (self.bytes - old_bytes);
        if text.len() > remaining {
            self.key.gap.store(true, Ordering::Release);
            return;
        }
        if replace {
            if text.is_empty() {
                // A missing final does not turn an observed fragment into
                // a complete utterance or erase it.
                self.key.gap.store(true, Ordering::Release);
                return;
            }
            pending.text.clear();
        }
        pending.text.push_str(text);
        self.bytes = self.bytes - old_bytes + text.len();
        if matches!(
            update,
            TranscriptUpdate::FinalFragment | TranscriptUpdate::FinalSnapshot
        ) && let Some(mut completed) = self.pending[index].take()
        {
            completed.finalized = true;
            self.turns.push(completed);
        }
    }

    fn end_assistant(&mut self) {
        if let Some(turn) = self.pending[1].take()
            && !turn.text.is_empty()
        {
            self.turns.push(turn);
        }
    }

    fn interrupted(&mut self) {
        self.interrupted = true;
        self.end_assistant();
    }

    fn finish(mut self) -> VoiceTranscriptSnapshot {
        self.turns.extend(
            self.pending
                .into_iter()
                .flatten()
                .filter(|turn| !turn.text.is_empty()),
        );
        self.turns.sort_by_key(|turn| turn.sequence);
        let missing_caller = !self
            .turns
            .iter()
            .any(|turn| turn.role == TranscriptRole::Caller);
        let missing_assistant = !self
            .turns
            .iter()
            .any(|turn| turn.role == TranscriptRole::Assistant);
        VoiceTranscriptSnapshot {
            call_id: self.call_id,
            turns: self.turns,
            gap: self.key.gap.load(Ordering::Acquire),
            interrupted: self.interrupted,
            missing_caller,
            missing_assistant,
            coverage_unknown: true,
            summary_attempt: None,
        }
    }
}

struct SummaryState {
    provider_ref: String,
    model: String,
    done: Arc<AtomicBool>,
    result: Option<String>,
}

struct RetainedTranscript {
    ended: Instant,
    snapshot: VoiceTranscriptSnapshot,
    cancel: CancellationToken,
    summary: Option<SummaryState>,
}

impl Drop for RetainedTranscript {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// One exact attempt on one sealed snapshot, never a new chat turn.
pub struct VoiceSummaryClaim {
    snapshot: VoiceTranscriptSnapshot,
    cancellation: CancellationToken,
    deadline: Instant,
    done: Arc<AtomicBool>,
}

impl VoiceSummaryClaim {
    pub fn snapshot(&self) -> &VoiceTranscriptSnapshot {
        &self.snapshot
    }
    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}
impl Drop for VoiceSummaryClaim {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct SlotState {
    enabled: Option<Arc<CancellationToken>>,
    active: Option<ActiveCapture>,
    last: Option<RetainedTranscript>,
}

/// The existing exact native actor owns this slot and all opt-in transitions.
/// No global registry; no storage or provider requests.
pub(crate) struct TranscriptSlot {
    stop: CancellationToken,
    state: Mutex<SlotState>,
}

impl TranscriptSlot {
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn new(stop: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            stop,
            state: Mutex::new(SlotState::default()),
        })
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn set_enabled(&self, enabled: bool) {
        if enabled {
            self.enable_request(CancellationToken::new());
        } else if let Ok(mut state) = self.state.lock() {
            *state = SlotState::default();
        }
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn enable_request(&self, request: CancellationToken) {
        if let Ok(mut state) = self.state.lock() {
            if self.stop.is_cancelled() || request.is_cancelled() {
                return;
            }
            if state.enabled.as_ref().is_none_or(|key| key.is_cancelled()) {
                *state = SlotState::default();
                state.enabled = Some(Arc::new(request));
            }
        }
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn prune_expired(&self) {
        if let Ok(mut state) = self.state.lock() {
            if self.stop.is_cancelled()
                || state.enabled.as_ref().is_some_and(|key| key.is_cancelled())
            {
                *state = SlotState::default();
            } else if state
                .last
                .as_ref()
                .is_some_and(|last| last.ended.elapsed() >= RETENTION)
            {
                state.last = None;
            }
        }
    }

    /// Issued only after the actor checks the current enrolled Voice grant
    /// and the exact native call. Does not allocate or start provider work.
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn permit(
        self: &Arc<Self>,
        call_stop: CancellationToken,
    ) -> Option<TranscriptPermit> {
        if self.stop.is_cancelled() || call_stop.is_cancelled() {
            return None;
        }
        let enabled = self.state.lock().ok()?.enabled.clone()?;
        if enabled.is_cancelled() {
            return None;
        }
        Some(TranscriptPermit {
            slot: self.clone(),
            key: Arc::new(CaptureKey {
                enabled,
                call_stop,
                ready: AtomicBool::new(false),
                gap: AtomicBool::new(false),
            }),
        })
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn status(&self) -> VoiceTranscriptStatus {
        self.prune_expired();
        let mut status = VoiceTranscriptStatus {
            enabled: false,
            last: None,
            expires_in_secs: 0,
        };
        if !self.stop.is_cancelled()
            && let Ok(state) = self.state.lock()
            && state
                .enabled
                .as_ref()
                .is_some_and(|key| !key.is_cancelled())
        {
            status.enabled = true;
            if let Some(last) = &state.last {
                let remaining = RETENTION.saturating_sub(last.ended.elapsed()).as_secs();
                if remaining > 0 {
                    let mut snapshot = last.snapshot.clone();
                    snapshot.summary_attempt =
                        last.summary.as_ref().map(|attempt| VoiceSummaryAttempt {
                            provider_ref: attempt.provider_ref.clone(),
                            model: attempt.model.clone(),
                            in_flight: !attempt.done.load(Ordering::Acquire),
                            result: attempt.result.clone(),
                        });
                    status.last = Some(snapshot);
                    status.expires_in_secs = remaining;
                }
            }
        }
        status
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn claim_summary(
        &self,
        call_id: &str,
        provider_ref: String,
        model: String,
    ) -> Option<VoiceSummaryClaim> {
        if provider_ref.trim().is_empty()
            || provider_ref.len() > 256
            || model.trim().is_empty()
            || model.len() > 256
        {
            return None;
        }
        self.prune_expired();
        let mut state = self.state.lock().ok()?;
        if self.stop.is_cancelled()
            || !state
                .enabled
                .as_ref()
                .is_some_and(|key| !key.is_cancelled())
        {
            return None;
        }
        let last = state.last.as_mut()?;
        if last.snapshot.call_id != call_id
            || last.summary.is_some()
            || last.cancel.is_cancelled()
            || last.ended.elapsed() >= RETENTION
            || last.snapshot.turns.is_empty()
        {
            return None;
        }
        let done = Arc::new(AtomicBool::new(false));
        last.summary = Some(SummaryState {
            provider_ref,
            model,
            done: done.clone(),
            result: None,
        });
        Some(VoiceSummaryClaim {
            snapshot: last.snapshot.clone(),
            cancellation: last.cancel.clone(),
            deadline: last.ended + RETENTION,
            done,
        })
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn complete_summary(&self, claim: VoiceSummaryClaim, text: String) -> bool {
        if text.is_empty() || text.len() > 8192 || claim.cancellation.is_cancelled() {
            return false;
        }
        self.prune_expired();
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if self.stop.is_cancelled()
            || !state
                .enabled
                .as_ref()
                .is_some_and(|key| !key.is_cancelled())
        {
            return false;
        }
        if let Some(last) = state.last.as_mut()
            && last.snapshot.call_id == claim.snapshot.call_id
            && !claim.cancellation.is_cancelled()
            && last.ended.elapsed() < RETENTION
            && let Some(attempt) = last.summary.as_mut()
            && Arc::ptr_eq(&attempt.done, &claim.done)
            && attempt.result.is_none()
        {
            attempt.result = Some(text);
            return true;
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn last(&self) -> Option<VoiceTranscriptSnapshot> {
        self.status().last
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn capture_status(&self) -> VoiceTranscriptCaptureStatus {
        self.prune_expired();
        if !self.stop.is_cancelled()
            && let Ok(state) = self.state.lock()
            && state
                .enabled
                .as_ref()
                .is_some_and(|key| !key.is_cancelled())
        {
            return VoiceTranscriptCaptureStatus {
                enabled: true,
                last_call_id: state.last.as_ref().and_then(|last| {
                    (RETENTION.saturating_sub(last.ended.elapsed()).as_secs() > 0)
                        .then(|| last.snapshot.call_id.clone())
                }),
            };
        }
        VoiceTranscriptCaptureStatus::default()
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn is_enabled(&self) -> bool {
        !self.stop.is_cancelled()
            && self.state.lock().is_ok_and(|state| {
                state
                    .enabled
                    .as_ref()
                    .is_some_and(|key| !key.is_cancelled())
            })
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn still_current(&self, call_id: &str) -> bool {
        !self.stop.is_cancelled()
            && self.state.lock().is_ok_and(|state| {
                state
                    .enabled
                    .as_ref()
                    .is_some_and(|key| !key.is_cancelled())
                    && state.last.as_ref().is_some_and(|last| {
                        last.ended.elapsed() < RETENTION && last.snapshot.call_id == call_id
                    })
            })
    }
}

/// Opaque optional observation capability for one actual admitted call.
/// The clone held by a provider cannot enable capture or select another call.
#[derive(Clone)]
pub struct TranscriptPermit {
    slot: Arc<TranscriptSlot>,
    key: Arc<CaptureKey>,
}

impl TranscriptPermit {
    pub(crate) fn begin(&self, call_id: &str) {
        if let Ok(mut state) = self.slot.state.lock() {
            if state
                .last
                .as_ref()
                .is_some_and(|last| last.ended.elapsed() >= RETENTION)
            {
                state.last = None;
            }
            if !self.slot.stop.is_cancelled()
                && !self.key.call_stop.is_cancelled()
                && !self.key.enabled.is_cancelled()
                && state
                    .enabled
                    .as_ref()
                    .is_some_and(|enabled| Arc::ptr_eq(enabled, &self.key.enabled))
                && state.active.is_none()
            {
                state.active = Some(ActiveCapture {
                    key: self.key.clone(),
                    call_id: call_id.to_owned(),
                    turns: Vec::new(),
                    pending: [None, None],
                    bytes: 0,
                    next: 0,
                    seen_finals: HashSet::new(),
                    interrupted: false,
                });
            }
        }
    }

    pub(crate) fn ready(&self) {
        if !self.key.call_stop.is_cancelled() && !self.key.enabled.is_cancelled() {
            self.key.ready.store(true, Ordering::Release);
        }
    }

    pub(crate) fn mark_gap(&self) {
        if !self.key.call_stop.is_cancelled() && !self.key.enabled.is_cancelled() {
            self.key.gap.store(true, Ordering::Release);
        }
    }

    fn with_active(&self, observe: impl FnOnce(&mut ActiveCapture)) {
        if !self.key.ready.load(Ordering::Acquire)
            || self.slot.stop.is_cancelled()
            || self.key.call_stop.is_cancelled()
            || self.key.enabled.is_cancelled()
        {
            return;
        }
        // Optional transcript capture never waits for a UI read or other
        // capture operation, and must not stop PCM/control delivery.
        let Ok(mut state) = self.slot.state.try_lock() else {
            self.mark_gap();
            return;
        };
        if !self.key.call_stop.is_cancelled()
            && !self.key.enabled.is_cancelled()
            && let Some(active) = state
                .active
                .as_mut()
                .filter(|active| Arc::ptr_eq(&active.key, &self.key))
        {
            observe(active);
        }
    }

    pub fn observe(&self, role: TranscriptRole, text: &str, update: TranscriptUpdate) {
        self.with_active(|active| active.observe(role, text, update));
    }

    /// Provider-correlated complete transcript; duplicates are not another
    /// observed utterance. IDs never leave the collector.
    pub fn observe_final(&self, role: TranscriptRole, id: &str, text: &str) {
        self.observe_final_with_policy(role, id, text, false);
    }

    /// Frameless GPT deltas carry item IDs, while turn.done carries a turn
    /// ID; the protocol does not correlate them. A delayed final from the
    /// previous utterance must never replace a newer pending fragment.
    pub fn observe_final_extending_prefix(&self, role: TranscriptRole, id: &str, text: &str) {
        self.observe_final_with_policy(role, id, text, true);
    }

    fn observe_final_with_policy(
        &self,
        role: TranscriptRole,
        id: &str,
        text: &str,
        require_prefix: bool,
    ) {
        self.with_active(|active| {
            if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
                active.key.gap.store(true, Ordering::Release);
                return;
            }
            let key = (role, id.to_owned());
            if active.seen_finals.contains(&key) {
                return;
            }
            if active.seen_finals.len() >= MAX_ROWS {
                active.key.gap.store(true, Ordering::Release);
                return;
            }
            active.seen_finals.insert(key);
            if require_prefix
                && active.pending[usize::from(role == TranscriptRole::Assistant)]
                    .as_ref()
                    .is_some_and(|pending| !text.starts_with(&pending.text))
            {
                active.key.gap.store(true, Ordering::Release);
                return;
            }
            active.observe(role, text, TranscriptUpdate::FinalSnapshot);
        });
    }

    pub(crate) fn interrupted(&self) {
        self.with_active(ActiveCapture::interrupted);
    }

    pub(crate) fn end_assistant(&self) {
        self.with_active(ActiveCapture::end_assistant);
    }

    /// Seal exactly this call. A retired permit cannot replace a successor's
    /// transcript or revive one cleared by the account actor.
    pub(crate) fn finish(&self) {
        if let Ok(mut state) = self.slot.state.lock()
            && state
                .active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(&active.key, &self.key))
            && let Some(active) = state.active.take()
            && self.key.ready.load(Ordering::Acquire)
            && !self.slot.stop.is_cancelled()
            && !self.key.enabled.is_cancelled()
        {
            state.last = Some(RetainedTranscript {
                ended: Instant::now(),
                snapshot: active.finish(),
                cancel: self.slot.stop.child_token(),
                summary: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_attempt_is_once_per_retained_call_and_cancels_on_replacement() {
        let slot = TranscriptSlot::new(CancellationToken::new());
        slot.set_enabled(true);
        let first = slot.permit(CancellationToken::new()).unwrap();
        first.begin("first");
        first.ready();
        first.observe(
            TranscriptRole::Caller,
            "hello",
            TranscriptUpdate::FinalSnapshot,
        );
        first.finish();
        assert!(
            slot.claim_summary("first", "x".repeat(257), "fixture".into())
                .is_none()
        );
        assert!(
            slot.claim_summary("first", "custom.summary".into(), String::new())
                .is_none()
        );
        let claim = slot
            .claim_summary("first", "custom.summary".into(), "fixture".into())
            .unwrap();
        assert!(
            slot.claim_summary("first", "custom.summary".into(), "fixture".into())
                .is_none()
        );
        assert!(slot.last().unwrap().summary_attempt.unwrap().in_flight);
        let cancel = claim.cancellation();
        assert!(slot.complete_summary(claim, "short summary".into()));
        assert_eq!(
            slot.last()
                .unwrap()
                .summary_attempt
                .unwrap()
                .result
                .as_deref(),
            Some("short summary")
        );
        let second = slot.permit(CancellationToken::new()).unwrap();
        second.begin("second");
        second.ready();
        second.observe(
            TranscriptRole::Caller,
            "another call",
            TranscriptUpdate::FinalSnapshot,
        );
        second.finish();
        assert!(cancel.is_cancelled());
        let claim = slot
            .claim_summary("second", "custom.summary".into(), "fixture".into())
            .unwrap();
        let cancel = claim.cancellation();
        slot.set_enabled(false);
        assert!(cancel.is_cancelled());
        assert!(!slot.complete_summary(claim, "stale".into()));
        assert!(slot.last().is_none());
    }

    #[test]
    fn one_current_call_retains_observed_roles_and_retires_stale_authority() {
        let stop = CancellationToken::new();
        let slot = TranscriptSlot::new(stop.clone());
        assert!(slot.permit(CancellationToken::new()).is_none());
        slot.set_enabled(true);
        let first = slot.permit(CancellationToken::new()).unwrap();
        first.begin("call-a");
        first.observe(
            TranscriptRole::Caller,
            "before ready",
            TranscriptUpdate::Fragment,
        );
        first.ready();
        first.observe(TranscriptRole::Caller, "hello ", TranscriptUpdate::Fragment);
        first.observe(
            TranscriptRole::Assistant,
            "generated ",
            TranscriptUpdate::Fragment,
        );
        first.observe(
            TranscriptRole::Caller,
            "hello there",
            TranscriptUpdate::FinalSnapshot,
        );
        first.observe(
            TranscriptRole::Assistant,
            "answer",
            TranscriptUpdate::FinalFragment,
        );
        assert!(slot.last().is_none());
        first.finish();
        let snapshot = slot.last().unwrap();
        assert_eq!(snapshot.call_id, "call-a");
        assert_eq!(snapshot.turns.len(), 2);
        assert_eq!(snapshot.turns[0].role, TranscriptRole::Caller);
        assert_eq!(snapshot.turns[0].text, "hello there");
        assert!(snapshot.turns[0].finalized);
        assert_eq!(snapshot.turns[1].text, "generated answer");
        assert!(snapshot.turns[1].finalized);
        assert!(!snapshot.missing_caller);
        assert!(!snapshot.missing_assistant);
        assert!(snapshot.coverage_unknown);
        first.finish();
        assert_eq!(slot.last().unwrap().turns.len(), 2);

        let second = slot.permit(CancellationToken::new()).unwrap();
        second.begin("call-b");
        second.ready();
        second.observe(
            TranscriptRole::Caller,
            "partial",
            TranscriptUpdate::Fragment,
        );
        slot.set_enabled(false);
        slot.set_enabled(true);
        second.finish();
        assert!(slot.last().is_none());
        let third = slot.permit(CancellationToken::new()).unwrap();
        third.begin("call-c");
        third.ready();
        third.observe(
            TranscriptRole::Assistant,
            "final",
            TranscriptUpdate::FinalSnapshot,
        );
        second.finish();
        third.finish();
        let snapshot = slot.last().unwrap();
        assert_eq!(snapshot.call_id, "call-c");
        assert!(snapshot.missing_caller);
        stop.cancel();
        assert!(slot.last().is_none());
    }

    #[test]
    fn optional_capture_overflow_or_unfinished_turn_is_explicit_not_terminal() {
        let stop = CancellationToken::new();
        let slot = TranscriptSlot::new(stop.clone());
        slot.set_enabled(true);
        let permit = slot.permit(CancellationToken::new()).unwrap();
        permit.begin("bounded");
        permit.ready();
        permit.observe(
            TranscriptRole::Caller,
            "partial utterance",
            TranscriptUpdate::Fragment,
        );
        permit.observe(
            TranscriptRole::Assistant,
            &"é".repeat(MAX_BYTES),
            TranscriptUpdate::FinalSnapshot,
        );
        permit.finish();
        let snapshot = slot.last().unwrap();
        assert!(snapshot.gap);
        assert_eq!(snapshot.turns.len(), 1);
        assert!(!snapshot.turns[0].finalized);
        assert!(snapshot.missing_assistant);
        assert!(!stop.is_cancelled());
    }
}
