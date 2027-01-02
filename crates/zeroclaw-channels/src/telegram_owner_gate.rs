//! Private verified identity and durable text-receipt gate.
//! Native transport and runtime dispatch are separate consumers.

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

impl Authority {
    pub(crate) fn same_identity_epoch(self, other: Self) -> bool {
        self.worker == other.worker && self.auth_epoch == other.auth_epoch
    }
}

/// Signed, nonzero TDLib chat identity. Private chats remain positive; group
/// chats must retain their negative identity across the receipt boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChatId(i64);

impl ChatId {
    pub fn new(value: i64) -> Option<Self> {
        let bound = i64::try_from(INT53_MAX).ok()?;
        (value != 0 && (-bound..=bound).contains(&value)).then_some(Self(value))
    }

    pub fn from_private(value: u64) -> Option<Self> {
        i64::try_from(value).ok().and_then(Self::new)
    }

    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ReceiptKey {
    account_generation: u64,
    chat_id: ChatId,
    message_id: u64,
}

/// Albums use their own signed ID namespace, disjoint from native message IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AlbumReceiptKey {
    account_generation: u64,
    chat_id: ChatId,
    album_id: i64,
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
    CounterExhausted,
}

/// Return true only after confirmed durable UNIQUE insertion/commit.
/// An ambiguous result must never authorize dispatch or a blind retry.
pub(crate) trait ReceiptStore {
    type Error;
    fn insert_if_absent(&mut self, key: ReceiptKey) -> Result<bool, Self::Error>;
    /// Claim an album and every observed member in one transaction or none.
    fn insert_album_if_absent(
        &mut self,
        album: AlbumReceiptKey,
        members: &[ReceiptKey],
    ) -> Result<bool, Self::Error>;
}

/// Metadata verified by the pinned native-schema consumer before body extraction.
/// The gate itself does not parse untrusted transport data.
#[derive(Clone, Copy)]
pub(crate) struct MessageMeta {
    pub chat_id: ChatId,
    pub sender_id: u64,
    pub message_id: u64,
    pub sent_at_secs: u64,
    pub ordinary_private_human: bool,
    pub safe_unforwarded_non_ephemeral: bool,
}

