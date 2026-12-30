#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_voice_cadence_begins_with_first_established_media_slot() {
        let now = Instant::now();
        let earlier = now - Duration::from_millis(50);
        let deadline = now + NATIVE_INITIAL_CONNECT_TIMEOUT;
        let mut started = false;
        for state in [State::Waiting, State::WaitingAck, State::Reconnecting] {
            assert_eq!(
                media_slot_missed(state, &mut started, now, earlier, deadline).unwrap(),
                None
            );
        }
        assert!(!started);
        assert_eq!(
            media_slot_missed(State::Failed, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice failed"
        );
        assert_eq!(
            media_slot_missed(State::Closed, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice closed state"
        );
        assert_eq!(
            media_slot_missed(
                State::Reconnecting,
                &mut started,
                deadline,
                earlier,
                deadline
            )
            .unwrap_err()
            .to_string(),
            "native voice initial connect timeout"
        );
        assert_eq!(
            media_slot_missed(State::Established, &mut started, now, earlier, deadline).unwrap(),
            Some(false)
        );
        assert!(started);
        assert_eq!(
            media_slot_missed(State::Established, &mut started, now, earlier, deadline).unwrap(),
            Some(true)
        );
        assert_eq!(
            media_slot_missed(State::Reconnecting, &mut started, now, earlier, deadline)
                .unwrap_err()
                .to_string(),
            "native voice reconnecting after establishment"
        );
    }

    #[test]
    fn native_tx_progress_requires_contiguous_acceptance_and_bounded_consumption() {
        let mut progress = TxProgress::default();
        assert!(progress.observe(1).is_err());
        assert_eq!(progress.accept(1).unwrap().get(), 1);
        assert!(progress.accept(3).is_err());
        assert!(progress.observe(0).is_ok());
        assert_eq!(progress.accept(2).unwrap().get(), 2);
        progress.observe(2).unwrap();
        assert!(progress.observe(1).is_err());
        assert!(progress.observe(3).is_err());
    }

    #[test]
    fn transient_playback_contention_does_not_authorize_or_end_current_epoch() {
        assert_eq!(current_playback_epoch(None, None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), None).unwrap(), None);
        assert_eq!(current_playback_epoch(Some(7), Some(7)).unwrap(), Some(7));
        assert!(current_playback_epoch(Some(7), Some(8)).is_err());
    }

    #[test]
    fn native_queue_age_and_elapsed_pop_share_one_capture_deadline() {
        let before_pop = Instant::now();
        let deadline = capture_deadline(before_pop, Duration::from_millis(15)).unwrap();
        assert_eq!(
            before_pop + CAPTURE_AGE - Duration::from_millis(15),
            deadline
        );
        assert!(before_pop + FRAME < deadline);
        assert!(capture_deadline(before_pop, Duration::from_millis(21)).is_err());
    }
}
