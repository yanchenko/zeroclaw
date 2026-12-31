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
    viewer: Option<Arc<CancellationToken>>,
    #[cfg(feature = "channel-telegram-account")]
    auto: Option<Arc<AutoSummaryGrant>>,
    call_stop: CancellationToken,
    ready: AtomicBool,
    graceful_end: AtomicBool,
    gap: AtomicBool,
}
impl CaptureKey {
    fn viewer_current(&self) -> bool {
        self.viewer.as_ref().is_some_and(|key| !key.is_cancelled())
    }
    fn capture_current(&self) -> bool {
        self.viewer_current() || {
            #[cfg(feature = "channel-telegram-account")]
            {
                self.auto
                    .as_ref()
                    .is_some_and(|grant| !grant.stop.is_cancelled())
            }
            #[cfg(not(feature = "channel-telegram-account"))]
            {
                false
            }
        }
    }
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

/// Trusted account controller installs one exact, separately consented recap route.
/// The callback checks the protected positive marker, provider selection and
/// live configuration revision without granting access to credentials here.
#[cfg(feature = "channel-telegram-account")]
#[derive(Clone)]
pub struct AutoSummaryRoute {
    pub provider_ref: String,
    pub model: String,
    pub consent_nonce: String,
    pub revision: zeroclaw_config::live::ConfigRevision,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    // The accounted helper pins the exact selected Codex account, if applicable.
    pub codex_account: Option<zeroclaw_providers::auth::ExactCodexAccount>,
}
#[cfg(feature = "channel-telegram-account")]
pub(crate) struct AutoSummaryGrant {
    route: AutoSummaryRoute,
    stop: CancellationToken,
}
#[cfg(feature = "channel-telegram-account")]
impl AutoSummaryGrant {
    pub(crate) fn current(&self) -> bool {
        !self.stop.is_cancelled() && (self.route.current)() && !self.stop.is_cancelled()
    }
}

/// Move-only completion, independent of the viewer's mutable latest call.
#[cfg(feature = "channel-telegram-account")]
pub struct AutoSummaryClaim {
    snapshot: VoiceTranscriptSnapshot,
    grant: Arc<AutoSummaryGrant>,
    cancel: CancellationToken,
    deadline: Instant,
    done: Arc<AtomicBool>,
}
#[cfg(feature = "channel-telegram-account")]
impl AutoSummaryClaim {
    pub fn snapshot(&self) -> &VoiceTranscriptSnapshot {
        &self.snapshot
    }
    pub fn route(&self) -> &AutoSummaryRoute {
        &self.grant.route
    }
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    pub fn current(&self) -> bool {
        !self.cancel.is_cancelled() && Instant::now() < self.deadline && self.grant.current()
    }
    pub(crate) fn grant(&self) -> Arc<AutoSummaryGrant> {
        self.grant.clone()
    }
}
#[cfg(feature = "channel-telegram-account")]
impl Drop for AutoSummaryClaim {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.done.store(true, Ordering::Release);
    }
}
#[cfg(feature = "channel-telegram-account")]
struct PendingAutoSummary {
    call: crate::telegram_owner_gate::CallToken,
    key: Arc<CaptureKey>,
    terminal: bool,
    sealed: Option<(Instant, VoiceTranscriptSnapshot)>,
}

#[derive(Default)]
struct SlotState {
    enabled: Option<Arc<CancellationToken>>,
    active: Option<ActiveCapture>,
    last: Option<RetainedTranscript>,
    #[cfg(feature = "channel-telegram-account")]
    auto: Option<Arc<AutoSummaryGrant>>,
    #[cfg(feature = "channel-telegram-account")]
    pending_auto: Option<PendingAutoSummary>,
}

/// The existing exact native actor owns this slot and all opt-in transitions.
/// No global registry; no storage or provider requests.
pub(crate) struct TranscriptSlot {
    stop: CancellationToken,
    state: Mutex<SlotState>,
    #[cfg(feature = "channel-telegram-account")]
    recap_tx: tokio::sync::mpsc::Sender<AutoSummaryClaim>,
    #[cfg(feature = "channel-telegram-account")]
    recap_rx: Mutex<Option<tokio::sync::mpsc::Receiver<AutoSummaryClaim>>>,
}

