//! Explicit programmatic host for the existing shared dispatcher. The caller
//! provides the trusted native bootstrap on the dedicated owner thread.
use super::{
    ExistingSessionParameters, LoginPrompt, NativeOwner, PollOutcome, ShutdownStatus,
    VoiceEngineFactory,
    authenticated_bootstrap::{AuthenticatedNative, authenticate_local},
    enrollment::{DiscoveredEnrollment, EnrolledWorker},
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
    #[cfg(all(feature = "remember-credentials", unix))]
    pub(super) async fn check_verified_enrollment(
        &self,
        enrollment: AccountEnrollment,
    ) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel.check_transport_enrollment(enrollment).await?;
        channel.native_identity_available().await?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        Ok(())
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
        Self::open_with_streaming(alias, agent, enrollment, receipt_db, false).await
    }
    pub async fn open_with_streaming(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        draft_streaming: bool,
    ) -> Result<Self> {
        Self::open_with_options(
            alias,
            agent,
            enrollment,
            receipt_db,
            zeroclaw_channels::telegram_account::AccountChannelOptions {
                draft_streaming,
                ..Default::default()
            },
        )
        .await
    }
    pub async fn open_with_options(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        options: zeroclaw_channels::telegram_account::AccountChannelOptions,
    ) -> Result<Self> {
        Self::open_in_generation_with_options(
            alias,
            agent,
            enrollment,
            receipt_db,
            CancellationToken::new(),
            options,
        )
        .await
    }

    /// Existing daemon generation owns this host; the child cannot cancel the daemon root.
    pub async fn open_in_generation(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        generation: CancellationToken,
    ) -> Result<Self> {
        Self::open_in_generation_with_options(
            alias,
            agent,
            enrollment,
            receipt_db,
            generation,
            Default::default(),
        )
        .await
    }

    pub async fn open_in_generation_with_options(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        generation: CancellationToken,
        options: zeroclaw_channels::telegram_account::AccountChannelOptions,
    ) -> Result<Self> {
        ensure!(
            !generation.is_cancelled(),
            "native account generation stopped"
        );
        let (channel, outbound) =
            TelegramAccountChannel::open_with_options(alias, enrollment, receipt_db, options)
                .await?;
        let channel = Arc::new(channel);
        let registration = NativeAccountRegistration::new(channel.clone(), agent).await?;
        Ok(Self {
            channel,
            outbound,
            registration,
            enrollment,
            cancel: generation.child_token(),
        })
    }
    #[cfg(all(test, feature = "web-onboarding"))]
    pub(super) fn test_channel(&self) -> Arc<TelegramAccountChannel> {
        self.channel.clone()
    }

    pub fn control(&self) -> NativeHostControl {
        NativeHostControl {
            channel: Arc::downgrade(&self.channel),
            cancel: self.cancel.clone(),
        }
    }

    /// Backward-compatible Gemini-only registration, with no subscription
    /// entitlement attestation and no fallback to any other provider.
    #[cfg(feature = "native-calls")]
    pub fn register_gemini_voice(
        &mut self,
        config: &Config,
        alias: &str,
        allow_provider: bool,
    ) -> Result<VoiceEngineFactory> {
        self.register_voice(config, alias, allow_provider, false)
    }

    /// Explicitly register exactly the configured owned voice provider.
    /// Grok requires additional independent entitlement attestation. No
    /// provider connection occurs until the exact accepted Ready event.
    #[cfg(feature = "native-calls")]
    pub fn register_voice(
        &mut self,
        config: &Config,
        alias: &str,
        allow_provider: bool,
        confirm_grok_subscription_entitlement: bool,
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
            .filter(|profile| profile.enabled && profile.model_kind == ModelKind::NativeAudio)
            .ok_or_else(|| anyhow::Error::msg("explicit enabled native audio profile required"))?
            .clone();
        let (url, grok_profile) = match profile.backend {
            SpeechBackend::GeminiLive => {
                ensure!(
                    !confirm_grok_subscription_entitlement
                        && profile
                            .api_key
                            .as_ref()
                            .is_some_and(|key| !key.trim().is_empty()),
                    "explicit Gemini native audio profile required"
                );
                ("wss://generativelanguage.googleapis.com/", None)
            }
            SpeechBackend::GrokLive => {
                ensure!(
                    confirm_grok_subscription_entitlement,
                    "Grok subscription entitlement not confirmed"
                );
                let name = profile
                    .eligible_grok_live_profile()
                    .ok_or_else(|| {
                        anyhow::Error::msg("eligible named Grok subscription profile required")
                    })?
                    .to_owned();
                ("wss://api.grok.com/", Some(name))
            }
            SpeechBackend::GptLive => {
                anyhow::bail!("GPT Live subscription is unsupported for native account calls")
            }
        };
        // Direct-only; never silently bypass configured proxy or switch vendor.
        ensure!(
            !(config.proxy.enabled && config.proxy.has_any_proxy_url())
                && !zeroclaw_config::schema::websocket_requires_proxy(
                    "channel.speech_to_speech",
                    url
                ),
            "native voice does not support configured proxy"
        );
        let workspace = config.agent_workspace_dir(self.registration.owner_agent());
        zeroclaw_channels::speech_to_speech::resolve_persona(&profile, &workspace)?;
        let broker = self
            .registration
            .register_owned_voice_for_profile(alias, &profile)?;
        self.registration.validate_config(config)?;
        if let Some(name) = grok_profile {
            Ok(super::tgcalls_engine::registered_grok_voice(
                broker,
                alias.to_owned(),
                profile,
                zeroclaw_providers::auth::AuthService::from_config(config),
                name,
                workspace,
                Handle::current(),
            ))
        } else {
            Ok(super::tgcalls_engine::registered_gemini_voice(
                broker,
                self.channel.clone(),
                alias.to_owned(),
                profile,
                workspace,
                Handle::current(),
            ))
        }
    }

    #[cfg(all(feature = "web-onboarding", feature = "gpt-subscription-rtc"))]
    pub(crate) fn validate_text_registration(&self, config: &Config) -> Result<()> {
        self.registration.validate_config(config)
    }

    /// Explicit programmatic GPT subscription provisioning. The caller must
    /// own an independently authorized maker of one-shot SDP exchanges for
    /// the named subscription and confirmed frameless client-delegation
    /// profile. Each exact approved call generation consumes one attempt. The
    /// regular config-only path remains unavailable, including with an API key.
    #[cfg(feature = "gpt-subscription-rtc")]
    pub fn register_gpt_subscription_voice<M, E, F>(
        &mut self,
        config: &Config,
        alias: &str,
        allow_provider: bool,
        make_exchange: M,
    ) -> Result<VoiceEngineFactory>
    where
        M: FnMut() -> Result<E> + Send + 'static,
        E: FnOnce(String, String, Option<String>) -> F + Send + 'static,
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        ensure!(
            allow_provider,
            "explicit external GPT voice authorization required"
        );
        let profile = config
            .channels
            .speech_to_speech
            .get(alias)
            .filter(|p| p.external_gpt_subscription_profile())
            .ok_or_else(|| anyhow::Error::msg("explicit external GPT profile required"))?
            .clone();
        // Our direct media peer does not implement a proxy. The trusted
        // exchange must independently honor its network and auth constraints.
        ensure!(
            !(config.proxy.enabled && config.proxy.has_any_proxy_url()),
            "native voice does not support configured proxy"
        );
        let workspace = config.agent_workspace_dir(self.registration.owner_agent());
        zeroclaw_channels::speech_to_speech::resolve_persona(&profile, &workspace)?;
        // Validate before mutation: failed preparation leaves text registration intact.
        self.registration.validate_config(config)?;
        zeroclaw_channels::orchestrator::validate_native_account_voice_owner(
            config,
            self.registration.owner_agent(),
            &format!("speech_to_speech.{alias}"),
        )?;
        let broker = self
            .registration
            .register_owned_gpt_subscription(alias, &profile)?;
        Ok(super::tgcalls_engine::registered_gpt_subscription_voice(
            broker,
            alias.to_owned(),
            profile,
            workspace,
            Handle::current(),
            make_exchange,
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
        self.run_inner(
            config,
            move |cancel| {
                // SAFETY: the caller explicitly owns native library trust.
                unsafe { authenticate_local(parameters, cancel, None) }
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
        self.run_inner(
            config,
            move |cancel| {
                // SAFETY: the caller explicitly owns native library trust.
                unsafe { authenticate_local(parameters, cancel, Some(prompts)) }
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
        self.run_supervised(bootstrap, voice_factory, move |registration, cancel| {
            start_channels_with_native_account(config, registration, cancel)
        })
        .await
    }

    /// Start the native worker under a caller-owned existing dispatcher,
    /// preserving its live config authority and generation services. The
    /// caller must supply the one actual channel supervisor, not a second
    /// independent runtime.
    ///
    /// # Safety
    /// Caller has verified the exact native library/dependencies and sole
    /// TDLib ownership for this generation.
    pub async unsafe fn run_supervised_session<S, Fut>(
        self,
        parameters: ExistingSessionParameters,
        prompts: Option<mpsc::Sender<LoginPrompt>>,
        voice_factory: Option<VoiceEngineFactory>,
        supervisor: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        self.run_supervised(
            move |cancel| {
                // SAFETY: native loading is explicitly authorized by caller.
                unsafe { authenticate_local(parameters, cancel, prompts) }
                    .map(NativeActivation::Authenticated)
            },
            voice_factory,
            supervisor,
        )
        .await
    }

    async fn run_supervised<F, S, Fut>(
        self,
        bootstrap: F,
        voice_factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        F: FnOnce(&CancellationToken) -> Result<NativeActivation> + Send + 'static,
        S: FnOnce(NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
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
        let (done_tx, done_rx) = oneshot::channel::<Result<ShutdownStatus>>();
        let thread = std::thread::Builder::new()
            .name("telegram-native-owner".into())
            .spawn(move || {
                let activation = if native_cancel.is_cancelled() {
                    Err(anyhow::Error::msg("native host cancelled before bootstrap"))
                } else {
                    bootstrap(&native_cancel)
                };
                let result = drive_owner(
                    activation,
                    native_channel.clone(),
                    enrollment,
                    runtime,
                    outbound,
                    voice_factory,
                    &native_cancel,
                );
                native_channel.seal_native_transport();
                native_cancel.cancel();
                let _ = done_tx.send(result);
            })?;

        let supervisor = supervise(registration, cancel.clone());
        join_native_supervisor(channel, cancel, thread, done_rx, supervisor).await
    }

    /// Move the exact live discovery client into the native owner on its
    /// existing dedicated thread. No second load or unverified rebind.
    pub async fn run_discovered_session<S, Fut>(
        self,
        discovered: DiscoveredEnrollment,
        voice_factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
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
        let native_channel = channel.clone();
        let native_cancel = cancel.clone();
        let EnrolledWorker {
            result,
            thread,
            cancel: setup_cancel,
        } = discovered.activate(
            enrollment,
            Box::new(move |authenticated| {
                let result = drive_owner(
                    Ok(NativeActivation::Authenticated(authenticated)),
                    native_channel.clone(),
                    enrollment,
                    runtime,
                    outbound,
                    voice_factory,
                    &native_cancel,
                );
                native_channel.seal_native_transport();
                native_cancel.cancel();
                result
            }),
        )?;
        let _setup_guard = setup_cancel.drop_guard();
        let supervisor = supervise(registration, cancel.clone());
        join_native_supervisor(channel, cancel, thread, result, supervisor).await
    }
}

fn drive_owner(
    activation: Result<NativeActivation>,
    native_channel: Arc<TelegramAccountChannel>,
    enrollment: AccountEnrollment,
    runtime: Handle,
    outbound: mpsc::Receiver<OutboundText>,
    voice_factory: Option<VoiceEngineFactory>,
    native_cancel: &CancellationToken,
) -> Result<ShutdownStatus> {
    let mut owner = match activation? {
        NativeActivation::AwaitReady(native, client) => NativeOwner::new(
            native,
            client,
            native_channel.clone(),
            enrollment,
            runtime,
            outbound,
        )?,
        NativeActivation::Authenticated(authenticated) => NativeOwner::from_authenticated(
            authenticated,
            native_channel.clone(),
            enrollment,
            runtime,
            outbound,
        )?,
    };
    if let Some(factory) = voice_factory {
        owner = owner.with_voice_factory(factory);
    }
    let mut failure = None;
    while !native_cancel.is_cancelled() {
        match owner.poll_once() {
            Ok(PollOutcome::Closed) => break,
            Ok(PollOutcome::NativeSendFinished(SubmissionOutcome::Unknown)) => {
                failure = Some(anyhow::Error::msg("native account send outcome unknown"));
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
    // Run the same existing dispatcher and join both lifecycles. The
    // native thread signals after bounded Close; the async executor is
    // never blocked waiting for a thread which needs its actor tasks.
    tokio::pin!(supervisor);
    let (dispatch, native) = tokio::select! {
        result = &mut supervisor => {
            cancel.cancel();
            channel.seal_native_transport();
            let native = tokio::time::timeout(HOST_STOP_TIMEOUT, done_rx).await
                .map_err(|_| anyhow::Error::msg("native owner shutdown timed out; no close proof"))?;
            (result, native)
        }
        result = &mut done_rx => {
            cancel.cancel();
            let dispatch = tokio::time::timeout(HOST_STOP_TIMEOUT, &mut supervisor).await
                .map_err(|_| anyhow::Error::msg("native account dispatcher shutdown timed out"))?;
            (dispatch, result)
        }
    };
    let joined = tokio::task::spawn_blocking(move || thread.join()).await;
    channel.seal_native_transport();
    let actor_closed = channel.close().await;
    ensure!(matches!(joined, Ok(Ok(()))), "native owner thread failed");
    dispatch?;
    actor_closed?;
    native.map_err(|_| anyhow::Error::msg("native owner exited without shutdown result"))?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[cfg(feature = "native-calls")]
    #[tokio::test]
    async fn native_grok_registration_requires_explicit_eligible_entitlement_without_fallback() {
        use zeroclaw_config::schema::{AliasedAgentConfig, SpeechBackend, SpeechToSpeechConfig};
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = NativeAccountHost::open(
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
        let mut config = Config::default();
        config.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                channels: vec![
                    "telegram_account.private".into(),
                    "speech_to_speech.call".into(),
                ],
                ..Default::default()
            },
        );
        config.channels.speech_to_speech.insert(
            "call".into(),
            SpeechToSpeechConfig {
                enabled: true,
                backend: SpeechBackend::GrokLive,
                model: "grok-voice-3.0".into(),
                grok_live_subscription_profile: Some("xai:fixture".into()),
                ..Default::default()
            },
        );
        assert!(host.register_voice(&config, "call", true, false).is_err());
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .api_key = Some("synthetic forbidden key".into());
        assert!(host.register_voice(&config, "call", true, true).is_err());
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .api_key = None;
        assert!(host.register_voice(&config, "call", false, true).is_err());
        // A correctly selected, separately attested configuration can
        // register a lazy owner. No provider connection or native library
        // load occurs; listener/auth/call consent remain absent.
        let _factory = host.register_voice(&config, "call", true, true).unwrap();
        assert!(!host.control().identity_available().await);
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .grok_live_subscription_profile = Some("xai:replacement".into());
        assert!(host.registration.validate_config(&config).is_err());
        let channel = host.channel.clone();
        drop(host);
        channel.close().await.unwrap();
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn native_gpt_subscription_registration_requires_explicit_exchange_and_never_opens_early()
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use zeroclaw_config::schema::{
            AliasedAgentConfig, GptLiveAuth, SpeechBackend, SpeechToSpeechConfig,
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = NativeAccountHost::open(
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
        let mut config = Config::default();
        config.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                channels: vec![
                    "telegram_account.private".into(),
                    "speech_to_speech.call".into(),
                ],
                ..Default::default()
            },
        );
        config.channels.speech_to_speech.insert(
            "call".into(),
            SpeechToSpeechConfig {
                enabled: true,
                backend: SpeechBackend::GptLive,
                gpt_live_auth: GptLiveAuth::ChatGptPlan,
                model: "gpt-live-1.1-codex".into(),
                ..Default::default()
            },
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let exchange = || {
            let calls = calls.clone();
            move || {
                let calls = calls.clone();
                Ok(move |_: String, _: String, _: Option<String>| async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    anyhow::bail!("fixture must not connect before accepted Ready call")
                })
            }
        };
        assert!(host.register_voice(&config, "call", true, false).is_err());
        assert!(
            host.register_gpt_subscription_voice(&config, "call", false, exchange())
                .is_err()
        );
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .api_key = Some("synthetic forbidden key".into());
        assert!(
            host.register_gpt_subscription_voice(&config, "call", true, exchange())
                .is_err()
        );
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .api_key = None;
        let _factory = host
            .register_gpt_subscription_voice(&config, "call", true, exchange())
            .unwrap();
        assert!(!host.control().identity_available().await);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(
            host.register_gpt_subscription_voice(&config, "call", true, exchange())
                .is_err()
        );
        config
            .channels
            .speech_to_speech
            .get_mut("call")
            .unwrap()
            .gpt_live_allow_paid_project_api = true;
        assert!(host.registration.validate_config(&config).is_err());
        let channel = host.channel.clone();
        drop(host);
        channel.close().await.unwrap();
    }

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
