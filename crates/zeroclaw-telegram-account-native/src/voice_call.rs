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

/// Trusted native media endpoint factory. It receives negotiated material
/// only after an exact accepted lease and successful TDLib handshake.
/// The implementation must own the real media engine on this thread and
/// bind the supplied lease cancellation to the existing voice dispatcher.
type OpenEngine =
    Box<dyn FnMut(VoiceReady, &NativeCallLease) -> Result<Box<dyn VoiceEngine>> + Send>;

/// Trusted configured media engine plus live exact-listener readiness. The
/// latter is advisory and never substitutes for the actor's call authority.
pub struct VoiceEngineFactory {
    ready: Box<dyn Fn() -> bool + Send>,
    open: OpenEngine,
}
impl VoiceEngineFactory {
    pub fn new<R, F>(ready: R, open: F) -> Self
    where
        R: Fn() -> bool + Send + 'static,
        F: FnMut(VoiceReady, &NativeCallLease) -> Result<Box<dyn VoiceEngine>> + Send + 'static,
    {
        Self {
            ready: Box::new(ready),
            open: Box::new(open),
        }
    }

    fn is_ready(&self) -> bool {
        (self.ready)()
    }

    fn open(&mut self, ready: VoiceReady, lease: &NativeCallLease) -> Result<Box<dyn VoiceEngine>> {
        ensure!(self.is_ready(), "native voice dispatcher unavailable");
        (self.open)(ready, lease)
    }
}
/// Consume exactly one provider exchange attempt per monotonically increasing
/// actor-owned call generation. The maker only constructs the trusted local
/// callback; actual network exchange remains behind admitted-media readiness.
#[cfg(any(test, feature = "gpt-subscription-rtc"))]
pub(super) fn claim_gpt_exchange<M, E>(
    lease: &NativeCallLease,
    last_generation: &mut u64,
    make_exchange: &mut M,
) -> Result<E>
where
    M: FnMut() -> Result<E>,
{
    let generation = lease.generation();
    ensure!(
        !lease.cancellation().is_cancelled() && generation > *last_generation,
        "native voice exchange generation unavailable"
    );
    // Burn before invoking the maker: a refusal or error cannot authorize retry.
    *last_generation = generation;
    make_exchange()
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
        self.active = Some(ActiveCall {
            client: creation.client,
            identity: creation.identity,
            lease,
            accept: None,   // outgoing never invokes AcceptCall
            accepted: true, // exact native CreateCall receipt, not remote answer
            ready: None,
            ready_seen: false,
            engine: None,
            signaling: None,
            signaling_deadline: None,
            early: VecDeque::new(),
            deadline: creation.deadline,
        });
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
                    if closing.client == client
                        && header.owner_matches(enrollment, closing.outgoing)
                        && header.id == closing.call_id
                        && (closing.unique_id == 0 || header.unique_id.0 == closing.unique_id)
                        && matches!(header.state(), "callStateDiscarded" | "callStateError")
                    {
                        closing.terminal = true;
                    }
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
            let Ok(TdCallId::CallId { id }) = reply.decode(&key) else {
                return Some(CallEvent::Invalid);
            };
            if id <= 0 {
                return Some(CallEvent::Invalid);
            }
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
                    channel.record_native_incoming_call(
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
        let request = CreateCall {
            user_id: super::id(lease.peer_id())?,
            protocol: Some(Box::new(call_wire::protocol())),
            is_video: false,
        };
        if !self.factory.is_ready() || lease.cancellation().is_cancelled() {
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
            let deadline = Instant::now()
                .checked_add(HANDSHAKE_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("call deadline overflow"))?;
            if !self.factory.is_ready() || lease.cancellation().is_cancelled() {
                let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                return Ok(());
            }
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
        if runtime
            .block_on(channel.check_native_call(active.identity, active.lease.authority()))
            .is_err()
        {
            report_stop("native_actor_authority");
            return self.stop(native, channel, runtime, false);
        }
        if active.engine.is_none()
            && active.accepted
            && let Some(ready) = active.ready.take()
        {
            match self.factory.open(ready, &active.lease) {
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
                return self.stop(native, channel, runtime, false);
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
            self.stop(native, channel, runtime, false)?;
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
        let _ = runtime.block_on(channel.stop_native_call(call.lease.authority()));
        if let Some(pending) = call.accept.take() {
            native.retire(pending);
        }
        if let Some(pending) = call.signaling.take() {
            native.retire(pending);
        }
        if !remote_terminal {
            self.discard_exact(
                native,
                call.client,
                call.lease.call_id(),
                call.lease.unique_id(),
                call.lease.outgoing(),
            )?;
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
        if let Some(mut closing) = self.closing.take()
            && let Some(pending) = closing.pending.take()
        {
            native.retire(pending);
        }
        self.sealed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    async fn accepted_owner_call(
        account: &TelegramAccountChannel,
        identity: NativeIdentityEpoch,
        local_id: i32,
        unique_id: i64,
    ) -> NativeCallLease {
        let observed = account
            .begin_native_call_observation(identity)
            .await
            .unwrap();
        assert!(
            account
                .record_native_incoming_call(observed, 42, local_id, unique_id)
                .await
                .unwrap()
        );
        let offer = account
            .prepare_native_incoming_call()
            .await
            .unwrap()
            .unwrap();
        account.accept_native_incoming_call(offer).await.unwrap();
        let lease = account
            .take_native_incoming_call(identity)
            .await
            .unwrap()
            .unwrap();
        account
            .check_native_call(identity, lease.authority())
            .await
            .unwrap();
        lease
    }

    #[cfg(unix)]
    async fn verified_voice_fixture() -> (
        tempfile::TempDir,
        TelegramAccountChannel,
        NativeIdentityEpoch,
        tokio::sync::mpsc::Receiver<zeroclaw_channels::telegram_account::OutboundText>,
    ) {
        use std::os::unix::fs::PermissionsExt;
        use zeroclaw_channels::telegram_account::VerifiedIdentity;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (account, outbound) = TelegramAccountChannel::open(
            "fixture".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let authorization = account.begin_authorization().await.unwrap();
        let identity = account
            .verify_native_identity(
                authorization,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        let chat = account.prepare_native_chat_consent().await.unwrap();
        account.grant_native_chat_consent(chat).await.unwrap();
        let voice = account.prepare_native_voice_consent().await.unwrap();
        account.grant_native_voice_consent(voice).await.unwrap();
        (dir, account, identity, outbound)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gpt_exchange_requires_fresh_actor_generation_and_never_retries_failed_maker() {
        let (_dir, account, identity, _outbound) = verified_voice_fixture().await;
        let mut latest = 0;
        let mut attempts = 0;
        let first = accepted_owner_call(&account, identity, 7, 9).await;
        assert!(
            claim_gpt_exchange(&first, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_ok()
        );
        assert_eq!(latest, first.generation());
        assert!(
            claim_gpt_exchange(&first, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_err()
        );
        account.stop_native_call(first.authority()).await.unwrap();
        let second = accepted_owner_call(&account, identity, 8, 10).await;
        assert!(second.generation() > first.generation());
        let refused: Result<()> = claim_gpt_exchange(&second, &mut latest, &mut || {
            attempts += 1;
            anyhow::bail!("synthetic maker refusal")
        });
        assert_eq!(refused.unwrap_err().to_string(), "synthetic maker refusal");
        assert_eq!(latest, second.generation());
        assert!(
            claim_gpt_exchange(&second, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_err()
        );
        assert!(
            claim_gpt_exchange(&first, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_err()
        );
        account.stop_native_call(second.authority()).await.unwrap();
        let third = accepted_owner_call(&account, identity, 9, 11).await;
        account.revoke_native_voice_consent().await.unwrap();
        assert!(third.cancellation().is_cancelled());
        assert!(
            claim_gpt_exchange(&third, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(attempts, 2);
        assert_eq!(latest, second.generation());
        // A new explicit Voice grant and fresh accepted call is independent
        // of the earlier refusal or revoked generation.
        let voice = account.prepare_native_voice_consent().await.unwrap();
        account.grant_native_voice_consent(voice).await.unwrap();
        let fourth = accepted_owner_call(&account, identity, 10, 12).await;
        assert!(
            claim_gpt_exchange(&fourth, &mut latest, &mut || {
                attempts += 1;
                Ok(())
            })
            .is_ok()
        );
        assert_eq!(attempts, 3);
        assert_eq!(latest, fourth.generation());
        account.stop_native_call(fourth.authority()).await.unwrap();
        account.close().await.unwrap();
    }

    #[cfg(all(unix, feature = "gpt-subscription-rtc"))]
    #[tokio::test]
    #[ignore = "requires real native ABI3 shim; run in isolated no-egress lane"]
    async fn gpt_native_factory_maker_refusal_does_not_spend_next_approved_call() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use zeroclaw_api::channel::Channel;
        use zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel;
        use zeroclaw_config::schema::{GptLiveAuth, SpeechBackend, SpeechToSpeechConfig};
        let (dir, account, identity, _outbound) = verified_voice_fixture().await;
        let broker = Arc::new(SpeechToSpeechChannel::new_owned("desk", "owner").unwrap());
        let (tx, _rx) = tokio::sync::mpsc::channel(2);
        let listener = {
            let broker = broker.clone();
            ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while !broker.registered_media_ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        type NeverExchange =
            fn(String, String, Option<String>) -> std::future::Ready<Result<String>>;
        let mut factory = super::super::tgcalls_engine::registered_gpt_subscription_voice(
            broker,
            "desk".into(),
            SpeechToSpeechConfig {
                enabled: true,
                backend: SpeechBackend::GptLive,
                gpt_live_auth: GptLiveAuth::ChatGptPlan,
                model: "gpt-live-1.1-codex".into(),
                ..Default::default()
            },
            dir.path().to_path_buf(),
            Handle::current(),
            {
                let attempts = attempts.clone();
                move || -> Result<NeverExchange> {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    anyhow::bail!("synthetic maker refusal")
                }
            },
        );
        for (index, (local_id, unique_id)) in [(7, 9), (8, 10)].into_iter().enumerate() {
            let lease = accepted_owner_call(&account, identity, local_id, unique_id).await;
            let authority = lease.authority();
            factory = tokio::task::spawn_blocking(move || {
                let error = match factory.open(VoiceReady::local_fixture([17; 256]), &lease) {
                    Ok(_) => panic!("refused maker cannot create a media engine"),
                    Err(error) => error,
                };
                assert_eq!(error.to_string(), "synthetic maker refusal");
                assert!(factory.is_ready());
                factory
            })
            .await
            .unwrap();
            assert_eq!(attempts.load(Ordering::SeqCst), index + 1);
            account.stop_native_call(authority).await.unwrap();
        }
        listener.abort();
        account.close().await.unwrap();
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
            .observe(outgoing_header(8, -10, "callStateReady"))
            .unwrap();
        assert!(early.take_for(8).is_err());
    }
}
