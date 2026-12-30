//! The one explicit native account host joins the existing runtime supervisor.
use super::{
    ExistingSessionParameters, VoiceEngineFactory,
    authenticated_bootstrap::authenticate_local,
    native_owner::{NativeOwner, PollOutcome, ShutdownStatus},
};
use anyhow::{Result, ensure};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::{
    orchestrator::{NativeAccountRegistration, start_channels_with_native_account},
    telegram_account::{
        AccountEnrollment, NativeConsentTicket, NativeIncomingCallOffer, NativeOutgoingCallOffer,
        OutboundText, SubmissionOutcome, TelegramAccountChannel,
    },
};
use zeroclaw_config::schema::Config;

const HOST_STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Trusted local control only, never a model tool, remote message or default
/// permission. A consent ticket is move-only and is tied to the actual
/// verified identity and current decision revision.
#[derive(Clone)]
pub struct NativeHostControl {
    channel: Weak<TelegramAccountChannel>,
    cancel: CancellationToken,
}
impl NativeHostControl {
    pub async fn identity_available(&self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        match self.channel.upgrade() {
            Some(channel) => channel.native_identity_available().await.is_ok(),
            None => false,
        }
    }
    pub async fn prepare_chat_consent(&self) -> Result<NativeConsentTicket> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.prepare_native_chat_consent().await
    }
    pub async fn grant_chat_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.grant_native_chat_consent(ticket).await
    }
    pub async fn revoke_chat_consent(&self) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.revoke_native_chat_consent().await
    }
    pub async fn prepare_voice_consent(&self) -> Result<NativeConsentTicket> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_voice_consent().await
    }
    pub async fn grant_voice_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.grant_native_voice_consent(ticket).await
    }
    pub async fn revoke_voice_consent(&self) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.revoke_native_voice_consent().await
    }
    pub async fn incoming_call(&self) -> Result<Option<NativeIncomingCallOffer>> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_incoming_call().await
    }
    pub async fn accept_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.accept_native_incoming_call(offer).await
    }
    pub async fn decline_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.decline_native_incoming_call(offer).await
    }
    /// Trusted local approval; no recipient supplied by a model or remote message.
    pub async fn prepare_outgoing_call(&self) -> Result<NativeOutgoingCallOffer> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_outgoing_call().await
    }
    pub async fn approve_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.approve_native_outgoing_call(offer).await
    }
    pub async fn decline_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.decline_native_outgoing_call(offer).await
    }
    pub fn stop(&self) {
        self.cancel.cancel();
        if let Some(channel) = self.channel.upgrade() {
            channel.seal_native_transport();
        }
    }
}

pub struct NativeAccountHost {
    channel: Arc<TelegramAccountChannel>,
    outbound: mpsc::Receiver<OutboundText>,
    registration: NativeAccountRegistration,
    enrollment: AccountEnrollment,
    cancel: CancellationToken,
}
impl NativeAccountHost {
    /// Open the private durable receipt actor; no native library load,
    /// no consent, no account configuration or login is implied.
    pub async fn open(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
    ) -> Result<Self> {
        let (channel, outbound) =
            TelegramAccountChannel::open(alias, enrollment, receipt_db).await?;
        let channel = Arc::new(channel);
        let registration = NativeAccountRegistration::new(channel.clone(), agent).await?;
        Ok(Self {
            channel,
            outbound,
            registration,
            enrollment,
            cancel: CancellationToken::new(),
        })
    }
    pub fn control(&self) -> NativeHostControl {
        NativeHostControl {
            channel: Arc::downgrade(&self.channel),
            cancel: self.cancel.clone(),
        }
    }

    /// Run the one programmatic existing-session host. The local controller
    /// must separately present the enrolled owner and obtain explicit Chat
    /// confirmation through a fresh consent ticket. No login is attempted.
    ///
    /// # Safety
    /// The caller has explicitly verified the selected native library and
    /// dependencies and owns exclusive TDLib process/database access until
    /// verified shutdown or process exit. Cancellation, timeout or error
    /// does not itself prove native closure. The pinned wrapper admits one
    /// library load per process.
    pub async unsafe fn run_existing_session(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
    ) -> Result<ShutdownStatus> {
        // SAFETY: preserve the exact existing-session caller contract.
        unsafe {
            self.run_existing_session_with_optional_voice(config, parameters, None)
                .await
        }
    }

