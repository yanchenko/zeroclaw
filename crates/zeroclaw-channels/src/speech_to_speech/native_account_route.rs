//! Exact native account voice subroute. The trusted host registers it once
//! through its existing account registration; no config factory can make it.

use super::{
    SpeechToSpeechChannel,
    media::{self, AdmittedCallMedia, MediaEndpoint, PlaybackMode},
    owned_provider::{CaptureWriteOutcome, OwnedVoiceControl},
};
use crate::telegram_account::{
    ClaimedLiveUserText, LiveInputNotice, LiveNoticeKind, LiveNoticeSource, LiveUserTextClaim,
    MAX_ACCOUNT_TEXT_BYTES, NativeCallAuthority, NativeCallLease, NativeIdentityEpoch,
    NativeLiveReceivePermit, SelectiveReceiveWindow, SelectiveTextReceipt, TelegramAccountChannel,
    TextUpdate,
};
use anyhow::{Result, ensure};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zeroclaw_api::attribution::Attributable;
#[cfg(feature = "gemini-live-api")]
use zeroclaw_gemini_live::session::{ClientTextSender, ControlOutcome, Expiry};

/// Cloneable handle to the one actor-owned broker. It cannot issue a media
/// pair from an alias alone; each accepted native lease is checked exactly
/// against its registered account actor before its one-use media claim.
#[derive(Clone)]
pub struct NativeVoiceRoute {
    actor: Arc<TelegramAccountChannel>,
    broker: Arc<SpeechToSpeechChannel>,
    route: Arc<()>,
    mode: PlaybackMode,
}

impl NativeVoiceRoute {
    pub(crate) fn new(
        actor: Arc<TelegramAccountChannel>,
        owner: String,
        mode: PlaybackMode,
    ) -> Result<Self> {
        let route = Arc::new(());
        let broker = Arc::new(SpeechToSpeechChannel::new_native_owned(
            actor.alias().to_owned(),
            owner,
            route.clone(),
        )?);
        Ok(Self {
            actor,
            broker,
            route,
            mode,
        })
    }

    /// Advisory readiness follows this exact dispatcher and actor lifetime.
    pub fn is_ready(&self) -> bool {
        !self.actor.native_transport_is_sealed() && self.broker.registered_media_ready()
    }

    /// The existing provider-neutral owned broker. A generic admitted media
    /// pair cannot attach: reserve checks the private registration marker.
    pub fn broker(&self) -> &Arc<SpeechToSpeechChannel> {
        &self.broker
    }

    /// Internal opt-in typed-input path for a verified provider wire. The pair still
    /// consumes the same one-use native media claim; no second session or
    /// ordinary dispatcher route is created.
    #[cfg(all(test, feature = "gemini-live-api"))]
    pub fn admit_gemini_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<(MediaEndpoint, AdmittedCallMedia, NativeLiveTextIngress)> {
        self.admit_live_text_media_now(lease)
    }

    pub fn admit_live_text_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<(MediaEndpoint, AdmittedCallMedia, NativeLiveTextIngress)> {
        let (endpoint, mut media) = self.admit_media_now(lease)?;
        let (tx, rx) = mpsc::channel(8);
        let authority = lease.authority();
        let permit = self
            .actor
            .prepare_live_receive_permit(lease, media.stop.clone())?;
        media.live_text = Some(LiveTextInbox {
            actor: self.actor.clone(),
            authority,
            rx,
        });
        let ingress = NativeLiveTextIngress {
            permit,
            authority,
            stop: media.stop.clone(),
            tx,
        };
        Ok((endpoint, media, ingress))
    }

    /// A provider with no verified typed-input wire may only capture the
    /// same live metadata to report a local refusal. No body/inbox is made.
    pub fn admit_unsupported_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<(
        MediaEndpoint,
        AdmittedCallMedia,
        Option<NativeLiveReceivePermit>,
    )> {
        let (endpoint, media) = self.admit_media_now(lease)?;
        let permit = self
            .actor
            .prepare_live_receive_permit(lease, media.stop.clone())?;
        Ok((endpoint, media, permit))
    }

    /// Dedicated native owner thread only; no provider work before this.
    pub fn admit_media_now(
        &self,
        lease: &NativeCallLease,
    ) -> Result<(MediaEndpoint, AdmittedCallMedia)> {
        ensure!(self.is_ready(), "native voice dispatcher unavailable");
        let transcript = self.actor.claim_native_voice_media_now(lease)?;
        let (endpoint, mut media) = media::admitted_native_call_media(
            self.actor.alias(),
            &lease.cancellation(),
            self.mode,
            self.route.clone(),
            lease.generation(),
        )?;
        ensure!(!endpoint.is_closed(), "native voice media revoked");
        media.native_transcript = transcript;
        Ok((endpoint, media))
    }
    /// Keep original final actor validation after native engine construction
    /// even when the local pair was allocated earlier. The registration
    /// marker, generation and cancellation all belong to this single pair.
    pub fn recheck_prepared_media_now(
        &self,
        lease: &NativeCallLease,
        media: &AdmittedCallMedia,
    ) -> Result<()> {
        ensure!(
            self.is_ready()
                && media
                    .native_route
                    .as_ref()
                    .is_some_and(|route| Arc::ptr_eq(route, &self.route))
                && media.native_generation == Some(lease.generation())
                && !media.stop.is_cancelled(),
            "native prepared media denied"
        );
        self.actor.recheck_native_voice_media_now(lease)?;
        ensure!(
            self.is_ready() && !media.stop.is_cancelled(),
            "native prepared media revoked"
        );
        Ok(())
    }
}

