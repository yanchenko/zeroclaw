//! The one explicit native account host joins the existing runtime supervisor.
use super::{
    ExistingSessionParameters,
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
        AccountEnrollment, NativeConsentTicket, OutboundText, SubmissionOutcome,
        TelegramAccountChannel,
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
        Self::open_with_outbound_documents(alias, agent, enrollment, receipt_db, false).await
    }
    /// Trusted explicit opt-in; never grants Chat or native document permission.
    pub async fn open_with_outbound_documents(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        outbound_documents: bool,
    ) -> Result<Self> {
        Self::open_with_outbound_media(
            alias,
            agent,
            enrollment,
            receipt_db,
            outbound_documents,
            None,
        )
        .await
    }

    /// Trusted host may bind a configured owning-agent voice-note provider.
    /// This constructor grants neither Chat nor native voice permissions.
    pub async fn open_with_outbound_media(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        outbound_documents: bool,
        voice_config: Option<&Config>,
    ) -> Result<Self> {
        let voice_tts = voice_config.and_then(|config| {
            zeroclaw_channels::telegram_account::configured_voice_tts(config, &agent, true)
        });
        let (channel, outbound) = TelegramAccountChannel::open_with_outbound_media(
            alias,
            enrollment,
            receipt_db,
            outbound_documents,
            voice_tts,
        )
        .await?;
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