    /// Same trust and exclusive native-process contract as run_existing_session;
    /// the trusted caller supplies one local factory, never a remote command.
    ///
    /// # Safety
    /// Caller guarantees the native library and exclusive TDLib process/database.
    pub async unsafe fn run_existing_session_with_voice(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        factory: VoiceEngineFactory,
    ) -> Result<ShutdownStatus> {
        // SAFETY: preserve the exact existing-session caller contract.
        unsafe {
            self.run_existing_session_with_optional_voice(config, parameters, Some(factory))
                .await
        }
    }
    async unsafe fn run_existing_session_with_optional_voice(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        factory: Option<VoiceEngineFactory>,
    ) -> Result<ShutdownStatus> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        self.registration.validate_config(&config)?;
        let Self {
            channel,
            outbound,
            registration,
            enrollment,
            cancel,
        } = self;
        let _cancel_on_drop = cancel.clone().drop_guard();
        let native_cancel = cancel.clone();
        let native_channel = channel.clone();
        let runtime = Handle::current();
        let (done_tx, done_rx) = oneshot::channel::<Result<ShutdownStatus>>();
        let thread = std::thread::Builder::new()
            .name("telegram-native-owner".into())
            .spawn(move || {
                let result = (|| -> Result<ShutdownStatus> {
                    // SAFETY: caller has verified library trust and exclusive
                    // process/database ownership; Bootstrap executes on this thread.
                    let authenticated = unsafe { authenticate_local(parameters, &native_cancel) }?;
                    let mut owner = NativeOwner::from_authenticated(
                        authenticated,
                        native_channel.clone(),
                        enrollment,
                        runtime,
                        outbound,
                    )?;
                    if let Some(factory) = factory {
                        owner = owner.with_voice_factory(factory);
                    }
                    let mut failure = None;
                    while !native_cancel.is_cancelled() {
                        match owner.poll_once() {
                            Ok(PollOutcome::Closed) => break,
                            Ok(PollOutcome::SendFinished(SubmissionOutcome::Unknown)) => {
                                failure =
                                    Some(anyhow::Error::msg("native account send outcome unknown"));
                                break;
                            }
                            Ok(_) => {}
                            Err(_) if native_cancel.is_cancelled() => break,
                            Err(error) => {
                                failure = Some(error);
                                break;
                            }
                        }
                    }
                    let status = owner.shutdown();
                    ensure!(
                        status != ShutdownStatus::Unknown,
                        "native account shutdown unverified"
                    );
                    if let Some(error) = failure {
                        return Err(error);
                    }
                    Ok(status)
                })();
                native_channel.seal_native_transport();
                native_cancel.cancel();
                let _ = done_tx.send(result);
            })?;

        let supervisor = start_channels_with_native_account(config, registration, cancel.clone());
        join_native_supervisor(channel, cancel, thread, done_rx, supervisor).await
    }
}

async fn join_native_supervisor<Fut>(
    channel: Arc<TelegramAccountChannel>,
    cancel: CancellationToken,
    thread: std::thread::JoinHandle<()>,
    mut done_rx: oneshot::Receiver<Result<ShutdownStatus>>,
    supervisor: Fut,
) -> Result<ShutdownStatus>
where
    Fut: std::future::Future<Output = Result<()>>,
{
    tokio::pin!(supervisor);
    let (dispatch, native) = tokio::select! {
        result = &mut supervisor => {
            cancel.cancel();
            channel.seal_native_transport();
            let native = tokio::time::timeout(HOST_STOP_TIMEOUT, done_rx).await;
            (Ok(result), native)
        }
        result = &mut done_rx => {
            cancel.cancel();
            channel.seal_native_transport();
            let dispatch = tokio::time::timeout(HOST_STOP_TIMEOUT, &mut supervisor).await;
            (dispatch, Ok(result))
        }
    };
    channel.seal_native_transport();
    let actor_closed = channel.close().await;
    let dispatch =
        dispatch.map_err(|_| anyhow::Error::msg("native account dispatcher shutdown timed out"))?;
    let native = native
        .map_err(|_| anyhow::Error::msg("native owner shutdown timed out; no close proof"))?;
    let joined = tokio::task::spawn_blocking(move || thread.join()).await;
    ensure!(matches!(joined, Ok(Ok(()))), "native owner thread failed");
    dispatch?;
    actor_closed?;
    native.map_err(|_| anyhow::Error::msg("native owner exited without shutdown result"))?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn explicit_host_open_has_no_verified_identity_or_consent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = NativeAccountHost::open(
            "private".into(),
            "agent".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("receipt.sqlite"),
        )
        .await
        .unwrap();
        let control = host.control();
        assert!(!control.identity_available().await);
        assert!(control.prepare_chat_consent().await.is_err());
        let channel = host.channel.clone();
        drop(host); // Move-only registration seals even before native bootstrap.
        assert!(channel.native_transport_is_sealed());
        channel.close().await.unwrap();
    }
}