/// Local write outcome, not proof the model understood or replied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveTextOutcome {
    Written,
    Rejected,
    Unknown,
}

/// A status result and its optional move-only local notice authority. Written
/// controls have no notice; a failure still must pass the actor's Chat gate.
pub struct LiveTextDelivery {
    outcome: LiveTextOutcome,
    notice: Option<LiveInputNotice>,
}
impl LiveTextDelivery {
    pub fn outcome(&self) -> LiveTextOutcome {
        self.outcome
    }

    pub fn into_notice(self) -> Option<LiveInputNotice> {
        self.notice
    }
}

/// Exact call-local ingress. It accepts only the opaque capture and body
/// from this admitted actor. A full queue rejects before a durable claim.
pub struct NativeLiveTextIngress {
    permit: Option<NativeLiveReceivePermit>,
    authority: NativeCallAuthority,
    stop: CancellationToken,
    tx: mpsc::Sender<LiveTextInput>,
}

impl NativeLiveTextIngress {
    /// Dedicated native thread before polling; the actor still checks both
    /// grants and this exact active call before body projection.
    pub fn begin_receive(&self, identity: NativeIdentityEpoch) -> Result<SelectiveReceiveWindow> {
        ensure!(!self.stop.is_cancelled(), "live text input closed");
        self.permit
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("account live Chat grant absent"))?
            .begin_receive(identity)
    }

    /// Never wait for the provider or actor on the native media owner.
    pub fn offer(
        &self,
        receipt: Box<SelectiveTextReceipt>,
        update: TextUpdate,
    ) -> Result<oneshot::Receiver<LiveTextDelivery>> {
        ensure!(
            receipt.matches_live_call(self.authority) && receipt.matches_update(&update),
            "live text input denied"
        );
        let (completion, outcome) = oneshot::channel();
        let eligible = !self.stop.is_cancelled()
            && receipt.check_projection_deadline().is_ok()
            && !update.body.trim().is_empty()
            && update.body.len() <= MAX_ACCOUNT_TEXT_BYTES
            && !update.body.contains('\0');
        let input = LiveTextInput {
            update,
            completion: LiveTextCompletion {
                tx: Some(completion),
                source: Some(LiveNoticeSource::Unclaimed(receipt)),
                unsettled: LiveTextOutcome::Rejected,
            },
        };
        if eligible {
            // A full or closed queue drops the unoffered input. Its move-only
            // completion returns the receipt for an explicit local notice.
            let _ = self.tx.try_send(input);
        }
        Ok(outcome)
    }
}

struct LiveTextInput {
    update: TextUpdate,
    completion: LiveTextCompletion,
}

/// A queued input dropped before handing off is known unoffered. Once the
/// provider control is offered, an abandoned receipt is unknown, not retryable.
struct LiveTextCompletion {
    tx: Option<oneshot::Sender<LiveTextDelivery>>,
    source: Option<LiveNoticeSource>,
    unsettled: LiveTextOutcome,
}
impl LiveTextCompletion {
    fn is_closed(&self) -> bool {
        self.tx.as_ref().is_none_or(oneshot::Sender::is_closed)
    }
    async fn closed(&mut self) {
        if let Some(tx) = self.tx.as_mut() {
            tx.closed().await;
        }
    }

    fn report(&mut self, outcome: LiveTextOutcome) {
        let Some(tx) = self.tx.take() else {
            return;
        };
        let notice = match outcome {
            LiveTextOutcome::Written => {
                self.source.take();
                None
            }
            LiveTextOutcome::Rejected => self
                .source
                .take()
                .map(|source| LiveInputNotice::new(source, LiveNoticeKind::NotOffered)),
            LiveTextOutcome::Unknown => self
                .source
                .take()
                .map(|source| LiveInputNotice::new(source, LiveNoticeKind::Unknown)),
        };
        let _ = tx.send(LiveTextDelivery { outcome, notice });
    }

    fn settle(mut self, outcome: LiveTextOutcome) {
        self.report(outcome);
    }
}
impl Drop for LiveTextCompletion {
    fn drop(&mut self) {
        self.report(self.unsettled);
    }
}

