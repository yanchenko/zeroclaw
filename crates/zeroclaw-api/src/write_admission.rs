//! Atomic claim/expiry of a queued provider write.
use std::sync::atomic::{AtomicU8, Ordering};

/// Who reached an enqueued write first: the driver (it started the write)
/// or the caller (it stopped waiting). Shared by the queued command and
/// its receipt. An expired command can never be claimed afterwards, and
/// a claimed write can never be reported as definitely unoffered.
#[derive(Default)]
pub struct WriteAdmission(AtomicU8);

impl WriteAdmission {
    const PENDING: u8 = 0;
    const WRITING: u8 = 1;
    const EXPIRED: u8 = 2;

    /// First physical writer wins the claim.
    #[must_use]
    pub fn claim(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::WRITING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// First expiry withdraws the unclaimed command. The caller that
    /// already expired it may use `is_expired` to observe that proof.
    #[must_use]
    pub fn expire(&self) -> bool {
        self.0
            .compare_exchange(
                Self::PENDING,
                Self::EXPIRED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Idempotent proof that a timed-out frame was never claimed.
    #[must_use]
    pub fn expire_unwritten(&self) -> bool {
        self.expire() || self.is_expired()
    }

    #[must_use]
    pub fn is_claimed(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::WRITING
    }

    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::EXPIRED
    }
}

#[cfg(test)]
mod tests {
    use super::WriteAdmission;

    #[test]
    fn claimed_and_expired_writes_have_disjoint_terminal_states() {
        let expired = WriteAdmission::default();
        assert!(expired.expire());
        assert!(!expired.claim());
        assert!(!expired.expire());
        assert!(expired.is_expired());
        assert!(expired.expire_unwritten());

        let claimed = WriteAdmission::default();
        assert!(claimed.claim());
        assert!(!claimed.claim());
        assert!(!claimed.expire());
        assert!(claimed.is_claimed());
        assert!(!claimed.expire_unwritten());
    }
}
