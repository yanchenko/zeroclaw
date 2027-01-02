//! Exact private call signaling on the one native TDLib owner thread.
use super::call_wire::{
    self, CallHeader, CallHeaderEnvelope, ReadyEnvelope, SignalEnvelope, SignalHeader, VoiceReady,
};
use anyhow::{Result, ensure};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tdlib_native::{
    Bytes, Int64,
    api::{
        functions::{AcceptCall, CreateCall, DiscardCall, SendCallSignalingData},
        types::{CallId as TdCallId, Ok as TdOk},
    },
    native::{ClientId, Error, Native, Pending, ProjectedReply, ProjectedUpdate},
};
use tokio::runtime::Handle;
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, NativeCallLease, NativeCallObservation, NativeIdentityEpoch,
    NativeOutgoingCreateLease, TelegramAccountChannel,
};
#[cfg(feature = "native-calls")]
use zeroclaw_channels::{
    speech_to_speech::{
        media::{AdmittedCallMedia, MediaEndpoint},
        native_account_route::NativeLiveTextIngress,
    },
    telegram_account::{NativeCallAuthority, NativeLiveReceivePermit, SelectiveReceiveWindow},
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const EARLY_SIGNALS: usize = 8;

fn report_stop(reason: &'static str) {
    ::zeroclaw_log::record!(
        WARN,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_attrs(serde_json::json!({"reason": reason})),
        "Telegram voice stopped"
    );
}

/// Only the already-claimed owner peer reaches this private wire encoder.
fn outgoing_create_request(owner_peer: u64) -> Result<CreateCall> {
    Ok(CreateCall {
        user_id: super::id(owner_peer)?,
        protocol: Some(Box::new(call_wire::protocol())),
        is_video: false,
    })
}

/// Trusted native media endpoint factory. It receives negotiated material
/// only after an exact accepted lease and successful TDLib handshake.
/// The implementation must own the real media engine on this thread and
/// bind the supplied lease cancellation to the existing voice dispatcher.
type OpenEngine =
    Box<dyn FnMut(VoiceReady, &NativeCallLease) -> Result<Box<dyn VoiceEngine>> + Send>;

#[cfg(feature = "native-calls")]
type PrepareInput = Box<dyn FnMut(&NativeCallLease) -> Result<PreparedInput> + Send>;
#[cfg(feature = "native-calls")]
type OpenPrepared = Box<
    dyn FnMut(VoiceReady, &NativeCallLease, PreparedMedia) -> Result<Box<dyn VoiceEngine>> + Send,
>;

#[cfg(feature = "native-calls")]
pub(super) struct PreparedMedia {
    pub(super) endpoint: MediaEndpoint,
    pub(super) media: AdmittedCallMedia,
}

#[cfg(feature = "native-calls")]
pub(super) enum NativeInputRoute {
    Text(NativeLiveTextIngress),
    Unsupported(Option<NativeLiveReceivePermit>),
}
#[cfg(feature = "native-calls")]
impl NativeInputRoute {
    pub(super) fn begin_receive(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<SelectiveReceiveWindow> {
        match self {
            Self::Text(ingress) => ingress.begin_receive(identity),
            Self::Unsupported(permit) => permit
                .as_ref()
                .ok_or_else(|| anyhow::Error::msg("account live Chat grant absent"))?
                .begin_receive(identity),
        }
    }
    pub(super) fn supports_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

// Only local pair allocation happens before native Ready. The provider and
// real engine are still opened by the existing authorized Ready boundary.
pub(super) struct PreparedInput {
    #[cfg(feature = "native-calls")]
    media: Option<PreparedMedia>,
    #[cfg(feature = "native-calls")]
    input: Option<NativeInputRoute>,
}
impl PreparedInput {
    fn empty() -> Self {
        Self {
            #[cfg(feature = "native-calls")]
            media: None,
            #[cfg(feature = "native-calls")]
            input: None,
        }
    }

    #[cfg(feature = "native-calls")]
    pub(super) fn registered(
        endpoint: MediaEndpoint,
        media: AdmittedCallMedia,
        input: NativeInputRoute,
    ) -> Self {
        Self {
            media: Some(PreparedMedia { endpoint, media }),
            input: Some(input),
        }
    }
}

enum FactoryOpen {
    Legacy(OpenEngine),
    #[cfg(feature = "native-calls")]
    Registered {
        prepare: PrepareInput,
        open: OpenPrepared,
    },
}

/// Trusted configured media engine plus live exact-listener readiness. The
/// latter is advisory and never substitutes for the actor's call authority.
pub struct VoiceEngineFactory {
    ready: Box<dyn Fn() -> bool + Send>,
    opening: FactoryOpen,
    managed_answer: Option<Box<dyn Fn() -> bool + Send>>,
}
impl VoiceEngineFactory {
    pub fn new<R, F>(ready: R, open: F) -> Self
    where
        R: Fn() -> bool + Send + 'static,
        F: FnMut(VoiceReady, &NativeCallLease) -> Result<Box<dyn VoiceEngine>> + Send + 'static,
    {
        Self {
            ready: Box::new(ready),
            opening: FactoryOpen::Legacy(Box::new(open)),
            managed_answer: None,
        }
    }

    #[cfg(feature = "native-calls")]
    pub(super) fn registered<R, P, F>(ready: R, prepare: P, open: F) -> Self
    where
        R: Fn() -> bool + Send + 'static,
        P: FnMut(&NativeCallLease) -> Result<PreparedInput> + Send + 'static,
        F: FnMut(VoiceReady, &NativeCallLease, PreparedMedia) -> Result<Box<dyn VoiceEngine>>
            + Send
            + 'static,
    {
        Self {
            ready: Box::new(ready),
            opening: FactoryOpen::Registered {
                prepare: Box::new(prepare),
                open: Box::new(open),
            },
            managed_answer: None,
        }
    }

    #[cfg(all(feature = "web-onboarding", feature = "native-calls"))]
    pub(super) fn with_managed_answer(
        mut self,
        current: impl Fn() -> bool + Send + 'static,
    ) -> Self {
        self.managed_answer = Some(Box::new(current));
        self
    }

    fn is_ready(&self) -> bool {
        (self.ready)()
    }

    #[cfg(feature = "native-calls")]
    pub(super) fn has_registered_input(&self) -> bool {
        matches!(&self.opening, FactoryOpen::Registered { .. })
    }

    fn prepare_for_call(&mut self, lease: &NativeCallLease) -> Result<PreparedInput> {
        ensure!(self.is_ready(), "native voice dispatcher unavailable");
        match &mut self.opening {
            FactoryOpen::Legacy(_) => {
                let _ = lease;
                Ok(PreparedInput::empty())
            }
            #[cfg(feature = "native-calls")]
            FactoryOpen::Registered { prepare, .. } => prepare(lease),
        }
    }

    fn open(
        &mut self,
        ready: VoiceReady,
        lease: &NativeCallLease,
        prepared: &mut PreparedInput,
    ) -> Result<Box<dyn VoiceEngine>> {
        ensure!(self.is_ready(), "native voice dispatcher unavailable");
        match &mut self.opening {
            FactoryOpen::Legacy(open) => {
                let _ = prepared;
                open(ready, lease)
            }
            #[cfg(feature = "native-calls")]
            FactoryOpen::Registered { open, .. } => {
                let media = prepared
                    .media
                    .take()
                    .ok_or_else(|| anyhow::Error::msg("native prepared media absent"))?;
                open(ready, lease, media)
            }
        }
    }
}
pub trait VoiceEngine {
    fn receive_signaling(&mut self, bytes: &[u8]) -> Result<()>;
    fn pop_signaling(&mut self) -> Result<Option<Vec<u8>>>;
    /// At most one paced 10ms media step; no catch-up on missed intervals.
    fn tick(&mut self) -> Result<()>;
    fn is_closed(&self) -> bool;
    fn stop(&mut self) -> Result<()>;
}

pub(super) enum CallEvent {
    Offer(NativeCallObservation, CallHeader),
    Withdraw(NativeIdentityEpoch, CallHeader),
    OutgoingMetadata(CallHeader),
    CreateRejected,
    Ready(VoiceReady),
    Signal(Vec<u8>),
    Terminal,
    HangingUp,
    Invalid,
}
struct ActiveCall {
    client: ClientId,
    identity: NativeIdentityEpoch,
    lease: NativeCallLease,
    accept: Option<Pending<TdOk>>,
    accepted: bool,
    ready: Option<VoiceReady>,
    ready_seen: bool,
    engine: Option<Box<dyn VoiceEngine>>,
    prepared: Option<PreparedInput>,
    signaling: Option<Pending<TdOk>>,
    signaling_deadline: Option<Instant>,
    early: VecDeque<Vec<u8>>,
    deadline: Instant,
}
/// An outgoing generation reserved before native creation. Only narrow
/// metadata can be retained before the exact typed local CallId returns.
struct CreatingCall {
    client: ClientId,
    identity: NativeIdentityEpoch,
    lease: NativeOutgoingCreateLease,
    pending: Option<Pending<TdCallId>>,
    local_id: Option<i32>,
    early: EarlyOutgoingMetadata,
    deadline: Instant,
}
#[derive(Default)]
struct EarlyOutgoingMetadata {
    header: Option<CallHeader>,
    lost_ready: bool,
}
impl EarlyOutgoingMetadata {
    fn observe(&mut self, header: CallHeader) -> Result<()> {
        ensure!(
            !self.header.as_ref().is_some_and(|previous| {
                previous.id != header.id
                    || (previous.unique_id.0 != 0 && previous.unique_id.0 != header.unique_id.0)
            }),
            "outgoing call metadata ambiguous"
        );
        self.lost_ready |= header.state() == "callStateReady";
        self.header = Some(header);
        Ok(())
    }

    fn take_for(&mut self, local: i32) -> Result<Option<CallHeader>> {
        let header = self.header.take();
        let lost_ready = std::mem::take(&mut self.lost_ready);
        let Some(header) = header.filter(|header| header.id == local) else {
            return Ok(None);
        };
        ensure!(
            !lost_ready || matches!(header.state(), "callStateDiscarded" | "callStateError"),
            "outgoing Ready preceded exact native receipt"
        );
        Ok(Some(header))
    }
}
struct Closing {
    client: ClientId,
    call_id: i32,
    unique_id: i64,
    outgoing: bool,
    pending: Option<Pending<TdOk>>,
    ack: bool,
    terminal: bool,
    deadline: Instant,
    #[cfg(feature = "native-calls")]
    recap_authority: Option<NativeCallAuthority>,
}
impl Closing {
    fn observe_terminal(
        &mut self,
        client: ClientId,
        enrollment: AccountEnrollment,
        header: &CallHeader,
    ) {
        if self.client == client
            && closing_terminal_matches(
                enrollment,
                self.outgoing,
                self.call_id,
                self.unique_id,
                header,
            )
        {
            self.terminal = true;
        }
    }
}
fn closing_terminal_matches(
    enrollment: AccountEnrollment,
    outgoing: bool,
    call_id: i32,
    unique_id: i64,
    header: &CallHeader,
) -> bool {
    header.owner_matches(enrollment, outgoing)
        && header.id == call_id
        && (unique_id == 0 || header.unique_id.0 == unique_id)
        && matches!(header.state(), "callStateDiscarded" | "callStateError")
}
pub(super) struct VoiceTransport {
    factory: VoiceEngineFactory,
    active: Option<ActiveCall>,
    creating: Option<CreatingCall>,
    closing: Option<Closing>,
    sealed: bool,
}
impl VoiceTransport {
    pub(super) fn new(factory: VoiceEngineFactory) -> Self {
        Self {
            factory,
            active: None,
            creating: None,
            closing: None,
            sealed: false,
        }
    }
    pub(super) fn occupied(&self) -> bool {
        self.active.is_some() || self.creating.is_some() || self.closing.is_some()
    }
    pub(super) fn has_active(&self) -> bool {
        self.active.is_some()
    }
    #[cfg(feature = "native-calls")]
    pub(super) fn input_route(&self) -> Option<&NativeInputRoute> {
        self.active.as_ref()?.prepared.as_ref()?.input.as_ref()
    }
    pub(super) fn wants_offer(&self) -> bool {
        !self.sealed && !self.occupied() && self.factory.is_ready()
    }
    pub(super) fn poll_interval_ms(&self) -> u16 {
        if self.occupied() { 2 } else { 50 }
    }

    fn bind_creating(
        &mut self,
        header: &CallHeader,
        channel: &TelegramAccountChannel,
    ) -> Result<()> {
        let creation = self
            .creating
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("outgoing creation absent"))?;
        ensure!(
            creation.pending.is_none()
                && creation.local_id == Some(header.id)
                && header.unique_id.0 != 0
                && Instant::now() < creation.deadline,
            "outgoing call receipt or metadata stale"
        );
        let lease = channel.bind_native_outgoing_call_now(
            creation.identity,
            &creation.lease,
            header
                .owner_id()
                .ok_or_else(|| anyhow::Error::msg("outgoing peer absent"))?,
            header.id,
            header.unique_id.0,
            creation.deadline,
        )?;
        let creation = self
            .creating
            .take()
            .ok_or_else(|| anyhow::Error::msg("outgoing creation absent"))?;
        // Allocate the local route only after the exact typed outgoing
        // receipt and persistent call ID are bound. Preserve the bound
        // lease on failure so the existing Invalid/stop path discards it.
        let prepared = self.factory.prepare_for_call(&lease).ok().filter(|_| {
            Instant::now() < creation.deadline
                && self.factory.is_ready()
                && lease.check_current(creation.identity).is_ok()
        });
        let prepared_ok = prepared.is_some();
        self.active = Some(ActiveCall {
            client: creation.client,
            identity: creation.identity,
            lease,
            accept: None,   // outgoing never invokes AcceptCall
            accepted: true, // exact native CreateCall receipt, not remote answer
            ready: None,
            ready_seen: false,
            engine: None,
            prepared,
            signaling: None,
            signaling_deadline: None,
            early: VecDeque::new(),
            deadline: creation.deadline,
        });
        ensure!(prepared_ok, "native outgoing prepared media unavailable");
        Ok(())
    }

    /// Borrowed native callback. Project Ready secrets/signaling only after
    /// the exact current actor lease is checked synchronously.
    pub(super) fn update(
        &mut self,
        client: ClientId,
        expected: ClientId,
        update: &ProjectedUpdate<'_>,
        enrollment: AccountEnrollment,
        identity: Option<NativeIdentityEpoch>,
        observed: Option<NativeCallObservation>,
        channel: &TelegramAccountChannel,
    ) -> std::result::Result<Option<CallEvent>, Error> {
        if client != expected {
            return Ok(None);
        }
        match update.kind() {
            "updateCall" => {
                let header = update.project::<CallHeaderEnvelope>()?.call;
                if let Some(closing) = self.closing.as_mut() {
                    closing.observe_terminal(client, enrollment, &header);
                    return Ok(None);
                }
                if let Some(creation) = self.creating.as_mut() {
                    if creation.client != client {
                        return Ok(Some(CallEvent::Invalid));
                    }
                    if let Some(local) = creation.local_id {
                        if header.id != local {
                            return Ok(None);
                        }
                        if !header.owner_matches(enrollment, true) {
                            return Ok(Some(CallEvent::Invalid));
                        }
                        match header.state() {
                            "callStateDiscarded" | "callStateError" => {
                                return Ok(Some(CallEvent::Terminal));
                            }
                            "callStateHangingUp" => return Ok(Some(CallEvent::HangingUp)),
                            "callStatePending" if header.unique_id.0 == 0 => return Ok(None),
                            "callStatePending" | "callStateExchangingKeys" | "callStateReady" => {}
                            _ => return Ok(Some(CallEvent::Invalid)),
                        }
                        // Ready may be the first observed nonzero persistent
                        // ID. Bind synchronously before the borrowed key body.
                        if self.bind_creating(&header, channel).is_err() {
                            return Ok(Some(CallEvent::Invalid));
                        }
                    } else {
                        if !header.owner_matches(enrollment, true) {
                            return Ok(None);
                        }
                        // One bounded metadata-only candidate while the exact
                        // CreateCall result is pending. Never retain Ready
                        // secrets or early signaling for later replay.
                        if creation.early.observe(header).is_err() {
                            return Ok(Some(CallEvent::Invalid));
                        }
                        return Ok(None);
                    }
                }
                if let Some(active) = self.active.as_ref() {
                    if active.client != client {
                        return Ok(Some(CallEvent::Invalid));
                    }
                    if header.id != active.lease.call_id() {
                        return Ok(None);
                    }
                    if !header.matches(active.lease.call_id(), active.lease.unique_id())
                        || !header.owner_matches(enrollment, active.lease.outgoing())
                    {
                        return Ok(Some(CallEvent::Invalid));
                    }
                    match header.state() {
                        "callStateDiscarded" | "callStateError" => {
                            return Ok(Some(CallEvent::Terminal));
                        }
                        "callStateHangingUp" => return Ok(Some(CallEvent::HangingUp)),
                        "callStatePending" | "callStateExchangingKeys" if !active.ready_seen => {
                            return Ok(None);
                        }
                        "callStateReady" => {
                            if active.ready_seen || Instant::now() >= active.deadline {
                                return Ok(Some(CallEvent::Invalid));
                            }
                            if channel
                                .check_native_call_now(active.identity, active.lease.authority())
                                .is_err()
                                || Instant::now() >= active.deadline
                            {
                                return Ok(Some(CallEvent::Invalid));
                            }
                            let ready = update
                                .project::<ReadyEnvelope>()?
                                .into_ready(active.lease.call_id(), active.lease.unique_id());
                            return Ok(Some(match ready {
                                Ok(ready) => CallEvent::Ready(ready),
                                Err(_) => CallEvent::Invalid,
                            }));
                        }
                        _ => return Ok(Some(CallEvent::Invalid)),
                    }
                }
                if !header.correct_owner(enrollment) {
                    return Ok(None);
                }
                if header.state() == "callStatePending" && !self.sealed {
                    if let Some(observed) = observed {
                        return Ok(Some(CallEvent::Offer(observed, header)));
                    }
                } else if let Some(identity) = identity {
                    return Ok(Some(CallEvent::Withdraw(identity, header)));
                }
                Ok(None)
            }
            "updateNewCallSignalingData" => {
                if let Some(creation) = self.creating.as_ref() {
                    let header = update.project::<SignalHeader>()?;
                    if creation
                        .local_id
                        .is_none_or(|local| local == header.call_id)
                    {
                        // No exact bound call can authorize this signaling body.
                        return Ok(Some(CallEvent::Invalid));
                    }
                    return Ok(None);
                }
                let Some(active) = self.active.as_ref() else {
                    return Ok(None);
                };
                let header = update.project::<SignalHeader>()?;
                if active.client != client || header.call_id != active.lease.call_id() {
                    return Ok(None);
                }
                if channel
                    .check_native_call_now(active.identity, active.lease.authority())
                    .is_err()
                    || (active.engine.is_none() && Instant::now() >= active.deadline)
                {
                    return Ok(Some(CallEvent::Invalid));
                }
                let signal = update.project::<SignalEnvelope>()?;
                if signal.call_id != header.call_id {
                    return Ok(Some(CallEvent::Invalid));
                }
                Ok(Some(CallEvent::Signal(signal.into_data())))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn matches_reply(&self, reply: &ProjectedReply<'_>) -> bool {
        self.creating
            .as_ref()
            .is_some_and(|creation| creation.pending.as_ref().is_some_and(|p| reply.matches(p)))
            || self.active.as_ref().is_some_and(|a| {
                a.accept.as_ref().is_some_and(|p| reply.matches(p))
                    || a.signaling.as_ref().is_some_and(|p| reply.matches(p))
            })
            || self
                .closing
                .as_ref()
                .is_some_and(|c| c.pending.as_ref().is_some_and(|p| reply.matches(p)))
    }
    pub(super) fn reply(&mut self, reply: ProjectedReply<'_>) -> Option<CallEvent> {
        if let Some(creation) = self.creating.as_mut()
            && creation.pending.as_ref().is_some_and(|p| reply.matches(p))
        {
            let key = creation.pending.take()?;
            let id = match reply.decode(&key) {
                Ok(TdCallId::CallId { id }) if id > 0 => id,
                // A definite native refusal, with no matching early metadata,
                // is not a possibly-created call. Keep the text host alive.
                Err(Error::Server { .. }) if creation.early.header.is_none() => {
                    return Some(CallEvent::CreateRejected);
                }
                _ => return Some(CallEvent::Invalid),
            };
            creation.local_id = Some(id);
            return match creation.early.take_for(id) {
                Ok(Some(header)) => Some(CallEvent::OutgoingMetadata(header)),
                Ok(None) => None,
                Err(_) => Some(CallEvent::Invalid),
            };
        }
        if let Some(active) = self.active.as_mut() {
            if active.accept.as_ref().is_some_and(|p| reply.matches(p)) {
                let key = active.accept.take()?;
                if matches!(reply.decode(&key), Ok(TdOk::Ok)) {
                    active.accepted = true;
                    return None;
                }
                return Some(CallEvent::Invalid);
            }
            if active.signaling.as_ref().is_some_and(|p| reply.matches(p)) {
                let key = active.signaling.take()?;
                active.signaling_deadline = None;
                if matches!(reply.decode(&key), Ok(TdOk::Ok)) {
                    return None;
                }
                return Some(CallEvent::Invalid);
            }
        }
        if let Some(closing) = self.closing.as_mut()
            && closing.pending.as_ref().is_some_and(|p| reply.matches(p))
        {
            let key = closing.pending.take()?;
            if matches!(reply.decode(&key), Ok(TdOk::Ok)) {
                closing.ack = true;
            } else {
                self.sealed = true;
            }
        }
        None
    }

    pub(super) async fn record_incoming_offer(
        &self,
        channel: &TelegramAccountChannel,
        observed: NativeCallObservation,
        peer: u64,
        call_id: i32,
        unique_id: i64,
    ) -> Result<bool> {
        if self.factory.managed_answer.is_some() {
            channel
                .admit_native_incoming_call(observed, peer, call_id, unique_id)
                .await
        } else {
            channel
                .record_native_incoming_call(observed, peer, call_id, unique_id)
                .await
        }
    }

    pub(super) fn managed_answer_current(&self) -> bool {
        self.factory
            .managed_answer
            .as_ref()
            .is_none_or(|current| current())
    }

    pub(super) fn handle(
        &mut self,
        event: CallEvent,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
    ) -> Result<()> {
        match event {
            CallEvent::Offer(observed, header) => {
                // A missing/revoked grant or replay is an application denial,
                // never a reason to invoke the native accept API.
                let _ = runtime.block_on(
                    self.record_incoming_offer(
                        channel,
                        observed,
                        header
                            .owner_id()
                            .ok_or_else(|| anyhow::Error::msg("account call peer invalid"))?,
                        header.id,
                        header.unique_id.0,
                    ),
                );
            }
            CallEvent::Withdraw(identity, header) => {
                let _ = runtime.block_on(channel.withdraw_native_incoming_call(
                    identity,
                    header.id,
                    header.unique_id.0,
                ));
            }
            CallEvent::OutgoingMetadata(header) => match header.state() {
                "callStateDiscarded" | "callStateError" => {
                    self.stop(native, channel, runtime, true)?
                }
                "callStateHangingUp" => self.hanging_up(native, channel, runtime)?,
                "callStatePending" if header.unique_id.0 == 0 => {}
                "callStatePending" | "callStateExchangingKeys" => {
                    if self.bind_creating(&header, channel).is_err() {
                        self.stop(native, channel, runtime, false)?;
                    }
                }
                _ => self.stop(native, channel, runtime, false)?,
            },
            CallEvent::CreateRejected => {
                // A verified refusal never assigned a native local call ID.
                // Retire only this reservation; no DiscardCall is necessary.
                report_stop("native_create_rejected");
                self.stop(native, channel, runtime, true)?;
            }
            CallEvent::Ready(ready) => {
                let Some(active) = self.active.as_mut() else {
                    return Ok(());
                };
                active.ready_seen = true;
                active.ready = Some(ready);
            }
            CallEvent::Signal(bytes) => {
                let Some(active) = self.active.as_mut() else {
                    return Ok(());
                };
                if let Some(engine) = active.engine.as_mut() {
                    if runtime
                        .block_on(
                            channel.check_native_call(active.identity, active.lease.authority()),
                        )
                        .is_err()
                        || engine.receive_signaling(&bytes).is_err()
                    {
                        self.stop(native, channel, runtime, false)?;
                    }
                } else if active.early.len() < EARLY_SIGNALS {
                    active.early.push_back(bytes);
                } else {
                    self.stop(native, channel, runtime, false)?;
                }
            }
            CallEvent::Terminal => {
                report_stop("native_terminal");
                #[cfg(feature = "native-calls")]
                if let Some(active) = self.active.as_ref() {
                    let authority = active.lease.authority();
                    if runtime
                        .block_on(channel.confirm_native_call_terminal(authority))
                        .is_err()
                    {
                        channel.abort_native_call_recap(authority);
                    }
                }
                self.stop(native, channel, runtime, true)?;
            }
            CallEvent::HangingUp => {
                report_stop("native_hanging_up");
                self.hanging_up(native, channel, runtime)?;
            }
            CallEvent::Invalid => {
                report_stop("native_event_invalid");
                self.stop(native, channel, runtime, false)?;
            }
        }
        Ok(())
    }

    fn hanging_up(
        &mut self,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
    ) -> Result<()> {
        let target = self
            .active
            .as_ref()
            .map(|active| {
                (
                    active.client,
                    active.lease.call_id(),
                    active.lease.unique_id(),
                    active.lease.outgoing(),
                )
            })
            .or_else(|| {
                self.creating.as_ref().and_then(|creation| {
                    creation
                        .local_id
                        .map(|local| (creation.client, local, 0, true))
                })
            });
        if let Some((client, call_id, unique_id, outgoing)) = target {
            let deadline = Instant::now()
                .checked_add(CLOSE_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("call close deadline overflow"))?;
            self.closing = Some(Closing {
                client,
                call_id,
                unique_id,
                outgoing,
                pending: None,
                ack: true,
                terminal: false,
                deadline,
                #[cfg(feature = "native-calls")]
                recap_authority: self.active.as_ref().map(|active| active.lease.authority()),
            });
        }
        self.stop(native, channel, runtime, true)
    }

    fn start_outgoing(
        &mut self,
        native: &mut Native,
        client: ClientId,
        identity: NativeIdentityEpoch,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
    ) -> Result<()> {
        let Some(lease) = runtime.block_on(channel.take_native_outgoing_call(identity))? else {
            return Ok(());
        };
        if Instant::now() >= lease.deadline()
            || !self.factory.is_ready()
            || runtime
                .block_on(channel.check_native_call(identity, lease.authority()))
                .is_err()
        {
            let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
            return Ok(());
        }
        let deadline = Instant::now()
            .checked_add(HANDSHAKE_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("outgoing call deadline overflow"))?
            .min(lease.deadline());
        let request = outgoing_create_request(lease.peer_id())?;
        if !self.managed_answer_current()
            || !self.factory.is_ready()
            || lease.cancellation().is_cancelled()
            || Instant::now() >= deadline
        {
            let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
            return Ok(());
        }
        let pending = match native.send(client, &request) {
            Ok(pending) => pending,
            Err(_) => {
                let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                self.sealed = true;
                anyhow::bail!("native outgoing creation outcome unknown");
            }
        };
        self.creating = Some(CreatingCall {
            client,
            identity,
            lease,
            pending: Some(pending),
            local_id: None,
            early: EarlyOutgoingMetadata::default(),
            deadline,
        });
        Ok(())
    }

    /// New native acceptance only on an idle receive. An already accepted
    /// call must make paced media/signaling progress even during unrelated
    /// TDLib event traffic, after processing the current event.
    pub(super) fn progress(
        &mut self,
        native: &mut Native,
        client: ClientId,
        identity: Option<NativeIdentityEpoch>,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
        idle: bool,
    ) -> Result<()> {
        self.check_lifecycle(native, channel, runtime)?;
        if self.sealed || self.closing.is_some() || self.creating.is_some() {
            return Ok(());
        }
        if self.active.is_none() {
            if !idle || !self.factory.is_ready() {
                return Ok(());
            }
            let Some(identity) = identity else {
                return Ok(());
            };
            let Some(lease) = runtime.block_on(channel.take_native_incoming_call(identity))? else {
                return self.start_outgoing(native, client, identity, channel, runtime);
            };
            if Instant::now() >= lease.deadline()
                || !self.factory.is_ready()
                || runtime
                    .block_on(channel.check_native_call(identity, lease.authority()))
                    .is_err()
            {
                let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                return Ok(());
            }
            let prepared = match self.factory.prepare_for_call(&lease) {
                Ok(prepared) => prepared,
                Err(_) => {
                    let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                    return Ok(());
                }
            };
            if !self.managed_answer_current()
                || Instant::now() >= lease.deadline()
                || !self.factory.is_ready()
                || lease.check_current(identity).is_err()
            {
                let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                return Ok(());
            }
            let deadline = Instant::now()
                .checked_add(HANDSHAKE_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("call deadline overflow"))?;
            let pending = match native.send(
                client,
                &AcceptCall {
                    call_id: lease.call_id(),
                    protocol: Some(Box::new(call_wire::protocol())),
                },
            ) {
                Ok(pending) => pending,
                Err(_) => {
                    let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                    self.sealed = true;
                    return Ok(());
                }
            };
            self.active = Some(ActiveCall {
                client,
                identity,
                lease,
                accept: Some(pending),
                accepted: false,
                ready: None,
                ready_seen: false,
                engine: None,
                prepared: Some(prepared),
                signaling: None,
                signaling_deadline: None,
                early: VecDeque::new(),
                deadline,
            });
            return Ok(());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        // This liveness test is on every active receive iteration. Do
        // not block the paced media owner on the actor queue for a grant
        // whose exact lease token already carries committed revocation.
        if !identity.is_some_and(|identity| active.lease.check_current(identity).is_ok()) {
            report_stop("native_actor_authority");
            return self.stop(native, channel, runtime, false);
        }
        if active.engine.is_none()
            && active.accepted
            && let Some(ready) = active.ready.take()
        {
            // Opening a real or custom factory remains a new privileged
            // boundary, unlike the subsequent routine PCM cadence.
            if runtime
                .block_on(channel.check_native_call(active.identity, active.lease.authority()))
                .is_err()
            {
                report_stop("native_actor_authority");
                return self.stop(native, channel, runtime, false);
            }
            let Some(prepared) = active.prepared.as_mut() else {
                return self.stop(native, channel, runtime, false);
            };
            match self.factory.open(ready, &active.lease, prepared) {
                Ok(mut engine) => {
                    while let Some(bytes) = active.early.pop_front() {
                        if engine.receive_signaling(&bytes).is_err() {
                            let _ = engine.stop();
                            return self.stop(native, channel, runtime, false);
                        }
                    }
                    active.engine = Some(engine);
                }
                Err(_) => return self.stop(native, channel, runtime, false),
            }
        }
        if let Some(engine) = active.engine.as_mut() {
            if engine.is_closed() {
                report_stop("native_engine_closed");
                return self.stop_with_provider_end(native, channel, runtime, false, true);
            }
            if let Err(error) = engine.tick() {
                // Emit only known fixed messages, never raw native errors.
                let reason = match error.to_string().as_str() {
                    "native voice cadence overrun" => "cadence_overrun",
                    "native voice failed" => "native_failed",
                    "native voice closed state" => "native_closed",
                    "native voice initial connect timeout" => "native_initial_connect_timeout",
                    "native voice reconnecting after establishment" => {
                        "native_reconnecting_after_established"
                    }
                    "native voice waiting after establishment" => {
                        "native_waiting_after_established"
                    }
                    "native voice closed" => "media_closed",
                    "native voice playback epoch changed" => "playback_epoch_changed",
                    "native playback fence retired or lost" => "playback_fence_lost",
                    "native capture freshness invalid" => "capture_freshness",
                    "native capture sequence invalid" => "capture_sequence_invalid",
                    "native playback acceptance sequence invalid" => {
                        "playback_acceptance_sequence_invalid"
                    }
                    "native playback consumption sequence invalid" => {
                        "playback_consumption_sequence_invalid"
                    }
                    "native playback fence absent" => "playback_fence_absent",
                    "overlapping native playback fences" => "overlapping_playback_fences",
                    "owned speech media closed" => "owned_media_closed",
                    _ => "native_tick_failed",
                };
                report_stop(reason);
                return self.stop(native, channel, runtime, false);
            }
            if active.signaling.is_none() {
                let bytes = match engine.pop_signaling() {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => return Ok(()),
                    Err(_) => return self.stop(native, channel, runtime, false),
                };
                if bytes.is_empty()
                    || bytes.len() > call_wire::MAX_SIGNAL
                    || runtime
                        .block_on(
                            channel.check_native_call(active.identity, active.lease.authority()),
                        )
                        .is_err()
                {
                    return self.stop(native, channel, runtime, false);
                }
                match native.send(
                    client,
                    &SendCallSignalingData {
                        call_id: active.lease.call_id(),
                        data: Bytes(bytes),
                    },
                ) {
                    Ok(pending) => {
                        active.signaling = Some(pending);
                        active.signaling_deadline = Instant::now().checked_add(CLOSE_TIMEOUT);
                        if active.signaling_deadline.is_none() {
                            return self.stop(native, channel, runtime, false);
                        }
                    }
                    Err(_) => return self.stop(native, channel, runtime, false),
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_lifecycle(
        &mut self,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
    ) -> Result<()> {
        if self.creating.as_ref().is_some_and(|creation| {
            creation.lease.cancellation().is_cancelled()
                || !self.factory.is_ready()
                || Instant::now() >= creation.deadline
        }) {
            self.stop(native, channel, runtime, false)?;
        }
        let active_stop = self.active.as_ref().and_then(|a| {
            if a.lease.cancellation().is_cancelled() {
                Some("lease_revoked")
            } else if !self.factory.is_ready() {
                Some("dispatcher_unavailable")
            } else if a.engine.as_ref().is_some_and(|engine| engine.is_closed()) {
                Some("engine_closed")
            } else if a
                .signaling_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                Some("signaling_deadline")
            } else if a.engine.is_none() && Instant::now() >= a.deadline {
                Some("native_ready_deadline")
            } else {
                None
            }
        });
        if let Some(reason) = active_stop {
            report_stop(reason);
            self.stop_with_provider_end(
                native,
                channel,
                runtime,
                false,
                reason == "engine_closed",
            )?;
        }
        if self
            .closing
            .as_ref()
            .is_some_and(|c| c.ack && c.terminal || Instant::now() >= c.deadline)
            && let Some(mut closing) = self.closing.take()
        {
            if let Some(pending) = closing.pending.take() {
                native.retire(pending);
            }
            #[cfg(feature = "native-calls")]
            if let Some(authority) = closing.recap_authority.take()
                && (!(closing.ack && closing.terminal)
                    || runtime
                        .block_on(channel.confirm_native_call_terminal(authority))
                        .is_err())
            {
                channel.abort_native_call_recap(authority);
            }
            if !(closing.ack && closing.terminal) {
                self.sealed = true;
            }
        }
        Ok(())
    }
    pub(super) fn stop(
        &mut self,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
        remote_terminal: bool,
    ) -> Result<()> {
        self.stop_with_provider_end(native, channel, runtime, remote_terminal, false)
    }

    fn stop_with_provider_end(
        &mut self,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
        remote_terminal: bool,
        provider_closed: bool,
    ) -> Result<()> {
        #[cfg(not(feature = "native-calls"))]
        let _ = provider_closed;
        if let Some(mut creation) = self.creating.take() {
            let _ = runtime.block_on(channel.stop_native_call(creation.lease.authority()));
            if let Some(pending) = creation.pending.take() {
                native.retire(pending);
            }
            if !remote_terminal {
                let Some(call_id) = creation.local_id else {
                    self.sealed = true;
                    // No exact typed local ID, so there is no safe DiscardCall.
                    // Propagate to host shutdown; no automatic retry.
                    anyhow::bail!("native outgoing creation outcome unknown");
                };
                self.discard_exact(native, creation.client, call_id, 0, true)?;
            }
            return Ok(());
        }
        let Some(mut call) = self.active.take() else {
            return Ok(());
        };
        // A generic engine closure is not completion. Preserve only a
        // provider's explicit acknowledged normal end until DiscardCall's
        // exact ack+terminal. All other local stops abandon recap custody.
        #[cfg(feature = "native-calls")]
        let normal_provider_end = !remote_terminal
            && provider_closed
            && channel.native_recap_provider_ended(call.lease.authority());
        #[cfg(feature = "native-calls")]
        if !remote_terminal && !normal_provider_end {
            channel.abort_native_call_recap(call.lease.authority());
        }
        let _ = runtime.block_on(channel.stop_native_call(call.lease.authority()));
        if let Some(pending) = call.accept.take() {
            native.retire(pending);
        }
        if let Some(pending) = call.signaling.take() {
            native.retire(pending);
        }
        if !remote_terminal {
            let result = self.discard_exact(
                native,
                call.client,
                call.lease.call_id(),
                call.lease.unique_id(),
                call.lease.outgoing(),
            );
            #[cfg(feature = "native-calls")]
            if normal_provider_end {
                if result.is_ok()
                    && let Some(closing) = self.closing.as_mut()
                {
                    closing.recap_authority = Some(call.lease.authority());
                } else {
                    channel.abort_native_call_recap(call.lease.authority());
                }
            }
            result?;
        }
        if let Some(mut engine) = call.engine.take()
            && engine.stop().is_err()
        {
            self.sealed = true;
        }
        Ok(())
    }
    // Cleanup only a previously accepted or typed-created exact local call.
    fn discard_exact(
        &mut self,
        native: &mut Native,
        client: ClientId,
        call_id: i32,
        unique_id: i64,
        outgoing: bool,
    ) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(CLOSE_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("call close deadline overflow"))?;
        match native.send(
            client,
            &DiscardCall {
                call_id,
                is_disconnected: true,
                invite_link: String::new(),
                duration: 0,
                is_video: false,
                connection_id: Int64(0),
            },
        ) {
            Ok(pending) => {
                self.closing = Some(Closing {
                    client,
                    call_id,
                    unique_id,
                    outgoing,
                    pending: Some(pending),
                    ack: false,
                    terminal: false,
                    deadline,
                    #[cfg(feature = "native-calls")]
                    recap_authority: None,
                });
            }
            Err(_) => self.sealed = true,
        }
        Ok(())
    }

    pub(super) fn shutdown(
        &mut self,
        native: &mut Native,
        channel: &TelegramAccountChannel,
        runtime: &Handle,
    ) {
        let _ = self.stop(native, channel, runtime, false);
        if let Some(mut closing) = self.closing.take() {
            #[cfg(feature = "native-calls")]
            if let Some(authority) = closing.recap_authority.take() {
                channel.abort_native_call_recap(authority);
            }
            if let Some(pending) = closing.pending.take() {
                native.retire(pending);
            }
        }
        self.sealed = true;
    }
}

#[cfg(test)]
mod recap_terminal_tests {
    use super::*;
    #[test]
    fn closing_terminal_requires_exact_typed_call_not_hanging_up_or_another_call() {
        let enrollment = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let typed = |id: i32, unique: i64, peer: u64, outgoing: bool, state: &str| {
            serde_json::from_value::<CallHeaderEnvelope>(serde_json::json!({
                "call": {"@type":"call", "id":id, "unique_id":unique.to_string(),
                    "user_id":peer, "is_outgoing":outgoing, "is_video":false,
                    "state":{"@type":state}}
            }))
            .unwrap()
            .call
        };
        assert!(!closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(7, -9, 42, false, "callStateHangingUp")
        ));
        assert!(!closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(8, -9, 42, false, "callStateDiscarded")
        ));
        assert!(!closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(7, -10, 42, false, "callStateDiscarded")
        ));
        assert!(!closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(7, -9, 43, false, "callStateDiscarded")
        ));
        assert!(!closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(7, -9, 42, true, "callStateDiscarded")
        ));
        assert!(closing_terminal_matches(
            enrollment,
            false,
            7,
            -9,
            &typed(7, -9, 42, false, "callStateDiscarded")
        ));
    }
}

#[cfg(all(test, feature = "gpt-subscription-rtc", unix))]
mod named_factory_tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{os::unix::fs::PermissionsExt, sync::Arc};
    use zeroclaw_api::channel::Channel;
    use zeroclaw_channels::{
        orchestrator::NativeAccountRegistration, speech_to_speech::media::PlaybackMode,
        telegram_account::VerifiedIdentity,
    };

    #[tokio::test]
    #[ignore = "run explicitly with the pinned C ABI test fixture, not an official native shim"]
    async fn native_gpt_factory_refusal_closes_the_exact_owned_call() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let enrollment = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let (channel, _outbound) = TelegramAccountChannel::open(
            "private".into(),
            enrollment,
            dir.path().join("receipt.sqlite"),
        )
        .await
        .unwrap();
        let channel = Arc::new(channel);
        let mut registration = NativeAccountRegistration::new(channel.clone(), "agent".into())
            .await
            .unwrap();
        let route = registration
            .register_voice_route(PlaybackMode::Legacy)
            .unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let broker = route.broker().clone();
        let listener = ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !route.is_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let identity = channel.begin_authorization().await.unwrap();
        let epoch = channel
            .verify_native_identity(
                identity,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let consent = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(consent).await.unwrap();
        let observed = channel.begin_native_call_observation(epoch).await.unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(epoch)
            .await
            .unwrap()
            .unwrap();

        let ready = serde_json::from_value::<ReadyEnvelope>(serde_json::json!({
            "call": {"id":7, "unique_id":"-9", "state":{
                "@type":"callStateReady", "encryption_key":STANDARD.encode([0u8;256]),
                "allow_p2p":true, "servers":[],
                "protocol":{"@type":"callProtocol","udp_p2p":true,"udp_reflector":true,
                    "min_layer":65,"max_layer":92,"library_versions":["11.0.0"]}
            }}
        }))
        .unwrap()
        .into_ready(7, -9)
        .unwrap();

        let (exchange_tx, mut exchange_rx) = tokio::sync::mpsc::channel(2);
        let runtime = Handle::current();
        let thread = std::thread::spawn(move || {
            let mut factory =
                super::super::tgcalls_engine::registered_gpt_voice(route, runtime, move || {
                    let events = exchange_tx.clone();
                    Ok(move |offer: String| async move {
                        // Only inspect the synthetic local SDP shape. Never
                        // send it to a provider or expose its content in logs.
                        ensure!(offer.starts_with("v=0"), "fixture local offer absent");
                        events.send(()).await?;
                        anyhow::bail!("synthetic subscription exchange refused")
                    })
                });
            // This test is explicitly run alone under the pinned ABI fixture.
            // Change the live policy after factory construction, then restore
            // it even if the readiness assertion fails.
            use zeroclaw_config::schema::{
                ProxyConfig, runtime_proxy_config, set_runtime_proxy_config,
            };
            struct RestoreProxy(ProxyConfig);
            impl Drop for RestoreProxy {
                fn drop(&mut self) {
                    set_runtime_proxy_config(self.0.clone());
                }
            }
            let previous = RestoreProxy(runtime_proxy_config());
            set_runtime_proxy_config(ProxyConfig {
                enabled: true,
                https_proxy: Some("http://127.0.0.1:9".into()),
                ..Default::default()
            });
            assert!(
                !factory.is_ready(),
                "a new configured proxy must block direct voice"
            );
            drop(previous);
            assert!(factory.is_ready());
            let mut prepared = factory.prepare_for_call(&lease).unwrap();
            let mut engine = factory.open(ready, &lease, &mut prepared).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while !engine.is_closed() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let closed = engine.is_closed();
            engine.stop().unwrap();
            assert!(closed, "refused exact provider did not close native media");
            lease
        });
        let offered = tokio::time::timeout(Duration::from_secs(25), exchange_rx.recv()).await;
        let lease = tokio::task::spawn_blocking(move || thread.join().unwrap())
            .await
            .unwrap();
        assert!(
            matches!(offered, Ok(Some(()))),
            "local synthetic exchange not reached"
        );
        assert!(
            matches!(
                tokio::time::timeout(Duration::from_secs(2), exchange_rx.recv()).await,
                Ok(None)
            ),
            "exchange was repeated or retained"
        );
        channel.stop_native_call(lease.authority()).await.unwrap();
        listener.abort();
        drop(registration);
        channel.close().await.unwrap();
    }
}

#[cfg(test)]
mod outgoing_tests {
    use super::*;
    #[test]
    fn outgoing_create_wire_uses_typed_owner_voice_only_and_receipt() {
        use tdlib_native::Request;
        assert_eq!(CreateCall::METHOD, "createCall");
        let request = outgoing_create_request(42).unwrap();
        let wire = serde_json::to_value(request).unwrap();
        assert_eq!(wire["@type"], "createCall");
        assert_eq!(wire["user_id"], 42);
        assert_eq!(wire["is_video"], false);
        assert_eq!(wire["protocol"]["@type"], "callProtocol");
        let receipt: <CreateCall as Request>::Response =
            serde_json::from_value(serde_json::json!({"@type": "callId", "id": 7})).unwrap();
        assert!(matches!(receipt, TdCallId::CallId { id: 7 }));
    }

    fn outgoing_header(local: i32, unique: i64, state: &str) -> CallHeader {
        let value = serde_json::json!({
            "call": {
                "@type": "call",
                "id": local,
                "unique_id": unique.to_string(),
                "user_id": 42,
                "is_outgoing": true,
                "is_video": false,
                "state": { "@type": state }
            }
        });
        serde_json::from_value::<CallHeaderEnvelope>(value)
            .unwrap()
            .call
    }

    #[test]
    fn outgoing_early_metadata_binds_only_exact_local_receipt_and_never_replays_ready() {
        let mut early = EarlyOutgoingMetadata::default();
        early
            .observe(outgoing_header(7, 0, "callStatePending"))
            .unwrap();
        early
            .observe(outgoing_header(7, -9, "callStateExchangingKeys"))
            .unwrap();
        assert!(early.take_for(8).unwrap().is_none());

        early
            .observe(outgoing_header(7, 0, "callStatePending"))
            .unwrap();
        early
            .observe(outgoing_header(7, -9, "callStateExchangingKeys"))
            .unwrap();
        let exact = early.take_for(7).unwrap().unwrap();
        assert_eq!((exact.id, exact.unique_id.0), (7, -9));

        early
            .observe(outgoing_header(7, -9, "callStatePending"))
            .unwrap();
        assert!(
            early
                .observe(outgoing_header(7, -10, "callStateExchangingKeys"))
                .is_err()
        );
        assert!(early.take_for(8).unwrap().is_none());

        early
            .observe(outgoing_header(8, -10, "callStateReady"))
            .unwrap();
        assert!(early.take_for(8).is_err());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    use tokio_util::sync::CancellationToken;
    use zeroclaw_channels::{
        orchestrator::NativeAccountRegistration, telegram_account::VerifiedIdentity,
    };

    struct FixtureEngine(CancellationToken);
    impl VoiceEngine for FixtureEngine {
        fn receive_signaling(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn pop_signaling(&mut self) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn tick(&mut self) -> Result<()> {
            Ok(())
        }
        fn is_closed(&self) -> bool {
            self.0.is_cancelled()
        }
        fn stop(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn negotiated_ready(lease: &NativeCallLease) -> VoiceReady {
        // Typed metadata projected at the actual Ready boundary. The fixture
        // uses documentation-only IP/key data; no native library is loaded.
        let body = serde_json::json!({
            "call": {
                "@type": "call",
                "id": lease.call_id(),
                "unique_id": lease.unique_id().to_string(),
                "user_id": 42,
                "is_outgoing": false,
                "is_video": false,
                "state": {
                    "@type": "callStateReady",
                    "encryption_key": STANDARD.encode([7u8; 256]),
                    "allow_p2p": false,
                    "protocol": {
                        "@type": "callProtocol",
                        "udp_p2p": true,
                        "udp_reflector": true,
                        "min_layer": 65,
                        "max_layer": 92,
                        "library_versions": [call_wire::VOICE_VERSION]
                    },
                    "servers": [{
                        "@type": "callServer",
                        "id": "99",
                        "ip_address": "192.0.2.1",
                        "ipv6_address": "",
                        "port": 443,
                        "type": {
                            "@type": "callServerTypeTelegramReflector",
                            "peer_tag": STANDARD.encode([1u8; 16]),
                            "is_tcp": true
                        }
                    }]
                }
            }
        });
        serde_json::from_value::<ReadyEnvelope>(body)
            .unwrap()
            .into_ready(lease.call_id(), lease.unique_id())
            .unwrap()
    }

    #[tokio::test]
    async fn native_voice_factory_rechecks_dispatcher_readiness_before_opening_accepted_lease() {
        // Real actor and SQLite receipt owner, but no TDLib ClientId, network
        // or audio device. Voice-only admission doesn't need a text-date wait.
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (channel, _outbound) = TelegramAccountChannel::open(
            "fixture".into(),
            crate::test_support::ENROLLMENT,
            dir.path().join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let channel = Arc::new(channel);
        let _registration = NativeAccountRegistration::new(channel.clone(), "agent".into())
            .await
            .unwrap();
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let identity = channel
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let chat = channel.prepare_native_chat_consent().await.unwrap();
        channel.grant_native_chat_consent(chat).await.unwrap();
        let voice = channel.prepare_native_voice_consent().await.unwrap();
        channel.grant_native_voice_consent(voice).await.unwrap();
        let observed = channel
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            channel
                .record_native_incoming_call(observed, 42, 7, -9)
                .await
                .unwrap()
        );
        let offer = channel
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        channel.accept_native_incoming_call(offer).await.unwrap();
        let lease = channel
            .take_native_incoming_call(identity)
            .await
            .unwrap()
            .unwrap();

        let ready = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let readiness = ready.clone();
        let opened = calls.clone();
        let mut transport = VoiceTransport::new(VoiceEngineFactory::new(
            move || readiness.load(Ordering::Acquire),
            move |negotiated, admitted| {
                assert_eq!(admitted.call_id(), 7);
                assert_eq!(admitted.unique_id(), -9);
                assert!(admitted.generation() > 0);
                assert!(!admitted.cancellation().is_cancelled());
                assert_eq!(negotiated.key(), &[7; 256]);
                assert_eq!(negotiated.servers.len(), 1);
                assert_eq!(negotiated.servers[0].host, "192.0.2.1");
                assert!(!negotiated.enable_p2p);
                opened.fetch_add(1, Ordering::AcqRel);
                Ok(Box::new(FixtureEngine(admitted.cancellation())))
            },
        ));
        assert!(!transport.wants_offer());
        assert!(!transport.occupied());
        assert!(transport.factory.prepare_for_call(&lease).is_err());
        assert_eq!(calls.load(Ordering::Acquire), 0);

        ready.store(true, Ordering::Release);
        assert!(transport.wants_offer());
        channel
            .check_native_call(identity, lease.authority())
            .await
            .unwrap();
        let mut prepared = transport.factory.prepare_for_call(&lease).unwrap();
        let engine = transport
            .factory
            .open(negotiated_ready(&lease), &lease, &mut prepared)
            .unwrap();
        assert_eq!(calls.load(Ordering::Acquire), 1);
        assert!(!engine.is_closed());

        // Dispatcher readiness is a separate, mutable observation; check it
        // again at the actual factory entry, not only at offer time.
        ready.store(false, Ordering::Release);
        assert!(
            transport
                .factory
                .open(negotiated_ready(&lease), &lease, &mut prepared)
                .is_err()
        );
        assert_eq!(calls.load(Ordering::Acquire), 1);
        channel.revoke_native_voice_consent().await.unwrap();
        assert!(lease.cancellation().is_cancelled());
        assert!(engine.is_closed());
        assert!(
            channel
                .check_native_call(identity, lease.authority())
                .await
                .is_err()
        );
    }
}

#[cfg(all(test, unix, feature = "native-calls"))]
mod prepared_live_input_tests {
    use super::*;
    use crate::test_support::{Actor, now};
    use zeroclaw_channels::{
        speech_to_speech::{media::PlaybackMode, native_account_route::LiveTextOutcome},
        telegram_account::{ChatId, TextUpdate},
    };

    // Real approved actor lease and typed TDLib send boundary; fake ABI is
    // only the transport, never the admission decision.
    #[cfg(feature = "web-onboarding")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queued_outgoing_call_cannot_dial_after_managed_provider_retirement() {
        // The real wrapper deliberately permits one native load per process.
        // Run this fake ABI transport scenario in its own test process rather
        // than resetting the latch or racing the group-read ABI fixture.
        const CHILD: &str = "ZEROCLAW_OUTGOING_ABI_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "voice_call::prepared_live_input_tests::queued_outgoing_call_cannot_dial_after_managed_provider_retirement", "--nocapture"])
                .env(CHILD, "1").output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        let mut actor = Actor::open().await;
        let (_route, first, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
        actor
            .channel
            .stop_native_call(first.authority())
            .await
            .unwrap();
        let approval = actor.channel.prepare_native_outgoing_call().await.unwrap();
        actor
            .channel
            .approve_native_outgoing_call(approval)
            .await
            .unwrap();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let runtime = Handle::current();
        tokio::task::spawn_blocking(move || {
            let dir = tempfile::tempdir().unwrap();
            let library = dir.path().join("call_fixture.so");
            let c = dir.path().join("fixture.c");
            let source = r#"
#include <string.h>
int td_create_client_id(void) { return 1; }
const char *td_execute(const char *request) {
    if (strstr(request, "\"version\"")) return "{\"@type\":\"optionValueString\",\"value\":\"$VERSION\"}";
    if (strstr(request, "\"commit_hash\"")) return "{\"@type\":\"optionValueString\",\"value\":\"$COMMIT\"}";
    return "{\"@type\":\"ok\"}";
}
void td_send(int client, const char *request) { (void)client; (void)request; }
const char *td_receive(double timeout) { (void)timeout; return 0; }
"#.replace("$VERSION", tdlib_native::TD_VERSION).replace("$COMMIT", tdlib_native::TD_COMMIT);
            std::fs::write(&c, source).unwrap();
            let output = std::process::Command::new("cc")
                .arg(if cfg!(target_os = "macos") { "-dynamiclib" } else { "-shared" })
                .arg("-fPIC").arg(&c).arg("-o").arg(&library).output().unwrap();
            assert!(output.status.success(), "fixture C compile: {}", String::from_utf8_lossy(&output.stderr));
            // SAFETY: built locally from the fixed test-only ABI above.
            let mut native = unsafe { Native::load(&library) }.unwrap();
            let client = native.create_client().unwrap();
            let mut transport = VoiceTransport::new(VoiceEngineFactory::new(
                || true,
                |_, _| anyhow::bail!("provider must not start"),
            ).with_managed_answer(|| false));
            transport.progress(&mut native, client, Some(epoch), &channel, &runtime, true).unwrap();
            assert!(!transport.occupied(), "retired provider caused a native CreateCall");
        }).await.unwrap();
        actor.channel.close().await.unwrap();
        listener.abort();
    }

    #[tokio::test]
    async fn registered_outgoing_prepares_only_after_exact_create_binding() {
        let mut actor = Actor::open().await;
        let (route, first, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
        actor
            .channel
            .stop_native_call(first.authority())
            .await
            .unwrap();
        let approval = actor.channel.prepare_native_outgoing_call().await.unwrap();
        actor
            .channel
            .approve_native_outgoing_call(approval)
            .await
            .unwrap();
        let create = actor
            .channel
            .take_native_outgoing_call(actor.epoch)
            .await
            .unwrap()
            .unwrap();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let runtime = Handle::current();
        let bound = std::thread::spawn(move || {
            // Receipt correlation grants persistent IDs only at actual binding.
            assert!(
                channel
                    .bind_native_outgoing_call_now(epoch, &create, 42, 8, 0, create.deadline())
                    .is_err()
            );
            let lease = channel
                .bind_native_outgoing_call_now(epoch, &create, 42, 8, -10, create.deadline())
                .unwrap();
            assert!(lease.outgoing());
            assert_eq!((lease.call_id(), lease.unique_id()), (8, -10));
            assert!(lease.check_current(epoch).is_ok());
            let registered_route = route.clone();
            let mut factory = super::super::tgcalls_engine::registered_gemini_voice(
                route,
                runtime,
                || -> Result<zeroclaw_gemini_live::session::ClientConfig> {
                    panic!("outgoing provider ran before native Ready")
                },
                super::super::tgcalls_engine::programmatic_provider_authorization(),
            );
            let prepared = factory.prepare_for_call(&lease).unwrap();
            registered_route
                .recheck_prepared_media_now(&lease, &prepared.media.as_ref().unwrap().media)
                .unwrap();
            assert!(factory.prepare_for_call(&lease).is_err());
            assert!(matches!(
                prepared.input.as_ref(),
                Some(NativeInputRoute::Text(_))
            ));
            lease
        })
        .join()
        .unwrap();
        actor.channel.revoke_native_voice_consent().await.unwrap();
        assert!(bound.check_current(actor.epoch).is_err());
        actor.channel.close().await.unwrap();
        listener.abort();
    }

    #[tokio::test]
    async fn registered_gemini_prepares_early_input_once_without_starting_provider() {
        let mut actor = Actor::open().await;
        let (route, lease, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
        let authority = lease.authority();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let runtime = Handle::current();
        let delivery = std::thread::spawn(move || {
            let registered_route = route.clone();
            let mut factory = super::super::tgcalls_engine::registered_gemini_voice(
                route,
                runtime,
                || -> Result<zeroclaw_gemini_live::session::ClientConfig> {
                    panic!("provider configuration maker ran before native Ready")
                },
                super::super::tgcalls_engine::programmatic_provider_authorization(),
            );
            let prepared = factory.prepare_for_call(&lease).unwrap();
            registered_route
                .recheck_prepared_media_now(&lease, &prepared.media.as_ref().unwrap().media)
                .unwrap();
            let Some(NativeInputRoute::Text(ingress)) = prepared.input.as_ref() else {
                panic!("registered Gemini input route absent");
            };
            assert!(
                factory.prepare_for_call(&lease).is_err(),
                "duplicate media claim"
            );
            let date = now();
            let window = ingress.begin_receive(epoch).unwrap();
            let receipt = channel.capture_selective_receive(window, 19, date).unwrap();
            let delivery = ingress
                .offer(
                    Box::new(receipt),
                    TextUpdate {
                        chat_id: ChatId::new(42).unwrap(),
                        sender_id: 42,
                        message_id: 19,
                        sent_at_secs: date,
                        ordinary_private_human: true,
                        safe_unforwarded_non_ephemeral: true,
                        body: "early user text".into(),
                    },
                )
                .unwrap();
            drop(prepared); // Failed/closed handshake: never opened provider.
            delivery
        })
        .join()
        .unwrap();
        actor.channel.stop_native_call(authority).await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), delivery)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.outcome(), LiveTextOutcome::Rejected);
        assert!(result.into_notice().is_some());
        actor.channel.close().await.unwrap();
        listener.abort();
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn registered_gpt_prepares_text_route_without_creating_exchange() {
        let mut actor = Actor::open().await;
        let (route, lease, listener, _rx) = actor.accepted_voice_route(PlaybackMode::Legacy).await;
        let authority = lease.authority();
        let channel = actor.channel.clone();
        let epoch = actor.epoch;
        let runtime = Handle::current();
        std::thread::spawn(move || {
            let made = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = made.clone();
            let mut factory =
                super::super::tgcalls_engine::registered_gpt_voice(route, runtime, move || {
                    seen.store(true, std::sync::atomic::Ordering::Release);
                    Ok(|_: String| async { anyhow::bail!("synthetic exchange must not run") })
                });
            let prepared = factory.prepare_for_call(&lease).unwrap();
            assert!(!made.load(std::sync::atomic::Ordering::Acquire));
            let Some(NativeInputRoute::Text(ingress)) = prepared.input.as_ref() else {
                panic!("verified subscription text route absent");
            };
            let window = ingress.begin_receive(epoch).unwrap();
            channel
                .capture_selective_receive(window, 19, now())
                .unwrap();
        })
        .join()
        .unwrap();
        actor.channel.stop_native_call(authority).await.unwrap();
        actor.channel.close().await.unwrap();
        listener.abort();
    }
}