pub(super) struct LiveTextInbox {
    actor: Arc<TelegramAccountChannel>,
    authority: NativeCallAuthority,
    rx: mpsc::Receiver<LiveTextInput>,
}

pub(super) enum LiveTextWriter {
    #[cfg(feature = "gemini-live-api")]
    Gemini(ClientTextSender),
    Owned(Arc<dyn OwnedVoiceControl>),
}

impl LiveTextInbox {
    /// Scoped sibling of the actual broker driver; one queued control at a
    /// time, never block its audio/event loop on a provider write receipt.
    pub(super) async fn drive(mut self, sender: LiveTextWriter, stop: CancellationToken) {
        loop {
            let input = tokio::select! {
                biased;
                _ = stop.cancelled() => return,
                input = self.rx.recv() => input,
            };
            let Some(LiveTextInput {
                update,
                mut completion,
            }) = input
            else {
                return;
            };
            if completion.is_closed() || stop.is_cancelled() {
                continue;
            }
            let Some(LiveNoticeSource::Unclaimed(receipt)) = completion.source.take() else {
                completion.settle(LiveTextOutcome::Rejected);
                continue;
            };
            // The actor's bounded claim determines whether a durable key was
            // consumed. Even if media stops during the claim, finish it
            // before deciding whether to offer any control. This sibling
            // never blocks the native owner or the provider event loop.
            let claimed = self
                .actor
                .claim_live_user_text(self.authority, receipt, update)
                .await;
            let (text, deadline, notice) = match claimed {
                Ok(LiveUserTextClaim::Claimed(ClaimedLiveUserText {
                    body,
                    deadline,
                    notice,
                })) => (body, deadline, notice),
                Ok(LiveUserTextClaim::Unoffered(receipt)) => {
                    completion.source = Some(LiveNoticeSource::Unclaimed(receipt));
                    completion.settle(LiveTextOutcome::Rejected);
                    continue;
                }
                Ok(LiveUserTextClaim::Denied) => {
                    completion.settle(LiveTextOutcome::Rejected);
                    continue;
                }
                Err(_) => {
                    completion.settle(LiveTextOutcome::Unknown);
                    continue;
                }
            };
            completion.source = Some(LiveNoticeSource::Claimed(notice));
            if completion.is_closed()
                || stop.is_cancelled()
                || std::time::Instant::now() >= deadline
            {
                completion.settle(LiveTextOutcome::Rejected);
                continue;
            }
            match &sender {
                LiveTextWriter::Owned(control) => {
                completion.unsettled = LiveTextOutcome::Unknown;
                let verdict = tokio::select! {
                    biased;
                    _ = stop.cancelled() => None,
                    _ = completion.closed() => None,
                    result = control.send_user_context(&text, deadline) => Some(result),
                };
                let outcome = match verdict {
                    Some(Ok(CaptureWriteOutcome::Written)) => LiveTextOutcome::Written,
                    Some(Ok(CaptureWriteOutcome::DroppedBeforeWrite)) => LiveTextOutcome::Rejected,
                    _ => LiveTextOutcome::Unknown,
                };
                completion.settle(outcome);
                continue;
                }
                #[cfg(feature = "gemini-live-api")]
                LiveTextWriter::Gemini(sender) => {
            let queued = tokio::select! {
                biased;
                _ = stop.cancelled() => return,
                _ = completion.closed() => continue,
                result = tokio::time::timeout_at(deadline.into(), sender.send_client_text_guarded(
                    &text, deadline, stop.clone(), None,
                )) => result,
            };
            let Ok(Ok(mut receipt)) = queued else {
                completion.settle(LiveTextOutcome::Rejected);
                continue;
            };
            completion.unsettled = LiveTextOutcome::Unknown;
            let verdict = tokio::select! {
                biased;
                _ = stop.cancelled() => None,
                _ = completion.closed() => None,
                outcome = tokio::time::timeout_at(deadline.into(), receipt.wait()) => outcome.ok(),
            };
            let outcome = match verdict {
                Some(Ok(outcome)) => control_outcome(outcome),
                Some(Err(_)) => LiveTextOutcome::Unknown,
                None => match receipt.expire() {
                    Expiry::Unwritten => LiveTextOutcome::Rejected,
                    Expiry::InFlight => LiveTextOutcome::Unknown,
                    Expiry::Decided(outcome) => control_outcome(outcome),
                },
            };
            completion.settle(outcome);
                }
            }
        }
    }
}

#[cfg(feature = "gemini-live-api")]
fn control_outcome(outcome: ControlOutcome) -> LiveTextOutcome {
    match outcome {
        ControlOutcome::Written => LiveTextOutcome::Written,
        ControlOutcome::Discarded => LiveTextOutcome::Rejected,
        ControlOutcome::Failed(_) | ControlOutcome::Unknown => LiveTextOutcome::Unknown,
    }
}
