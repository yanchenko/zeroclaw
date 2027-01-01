//! Map one Grok socket generation into the canonical owned broker; the
//! only permission to continue a spoken turn is a receipt from tracked
//! transport consumption. No fake playback acknowledgement or second
//! agent dispatch. Provider registration is still a separate gate.
use super::*;
use crate::speech_to_speech::owned_provider::{
    CaptureWriteOutcome, OwnedVoiceControl, OwnedVoiceEvent, OwnedVoiceSession,
};
use async_trait::async_trait;
use std::sync::Arc;

struct OwnedGrokControl {
    inner: GrokControl,
    deadline: Instant,
}

#[async_trait]
impl OwnedVoiceControl for OwnedGrokControl {
    async fn send_pcm(
        &self,
        frame: [i16; 320],
        deadline: std::time::Instant,
    ) -> anyhow::Result<()> {
        self.inner
            .send_pcm(frame, self.deadline.min(deadline.into()))
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok PCM write refused: {e:?}")))
    }

    async fn send_capture(
        &self,
        frame: [i16; 320],
        deadline: std::time::Instant,
    ) -> anyhow::Result<CaptureWriteOutcome> {
        if Instant::now() >= self.deadline {
            anyhow::bail!("Grok session deadline expired");
        }
        self.inner
            .send_capture(frame, self.deadline.min(deadline.into()))
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok PCM write unconfirmed: {e:?}")))
    }

