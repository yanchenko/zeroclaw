//! Internal synthetic owner gate. The future account worker owns verified
//! authority and receive captures; the existing dispatcher owns agent turns.
//! No native ABI, registration, network, or runtime dispatch is enabled here.

use tokio_util::sync::CancellationToken;

const INT53_MAX: u64 = (1 << 53) - 1;
pub(crate) const MAX_EVENT_AGE_SECS: u64 = 30;
pub(crate) const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Enrollment {
    pub account_generation: u64,
    pub self_id: u64,
    pub owner_id: u64,
    pub owner_chat_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Authority {
    worker: u128,
    auth_epoch: u64,
    revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ReceiptKey {
    account_generation: u64,
    chat_id: u64,
    message_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Denied {
    InvalidEnrollment,
    Closed,
    NotReady,
    StaleAuthority,
    WrongPeer,
    MissingConsent,
    NotPrivateOrdinaryMessage,
    InvalidMessage,
    DuplicateOrPreviouslyAdmitted,
    StoreUnknown,
    CallAlreadyActive,
    OutboundApprovalRequired,
    CounterExhausted,
}

/// Return true only after confirmed durable UNIQUE insertion/commit.
/// An ambiguous result must never authorize dispatch or a blind retry.
pub(crate) trait ReceiptStore {
    type Error;
    fn insert_if_absent(&mut self, key: ReceiptKey) -> Result<bool, Self::Error>;
}

/// Trusted synthetic metadata, not a parser of untrusted TDLib JSON.
/// A future worker must verify pinned-schema fields before extracting text.
pub(crate) struct MessageMeta {
    pub chat_id: u64,
    pub sender_id: u64,
    pub message_id: u64,
    pub sent_at_secs: u64,
    pub ordinary_private_human: bool,
    pub safe_unforwarded_non_ephemeral: bool,
}

/// Move-only admission; dropping it does not remove the durable receipt.
pub(crate) struct AdmittedText {
    key: ReceiptKey,
    authority: Authority,
    text: String,
}

impl AdmittedText {
    pub(crate) fn key(&self) -> ReceiptKey {
        self.key
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CallToken {
    authority: Authority,
    generation: u64,
    td_call_id: i32,
    unique_call_id: i64,
    direction: Direction,
}

/// Owned signal for one exact reservation. Cancellation is not a physical
/// transport write barrier; the actual broker must implement that separately.
pub(crate) struct CallLease {
    token: CallToken,
    closed: CancellationToken,
}
impl CallLease {
    pub(crate) fn token(&self) -> CallToken {
        self.token
    }
    pub(crate) fn generation(&self) -> u64 {
        self.token.generation
    }
    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.closed.clone()
    }
}
struct ActiveCall {
    token: CallToken,
    closed: CancellationToken,
}

pub(crate) struct OwnerGate<S: ReceiptStore> {
    enrollment: Enrollment,
    store: S,
    authority: Authority,
    identities_ready: bool,
    chat_consent: bool,
    voice_consent: bool,
    terminal: bool,
    active: Option<ActiveCall>,
    next_generation: u64,
}

fn valid_id(id: u64) -> bool {
    (1..=INT53_MAX).contains(&id)
}

impl<S: ReceiptStore> OwnerGate<S> {
    /// Worker nonce must be uniquely generated even after restart.
    pub(crate) fn new(enrollment: Enrollment, worker: u128, store: S) -> Result<Self, Denied> {
        if enrollment.account_generation == 0
            || worker == 0
            || !valid_id(enrollment.self_id)
            || !valid_id(enrollment.owner_id)
            || !valid_id(enrollment.owner_chat_id)
            || enrollment.self_id == enrollment.owner_id
        {
            return Err(Denied::InvalidEnrollment);
        }
        Ok(Self {
            enrollment,
            store,
            authority: Authority {
                worker,
                auth_epoch: 0,
                revision: 0,
            },
            identities_ready: false,
            chat_consent: false,
            voice_consent: false,
            terminal: false,
            active: None,
            next_generation: 1,
        })
    }

    fn close_active(&mut self) -> Option<CallToken> {
        let active = self.active.take()?;
        active.closed.cancel();
        Some(active.token)
    }
    fn terminal_close(&mut self) {
        self.terminal = true;
        self.identities_ready = false;
        self.chat_consent = false;
        self.voice_consent = false;
        self.close_active();
    }
    fn advance_revision(&mut self) -> Result<(), Denied> {
        let Some(next) = self.authority.revision.checked_add(1) else {
            self.terminal_close();
            return Err(Denied::CounterExhausted);
        };
        self.authority.revision = next;
        Ok(())
    }
    pub(crate) fn begin_auth(&mut self) -> Result<Option<CallToken>, Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        let old = self.close_active();
        self.identities_ready = false;
        self.chat_consent = false;
        self.voice_consent = false;
        let Some(next) = self.authority.auth_epoch.checked_add(1) else {
            self.terminal_close();
            return Err(Denied::CounterExhausted);
        };
        self.authority.auth_epoch = next;
        self.advance_revision()?;
        Ok(old)
    }

    /// Trusted worker seam: exact Ready/getMe/getUser/getChat and one-use
    /// request tickets must already be verified. Repeated equivalent
    /// verification is idempotent. Invalidate on authority-affecting updates
    /// before requesting fresh verification; this is not a raw response API.
    pub(crate) fn verify_identity(
        &mut self,
        self_id: u64,
        owner_id: u64,
        chat_id: u64,
        private_ordinary: bool,
    ) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if self.authority.auth_epoch == 0 {
            return Err(Denied::NotReady);
        }
        if self_id != self.enrollment.self_id
            || owner_id != self.enrollment.owner_id
            || chat_id != self.enrollment.owner_chat_id
            || !private_ordinary
        {
            self.terminal_close();
            return Err(Denied::WrongPeer);
        }
        if self.identities_ready {
            return Ok(());
        }
        self.close_active();
        self.advance_revision()?;
        self.identities_ready = true;
        Ok(())
    }
    pub(crate) fn set_consent(
        &mut self,
        chat: bool,
        voice: bool,
    ) -> Result<Option<CallToken>, Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if !self.identities_ready {
            return Err(Denied::NotReady);
        }
        if (chat, voice) == (self.chat_consent, self.voice_consent) {
            return Ok(None);
        }
        let old = self.close_active();
        self.advance_revision()?;
        self.chat_consent = chat;
        self.voice_consent = voice;
        Ok(old)
    }

    /// On identity/protected/auto-delete changes, worker clears old captures
    /// and candidate bodies. No revocation can undo work already dispatched.
    pub(crate) fn invalidate(&mut self) -> Result<Option<CallToken>, Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        let old = self.close_active();
        self.identities_ready = false;
        self.chat_consent = false;
        self.voice_consent = false;
        self.advance_revision()?;
        Ok(old)
    }
    pub(crate) fn same_identity_epoch(&self, captured: Authority) -> bool {
        self.capture().is_ok_and(|current| {
            current.worker == captured.worker && current.auth_epoch == captured.auth_epoch
        })
    }
    pub(crate) fn capture(&self) -> Result<Authority, Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if !self.identities_ready {
            return Err(Denied::NotReady);
        }
        Ok(self.authority)
    }
    /// Verify active Chat authority for a captured admission or reply.
    pub(crate) fn check_voice(&self, captured: Authority) -> Result<(), Denied> {
        self.check_current(captured)?;
        if !self.voice_consent {
            return Err(Denied::MissingConsent);
        }
        Ok(())
    }
    pub(crate) fn consent_flags(&self) -> (bool, bool) {
        (self.chat_consent, self.voice_consent)
    }
    pub(crate) fn check_chat(&self, captured: Authority) -> Result<(), Denied> {
        self.check_current(captured)?;
        if !self.chat_consent {
            return Err(Denied::MissingConsent);
        }
        Ok(())
    }
    fn check_current(&self, captured: Authority) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if captured != self.authority {
            return Err(Denied::StaleAuthority);
        }
        if !self.identities_ready {
            return Err(Denied::NotReady);
        }
        Ok(())
    }

    /// Before body extraction from a bounded trusted envelope. Capture
    /// authority when received, never restamp queued messages after a grant.
    pub(crate) fn check_text_meta(
        &self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
    ) -> Result<ReceiptKey, Denied> {
        self.check_chat(captured)?;
        if meta.chat_id != self.enrollment.owner_chat_id
            || meta.sender_id != self.enrollment.owner_id
        {
            return Err(Denied::WrongPeer);
        }
        if !meta.ordinary_private_human || !meta.safe_unforwarded_non_ephemeral {
            return Err(Denied::NotPrivateOrdinaryMessage);
        }
        if !valid_id(meta.message_id)
            || meta.sent_at_secs > now_secs
            || now_secs - meta.sent_at_secs > MAX_EVENT_AGE_SECS
        {
            return Err(Denied::InvalidMessage);
        }
        Ok(ReceiptKey {
            account_generation: self.enrollment.account_generation,
            chat_id: meta.chat_id,
            message_id: meta.message_id,
        })
    }

    /// Synchronous fixture admission. Production blocking storage belongs in
    /// the actor/worker, not an async runtime lock. The dispatcher must own the
    /// actual admission boundary via Channel::admit_inbound. Any ambiguous
    /// storage error terminally closes this worker. On restart an absent row
    /// is not evidence that an unknown event is safe to replay: production
    /// needs explicit recovery policy; never blindly replay unknown outcomes.
    pub(crate) fn admit_text(
        &mut self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
        text: String,
    ) -> Result<AdmittedText, Denied> {
        let key = self.check_text_meta(captured, meta, now_secs)?;
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Err(Denied::InvalidMessage);
        }
        match self.store.insert_if_absent(key) {
            Ok(true) => Ok(AdmittedText {
                key,
                authority: captured,
                text,
            }),
            Ok(false) => Err(Denied::DuplicateOrPreviouslyAdmitted),
            Err(_) => {
                self.terminal_close();
                Err(Denied::StoreUnknown)
            }
        }
    }

    /// This simple authority bind is not runtime dispatch. The next consumer
    /// must compare the full original ChannelMessage before durable claim,
    /// then the exact IngressReceipt projection and previously bound canonical
    /// agent/history in Channel::inbound_runtime_bound. Individual ingress,
    /// exact composite registry/Arc, and no alias fallback are prerequisites.
    pub(crate) fn bind_text(&self, admitted: AdmittedText) -> Result<String, Denied> {
        self.check_chat(admitted.authority)?;
        Ok(admitted.text)
    }

    /// Reserve before any factory/network. Acceptance and outgoing approval
    /// must come from trusted local policy, not raw remote message flags.
    /// Exact stop tokens do not deduplicate remote start events; the future
    /// worker must consume an exact trusted one-use start event before reserve.
    pub(crate) fn reserve_call(
        &mut self,
        captured: Authority,
        peer_id: u64,
        td_call_id: i32,
        unique_call_id: i64,
        direction: Direction,
        accepted: bool,
        outgoing_approved: bool,
    ) -> Result<CallLease, Denied> {
        self.check_voice(captured)?;
        if !accepted {
            return Err(Denied::MissingConsent);
        }
        if peer_id != self.enrollment.owner_id || td_call_id <= 0 || unique_call_id == 0 {
            return Err(Denied::WrongPeer);
        }
        if direction == Direction::Outgoing && !outgoing_approved {
            return Err(Denied::OutboundApprovalRequired);
        }
        self.reserve_slot(captured, td_call_id, unique_call_id, direction)
    }

    /// The trusted local controller approved a new outgoing call before TDLib
    /// has assigned native IDs. Reserve the same immutable generation now.
    pub(crate) fn reserve_outgoing_create(
        &mut self,
        captured: Authority,
        peer_id: u64,
    ) -> Result<CallLease, Denied> {
        self.check_voice(captured)?;
        if peer_id != self.enrollment.owner_id {
            return Err(Denied::WrongPeer);
        }
        self.reserve_slot(captured, 0, 0, Direction::Outgoing)
    }

    fn reserve_slot(
        &mut self,
        captured: Authority,
        td_call_id: i32,
        unique_call_id: i64,
        direction: Direction,
    ) -> Result<CallLease, Denied> {
        if self.active.is_some() {
            return Err(Denied::CallAlreadyActive);
        }
        let generation = self.next_generation;
        let Some(next) = generation.checked_add(1) else {
            self.terminal_close();
            return Err(Denied::CounterExhausted);
        };
        self.next_generation = next;
        let token = CallToken {
            authority: captured,
            generation,
            td_call_id,
            unique_call_id,
            direction,
        };
        let closed = CancellationToken::new();
        self.active = Some(ActiveCall {
            token,
            closed: closed.clone(),
        });
        Ok(CallLease { token, closed })
    }
    /// Bind the exact typed CreateCall receipt and persistent ID once.
    /// Preserve generation and cancellation; the old unbound token expires.
    pub(crate) fn bind_outgoing_create(
        &mut self,
        token: CallToken,
        local: i32,
        unique: i64,
    ) -> Result<CallLease, Denied> {
        if !self.call_is_current(token)
            || token.direction != Direction::Outgoing
            || token.td_call_id != 0
            || token.unique_call_id != 0
            || local <= 0
            || unique == 0
        {
            return Err(Denied::StaleAuthority);
        }
        let active = self.active.as_mut().ok_or(Denied::StaleAuthority)?;
        let bound = CallToken {
            td_call_id: local,
            unique_call_id: unique,
            ..token
        };
        active.token = bound;
        Ok(CallLease {
            token: bound,
            closed: active.closed.clone(),
        })
    }

    pub(crate) fn has_active_call(&self) -> bool {
        self.active.is_some()
    }
    pub(crate) fn call_is_current(&self, token: CallToken) -> bool {
        self.check_current(token.authority).is_ok()
            && self.voice_consent
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.token == token && !a.closed.is_cancelled())
    }
    pub(crate) fn stop_call(&mut self, token: CallToken) -> bool {
        if self.active.as_ref().is_some_and(|a| a.token == token) {
            self.close_active();
            true
        } else {
            false
        }
    }
}
impl<S: ReceiptStore> Drop for OwnerGate<S> {
    fn drop(&mut self) {
        self.close_active();
    }
}

