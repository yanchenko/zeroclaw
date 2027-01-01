//! Normalize one owned Gemini session for the shared media supervisor. The
//! Gemini wire's tool acknowledgements and guarded command queue stay here.
use super::{
    CONTROL_ACK_TIMEOUT, OwnedProviderEvent, SpeechToSpeechChannel, media_cancelled, oldest_ack,
    owned_provider::{CaptureWriteOutcome, OwnedVoiceEvent},
    voice_transcript::{TranscriptObserver, TranscriptRole, TranscriptUpdate},
};
use anyhow::{Result, ensure};
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use zeroclaw_gemini_live::session::{
    ClientTextSender, ControlOutcome, ControlReceipt, Event, Expiry, Session,
};

use zeroclaw_gemini_live::types::Role;

const MAX_PENDING_ACKS: usize = 64;

pub(super) struct GeminiOwnedSession {
    session: Session,
    generation: CancellationToken,
    observer: Option<TranscriptObserver>,
    acks: Vec<(String, ControlReceipt)>,
    terminal: Option<String>,
}

impl GeminiOwnedSession {
    pub(super) fn new(
        session: Session,
        generation: CancellationToken,
        observer: Option<TranscriptObserver>,
    ) -> Result<Self> {
        ensure!(
            session.is_single_connection(),
            "media requires a single provider connection"
        );
        Ok(Self {
            session,
            generation,
            observer,
            acks: Vec::new(),
            terminal: None,
        })
    }

    pub(super) fn reply_sender(&self) -> ClientTextSender {
        self.session.text_sender()
    }

    pub(super) async fn next_event(
        &mut self,
        broker: &SpeechToSpeechChannel,
    ) -> Result<Option<OwnedProviderEvent>> {
        // The single-connection Gemini driver drains its command queue even
        // with a full event buffer. Do not wait for a physical ACK here.
        let event = tokio::select! {
            biased;
            outcome = oldest_ack(&mut self.acks) => {
                let (id, _) = self.acks.remove(0);
                broker.settle_ack(&id, outcome);
                return Ok(Some(OwnedProviderEvent::Voice(OwnedVoiceEvent::Activity)));
            }
            event = self.session.recv_event() => event,
        };
        if let Some(Event::ToolCallCancelled { ids }) = &event {
            broker.expire_cancelled_acks(ids, &mut self.acks);
        }
        broker.settle_acks(&mut self.acks);
        Ok(match event {
            Some(Event::SessionOpened { is_reconnect, .. }) => {
                ensure!(!is_reconnect, "media provider reopened");
                if let Some(observer) = &self.observer {
                    observer.ready();
                }
                Some(OwnedVoiceEvent::Ready)
            }
            Some(Event::ToolCall { name, id, args }) if name == "consult_agent" => {
                Some(OwnedVoiceEvent::Consult {
                    id,
                    prompt: args
                        .get("prompt")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                })
            }
            Some(Event::ToolCall { name, id, .. }) if name == "end_session" => {
                self.terminal = Some(id);
                Some(OwnedVoiceEvent::EndRequested)
            }
            Some(Event::ToolCall { id, .. }) => {
                // Unknown Gemini functions are acknowledged, not dispatched.
                // Do not await queue admission after consuming this event:
                // capture/idle could otherwise cancel the enclosing select.
                return Ok(Some(OwnedProviderEvent::Acknowledge(id)));
            }
            Some(Event::ToolCallCancelled { ids }) => {
                Some(OwnedVoiceEvent::ConsultCancelled { ids })
            }
            Some(Event::OutputAudio(samples)) => Some(OwnedVoiceEvent::Audio(samples)),
            Some(Event::Transcript { role, text, final_ }) => {
                if let Some(observer) = &self.observer {
                    observer.observe(
                        match role {
                            Role::User => TranscriptRole::Caller,
                            Role::Model => TranscriptRole::Assistant,
                        },
                        &text,
                        if final_ {
                            TranscriptUpdate::FinalFragment
                        } else {
                            TranscriptUpdate::Fragment
                        },
                    );
                }
                Some(OwnedVoiceEvent::Activity)
            }
            Some(Event::Interrupted) => {
                if let Some(observer) = &self.observer {
                    observer.interrupted();
                }
                Some(OwnedVoiceEvent::Interrupted)
            }
            Some(Event::TurnComplete) => {
                if let Some(observer) = &self.observer {
                    observer.turn_complete();
                }
                Some(OwnedVoiceEvent::TurnComplete)
            }
            Some(Event::SessionClosed { .. }) => Some(OwnedVoiceEvent::Closed),
            Some(_) => Some(OwnedVoiceEvent::Activity),
            None => None,
        }
        .map(OwnedProviderEvent::Voice))
    }

    async fn queue_ack(&self, id: &str, stop: CancellationToken) -> Result<ControlReceipt> {
        let expires = Instant::now() + CONTROL_ACK_TIMEOUT;
        Ok(tokio::time::timeout_at(
            expires.into(),
            self.session.send_tool_response_guarded(id, expires, stop),
        )
        .await??)
    }

    pub(super) async fn acknowledge(
        &mut self,
        broker: &SpeechToSpeechChannel,
        id: &str,
        receipt_stop: Option<&CancellationToken>,
    ) -> Result<()> {
        ensure!(self.acks.len() < MAX_PENDING_ACKS, "too many Gemini ACKs");
        let stop = receipt_stop.unwrap_or(&self.generation).clone();
        match self.queue_ack(id, stop).await {
            Ok(receipt) => {
                self.acks.push((id.to_owned(), receipt));
                Ok(())
            }
            Err(error) => {
                broker.note_lost_ack(id, "acknowledgement admission failed");
                Err(error)
            }
        }
    }