/// Move-only admission; dropping it does not remove the durable receipt.
pub(crate) struct AdmittedText {
    authority: Authority,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CallToken {
    authority: Authority,
    generation: u64,
    td_call_id: i32,
    unique_call_id: i64,
    outgoing: bool,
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
    pub(crate) fn call_id(&self) -> i32 {
        self.token.td_call_id
    }
    pub(crate) fn unique_id(&self) -> i64 {
        self.token.unique_call_id
    }
    pub(crate) fn outgoing(&self) -> bool {
        self.token.outgoing
    }
    pub(crate) fn is_current_for(&self, identity: Authority) -> bool {
        self.token.authority.same_identity_epoch(identity) && !self.closed.is_cancelled()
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

pub(crate) fn valid_id(id: u64) -> bool {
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

    fn close_active(&mut self) {
        if let Some(active) = self.active.take() {
            active.closed.cancel();
        }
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
    pub(crate) fn begin_auth(&mut self) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        self.close_active();
        self.identities_ready = false;
        self.chat_consent = false;
        self.voice_consent = false;
        let Some(next) = self.authority.auth_epoch.checked_add(1) else {
            self.terminal_close();
            return Err(Denied::CounterExhausted);
        };
        self.authority.auth_epoch = next;
        self.advance_revision()?;
        Ok(())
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
    pub(crate) fn set_consent(&mut self, chat: bool, voice: bool) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if !self.identities_ready {
            // Identity invalidation has already retired both permissions.
            // Explicit denial must be safe even before reverification.
            return if !chat && !voice {
                Ok(())
            } else {
                Err(Denied::NotReady)
            };
        }
        if (chat, voice) == (self.chat_consent, self.voice_consent) {
            return Ok(());
        }
        self.close_active();
        self.advance_revision()?;
        self.chat_consent = chat;
        self.voice_consent = voice;
        Ok(())
    }

    /// Voice decisions use the actor's separate presentation/observation
    /// revision and exact call slots. Do not rotate the Chat authority or
    /// retire ordinary receives merely because the Voice flag changed.
    pub(crate) fn set_voice_consent(&mut self, voice: bool) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        if !self.identities_ready {
            return if voice { Err(Denied::NotReady) } else { Ok(()) };
        }
        if voice != self.voice_consent {
            self.close_active();
            self.voice_consent = voice;
        }
        Ok(())
    }

    /// On identity/protected/auto-delete changes, worker clears old captures
    /// and candidate bodies. No revocation can undo work already dispatched.
    pub(crate) fn invalidate(&mut self) -> Result<(), Denied> {
        if self.terminal {
            return Err(Denied::Closed);
        }
        self.close_active();
        self.identities_ready = false;
        self.chat_consent = false;
        self.voice_consent = false;
        self.advance_revision()?;
        Ok(())
    }

    pub(crate) fn same_identity_epoch(&self, captured: Authority) -> bool {
        self.capture()
            .is_ok_and(|current| current.same_identity_epoch(captured))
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
        self.check_text_meta_for(
            captured,
            meta,
            now_secs,
            ChatId::from_private(self.enrollment.owner_chat_id).ok_or(Denied::WrongPeer)?,
            self.enrollment.owner_id,
            true,
        )
    }

    /// Additional peer proof is issued and retired by the owning actor.
    /// Only the ordinary text path uses this exact verified private peer.
    pub(crate) fn check_trusted_text_meta(
        &self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
        peer: &crate::telegram_account::TrustedPeerProof,
    ) -> Result<ReceiptKey, Denied> {
        if !peer.permits(captured, meta)
            || (peer.group_anchor().is_none() && peer.user_id() == self.enrollment.owner_id)
            || peer.user_id() == self.enrollment.self_id
        {
            return Err(Denied::WrongPeer);
        }
        let group = peer.group_anchor();
        let chat = match group {
            Some(anchor) => anchor.target.chat_id(),
            None => ChatId::from_private(peer.user_id()).ok_or(Denied::WrongPeer)?,
        };
        self.check_text_meta_for(
            captured,
            meta,
            now_secs,
            chat,
            peer.user_id(),
            group.is_none(),
        )
    }

    fn check_text_meta_for(
        &self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
        chat_id: ChatId,
        sender_id: u64,
        private: bool,
    ) -> Result<ReceiptKey, Denied> {
        self.check_chat(captured)?;
        if meta.chat_id != chat_id || meta.sender_id != sender_id {
            return Err(Denied::WrongPeer);
        }
        if meta.ordinary_private_human != private || !meta.safe_unforwarded_non_ephemeral {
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

    /// Synchronous receipt claim. Production blocking storage belongs in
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
        self.admit_checked_text(captured, key, text)
    }

    pub(crate) fn admit_photo_album(
        &mut self,
        captured: Authority,
        album_id: i64,
        members: &[MessageMeta],
        now_secs: u64,
        text: String,
    ) -> Result<AdmittedText, Denied> {
        if album_id == 0
            || !(2..=10).contains(&members.len())
            || text.trim().is_empty()
            || text.len() > MAX_TEXT_BYTES
        {
            return Err(Denied::InvalidMessage);
        }
        let keys = members
            .iter()
            .map(|meta| self.check_text_meta(captured, meta, now_secs))
            .collect::<Result<Vec<_>, _>>()?;
        let album = AlbumReceiptKey {
            account_generation: self.enrollment.account_generation,
            chat_id: keys[0].chat_id,
            album_id,
        };
        match self.store.insert_album_if_absent(album, &keys) {
            Ok(true) => Ok(AdmittedText {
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

    pub(crate) fn admit_trusted_text(
        &mut self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
        text: String,
        peer: &crate::telegram_account::TrustedPeerProof,
    ) -> Result<AdmittedText, Denied> {
        let key = self.check_trusted_text_meta(captured, meta, now_secs, peer)?;
        self.admit_checked_text(captured, key, text)
    }

    fn admit_checked_text(
        &mut self,
        captured: Authority,
        key: ReceiptKey,
        text: String,
    ) -> Result<AdmittedText, Denied> {
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Err(Denied::InvalidMessage);
        }
        self.claim_receipt_key(key)?;
        Ok(AdmittedText {
            authority: captured,
            text,
        })
    }

    /// Metadata-only refusal uses the same durable key as ordinary and live
    /// text. No synthetic admitted body or dispatcher turn is created.
    #[cfg(feature = "channel-speech-to-speech")]
    pub(crate) fn claim_notice_meta(
        &mut self,
        captured: Authority,
        meta: &MessageMeta,
        now_secs: u64,
    ) -> Result<(), Denied> {
        let key = self.check_text_meta(captured, meta, now_secs)?;
        self.claim_receipt_key(key)
    }

    fn claim_receipt_key(&mut self, key: ReceiptKey) -> Result<(), Denied> {
        match self.store.insert_if_absent(key) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Denied::DuplicateOrPreviouslyAdmitted),
            Err(_) => {
                self.terminal_close();
                Err(Denied::StoreUnknown)
            }
        }
    }

    /// Recheck authority on the move-only claim; this is not runtime dispatch.
    /// The runtime consumer must compare the full original ChannelMessage before durable claim,
    /// then the exact IngressReceipt projection and previously bound canonical
    /// agent/history in Channel::inbound_runtime_bound. Individual ingress,
    /// exact composite registry/Arc, and no alias fallback are prerequisites.
    pub(crate) fn bind_text(&self, admitted: AdmittedText) -> Result<String, Denied> {
        self.check_chat(admitted.authority)?;
        Ok(admitted.text)
    }

    /// Caller has atomically consumed the exact locally accepted incoming offer.
    pub(crate) fn reserve_incoming_call(
        &mut self,
        captured: Authority,
        peer_id: u64,
        td_call_id: i32,
        unique_call_id: i64,
    ) -> Result<CallLease, Denied> {
        self.check_voice(captured)?;
        if peer_id != self.enrollment.owner_id || td_call_id <= 0 || unique_call_id == 0 {
            return Err(Denied::WrongPeer);
        }
        self.reserve_slot(captured, td_call_id, unique_call_id, false)
    }

    /// Reserve the same call generation before issuing a typed CreateCall.
    pub(crate) fn reserve_outgoing_create(
        &mut self,
        captured: Authority,
        peer_id: u64,
    ) -> Result<CallLease, Denied> {
        self.check_voice(captured)?;
        if peer_id != self.enrollment.owner_id {
            return Err(Denied::WrongPeer);
        }
        self.reserve_slot(captured, 0, 0, true)
    }

    fn reserve_slot(
        &mut self,
        captured: Authority,
        td_call_id: i32,
        unique_call_id: i64,
        outgoing: bool,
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
            outgoing,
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
            || !token.outgoing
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
        self.check_voice(token.authority).is_ok()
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
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS admitted_album (
            enrollment TEXT NOT NULL, chat INTEGER NOT NULL, album INTEGER NOT NULL,
            PRIMARY KEY (enrollment, chat, album)
        ) WITHOUT ROWID;",
        )?;
        Ok(Self(connection))
    }
}
fn insert_receipt(txn: &rusqlite::Transaction<'_>, key: ReceiptKey) -> rusqlite::Result<bool> {
    let inserted = txn.execute(
        "INSERT INTO admitted(enrollment, chat, message) VALUES (?1,?2,?3)
        ON CONFLICT(enrollment, chat, message) DO NOTHING",
        rusqlite::params![
            key.account_generation.to_string(),
            key.chat_id.0,
            key.message_id as i64
        ],
    )?;
    Ok(inserted == 1)
}
impl ReceiptStore for SqliteStore {
    type Error = rusqlite::Error;
    fn insert_if_absent(&mut self, key: ReceiptKey) -> Result<bool, Self::Error> {
        let txn = self.0.transaction()?;
        let inserted = insert_receipt(&txn, key)?;
        txn.commit()?;
        Ok(inserted)
    }
    fn insert_album_if_absent(
        &mut self,
        album: AlbumReceiptKey,
        members: &[ReceiptKey],
    ) -> Result<bool, Self::Error> {
        let txn = self.0.transaction()?;
        if txn.execute(
            "INSERT INTO admitted_album(enrollment, chat, album) VALUES (?1,?2,?3)
            ON CONFLICT(enrollment, chat, album) DO NOTHING",
            rusqlite::params![
                album.account_generation.to_string(),
                album.chat_id.0,
                album.album_id
            ],
        )? == 0
        {
            txn.rollback()?;
            return Ok(false);
        }
        for &member in members {
            if !insert_receipt(&txn, member)? {
                // A failed rollback is an unknown store outcome, not a denial.
                txn.rollback()?;
                return Ok(false);
            }
        }
        txn.commit()?;
        Ok(true)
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
        albums: BTreeSet<AlbumReceiptKey>,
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
        fn insert_album_if_absent(
            &mut self,
            album: AlbumReceiptKey,
            members: &[ReceiptKey],
        ) -> Result<bool, ()> {
            self.attempts += 1;
            if matches!(self.fault, Some(StoreFault::BeforeCommit)) {
                return Err(());
            }
            let mut rows = self.rows.clone();
            if self.albums.contains(&album) || members.iter().any(|&member| !rows.insert(member)) {
                return Ok(false);
            }
            self.rows = rows;
            self.albums.insert(album);
            if matches!(self.fault, Some(StoreFault::AfterCommit)) {
                Err(())
            } else {
                Ok(true)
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
        g.set_consent(true, false).unwrap();
        g
    }
    fn meta() -> MessageMeta {
        MessageMeta {
            chat_id: ChatId::new(42).unwrap(),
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
        assert!(g.store.rows.contains(&ReceiptKey {
            account_generation: 1,
            chat_id: ChatId::new(42).unwrap(),
            message_id: 7,
        }));
        g.set_consent(false, false).unwrap();
        g.set_consent(true, false).unwrap();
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
        m.chat_id = ChatId::new(-42).unwrap();
        assert!(matches!(
            g.admit_text(cap, &m, 101, "group is not owner".into()),
            Err(Denied::WrongPeer)
        ));
        m.chat_id = ChatId::new(42).unwrap();
        m.safe_unforwarded_non_ephemeral = false;
        assert!(matches!(
            g.admit_text(cap, &m, 101, "forward".into()),
            Err(Denied::NotPrivateOrdinaryMessage)
        ));
        assert!(g.store.rows.is_empty());
        g.set_consent(false, false).unwrap();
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
            g.store.fault = Some(fault);
            assert!(matches!(
                g.admit_text(cap, &meta(), 101, "owner".into()),
                Err(Denied::StoreUnknown)
            ));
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
    fn old_receive_capture_never_revalidated_after_new_auth() {
        let mut g = gate();
        let old = g.capture().unwrap();
        g.begin_auth().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, false).unwrap();
        assert!(matches!(
            g.admit_text(old, &meta(), 101, "old".into()),
            Err(Denied::StaleAuthority)
        ));
        let fresh = g.capture().unwrap();
        let admitted = g.admit_text(fresh, &meta(), 101, "fresh".into()).unwrap();
        assert_eq!(g.bind_text(admitted).unwrap(), "fresh");
    }
    #[test]
    fn identity_verification_is_idempotent_but_mismatch_closes_gate() {
        let mut g = gate();
        let cap = g.capture().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        assert_eq!(g.capture(), Ok(cap));
        assert_eq!(g.verify_identity(11, 43, 42, true), Err(Denied::WrongPeer));
        assert_eq!(g.capture(), Err(Denied::Closed));
        assert_eq!(g.verify_identity(11, 42, 42, true), Err(Denied::Closed));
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
            g.set_consent(true, false).unwrap();
            let cap = g.capture().unwrap();
            let _admitted = g.admit_text(cap, &meta(), 101, "first".into()).unwrap();
        }
        let mut g = OwnerGate::new(enrollment, 2, SqliteStore::open(&db).unwrap()).unwrap();
        g.begin_auth().unwrap();
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, false).unwrap();
        let cap = g.capture().unwrap();
        assert!(matches!(
            g.admit_text(cap, &meta(), 101, "replay".into()),
            Err(Denied::DuplicateOrPreviouslyAdmitted)
        ));
    }
    #[test]
    fn signed_chat_receipts_preserve_legacy_rows_and_distinct_chat_identity() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("receipts.sqlite");
        // A receipt created by the private-only implementation is still a
        // duplicate after reopening the database with signed chat IDs.
        let old = rusqlite::Connection::open(&db).unwrap();
        old.execute_batch(
            "CREATE TABLE admitted (
                enrollment TEXT NOT NULL, chat INTEGER NOT NULL, message INTEGER NOT NULL,
                PRIMARY KEY (enrollment, chat, message)
            ) WITHOUT ROWID;
            INSERT INTO admitted VALUES ('1',42,7);",
        )
        .unwrap();
        drop(old);

        let receipt = |chat| ReceiptKey {
            account_generation: 1,
            chat_id: ChatId::new(chat).unwrap(),
            message_id: 7,
        };
        let mut store = SqliteStore::open(&db).unwrap();
        assert!(!store.insert_if_absent(receipt(42)).unwrap());
        assert!(store.insert_if_absent(receipt(-42)).unwrap());
        assert!(store.insert_if_absent(receipt(-43)).unwrap());
        drop(store);
        let mut store = SqliteStore::open(&db).unwrap();
        for chat in [42, -42, -43] {
            assert!(!store.insert_if_absent(receipt(chat)).unwrap());
        }
    }

    #[test]
    fn album_receipts_commit_all_members_or_none_and_reject_late_members_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("receipts.sqlite");
        let chat_id = ChatId::new(42).unwrap();
        let receipt = |message_id| ReceiptKey {
            account_generation: 1,
            chat_id,
            message_id,
        };
        let album = |album_id| AlbumReceiptKey {
            account_generation: 1,
            chat_id,
            album_id,
        };
        let mut store = SqliteStore::open(&db).unwrap();
        assert!(store.insert_if_absent(receipt(7)).unwrap());
        // A conflicting member rolls the entire transaction back, including its album.
        assert!(
            !store
                .insert_album_if_absent(album(-8), &[receipt(8), receipt(7)])
                .unwrap()
        );
        assert!(
            store
                .insert_album_if_absent(album(-8), &[receipt(8), receipt(9)])
                .unwrap()
        );
        drop(store);
        let mut store = SqliteStore::open(&db).unwrap();
        // Same album but entirely new message IDs must not start a second turn.
        assert!(
            !store
                .insert_album_if_absent(album(-8), &[receipt(10), receipt(11)])
                .unwrap()
        );
        assert!(!store.insert_if_absent(receipt(8)).unwrap());
        assert!(!store.insert_if_absent(receipt(9)).unwrap());
        // Late-member refusal may not spend a different album's keys.
        assert!(
            store
                .insert_album_if_absent(album(-9), &[receipt(10), receipt(11)])
                .unwrap()
        );
        assert!(store.insert_if_absent(receipt(12)).unwrap());
    }

    #[test]
    fn signed_chat_id_has_exact_tdlib_bounds() {
        let bound = i64::try_from(INT53_MAX).unwrap();
        for chat in [1, -1, bound, -bound] {
            assert_eq!(ChatId::new(chat).unwrap().0, chat);
        }
        for chat in [0, bound + 1, -bound - 1, i64::MIN, i64::MAX] {
            assert!(ChatId::new(chat).is_none());
        }
    }

    #[test]
    fn invalidation_requires_fresh_identity_and_chat_authority() {
        let mut g = gate();
        let old = g.capture().unwrap();
        g.invalidate().unwrap();
        assert_eq!(g.capture(), Err(Denied::NotReady));
        g.verify_identity(11, 42, 42, true).unwrap();
        g.set_consent(true, false).unwrap();
        assert!(matches!(
            g.admit_text(old, &meta(), 101, "old".into()),
            Err(Denied::StaleAuthority)
        ));
        let fresh = g.capture().unwrap();
        let admitted = g.admit_text(fresh, &meta(), 101, "fresh".into()).unwrap();
        assert_eq!(g.bind_text(admitted).unwrap(), "fresh");
    }
}
