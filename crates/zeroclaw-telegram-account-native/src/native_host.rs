//! Explicit programmatic host for the existing shared dispatcher. The caller
//! provides the trusted native bootstrap on the dedicated owner thread.
use super::{
    ExistingSessionParameters, LoginPrompt, NativeOwner, PollOutcome, ShutdownStatus,
    VoiceEngineFactory,
    authenticated_bootstrap::{AuthenticatedNative, authenticate_local},
};
use anyhow::{Result, anyhow, ensure};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tdlib_native::native::{ClientId, Native};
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

/// Trusted local consent control, not an agent tool, network interface or
/// authorization handler. Consent must be provided after exact identity.
const HOST_STOP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct NativeHostControl {
    channel: Weak<TelegramAccountChannel>,
    cancel: CancellationToken,
}
impl NativeHostControl {
    pub async fn prepare_chat_consent(&self) -> Result<NativeConsentTicket> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_chat_consent().await
    }
    /// Grant only the exact verified identity and revision previously
    /// presented to the trusted local controller.
    pub async fn grant_chat_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.grant_native_chat_consent(ticket).await
    }
    pub async fn revoke_chat_consent(&self) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        channel.revoke_native_chat_consent().await
    }
    pub async fn prepare_voice_consent(&self) -> Result<NativeConsentTicket> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_voice_consent().await
    }
    pub async fn grant_voice_consent(&self, ticket: NativeConsentTicket) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.grant_native_voice_consent(ticket).await
    }
    pub async fn revoke_voice_consent(&self) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        channel.revoke_native_voice_consent().await
    }
    pub async fn incoming_call(&self) -> Result<Option<NativeIncomingCallOffer>> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_incoming_call().await
    }
    pub async fn accept_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.accept_native_incoming_call(offer).await
    }
    pub async fn decline_incoming_call(&self, offer: NativeIncomingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        channel.decline_native_incoming_call(offer).await
    }
    pub async fn prepare_outgoing_call(&self) -> Result<NativeOutgoingCallOffer> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.prepare_native_outgoing_call().await
    }
    pub async fn approve_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.approve_native_outgoing_call(offer).await
    }
    pub async fn decline_outgoing_call(&self, offer: NativeOutgoingCallOffer) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow!("native host absent"))?;
        channel.decline_native_outgoing_call(offer).await
    }

    /// Advisory status only; not authority for a later consent grant.
    pub async fn identity_available(&self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        match self.channel.upgrade() {
            Some(channel) => channel.native_identity_available().await.is_ok(),
            None => false,
        }
    }
    pub fn stop(&self) {
        if let Some(channel) = self.channel.upgrade() {
            channel.seal_native_transport();
        }
        self.cancel.cancel();
    }
}

enum NativeActivation {
    AwaitReady(Native, ClientId),
    Authenticated(AuthenticatedNative),
}

/// One owned account actor and its one-shot supervisor registration and
/// outbound receiver. A trusted host must explicitly choose enrollment,
/// local consent and native bootstrap; default daemon config is untouched.
pub struct NativeAccountHost {
    channel: Arc<TelegramAccountChannel>,
    outbound: mpsc::Receiver<OutboundText>,
    registration: NativeAccountRegistration,
    enrollment: AccountEnrollment,
    cancel: CancellationToken,
}
impl NativeAccountHost {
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