impl TranscriptSlot {
    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn new(stop: CancellationToken) -> Arc<Self> {
        #[cfg(feature = "channel-telegram-account")]
        let (recap_tx, recap_rx) = tokio::sync::mpsc::channel(2);
        Arc::new(Self {
            stop,
            state: Mutex::new(SlotState::default()),
            #[cfg(feature = "channel-telegram-account")]
            recap_tx,
            #[cfg(feature = "channel-telegram-account")]
            recap_rx: Mutex::new(Some(recap_rx)),
        })
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn set_enabled(&self, enabled: bool) {
        if enabled {
            self.enable_request(CancellationToken::new());
        } else if let Ok(mut state) = self.state.lock() {
            if let Some(viewer) = state.enabled.take() {
                viewer.cancel();
            }
            state.last = None;
            if state
                .active
                .as_ref()
                .is_some_and(|capture| !capture.key.capture_current())
            {
                state.active = None;
            }
        }
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn clear_all(&self) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(viewer) = state.enabled.take() {
                viewer.cancel();
            }
            if let Some(auto) = state.auto.take() {
                auto.stop.cancel();
            }
            *state = SlotState::default();
        }
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn set_auto_summary(
        &self,
        route: Option<AutoSummaryRoute>,
        request: CancellationToken,
    ) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if let Some(route) = route.as_ref() {
            if self.stop.is_cancelled() || request.is_cancelled() || !(route.current)() {
                return false;
            }
            if state.auto.as_ref().is_some_and(|old| {
                !old.stop.is_cancelled()
                    && old.route.provider_ref == route.provider_ref
                    && old.route.model == route.model
                    && old.route.consent_nonce == route.consent_nonce
                    && old.route.revision == route.revision
                    && old.route.codex_account == route.codex_account
            }) {
                return true;
            }
        }
        if let Some(old) = state.auto.take() {
            old.stop.cancel();
        }
        state.pending_auto = None;
        if state
            .active
            .as_ref()
            .is_some_and(|capture| !capture.key.capture_current())
        {
            state.active = None;
        }
        state.auto = route.map(|route| {
            Arc::new(AutoSummaryGrant {
                route,
                stop: request.child_token(),
            })
        });
        true
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn auto_summary_current(&self, grant: &Arc<AutoSummaryGrant>) -> bool {
        grant.current()
            && self.state.lock().is_ok_and(|state| {
                state
                    .auto
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, grant))
            })
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn take_auto_summary_receiver(
        &self,
    ) -> Option<tokio::sync::mpsc::Receiver<AutoSummaryClaim>> {
        self.recap_rx.lock().ok()?.take()
    }

    /// True only after the specific provider's acknowledged intentional end,
    /// not merely after a media stop, driver error or cancellation.
    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn provider_ended(&self, call: crate::telegram_owner_gate::CallToken) -> bool {
        self.state.lock().is_ok_and(|state| {
            state.pending_auto.as_ref().is_some_and(|pending| {
                pending.call == call
                    && pending.key.graceful_end.load(Ordering::Acquire)
                    && pending
                        .key
                        .auto
                        .as_ref()
                        .is_some_and(|grant| grant.current())
            })
        })
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn confirm_terminal(&self, call: crate::telegram_owner_gate::CallToken) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(pending) = state.pending_auto.as_mut().filter(|p| p.call == call) {
                pending.terminal = true;
                self.dispatch_auto(&mut state);
            }
        }
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn abort_auto_summary(&self, call: crate::telegram_owner_gate::CallToken) {
        if let Ok(mut state) = self.state.lock()
            && state.pending_auto.as_ref().is_some_and(|p| p.call == call)
        {
            state.pending_auto = None;
        }
    }

