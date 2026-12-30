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
        functions::{AcceptCall, DiscardCall, SendCallSignalingData},
        types::Ok as TdOk,
    },
    native::{ClientId, Error, Native, Pending, ProjectedReply, ProjectedUpdate},
};
use tokio::runtime::Handle;
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, NativeCallLease, NativeCallObservation, NativeIdentityEpoch,
    TelegramAccountChannel,
};
#[cfg(feature = "native-calls")]
use zeroclaw_channels::{
    speech_to_speech::{
        media::{AdmittedCallMedia, MediaEndpoint},
        native_account_route::NativeLiveTextIngress,
    },
    telegram_account::{NativeLiveReceivePermit, SelectiveReceiveWindow},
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
    Gemini(NativeLiveTextIngress),
    Unsupported(Option<NativeLiveReceivePermit>),
}
#[cfg(feature = "native-calls")]
impl NativeInputRoute {
    pub(super) fn begin_receive(
        &self,
        identity: NativeIdentityEpoch,
    ) -> Result<SelectiveReceiveWindow> {
        match self {
            Self::Gemini(ingress) => ingress.begin_receive(identity),
            Self::Unsupported(permit) => permit
                .as_ref()
                .ok_or_else(|| anyhow::Error::msg("account live Chat grant absent"))?
                .begin_receive(identity),
        }
    }
    pub(super) fn supports_text(&self) -> bool {
        matches!(self, Self::Gemini(_))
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
        }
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
    prepared: PreparedInput,
    signaling: Option<Pending<TdOk>>,
    signaling_deadline: Option<Instant>,
    early: VecDeque<Vec<u8>>,
    deadline: Instant,
}
struct Closing {
    client: ClientId,
    call_id: i32,
    unique_id: i64,
    pending: Option<Pending<TdOk>>,
    ack: bool,
    terminal: bool,
    deadline: Instant,
}
pub(super) struct VoiceTransport {
    factory: VoiceEngineFactory,
    active: Option<ActiveCall>,
    closing: Option<Closing>,
    sealed: bool,
}
impl VoiceTransport {
    pub(super) fn new(factory: VoiceEngineFactory) -> Self {
        Self {
            factory,
            active: None,
            closing: None,
            sealed: false,
        }
    }
    pub(super) fn occupied(&self) -> bool {
        self.active.is_some() || self.closing.is_some()
    }
    pub(super) fn has_active(&self) -> bool {
        self.active.is_some()
    }
    #[cfg(feature = "native-calls")]
    pub(super) fn input_route(&self) -> Option<&NativeInputRoute> {
        self.active.as_ref()?.prepared.input.as_ref()
    }
    pub(super) fn wants_offer(&self) -> bool {
        !self.sealed && !self.occupied() && self.factory.is_ready()
    }
    pub(super) fn poll_interval_ms(&self) -> u16 {
        if self.occupied() { 2 } else { 50 }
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
                        && header.correct_owner(enrollment)
                        && header.id == closing.call_id
                        && header.unique_id.0 == closing.unique_id
                        && matches!(header.state(), "callStateDiscarded" | "callStateError")
                    {
                        closing.terminal = true;
                    }
                    return Ok(None);
                }
                if let Some(active) = self.active.as_ref() {
                    if active.client != client {
                        return Ok(Some(CallEvent::Invalid));
                    }
                    if header.id != active.lease.call_id() {
                        return Ok(None);
                    }
                    if !header.matches(active.lease.call_id(), active.lease.unique_id())
                        || !header.correct_owner(enrollment)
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
        self.active.as_ref().is_some_and(|a| {
            a.accept.as_ref().is_some_and(|p| reply.matches(p))
                || a.signaling.as_ref().is_some_and(|p| reply.matches(p))
        }) || self
            .closing
            .as_ref()
            .is_some_and(|c| c.pending.as_ref().is_some_and(|p| reply.matches(p)))
    }
    pub(super) fn reply(&mut self, reply: ProjectedReply<'_>) -> Option<CallEvent> {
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
        let target = self.active.as_ref().map(|active| {
            (
                active.client,
                active.lease.call_id(),
                active.lease.unique_id(),
            )
        });
        if let Some((client, call_id, unique_id)) = target {
            let deadline = Instant::now()
                .checked_add(CLOSE_TIMEOUT)
                .ok_or_else(|| anyhow::Error::msg("call close deadline overflow"))?;
            self.closing = Some(Closing {
                client,
                call_id,
                unique_id,
                pending: None,
                ack: true,
                terminal: false,
                deadline,
            });
        }
        self.stop(native, channel, runtime, true)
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
        if self.sealed || self.closing.is_some() {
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
            let prepared = match self.factory.prepare_for_call(&lease) {
                Ok(prepared) => prepared,
                Err(_) => {
                    let _ = runtime.block_on(channel.stop_native_call(lease.authority()));
                    return Ok(());
                }
            };
            if Instant::now() >= lease.deadline()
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
                prepared,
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
            match self
                .factory
                .open(ready, &active.lease, &mut active.prepared)
            {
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
            )?;
        }
        if let Some(mut engine) = call.engine.take()
            && engine.stop().is_err()
        {
            self.sealed = true;
        }
        Ok(())
    }
    // Cleanup only a previously accepted exact local call.
    fn discard_exact(
        &mut self,
        native: &mut Native,
        client: ClientId,
        call_id: i32,
        unique_id: i64,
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
#[cfg(all(test, unix, feature = "native-calls"))]
mod prepared_live_input_tests {
    use super::*;
    use crate::test_support::{Actor, now};
    use zeroclaw_channels::{
        speech_to_speech::{media::PlaybackMode, native_account_route::LiveTextOutcome},
        telegram_account::TextUpdate,
    };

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
            );
            let prepared = factory.prepare_for_call(&lease).unwrap();
            registered_route
                .recheck_prepared_media_now(&lease, &prepared.media.as_ref().unwrap().media)
                .unwrap();
            let Some(NativeInputRoute::Gemini(ingress)) = prepared.input.as_ref() else {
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
                    receipt,
                    TextUpdate {
                        chat_id: 42,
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
    async fn registered_gpt_prepares_only_metadata_without_creating_exchange() {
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
            let Some(NativeInputRoute::Unsupported(Some(permit))) = prepared.input.as_ref() else {
                panic!("subscription capability must be metadata only");
            };
            let window = permit.begin_receive(epoch).unwrap();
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