    /// Explicitly register one actual owned Gemini media route. The caller
    /// must authorize provider use/billing; a configured key alone is not
    /// authorization. No provider connection occurs until accepted Ready.
    #[cfg(feature = "native-calls")]
    pub fn register_gemini_voice(
        &mut self,
        config: &Config,
        alias: &str,
        allow_provider: bool,
    ) -> Result<VoiceEngineFactory> {
        use zeroclaw_config::schema::{ModelKind, SpeechBackend};
        ensure!(
            allow_provider,
            "explicit voice provider authorization required"
        );
        let profile = config
            .channels
            .speech_to_speech
            .get(alias)
            .filter(|profile| {
                profile.enabled
                    && profile.backend == SpeechBackend::GeminiLive
                    && profile.model_kind == ModelKind::NativeAudio
                    && profile
                        .api_key
                        .as_ref()
                        .is_some_and(|key| !key.trim().is_empty())
            })
            .ok_or_else(|| anyhow!("explicit enabled Gemini native audio profile required"))?
            .clone();
        // The first native bridge is direct-only. Never silently bypass a
        // configured proxy or fall back to a different provider.
        ensure!(
            !(config.proxy.enabled && config.proxy.has_any_proxy_url())
                && !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    "wss://generativelanguage.googleapis.com/"
                ),
            "native Gemini voice does not support configured proxy"
        );
        let workspace = config.agent_workspace_dir(self.registration.owner_agent());
        // Reject an invalid configured persona before a call can be accepted.
        zeroclaw_channels::speech_to_speech::resolve_persona(&profile, &workspace)?;
        let broker = self.registration.register_owned_voice(alias)?;
        self.registration.validate_config(config)?;
        Ok(super::tgcalls_engine::registered_gemini_voice(
            broker,
            self.channel.clone(),
            alias.to_owned(),
            profile,
            workspace,
            Handle::current(),
        ))
    }

    /// Explicit activation. The trusted bootstrap closure executes on the
    /// dedicated native thread and must return one Native/client created on
    /// that thread, before consuming its Ready event. It owns native library
    /// trust, TDLib parameters and authentication bootstrap; this host never
    /// stores credentials or supplies automatic login. If bootstrap itself
    /// fails, it is responsible for any partially constructed native client.
    ///
    /// The independent async runtime drives actor commands and the existing
    /// dispatcher. No nested agent or direct model execution path is added.
    /// Dropping this run cancels and seals authority; it is not proof of
    /// graceful native shutdown. A completed run reports exact Close status.
    pub async fn run<F>(self, config: Config, bootstrap: F) -> Result<ShutdownStatus>
    where
        F: FnOnce() -> Result<(Native, ClientId)> + Send + 'static,
    {
        self.run_inner(
            config,
            move |_| {
                bootstrap().map(|(native, client)| NativeActivation::AwaitReady(native, client))
            },
            None,
        )
        .await
    }
    #[cfg(feature = "native-calls")]
    pub async fn run_with_tgcalls<F, R, M>(
        self,
        config: Config,
        bootstrap: F,
        ready: R,
        media: M,
    ) -> Result<ShutdownStatus>
    where
        F: FnOnce() -> Result<(Native, ClientId)> + Send + 'static,
        R: Fn() -> bool + Send + 'static,
        M: FnMut(
                &zeroclaw_channels::telegram_account::NativeCallLease,
            ) -> Result<Box<dyn super::VoiceMediaPort>>
            + Send
            + 'static,
    {
        self.run_with_voice(
            config,
            bootstrap,
            super::tgcalls_voice_factory(ready, media),
        )
        .await
    }
    pub async fn run_with_voice<F>(
        self,
        config: Config,
        bootstrap: F,
        factory: VoiceEngineFactory,
    ) -> Result<ShutdownStatus>
    where
        F: FnOnce() -> Result<(Native, ClientId)> + Send + 'static,
    {
        self.run_inner(
            config,
            move |_| {
                bootstrap().map(|(native, client)| NativeActivation::AwaitReady(native, client))
            },
            Some(factory),
        )
        .await
    }

    /// Start an existing authenticated local TDLib session before verifying the
    /// exact enrolled identity. First-time login is not attempted here.
    ///
    /// # Safety
    /// The local operator trusts the supplied absolute native library path and
    /// its dependencies, and this is the process's only TDLib user.
    pub async unsafe fn run_existing_session(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        voice_factory: Option<VoiceEngineFactory>,
    ) -> Result<ShutdownStatus> {
        let enrollment = self.enrollment;
        self.run_inner(
            config,
            move |cancel| {
                // SAFETY: the caller explicitly owns native library trust.
                unsafe { authenticate_local(parameters, enrollment, cancel, None) }
                    .map(NativeActivation::Authenticated)
            },
            voice_factory,
        )
        .await
    }

    /// Deliberate first-use local login, limited to phone, code and password.
    /// The trusted terminal controller owns this prompt sender; requests are
    /// move-only and cancelled if the prompt is not answered before deadline.
    ///
    /// # Safety
    /// Same native library trust and sole TDLib ownership as the existing-session path.
    pub async unsafe fn run_login_session(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        prompts: mpsc::Sender<LoginPrompt>,
        voice_factory: Option<VoiceEngineFactory>,
    ) -> Result<ShutdownStatus> {
        let enrollment = self.enrollment;
        self.run_inner(
            config,
            move |cancel| {
                // SAFETY: the caller explicitly owns native library trust.
                unsafe { authenticate_local(parameters, enrollment, cancel, Some(prompts)) }
                    .map(NativeActivation::Authenticated)
            },
            voice_factory,
        )
        .await
    }

    async fn run_inner<F>(
        self,
        config: Config,
        bootstrap: F,
        voice_factory: Option<VoiceEngineFactory>,
    ) -> Result<ShutdownStatus>
    where
        F: FnOnce(&CancellationToken) -> Result<NativeActivation> + Send + 'static,
    {
        let Self {
            channel,
            outbound,
            registration,
            enrollment,
            cancel,
        } = self;
        let _cancel_on_drop = cancel.clone().drop_guard();
        let runtime = Handle::current();
        let native_cancel = cancel.clone();
        let native_channel = channel.clone();
        let (done_tx, mut done_rx) = oneshot::channel::<Result<ShutdownStatus>>();
        let thread = std::thread::Builder::new()
            .name("telegram-native-owner".into())
            .spawn(move || {
                let result = (|| -> Result<ShutdownStatus> {
                    if native_cancel.is_cancelled() {
                        return Err(anyhow!("native host cancelled before bootstrap"));
                    }
                    let mut owner = match bootstrap(&native_cancel)? {
                        NativeActivation::AwaitReady(native, client) => NativeOwner::new(
                            native,
                            client,
                            native_channel.clone(),
                            enrollment,
                            runtime,
                            outbound,
                        )?,
                        NativeActivation::Authenticated(authenticated) => {
                            NativeOwner::from_authenticated(
                                authenticated,
                                native_channel.clone(),
                                enrollment,
                                runtime,
                                outbound,
                            )?
                        }
                    };
                    if let Some(factory) = voice_factory {
                        owner = owner.with_voice_factory(factory);
                    }
                    let mut failure = None;
                    while !native_cancel.is_cancelled() {
                        match owner.poll_once() {
                            Ok(PollOutcome::Closed) => break,
                            Ok(PollOutcome::NativeSendFinished(SubmissionOutcome::Unknown)) => {
                                failure = Some(anyhow!("native account send outcome unknown"));
                                break;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                failure = Some(error);
                                break;
                            }
                        }
                    }
                    let status = owner.shutdown();
                    if let Some(error) = failure {
                        return Err(error);
                    }
                    ensure!(
                        status != ShutdownStatus::Unknown,
                        "native account shutdown unverified"
                    );
                    Ok(status)
                })();
                native_channel.seal_native_transport();
                native_cancel.cancel();
                let _ = done_tx.send(result);
            })?;

        // Run the same existing dispatcher and join both lifecycles. The
        // native thread signals after bounded Close; the async executor is
        // never blocked waiting for a thread which needs its actor tasks.
        let supervisor = start_channels_with_native_account(config, registration, cancel.clone());
        tokio::pin!(supervisor);
        let (dispatch, native) = tokio::select! {
            result = &mut supervisor => {
                cancel.cancel();
                channel.seal_native_transport();
                let native = tokio::time::timeout(HOST_STOP_TIMEOUT, done_rx).await
                    .map_err(|_| anyhow!("native owner shutdown timed out; no close proof"))?;
                (result, native)
            }
            result = &mut done_rx => {
                cancel.cancel();
                let dispatch = tokio::time::timeout(HOST_STOP_TIMEOUT, &mut supervisor).await
                    .map_err(|_| anyhow!("native account dispatcher shutdown timed out"))?;
                (dispatch, result)
            }
        };
        let joined = tokio::task::spawn_blocking(move || thread.join()).await;
        channel.seal_native_transport();
        let actor_closed = channel.close().await;
        ensure!(matches!(joined, Ok(Ok(()))), "native owner thread failed");
        dispatch?;
        actor_closed?;
        native.map_err(|_| anyhow!("native owner exited without shutdown result"))?
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[tokio::test]
    async fn explicit_host_has_no_consent_or_native_bootstrap_on_open() {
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
        control.stop();
        assert!(host.cancel.is_cancelled());
        let channel = host.channel.clone();
        drop(host);
        assert!(channel.capture_receive_authority().await.is_err());
        channel.close().await.unwrap();
    }
}