    #[cfg(feature = "channel-telegram-account")]
    fn dispatch_auto(&self, state: &mut SlotState) {
        if !state
            .pending_auto
            .as_ref()
            .is_some_and(|p| p.terminal && p.sealed.is_some())
        {
            return;
        }
        let Some(mut pending) = state.pending_auto.take() else {
            return;
        };
        let Some((ended, snapshot)) = pending.sealed.take() else {
            return;
        };
        let Some(grant) = pending
            .key
            .auto
            .as_ref()
            .filter(|grant| {
                grant.current()
                    && state
                        .auto
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, grant))
            })
            .cloned()
        else {
            return;
        };
        if snapshot.turns.is_empty() || ended.elapsed() >= RETENTION {
            return;
        }
        let done = Arc::new(AtomicBool::new(false));
        if let Some(last) = state
            .last
            .as_mut()
            .filter(|last| last.snapshot.call_id == snapshot.call_id)
        {
            if last.summary.is_some() {
                return;
            }
            last.summary = Some(SummaryState {
                provider_ref: grant.route.provider_ref.clone(),
                model: grant.route.model.clone(),
                done: done.clone(),
                result: None,
            });
        }
        // A saturated or closed consumer drops the move-only snapshot. No
        // retry, provider call or raw content is logged on the native path.
        let cancel = grant.stop.child_token();
        if self
            .recap_tx
            .try_send(AutoSummaryClaim {
                snapshot,
                grant,
                cancel,
                deadline: ended + RETENTION,
                done,
            })
            .is_err()
        {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note),
                "Automatic call recap unavailable"
            );
        }
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn complete_auto_summary(&self, claim: &AutoSummaryClaim, text: String) {
        if !claim.current() {
            return;
        }
        if let Ok(mut state) = self.state.lock()
            && let Some(last) = state
                .last
                .as_mut()
                .filter(|last| last.snapshot.call_id == claim.snapshot.call_id)
            && let Some(attempt) = last
                .summary
                .as_mut()
                .filter(|attempt| Arc::ptr_eq(&attempt.done, &claim.done))
        {
            attempt.result = Some(text);
        }
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn enable_request(&self, request: CancellationToken) {
        if let Ok(mut state) = self.state.lock() {
            if self.stop.is_cancelled() || request.is_cancelled() {
                return;
            }
            if state.enabled.as_ref().is_none_or(|key| key.is_cancelled()) {
                if let Some(old) = state.enabled.take() {
                    old.cancel();
                }
                state.last = None;
                if state
                    .active
                    .as_ref()
                    .is_some_and(|capture| !capture.key.capture_current())
                {
                    state.active = None;
                }
                state.enabled = Some(Arc::new(request));
            }
        }
    }

    #[cfg(any(test, feature = "channel-telegram-account"))]
    pub(crate) fn prune_expired(&self) {
        if let Ok(mut state) = self.state.lock() {
            if self.stop.is_cancelled() {
                #[cfg(feature = "channel-telegram-account")]
                if let Some(auto) = state.auto.take() {
                    auto.stop.cancel();
                }
                *state = SlotState::default();
                return;
            }
            if state.enabled.as_ref().is_some_and(|key| key.is_cancelled()) {
                state.enabled = None;
                state.last = None;
            }
            if state
                .last
                .as_ref()
                .is_some_and(|last| last.ended.elapsed() >= RETENTION)
            {
                state.last = None;
            }
            #[cfg(feature = "channel-telegram-account")]
            if state.pending_auto.as_ref().is_some_and(|p| {
                p.key.auto.as_ref().is_none_or(|g| g.stop.is_cancelled())
                    || p.sealed
                        .as_ref()
                        .is_some_and(|(ended, _)| ended.elapsed() >= RETENTION)
                    || (p.key.call_stop.is_cancelled()
                        && p.sealed.is_none()
                        && state
                            .active
                            .as_ref()
                            .is_none_or(|a| !Arc::ptr_eq(&a.key, &p.key)))
            }) {
                state.pending_auto = None;
            }
            if state
                .active
                .as_ref()
                .is_some_and(|capture| !capture.key.capture_current())
            {
                state.active = None;
            }
        }
    }

    /// Issued only after the actor checks the current enrolled Voice grant
    /// and the exact native call. Does not allocate or start provider work.
    #[cfg(test)]
    pub(crate) fn permit(
        self: &Arc<Self>,
        call_stop: CancellationToken,
    ) -> Option<TranscriptPermit> {
        if self.stop.is_cancelled() || call_stop.is_cancelled() {
            return None;
        }
        let viewer = self.state.lock().ok()?.enabled.clone()?;
        if viewer.is_cancelled() {
            return None;
        }
        Some(TranscriptPermit {
            slot: self.clone(),
            key: Arc::new(CaptureKey {
                viewer: Some(viewer),
                #[cfg(feature = "channel-telegram-account")]
                auto: None,
                call_stop,
                ready: AtomicBool::new(false),
                graceful_end: AtomicBool::new(false),
                gap: AtomicBool::new(false),
            }),
        })
    }

    #[cfg(feature = "channel-telegram-account")]
    pub(crate) fn permit_for_call(
        self: &Arc<Self>,
        call_stop: CancellationToken,
        call: crate::telegram_owner_gate::CallToken,
        viewer_allowed: bool,
        auto_allowed: bool,
    ) -> Option<TranscriptPermit> {
        self.prune_expired();
        if self.stop.is_cancelled() || call_stop.is_cancelled() {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        if state.active.is_some() {
            return None;
        }
        let viewer = if viewer_allowed {
            state
                .enabled
                .as_ref()
                .filter(|key| !key.is_cancelled())
                .cloned()
        } else {
            None
        };
        let auto = if auto_allowed && state.pending_auto.is_none() {
            state.auto.as_ref().filter(|grant| grant.current()).cloned()
        } else {
            None
        };
        if viewer.is_none() && auto.is_none() {
            return None;
        }
        let key = Arc::new(CaptureKey {
            viewer,
            auto,
            call_stop,
            ready: AtomicBool::new(false),
            graceful_end: AtomicBool::new(false),
            gap: AtomicBool::new(false),
        });
        if key.auto.is_some() {
            state.pending_auto = Some(PendingAutoSummary {
                call,
                key: key.clone(),
                terminal: false,
                sealed: None,
            });
        }
        Some(TranscriptPermit {
            slot: self.clone(),
            key,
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
        #[cfg(feature = "channel-telegram-account")]
        if state
            .pending_auto
            .as_ref()
            .and_then(|p| p.sealed.as_ref())
            .is_some_and(|(_, snapshot)| snapshot.call_id == call_id)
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
                && self.key.capture_current()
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

    /// Provider-specific typed, acknowledged intentional close. A generic
    /// stream exit never sets this bit; native still requires a real terminal.
    pub(crate) fn mark_graceful_end(&self) {
        if self.key.ready.load(Ordering::Acquire)
            && self.key.capture_current()
            && !self.key.call_stop.is_cancelled()
        {
            self.key.graceful_end.store(true, Ordering::Release);
        }
    }

    #[cfg(test)]
    pub(crate) fn graceful_end_observed(&self) -> bool {
        self.key.graceful_end.load(Ordering::Acquire)
    }

    pub(crate) fn ready(&self) {
        if !self.key.call_stop.is_cancelled() && self.key.capture_current() {
            self.key.ready.store(true, Ordering::Release);
        }
    }

    pub(crate) fn mark_gap(&self) {
        if !self.key.call_stop.is_cancelled() && self.key.capture_current() {
            self.key.gap.store(true, Ordering::Release);
        }
    }

    fn with_active(&self, observe: impl FnOnce(&mut ActiveCapture)) {
        if !self.key.ready.load(Ordering::Acquire)
            || self.slot.stop.is_cancelled()
            || self.key.call_stop.is_cancelled()
            || !self.key.capture_current()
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
            && self.key.capture_current()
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
            && self.key.capture_current()
        {
            let ended = Instant::now();
            let snapshot = active.finish();
            if self.key.viewer_current()
                && state
                    .enabled
                    .as_ref()
                    .zip(self.key.viewer.as_ref())
                    .is_some_and(|(current, captured)| Arc::ptr_eq(current, captured))
            {
                state.last = Some(RetainedTranscript {
                    ended,
                    snapshot: snapshot.clone(),
                    cancel: self.slot.stop.child_token(),
                    summary: None,
                });
            }
            #[cfg(feature = "channel-telegram-account")]
            if let Some(pending) = state
                .pending_auto
                .as_mut()
                .filter(|pending| Arc::ptr_eq(&pending.key, &self.key))
            {
                pending.sealed = Some((ended, snapshot));
                self.slot.dispatch_auto(&mut state);
            }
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
