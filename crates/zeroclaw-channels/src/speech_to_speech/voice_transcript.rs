#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_current_call_retains_observed_roles_and_retires_stale_authority() {
        let stop = CancellationToken::new();
        let slot = TranscriptSlot::new(stop.clone());
        assert!(slot.permit(CancellationToken::new()).is_none());
        slot.set_enabled(true);
        let first = slot.permit(CancellationToken::new()).unwrap();
        first.begin("call-a");
        first.observe(TranscriptRole::Caller, "before ready", TranscriptUpdate::Fragment);
        first.ready();
        first.observe(TranscriptRole::Caller, "hello ", TranscriptUpdate::Fragment);
        first.observe(TranscriptRole::Assistant, "generated ", TranscriptUpdate::Fragment);
        first.observe(TranscriptRole::Caller, "hello there", TranscriptUpdate::FinalSnapshot);
        first.observe(TranscriptRole::Assistant, "answer", TranscriptUpdate::FinalFragment);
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
        second.observe(TranscriptRole::Caller, "partial", TranscriptUpdate::Fragment);
        slot.set_enabled(false);
        slot.set_enabled(true);
        second.finish();
        assert!(slot.last().is_none());
        let third = slot.permit(CancellationToken::new()).unwrap();
        third.begin("call-c");
        third.ready();
        third.observe(TranscriptRole::Assistant, "final", TranscriptUpdate::FinalSnapshot);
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
        permit.observe(TranscriptRole::Caller, "partial utterance", TranscriptUpdate::Fragment);
        permit.observe(TranscriptRole::Assistant, &"é".repeat(MAX_BYTES), TranscriptUpdate::FinalSnapshot);
        permit.finish();
        let snapshot = slot.last().unwrap();
        assert!(snapshot.gap);
        assert_eq!(snapshot.turns.len(), 1);
        assert!(!snapshot.turns[0].finalized);
        assert!(snapshot.missing_assistant);
        assert!(!stop.is_cancelled());
    }
}