    async fn send_reply(
        &self,
        delegation_id: &str,
        reply: &str,
        deadline: std::time::Instant,
        cancellation: Option<CancellationToken>,
    ) -> anyhow::Result<()> {
        // Validate lengths before cloning into the bounded command mailbox.
        anyhow::ensure!(
            !delegation_id.is_empty()
                && delegation_id.len() <= 512
                && !reply.trim().is_empty()
                && reply.len() <= 16 * 1024,
            "Grok reply outside wire limits"
        );
        self.inner
            .complete(
                delegation_id.to_owned(),
                reply.to_owned(),
                self.deadline.min(deadline.into()),
                cancellation,
            )
            .await
            .map_err(|e| anyhow::Error::msg(format!("Grok reply write refused: {e:?}")))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> GrokSession<S> {
    /// A ready API socket may be attached to the existing broker,
    /// only by a trusted connector with the exact generation token and its
    /// already-admitted absolute call deadline. No additional login or
    /// network fallback. The broker must provide actual tracked transport
    /// receipts; missing receipts close rather than continue the response.
    pub fn into_owned(
        self,
        session_deadline: std::time::Instant,
        observer: Option<TranscriptObserver>,
    ) -> Result<OwnedVoiceSession> {
        let deadline = Instant::from_std(session_deadline);
        if self.stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        // The handshake has already validated session.updated, and the
        // admitted generation and deadline were checked above.
        if let Some(observer) = &observer {
            observer.ready();
        }
        let terminal = Arc::new(OnceLock::new());
        let (mut handle, task) = self.start_with_terminal(terminal.clone(), observer);
        let generation = handle.control.stop.clone();
        let control = Arc::new(OwnedGrokControl {
            inner: handle.control.clone(),
            deadline,
        });
        let (events, rx) = mpsc::channel(16);
        let mut session = OwnedVoiceSession::new(rx, control, generation);
        session.terminal = terminal.clone();
        ::zeroclaw_spawn::spawn!(level = DEBUG, async move {
            // The mapper owns the event handle. Every exit revokes the exact
            // socket generation; cancellation and the absolute deadline are
            // also observed while waiting on physical-consumption receipts.
            let result = map_events_inner(&mut handle, &events, deadline).await;
            publish_terminal(
                &terminal,
                &handle.control.stop,
                &result.map(|()| OwnedVoiceTerminal::Closed),
            );
            handle.close();
            // The actor has the same token and never makes a blocking native
            // call. Fail closed even if an async transport ignores cancellation.
            let mut task = task;
            if timeout_at(Instant::now() + Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        });
        Ok(session)
    }
}

enum PendingPlayback {
    Drain {
        id: String,
        receipt: oneshot::Receiver<()>,
    },
    Cut {
        id: String,
        receipt: oneshot::Receiver<()>,
        // Physical consumption can race with the cut before the broker
        // processes it. Keep the old receiver alive, never report it drained.
        _old_receipt: Option<oneshot::Receiver<()>>,
    },
}

#[cfg(test)]
async fn map_events(
    mut handle: GrokHandle,
    events: mpsc::Sender<OwnedVoiceEvent>,
    deadline: Instant,
) -> Result<()> {
    map_events_inner(&mut handle, &events, deadline).await
}

async fn map_events_inner(
    handle: &mut GrokHandle,
    events: &mpsc::Sender<OwnedVoiceEvent>,
    deadline: Instant,
) -> Result<()> {
    let stop = handle.control.stop.clone();
    let send = |event| events.try_send(event).map_err(|_| GrokFault::Limit);
    // Handshake has already validated session.updated before start().
    if stop.is_cancelled() || Instant::now() >= deadline {
        return Err(GrokFault::Closed);
    }
    send(OwnedVoiceEvent::Ready)?;
    let mut pending = None;
    loop {
        enum Work {
            Event(GrokEvent),
            Receipt(std::result::Result<(), oneshot::error::RecvError>),
        }
        let work = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            _ = events.closed() => return Err(GrokFault::Closed),
            event = timeout_at(deadline, handle.event()) =>
                Work::Event(event.map_err(|_| GrokFault::Timeout)?.ok_or(GrokFault::Closed)?),
            result = async {
                match pending.as_mut() {
                    Some(PendingPlayback::Drain { receipt, .. } | PendingPlayback::Cut { receipt, .. }) => receipt.await,
                    None => std::future::pending().await,
                }
            } => Work::Receipt(result),
        };
        // Tokio's timeout polls a ready inner future before its elapsed
        // timer. A queued event cannot restore an already-expired call.
        if stop.is_cancelled() || Instant::now() >= deadline {
            return Err(GrokFault::Closed);
        }
        let event = match work {
            Work::Event(event) => event,
            Work::Receipt(result) => {
                result.map_err(|_| GrokFault::Closed)?;
                let (id, report) = match pending.take().ok_or(GrokFault::Protocol)? {
                    PendingPlayback::Drain { id, .. } => (id, PlaybackReport::Drained),
                    PendingPlayback::Cut { id, .. } => (id, PlaybackReport::Purged),
                };
                // A Drained command already in the mailbox can lose to VAD;
                // the actor then returns Superseded, not continuation.
                let verdict = handle.control.settle_playback(id, report, deadline).await?;
                if report == PlaybackReport::Purged && verdict != PlaybackVerdict::Applied {
                    return Err(GrokFault::Protocol);
                }
                continue;
            }
        };
        match event {
            GrokEvent::Audio(samples) => send(OwnedVoiceEvent::Audio(samples))?,
            GrokEvent::Consult {
                response_id,
                call_id,
                prompt,
            } => {
                // The wire actor already correlated the exact response ID.
                drop(response_id);
                send(OwnedVoiceEvent::Consult {
                    id: call_id,
                    prompt,
                })?;
            }
            // The socket observes optional transcripts independently.
            // Preserve the existing activity signal, not a caller message.
            GrokEvent::Transcript(text) => {
                drop(text);
                send(OwnedVoiceEvent::Activity)?;
            }
            GrokEvent::EndSession { call_id } => {
                // Provider-directed end is the exact local call, not an
                // agent action. It still requires the final tracked drain.
                handle
                    .complete(call_id, "ended".into(), deadline, None)
                    .await?;
            }
            GrokEvent::ResponseDone(response_id) => {
                // Keep response identity ONLY here. The trusted media owner
                // gets one one-shot marker attached to the final PCM frame.
                if pending.is_some() {
                    return Err(GrokFault::Protocol);
                }
                let (consumed, receipt) = oneshot::channel();
                send(OwnedVoiceEvent::TurnCompleteTracked { consumed })?;
                pending = Some(PendingPlayback::Drain {
                    id: response_id,
                    receipt,
                });
            }
            GrokEvent::Interrupted(id) => {
                let old = match pending.take() {
                    Some(PendingPlayback::Drain { id: old, receipt }) if old == id => Some(receipt),
                    None => None,
                    _ => return Err(GrokFault::Protocol),
                };
                let (purged, receipt) = oneshot::channel();
                send(OwnedVoiceEvent::TrackedInterrupted { purged })?;
                pending = Some(PendingPlayback::Cut {
                    id,
                    receipt,
                    _old_receipt: old,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixture only: inject the already validated typed event. The actual
    // WebSocket PCM/tool sequence is independently tested in parent module.
    fn fixture() -> (GrokHandle, mpsc::Sender<GrokEvent>, mpsc::Receiver<Command>) {
        let stop = CancellationToken::new();
        let (commands, pending) = mpsc::channel(8);
        let (input, events) = mpsc::channel(16);
        (
            GrokHandle {
                control: GrokControl {
                    commands,
                    stop,
                    terminal: Arc::new(OnceLock::new()),
                },
                events,
            },
            input,
            pending,
        )
    }

    #[tokio::test]
    async fn grok_owned_tracked_turn_waits_for_exact_receipt_before_drain() {
        let (handle, input, mut pending) = fixture();
        let stop = handle.control.stop.clone();
        let deadline = Instant::now() + Duration::from_secs(3);
        let (tx, mut out) = mpsc::channel(16);
        let task = ::zeroclaw_spawn::spawn!(map_events(handle, tx, deadline));
        assert!(matches!(out.recv().await, Some(OwnedVoiceEvent::Ready)));
        input
            .send(GrokEvent::ResponseDone("exact-response".into()))
            .await
            .unwrap();
        let Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) = out.recv().await else {
            panic!("missing tracked marker")
        };
        assert!(pending.try_recv().is_err());
        consumed.send(()).unwrap();
        let Some(Command::Playback(id, PlaybackReport::Drained, _, reply)) =
            timeout_at(deadline, pending.recv()).await.unwrap()
        else {
            panic!("missing exact drain")
        };
        assert_eq!(id, "exact-response");
        reply.send(Ok(PlaybackVerdict::Applied)).unwrap();
        stop.cancel();
        assert!(timeout_at(deadline, task).await.unwrap().unwrap().is_ok());
    }

    #[tokio::test]
    async fn grok_owned_cut_waits_for_distinct_purge_then_next_tracked_drain() {
        let (handle, input, mut pending) = fixture();
        let stop = handle.control.stop.clone();
        let deadline = Instant::now() + Duration::from_secs(3);
        let (tx, mut out) = mpsc::channel(16);
        let task = ::zeroclaw_spawn::spawn!(map_events(handle, tx, deadline));
        assert!(matches!(out.recv().await, Some(OwnedVoiceEvent::Ready)));
        input
            .send(GrokEvent::ResponseDone("old".into()))
            .await
            .unwrap();
        let Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) = out.recv().await else {
            panic!("old marker absent")
        };
        input
            .send(GrokEvent::Interrupted("old".into()))
            .await
            .unwrap();
        let Some(OwnedVoiceEvent::TrackedInterrupted { purged }) = out.recv().await else {
            panic!("cut absent")
        };
        consumed.send(()).unwrap();
        assert!(pending.try_recv().is_err());
        purged.send(()).unwrap();
        let Some(Command::Playback(id, PlaybackReport::Purged, _, reply)) =
            timeout_at(deadline, pending.recv()).await.unwrap()
        else {
            panic!("purge absent")
        };
        assert_eq!(id, "old");
        reply.send(Ok(PlaybackVerdict::Applied)).unwrap();
        input
            .send(GrokEvent::ResponseDone("new".into()))
            .await
            .unwrap();
        let Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) = out.recv().await else {
            panic!("new marker absent")
        };
        consumed.send(()).unwrap();
        let Some(Command::Playback(id, PlaybackReport::Drained, _, reply)) =
            timeout_at(deadline, pending.recv()).await.unwrap()
        else {
            panic!("new drain absent")
        };
        assert_eq!(id, "new");
        reply.send(Ok(PlaybackVerdict::Applied)).unwrap();
        stop.cancel();
        assert!(timeout_at(deadline, task).await.unwrap().unwrap().is_ok());
    }

    #[tokio::test]
    async fn grok_owned_dropped_marker_revokes_without_drain() {
        let (handle, input, mut pending) = fixture();
        let stop = handle.control.stop.clone();
        let deadline = Instant::now() + Duration::from_secs(3);
        let (tx, mut out) = mpsc::channel(16);
        let task = ::zeroclaw_spawn::spawn!(map_events(handle, tx, deadline));
        assert!(matches!(out.recv().await, Some(OwnedVoiceEvent::Ready)));
        // Marker is revoked by epoch change/overrun/transport stop.
        input
            .send(GrokEvent::ResponseDone("revoked".into()))
            .await
            .unwrap();
        let Some(OwnedVoiceEvent::TurnCompleteTracked { consumed }) = out.recv().await else {
            panic!("missing tracked marker")
        };
        drop(consumed);
        assert_eq!(
            timeout_at(deadline, task).await.unwrap().unwrap(),
            Err(GrokFault::Closed)
        );
        assert!(stop.is_cancelled());
        assert!(pending.try_recv().is_err());
    }
    #[tokio::test(start_paused = true)]
    async fn grok_owned_expired_queued_event_never_reaches_broker() {
        let (handle, input, _pending) = fixture();
        let stop = handle.control.stop.clone();
        let deadline = Instant::now() + Duration::from_millis(10);
        let (tx, mut out) = mpsc::channel(16);
        let task = ::zeroclaw_spawn::spawn!(map_events(handle, tx, deadline));
        assert!(matches!(out.recv().await, Some(OwnedVoiceEvent::Ready)));
        // Ready inner event and elapsed outer timer race on the next poll.
        input
            .try_send(GrokEvent::Consult {
                response_id: "r".into(),
                call_id: "c".into(),
                prompt: "late".into(),
            })
            .unwrap();
        tokio::time::advance(Duration::from_millis(11)).await;
        assert!(out.recv().await.is_none());
        assert!(task.await.unwrap().is_err());
        assert!(stop.is_cancelled());
    }
}
