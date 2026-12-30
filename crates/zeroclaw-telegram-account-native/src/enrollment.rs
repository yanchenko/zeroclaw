#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_username_is_targeted_and_never_a_url_or_phone() {
        assert_eq!(public_username("@owner_name").unwrap(), "owner_name");
        assert!(public_username("https://t.me/owner").is_err());
        assert!(public_username("+4912345").is_err());
        assert!(public_username("@").is_err());
    }

    fn fixture(
        enrollment: AccountEnrollment,
    ) -> (
        DiscoveredEnrollment,
        CancellationToken,
        sync_mpsc::Receiver<Activation>,
    ) {
        let cancel = CancellationToken::new();
        let (command, commands) = sync_mpsc::sync_channel(1);
        let (_done, result) = oneshot::channel();
        // No native client in this fixture. The worker handle is a real
        // local thread token; only handoff/drop semantics are under test.
        let thread = std::thread::spawn(|| {});
        (
            DiscoveredEnrollment {
                enrollment,
                command: Some(command),
                cancel: cancel.clone(),
                result: Some(result),
                thread: Some(thread),
            },
            cancel,
            commands,
        )
    }

    #[test]
    fn enrollment_rejects_replaced_or_cancelled_candidate_before_handoff() {
        let exact = AccountEnrollment {
            account_generation: 7,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let (candidate, cancel, commands) = fixture(exact);
        assert!(candidate.is_current());
        let replaced = AccountEnrollment {
            account_generation: 8,
            ..exact
        };
        assert!(
            candidate
                .activate(
                    replaced,
                    Box::new(|_| anyhow::bail!("fixture must not activate"))
                )
                .is_err()
        );
        assert!(cancel.is_cancelled());
        assert!(commands.try_recv().is_err());

        let (candidate, cancel, commands) = fixture(exact);
        cancel.cancel();
        assert!(!candidate.is_current());
        assert!(
            candidate
                .activate(
                    exact,
                    Box::new(|_| anyhow::bail!("fixture must not activate"))
                )
                .is_err()
        );
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn enrollment_exact_handoff_is_move_only_and_drop_revokes_unclaimed_candidate() {
        let exact = AccountEnrollment {
            account_generation: 7,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let (candidate, cancel, commands) = fixture(exact);
        assert_eq!(candidate.enrollment(), exact);
        drop(candidate);
        assert!(cancel.is_cancelled());
        assert!(commands.try_recv().is_err());

        let (candidate, cancel, commands) = fixture(exact);
        let worker = candidate
            .activate(
                exact,
                Box::new(|_| anyhow::bail!("fixture never owns a native client")),
            )
            .unwrap();
        assert!(!cancel.is_cancelled());
        // The command itself is move-only. No authentication result or native
        // client is fabricated; this proves only the exact local handoff.
        assert!(commands.try_recv().is_ok());
        assert!(commands.try_recv().is_err());
        worker.cancel.cancel();
        assert!(cancel.is_cancelled());
        worker.thread.join().unwrap();
    }
}