    /// The broker has established that no delegation is unsettled. Stop
    /// offering new media while the terminal ACK is outstanding; drain
    /// events only to let the transport finish, with the same deadline.
    pub(super) async fn acknowledge_end(&mut self, broker: &SpeechToSpeechChannel) -> Result<()> {
        let id = self
            .terminal
            .take()
            .ok_or_else(|| anyhow::Error::msg("missing Gemini terminal ACK"))?;
        let deadline = Instant::now() + CONTROL_ACK_TIMEOUT;
        let mut receipt = match tokio::time::timeout_at(
            deadline.into(),
            self.session
                .send_tool_response_guarded(&id, deadline, self.generation.clone()),
        )
        .await
        {
            Ok(Ok(receipt)) => receipt,
            _ => {
                broker.note_lost_ack(&id, "terminal ACK admission failed");
                return Ok(());
            }
        };
        let mut events_open = true;
        loop {
            tokio::select! {
                biased;
                outcome = receipt.wait() => {
                    if matches!(&outcome, Ok(ControlOutcome::Written))
                        && let Some(observer) = &self.observer {
                        observer.mark_graceful_end();
                    }
                    broker.settle_ack(&id, outcome);
                    return Ok(());
                }
                _ = tokio::time::sleep_until(deadline.into()) => {
                    match receipt.expire() {
                        Expiry::Decided(outcome) => {
                            if matches!(&outcome, ControlOutcome::Written)
                                && let Some(observer) = &self.observer {
                                observer.mark_graceful_end();
                            }
                            broker.settle_ack(&id, Ok(outcome));
                        },
                        Expiry::Unwritten => broker.note_lost_ack(&id, "terminal ACK expired"),
                        Expiry::InFlight => broker.note_unknown_ack(&id),
                    }
                    return Ok(());
                }
                event = self.session.recv_event(), if events_open => {
                    events_open = event.is_some();
                }
            }
        }
    }

    pub(super) async fn send_capture(
        &self,
        frame: [i16; 320],
        deadline: Instant,
    ) -> Result<CaptureWriteOutcome> {
        let sent = tokio::time::timeout_at(
            deadline.into(),
            self.session
                .send_audio_fresh(&frame, deadline, self.generation.clone()),
        )
        .await;
        match sent {
            Ok(Ok(())) => Ok(CaptureWriteOutcome::QueuedGuarded),
            Ok(Err(error)) => Err(error.into()),
            Err(_) => Ok(CaptureWriteOutcome::DroppedBeforeWrite),
        }
    }

    /// Release the Session, then settle its outstanding guarded ACKs within
    /// the existing bounded teardown budget. No new ACKs are offered here.
    pub(super) async fn finish(self, broker: &SpeechToSpeechChannel) {
        drop(self.session);
        broker.drain_acks(self.acks).await;
    }
}

/// Gemini's owned reply is guarded and must have a physical written verdict;
/// the shared broker independently settles the exact delegation receipt.
pub(super) async fn send_reply(
    sender: &ClientTextSender,
    reply: &str,
    deadline: Instant,
    receipt_stop: CancellationToken,
    turn: Option<CancellationToken>,
) -> Result<()> {
    let mut receipt = tokio::select! {
        biased;
        _ = receipt_stop.cancelled() => anyhow::bail!("Gemini delegation revoked before reply admission"),
        _ = media_cancelled(turn.as_ref()) => anyhow::bail!("Gemini reply cancelled before admission"),
        result = tokio::time::timeout_at(
            deadline.into(),
            sender.send_client_text_guarded(reply, deadline, receipt_stop.clone(), turn.clone()),
        ) => result
            .map_err(|_| anyhow::Error::msg("Gemini reply admission expired"))?
            .map_err(|_| anyhow::Error::msg("Gemini reply admission failed"))?,
    };
    let outcome = tokio::select! {
        biased;
        _ = async {
            tokio::select! {
                _ = receipt_stop.cancelled() => {},
                _ = media_cancelled(turn.as_ref()) => {},
            }
        } => match receipt.expire() {
            Expiry::Unwritten | Expiry::Decided(ControlOutcome::Discarded) =>
                anyhow::bail!("Gemini delegation revoked; reply not written"),
            Expiry::Decided(ControlOutcome::Written) =>
                anyhow::bail!("Gemini delegation revoked; reply was already written"),
            Expiry::Decided(ControlOutcome::Failed(_)) =>
                anyhow::bail!("Gemini delegation revoked; provider refused reply"),
            Expiry::InFlight | Expiry::Decided(ControlOutcome::Unknown) =>
                anyhow::bail!("Gemini delegation revoked; reply delivery unknown"),
        },
        result = tokio::time::timeout_at(deadline.into(), receipt.wait()) => match result {
            Ok(result) => result.map_err(|_| anyhow::Error::msg("Gemini reply verdict unavailable"))?,
            Err(_) => match receipt.expire() {
                Expiry::Decided(outcome) => outcome,
                Expiry::Unwritten => anyhow::bail!("Gemini reply expired before write"),
                Expiry::InFlight => anyhow::bail!("Gemini reply write outcome unknown"),
            },
        },
    };
    ensure!(
        matches!(outcome, ControlOutcome::Written),
        "Gemini reply not confirmed written"
    );
    Ok(())
}