pub(crate) struct SqliteStore(rusqlite::Connection);
impl SqliteStore {
    pub(crate) fn open(path: &std::path::Path) -> rusqlite::Result<Self> {
        let connection = rusqlite::Connection::open(path)?;
        connection.busy_timeout(std::time::Duration::from_millis(250))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS admitted (
            enrollment TEXT NOT NULL, chat INTEGER NOT NULL, message INTEGER NOT NULL,
            PRIMARY KEY (enrollment, chat, message)
        ) WITHOUT ROWID;",
        )?;
        Ok(Self(connection))
    }
}
impl ReceiptStore for SqliteStore {
    type Error = rusqlite::Error;
    fn insert_if_absent(&mut self, key: ReceiptKey) -> Result<bool, Self::Error> {
        let txn = self.0.transaction()?;
        let inserted = txn.execute(
            "INSERT INTO admitted(enrollment, chat, message) VALUES (?1,?2,?3)
            ON CONFLICT(enrollment, chat, message) DO NOTHING",
            rusqlite::params![
                key.account_generation.to_string(),
                key.chat_id as i64,
                key.message_id as i64
            ],
        )?;
        txn.commit()?;
        Ok(inserted == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    #[derive(Clone, Copy)]
    enum StoreFault {
        BeforeCommit,
        AfterCommit,
    }
    #[derive(Default)]
    struct FakeStore {
        rows: BTreeSet<ReceiptKey>,
        fault: Option<StoreFault>,
        attempts: usize,
    }
    impl ReceiptStore for FakeStore {
        type Error = ();
        fn insert_if_absent(&mut self, key: ReceiptKey) -> Result<bool, ()> {
            self.attempts += 1;
            match self.fault {
                Some(StoreFault::BeforeCommit) => Err(()),
                Some(StoreFault::AfterCommit) => {
                    self.rows.insert(key);
                    Err(())
                }
                None => Ok(self.rows.insert(key)),
            }
        }
    }
    fn gate() -> OwnerGate<FakeStore> {
        let mut g = OwnerGate::new(
            Enrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            1234,
            FakeStore::default(),
        )
        .unwrap();
        g.begin_auth().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, true).unwrap();
        g
    }
    fn meta() -> MessageMeta {
        MessageMeta {
            chat_id: 42,
            sender_id: 42,
            message_id: 7,
            sent_at_secs: 100,
            ordinary_private_human: true,
            safe_unforwarded_non_ephemeral: true,
        }
    }
    #[test]
    fn durable_claim_survives_regrant_and_canceled_bind() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        let admitted = g.admit_text(cap, &meta(), 101, "owner".into()).unwrap();
        assert_eq!(admitted.key().message_id, 7);
        g.set_consent(false, true).unwrap();
        g.set_consent(true, true).unwrap();
        assert!(matches!(g.bind_text(admitted), Err(Denied::StaleAuthority)));
        let fresh = g.capture().unwrap();
        assert!(matches!(
            g.admit_text(fresh, &meta(), 101, "owner".into()),
            Err(Denied::DuplicateOrPreviouslyAdmitted)
        ));
        assert_eq!(g.store.rows.len(), 1);
    }
    #[test]
    fn denied_before_durable_claim() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        let mut m = meta();
        m.sender_id = 43;
        assert!(matches!(
            g.admit_text(cap, &m, 101, "foreign".into()),
            Err(Denied::WrongPeer)
        ));
        m.sender_id = 42;
        m.safe_unforwarded_non_ephemeral = false;
        assert!(matches!(
            g.admit_text(cap, &m, 101, "forward".into()),
            Err(Denied::NotPrivateOrdinaryMessage)
        ));
        assert!(g.store.rows.is_empty());
        g.set_consent(false, true).unwrap();
        let fresh = g.capture().unwrap();
        assert!(matches!(
            g.admit_text(fresh, &meta(), 101, "no grant".into()),
            Err(Denied::MissingConsent)
        ));
        assert!(g.store.rows.is_empty());
    }
    #[test]
    fn storage_error_before_or_after_commit_terminally_closes_worker() {
        for fault in [StoreFault::BeforeCommit, StoreFault::AfterCommit] {
            let mut g = gate();
            let cap = g.capture().unwrap();
            let lease = g
                .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
                .unwrap();
            g.store.fault = Some(fault);
            assert!(matches!(
                g.admit_text(cap, &meta(), 101, "owner".into()),
                Err(Denied::StoreUnknown)
            ));
            assert!(lease.cancellation().is_cancelled());
            assert!(!g.call_is_current(lease.token()));
            assert_eq!(
                g.store.rows.len(),
                usize::from(matches!(fault, StoreFault::AfterCommit))
            );
            g.store.fault = None;
            assert!(matches!(
                g.admit_text(cap, &meta(), 101, "retry".into()),
                Err(Denied::Closed)
            ));
            assert!(matches!(g.capture(), Err(Denied::Closed)));
            assert!(matches!(g.begin_auth(), Err(Denied::Closed)));
            assert_eq!(g.store.attempts, 1);
        }
    }
    #[test]
    fn authority_counter_exhaustion_cancels_retained_exact_lease() {
        let mut g = gate();
        g.authority.auth_epoch = u64::MAX;
        let cap = g.capture().unwrap();
        let a = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        assert_eq!(g.begin_auth(), Err(Denied::CounterExhausted));
        assert!(a.cancellation().is_cancelled());
        assert_eq!(g.capture(), Err(Denied::Closed));

        let mut g = gate();
        g.authority.revision = u64::MAX;
        let cap = g.capture().unwrap();
        let b = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        assert_eq!(g.set_consent(false, true), Err(Denied::CounterExhausted));
        assert!(b.cancellation().is_cancelled());
        assert_eq!(g.capture(), Err(Denied::Closed));
    }
    #[test]
    fn generation_exhaustion_never_reuses_previous_token() {
        let mut g = gate();
        g.next_generation = u64::MAX - 1;
        let cap = g.capture().unwrap();
        let previous = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        assert!(g.stop_call(previous.token()));
        assert!(previous.cancellation().is_cancelled());
        assert!(matches!(
            g.reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false),
            Err(Denied::CounterExhausted)
        ));
        assert_eq!(g.capture(), Err(Denied::Closed));
        assert!(!g.stop_call(previous.token()));
    }
    #[test]
    fn old_stop_cannot_stop_replacement_and_outgoing_separate() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        assert!(matches!(
            g.reserve_call(cap, 42, 7, 7007, Direction::Outgoing, true, false),
            Err(Denied::OutboundApprovalRequired)
        ));
        let a = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        let a_closed = a.cancellation();
        assert!(matches!(
            g.reserve_call(cap, 42, 8, 7008, Direction::Incoming, true, false),
            Err(Denied::CallAlreadyActive)
        ));
        assert!(g.stop_call(a.token()));
        assert!(a_closed.is_cancelled());
        let b = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        assert_ne!(a.token(), b.token());
        assert!(!g.stop_call(a.token()));
        assert!(g.call_is_current(b.token()));
        assert_eq!(g.set_consent(true, false).unwrap(), Some(b.token()));
        assert!(b.cancellation().is_cancelled());
        assert!(!g.call_is_current(b.token()));
    }
    #[test]
    fn old_receive_capture_never_revalidated_after_new_auth() {
        let mut g = gate();
        let old = g.capture().unwrap();
        g.begin_auth().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, true).unwrap();
        assert!(matches!(
            g.admit_text(old, &meta(), 101, "old".into()),
            Err(Denied::StaleAuthority)
        ));
        let fresh = g.capture().unwrap();
        let admitted = g.admit_text(fresh, &meta(), 101, "fresh".into()).unwrap();
        assert_eq!(g.bind_text(admitted).unwrap(), "fresh");
    }
    #[test]
    fn identity_verification_is_idempotent_but_mismatch_cancels_exact_lease() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        let lease = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        assert!(g.call_is_current(lease.token()));
        assert_eq!(g.capture(), Ok(cap));
        assert_eq!(g.verify_identity(11, 43, 42, true), Err(Denied::WrongPeer));
        assert!(lease.cancellation().is_cancelled());
        assert_eq!(g.capture(), Err(Denied::Closed));
        assert_eq!(g.verify_identity(11, 42, 42, true), Err(Denied::Closed));
    }
    #[test]
    fn invalidation_and_owner_drop_cancel_retained_lease() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        let a = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        g.invalidate().unwrap();
        assert!(a.cancellation().is_cancelled());
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, true).unwrap();
        let cap = g.capture().unwrap();
        let b = g
            .reserve_call(cap, 42, 7, 7007, Direction::Incoming, true, false)
            .unwrap();
        drop(g);
        assert!(b.cancellation().is_cancelled());
    }

    #[test]
    fn durable_receipt_reopen_and_worker_replacement_cannot_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("receipts.sqlite");
        let enrollment = Enrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        {
            let mut g = OwnerGate::new(enrollment, 1, SqliteStore::open(&db).unwrap()).unwrap();
            g.begin_auth().unwrap();
            g.verify_identity(11, 42, 42, true).unwrap();
            g.set_consent(true, true).unwrap();
            let cap = g.capture().unwrap();
            let _admitted = g.admit_text(cap, &meta(), 101, "first".into()).unwrap();
        }
        let mut g = OwnerGate::new(enrollment, 2, SqliteStore::open(&db).unwrap()).unwrap();
        g.begin_auth().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, true).unwrap();
        let cap = g.capture().unwrap();
        assert!(matches!(
            g.admit_text(cap, &meta(), 101, "replay".into()),
            Err(Denied::DuplicateOrPreviouslyAdmitted)
        ));
    }
}
