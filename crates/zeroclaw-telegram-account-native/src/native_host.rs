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
#[cfg(feature = "native-calls")]
use zeroclaw_channels::speech_to_speech::voice_transcript::VoiceTranscriptCaptureStatus;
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
    pub async fn grant_chat_consent(
        &self,
        ticket: NativeConsentTicket,
        proactive_text_allowed: bool,
    ) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        channel
            .grant_native_chat_consent_with_proactive(ticket, proactive_text_allowed)
            .await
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
    pub async fn voice_consent_ticket_current(&self, ticket: &NativeConsentTicket) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        self.channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?
            .native_voice_consent_ticket_current(ticket)
            .await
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
    #[cfg(feature = "native-calls")]
    pub async fn set_auto_summary(
        &self,
        route: Option<zeroclaw_channels::speech_to_speech::voice_transcript::AutoSummaryRoute>,
    ) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.set_auto_summary(route).await
    }

    #[cfg(feature = "native-calls")]
    pub async fn set_voice_transcript_enabled(&self, enabled: bool) -> Result<()> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.set_voice_transcript_enabled(enabled).await
    }

    #[cfg(feature = "native-calls")]
    pub async fn voice_transcript_capture_status(&self) -> Result<VoiceTranscriptCaptureStatus> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.voice_transcript_capture_status().await
    }

    #[cfg(feature = "native-calls")]
    pub async fn voice_transcript_status(
        &self,
    ) -> Result<zeroclaw_channels::speech_to_speech::voice_transcript::VoiceTranscriptStatus> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.voice_transcript_status().await
    }

    #[cfg(feature = "native-calls")]
    pub async fn claim_voice_summary(
        &self,
        call_id: String,
        provider_ref: String,
        model: String,
    ) -> Result<zeroclaw_channels::speech_to_speech::voice_transcript::VoiceSummaryClaim> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel
            .claim_voice_summary(call_id, provider_ref, model)
            .await
    }

    #[cfg(feature = "native-calls")]
    pub async fn complete_voice_summary(
        &self,
        claim: zeroclaw_channels::speech_to_speech::voice_transcript::VoiceSummaryClaim,
        text: String,
    ) -> Result<zeroclaw_channels::speech_to_speech::voice_transcript::VoiceTranscriptStatus> {
        let channel = self
            .channel
            .upgrade()
            .ok_or_else(|| anyhow::Error::msg("native host absent"))?;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        channel.complete_voice_summary(claim, text).await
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
    /// True once the native child has stopped or its exact actor is sealed.
    /// The daemon's other channels may still be running.
    pub fn native_transport_stopped(&self) -> bool {
        self.cancel.is_cancelled()
            || self
                .channel
                .upgrade()
                .is_none_or(|channel| channel.native_transport_is_sealed())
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
        Self::open_in_generation(
            alias,
            agent,
            enrollment,
            receipt_db,
            CancellationToken::new(),
            None,
            zeroclaw_config::schema::StreamMode::Off,
        )
        .await
    }

    /// Attach to an existing daemon generation. The host owns only a child
    /// cancellation token: stopping the native actor must not stop other
    /// channels or the daemon's shared services.
    pub async fn open_in_generation(
        alias: String,
        agent: String,
        enrollment: AccountEnrollment,
        receipt_db: PathBuf,
        generation: CancellationToken,
        voice_config: Option<zeroclaw_config::live::LiveConfigHandle>,
        stream_mode: zeroclaw_config::schema::StreamMode,
    ) -> Result<Self> {
        let cancel = generation.child_token();
        ensure!(!cancel.is_cancelled(), "native account generation stopped");
        let voice_tts = voice_config.map(|live| (agent.clone(), live));
        let (channel, outbound) = TelegramAccountChannel::open_with_tts_and_stream_mode(
            alias,
            enrollment,
            receipt_db,
            voice_tts,
            stream_mode,
        )
        .await?;
        let channel = Arc::new(channel);
        let registration = NativeAccountRegistration::new(channel.clone(), agent).await?;
        ensure!(!cancel.is_cancelled(), "native account generation stopped");
        Ok(Self {
            channel,
            outbound,
            registration,
            enrollment,
            cancel,
        })
    }
    /// Attach the one internal voice route before building the trusted local
    /// provider factory. The selected PCM mode is immutable for this host.
    #[cfg(feature = "native-calls")]
    pub fn register_voice_route(
        &mut self,
        mode: zeroclaw_channels::speech_to_speech::media::PlaybackMode,
    ) -> Result<zeroclaw_channels::speech_to_speech::native_account_route::NativeVoiceRoute> {
        self.registration.register_voice_route(mode)
    }

    /// Register exactly one explicitly selected provider profile for the
    /// existing actor. This performs no native load or provider connection.
    #[cfg(feature = "native-calls")]
    pub async fn register_named_voice_provider(
        &mut self,
        config: &Config,
        selected: &zeroclaw_config::providers::SpeechToSpeechProviderRef,
        allow_provider: bool,
        confirm_grok_subscription_entitlement: bool,
    ) -> Result<VoiceEngineFactory> {
        self.register_named_voice_provider_checked(
            config,
            selected,
            allow_provider,
            confirm_grok_subscription_entitlement,
            super::tgcalls_engine::programmatic_provider_authorization(),
            None,
        )
        .await
    }

    #[cfg(feature = "native-calls")]
    pub(super) async fn register_named_voice_provider_checked(
        &mut self,
        config: &Config,
        selected: &zeroclaw_config::providers::SpeechToSpeechProviderRef,
        allow_provider: bool,
        confirm_grok_subscription_entitlement: bool,
        authorize: super::tgcalls_engine::ProviderAuthorization,
        expected_account_binding: Option<[u8; 32]>,
    ) -> Result<VoiceEngineFactory> {
        #[cfg(not(any(feature = "gpt-subscription-rtc", feature = "grok-subscription-ws")))]
        let _ = expected_account_binding;
        use zeroclaw_channels::speech_to_speech::{DEFAULT_BROKER_PERSONA, media::PlaybackMode};
        use zeroclaw_config::providers::SpeechToSpeechProviderEntry;
        use zeroclaw_config::schema::{ModelKind, SpeechToSpeechConfig};
        use zeroclaw_gemini_live::session::ClientConfig;

        ensure!(
            allow_provider && !self.cancel.is_cancelled(),
            "explicit live voice provider authorization required"
        );
        ensure!(
            !(config.proxy.enabled && config.proxy.has_any_proxy_url()),
            "native voice does not support configured proxy"
        );
        self.registration.validate_config(config)?;
        match config.providers.speech_to_speech.find(selected) {
            Some(SpeechToSpeechProviderEntry::GeminiLive(profile)) => {
                ensure!(
                    !confirm_grok_subscription_entitlement
                        && profile.model_kind == ModelKind::NativeAudio
                        && profile
                            .api_key
                            .as_deref()
                            .is_some_and(|key| !key.trim().is_empty())
                        && profile
                            .model
                            .as_deref()
                            .is_none_or(|m| !m.trim().is_empty())
                        && profile
                            .voice
                            .as_deref()
                            .is_none_or(|v| !v.trim().is_empty())
                        && profile.temperature.is_none_or(f32::is_finite)
                        && !zeroclaw_config::schema::websocket_requires_proxy(
                            "channel.speech_to_speech",
                            "wss://generativelanguage.googleapis.com/",
                        ),
                    "explicit Gemini native audio profile required"
                );
                let profile = SpeechToSpeechConfig {
                    model_kind: profile.model_kind,
                    model: profile.model.clone().unwrap_or_default(),
                    voice: profile.voice.clone(),
                    api_key: profile.api_key.clone(),
                    language: profile.language.clone(),
                    temperature: profile.temperature,
                    ..Default::default()
                };
                let route = self.register_voice_route(PlaybackMode::Legacy)?;
                Ok(super::tgcalls_engine::registered_gemini_voice(
                    route,
                    Handle::current(),
                    move || {
                        let setup = zeroclaw_channels::speech_to_speech::build_broker_setup(
                            &profile,
                            DEFAULT_BROKER_PERSONA,
                        );
                        Ok(ClientConfig {
                            model: setup.model,
                            api_key: profile
                                .api_key
                                .clone()
                                .ok_or_else(|| anyhow::Error::msg("Gemini key absent"))?,
                            proxy: None,
                            setup,
                            max_reconnect_attempts: Some(0),
                        })
                    },
                    authorize,
                ))
            }
            #[cfg(feature = "gpt-live-api")]
            Some(SpeechToSpeechProviderEntry::GptLive(profile)) => {
                use zeroclaw_channels::speech_to_speech::gpt_live_rtc::driver::run_registered_named_gpt_authorized;
                use zeroclaw_providers::auth::gpt_api_voice::{
                    direct_api_available, validate_api_key,
                };
                ensure!(
                    !confirm_grok_subscription_entitlement && direct_api_available(),
                    "GPT API transport unavailable"
                );
                validate_api_key(
                    profile
                        .api_key
                        .as_deref()
                        .ok_or_else(|| anyhow::Error::msg("named GPT API key absent"))?,
                )?;
                let route = self.register_voice_route(PlaybackMode::Legacy)?;
                let (config, selected) = (config.clone(), selected.clone());
                Ok(super::tgcalls_engine::registered_other_voice(
                    route,
                    Handle::current(),
                    direct_api_available,
                    false,
                    move |broker, media, _, _| {
                        let (config, selected, authorize) =
                            (config.clone(), selected.clone(), authorize.clone());
                        Ok(async move {
                            run_registered_named_gpt_authorized(
                                &broker,
                                media,
                                &config,
                                &selected,
                                DEFAULT_BROKER_PERSONA,
                                move || authorize(),
                            )
                            .await
                        })
                    },
                ))
            }
            #[cfg(feature = "gpt-subscription-rtc")]
            Some(SpeechToSpeechProviderEntry::GptLiveSubscription(profile)) => {
                use zeroclaw_channels::speech_to_speech::gpt_live_rtc::driver::run_registered_named_gpt_subscription_authorized;
                use zeroclaw_providers::auth::{
                    AuthService,
                    gpt_subscription_voice::{
                        GptSubscriptionExchange, direct_subscription_available,
                    },
                };
                ensure!(
                    !confirm_grok_subscription_entitlement && direct_subscription_available(),
                    "GPT subscription transport unavailable"
                );
                let name = profile.subscription_profile().ok_or_else(|| {
                    anyhow::Error::msg("eligible named GPT subscription profile required")
                })?;
                let auth = AuthService::from_config(config);
                let binding = GptSubscriptionExchange::account_binding(&auth, name).await?;
                ensure!(
                    expected_account_binding.is_none_or(|expected| expected == binding),
                    "selected GPT subscription account changed"
                );
                let route = self.register_voice_route(PlaybackMode::Legacy)?;
                let (config, selected) = (config.clone(), selected.clone());
                Ok(super::tgcalls_engine::registered_other_voice(
                    route,
                    Handle::current(),
                    direct_subscription_available,
                    true,
                    move |broker, media, _, _| {
                        let (config, selected, authorize) =
                            (config.clone(), selected.clone(), authorize.clone());
                        Ok(async move {
                            run_registered_named_gpt_subscription_authorized(
                                &broker,
                                media,
                                &config,
                                &selected,
                                DEFAULT_BROKER_PERSONA,
                                binding,
                                move || authorize(),
                            )
                            .await
                        })
                    },
                ))
            }
            #[cfg(feature = "grok-live-api")]
            Some(SpeechToSpeechProviderEntry::GrokLive(profile)) => {
                use zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel;
                ensure!(
                    !confirm_grok_subscription_entitlement
                        && profile.api_credentials().is_some()
                        && SpeechToSpeechChannel::named_grok_api_direct_available(profile.model),
                    "named Grok API profile unavailable"
                );
                let model = profile.model;
                let route = self.register_voice_route(PlaybackMode::Tracked)?;
                let (config, selected) = (config.clone(), selected.clone());
                Ok(super::tgcalls_engine::registered_other_voice(
                    route,
                    Handle::current(),
                    move || SpeechToSpeechChannel::named_grok_api_direct_available(model),
                    false,
                    move |broker, media, generation, deadline| {
                        let (config, selected, authorize) =
                            (config.clone(), selected.clone(), authorize.clone());
                        Ok(async move {
                            broker
                                .run_registered_named_grok_authorized(
                                    media,
                                    &config,
                                    &selected,
                                    DEFAULT_BROKER_PERSONA,
                                    generation,
                                    deadline,
                                    move || authorize(),
                                )
                                .await
                        })
                    },
                ))
            }
            #[cfg(feature = "grok-subscription-ws")]
            Some(SpeechToSpeechProviderEntry::GrokLiveSubscription(profile)) => {
                use zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel;
                use zeroclaw_providers::auth::{
                    AuthService, grok_voice_subscription::capture_consent_binding,
                };
                ensure!(
                    confirm_grok_subscription_entitlement
                        && SpeechToSpeechChannel::named_grok_subscription_direct_available(),
                    "explicit Grok subscription selection or direct transport unavailable"
                );
                let name = profile
                    .auth_profile
                    .as_deref()
                    .ok_or_else(|| anyhow::Error::msg("exact xAI profile required"))?;
                let auth = AuthService::from_config(config);
                let binding = capture_consent_binding(&auth, name).await?.ok_or_else(|| {
                    anyhow::Error::msg("eligible local xAI OAuth credential required")
                })?;
                ensure!(
                    expected_account_binding
                        .is_none_or(|expected| expected == binding.fingerprint()),
                    "selected Grok consent credential changed"
                );
                let route = self.register_voice_route(PlaybackMode::Tracked)?;
                let (config, selected) = (config.clone(), selected.clone());
                Ok(super::tgcalls_engine::registered_other_voice(
                    route,
                    Handle::current(),
                    SpeechToSpeechChannel::named_grok_subscription_direct_available,
                    false,
                    move |broker, media, generation, deadline| {
                        let (config, selected, auth, binding, authorize) = (
                            config.clone(),
                            selected.clone(),
                            auth.clone(),
                            binding.clone(),
                            authorize.clone(),
                        );
                        Ok(async move {
                            broker
                                .run_registered_named_grok_subscription_authorized(
                                    media,
                                    &config,
                                    &selected,
                                    &auth,
                                    &binding,
                                    DEFAULT_BROKER_PERSONA,
                                    generation,
                                    deadline,
                                    move || authorize(),
                                )
                                .await
                        })
                    },
                ))
            }
            _ => anyhow::bail!("named provider unsupported by this native host"),
        }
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
        // SAFETY: preserve the existing local trust and exclusive process contract.
        unsafe {
            self.run_supervised_existing_session(
                config,
                parameters,
                factory,
                start_channels_with_native_account,
            )
            .await
        }
    }

    /// Use the caller's one existing channel supervisor and live authority.
    /// The exact registration is moved into it; this path does not create a
    /// second dispatcher or config authority. The config is a preflight
    /// snapshot, not another runtime-owned configuration.
    ///
    /// # Safety
    /// Caller has verified the native library and dependencies and owns
    /// exclusive TDLib process/database access throughout this generation.
    pub async unsafe fn run_supervised_existing_session<S, Fut>(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(Config, NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        self.run_supervised(
            config,
            move |cancel| {
                // SAFETY: loading the verified library is authorized by caller.
                unsafe { authenticate_local(parameters, cancel) }
            },
            factory,
            supervise,
        )
        .await
    }

    /// The web controller may supply exact, bounded login prompts during
    /// supervised reauthentication. The existing daemon still owns the one
    /// dispatcher and the library/database remain exclusively local.
    ///
    /// # Safety
    /// Caller verifies library/dependencies and exclusive TDLib ownership.
    #[cfg(feature = "web-onboarding")]
    pub async unsafe fn run_supervised_login_session<S, Fut>(
        self,
        config: Config,
        parameters: ExistingSessionParameters,
        prompts: Option<mpsc::Sender<super::LoginPrompt>>,
        factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(Config, NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        self.run_supervised(
            config,
            move |cancel| {
                // SAFETY: same exclusive trusted local native boundary.
                unsafe {
                    super::authenticated_bootstrap::authenticate_local_with_prompts(
                        parameters, cancel, prompts,
                    )
                }
            },
            factory,
            supervise,
        )
        .await
    }

    /// Consume the exact already-authenticated discovery client on its
    /// original dedicated thread; no second native load or new identity.
    #[cfg(feature = "web-onboarding")]
    pub async fn run_discovered_session<S, Fut>(
        self,
        config: Config,
        discovered: super::DiscoveredEnrollment,
        factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(Config, NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        self.validate_supervised_start(&config, factory.as_ref())?;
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
        let super::enrollment::EnrolledWorker {
            result,
            thread,
            cancel: setup_cancel,
        } = discovered.activate(
            enrollment,
            Box::new(move |authenticated| {
                let result = drive_authenticated_owner(
                    authenticated,
                    native_channel.clone(),
                    enrollment,
                    runtime,
                    outbound,
                    factory,
                    &native_cancel,
                );
                native_channel.seal_native_transport();
                native_cancel.cancel();
                result
            }),
        )?;
        let _setup_guard = setup_cancel.drop_guard();
        let supervisor = supervise(config, registration, cancel.clone());
        join_native_supervisor(channel, cancel, thread, result, supervisor).await
    }

    fn validate_supervised_start(
        &self,
        config: &Config,
        factory: Option<&VoiceEngineFactory>,
    ) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        self.registration.validate_config(config)?;
        #[cfg(feature = "native-calls")]
        ensure!(
            !self.registration.has_voice_route() || factory.is_some(),
            "registered native voice route requires a trusted factory"
        );
        #[cfg(not(feature = "native-calls"))]
        let _ = factory;
        ensure!(!self.cancel.is_cancelled(), "native host stopped");
        Ok(())
    }

    async fn run_supervised<B, S, Fut>(
        self,
        config: Config,
        bootstrap: B,
        factory: Option<VoiceEngineFactory>,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        B: FnOnce(
                &CancellationToken,
            ) -> Result<super::authenticated_bootstrap::AuthenticatedNative>
            + Send
            + 'static,
        S: FnOnce(Config, NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        self.validate_supervised_start(&config, factory.as_ref())?;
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
                    ensure!(
                        !native_cancel.is_cancelled(),
                        "native host stopped before bootstrap"
                    );
                    let authenticated = bootstrap(&native_cancel)?;
                    drive_authenticated_owner(
                        authenticated,
                        native_channel.clone(),
                        enrollment,
                        runtime,
                        outbound,
                        factory,
                        &native_cancel,
                    )
                })();
                native_channel.seal_native_transport();
                native_cancel.cancel();
                let _ = done_tx.send(result);
            })?;

        let supervisor = supervise(config, registration, cancel.clone());
        join_native_supervisor(channel, cancel, thread, done_rx, supervisor).await
    }
}

fn drive_authenticated_owner(
    authenticated: super::authenticated_bootstrap::AuthenticatedNative,
    native_channel: Arc<TelegramAccountChannel>,
    enrollment: AccountEnrollment,
    runtime: Handle,
    outbound: mpsc::Receiver<OutboundText>,
    factory: Option<VoiceEngineFactory>,
    native_cancel: &CancellationToken,
) -> Result<ShutdownStatus> {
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
                failure = Some(anyhow::Error::msg("native account send outcome unknown"));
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
}

async fn finish_native_owner(
    channel: Arc<TelegramAccountChannel>,
    cancel: CancellationToken,
    thread: std::thread::JoinHandle<()>,
    mut done_rx: oneshot::Receiver<Result<ShutdownStatus>>,
) -> Result<ShutdownStatus> {
    let native = tokio::select! {
        result = &mut done_rx => result,
        () = cancel.cancelled() => {
            channel.seal_native_transport();
            match tokio::time::timeout(HOST_STOP_TIMEOUT, &mut done_rx).await {
                Ok(result) => result,
                Err(_) => {
                    // No close proof yet. Never detach the owning thread and
                    // allow a new native process/database owner on reload.
                    ::zeroclaw_log::record!(
                        WARN,
                        ::zeroclaw_log::Event::new(
                            module_path!(),
                            ::zeroclaw_log::Action::Note
                        ),
                        "Native account shutdown still pending; close not verified"
                    );
                    done_rx.await
                }
            }
        }
    };
    cancel.cancel();
    channel.seal_native_transport();
    // Retain the actual OS thread until it exits, even when it reports an
    // unverified close. Only then release the receipt actor.
    let joined = tokio::task::spawn_blocking(move || thread.join()).await;
    let actor_closed = channel.close().await;
    ensure!(matches!(joined, Ok(Ok(()))), "native owner thread failed");
    actor_closed?;
    native.map_err(|_| anyhow::Error::msg("native owner exited without shutdown result"))?
}

async fn join_native_supervisor<Fut>(
    channel: Arc<TelegramAccountChannel>,
    cancel: CancellationToken,
    thread: std::thread::JoinHandle<()>,
    done_rx: oneshot::Receiver<Result<ShutdownStatus>>,
    supervisor: Fut,
) -> Result<ShutdownStatus>
where
    Fut: std::future::Future<Output = Result<()>>,
{
    let native = finish_native_owner(channel.clone(), cancel.clone(), thread, done_rx);
    tokio::pin!(native, supervisor);
    let (dispatch, native) = tokio::select! {
        result = &mut supervisor => {
            // The actual daemon generation has completed. Seal the native
            // child immediately and await the native thread, not just a signal.
            cancel.cancel();
            channel.seal_native_transport();
            (result, native.await)
        }
        result = &mut native => {
            // The native child is now sealed and joined. A shared supervisor
            // still owns other channels and must continue until its generation
            // ends. The standalone supervisor shares this child's token and
            // therefore also exits.
            (supervisor.await, result)
        }
    };
    dispatch?;
    native
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn named_provider_config(dir: &std::path::Path) -> Config {
        use zeroclaw_config::{providers::ModelProviderRef, schema::AliasedAgentConfig};
        let mut config = Config::default();
        config.config_path = dir.join("config.toml");
        config.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.private".into()],
                model_provider: ModelProviderRef::new("openai.fixture"),
                ..Default::default()
            },
        );
        config
            .providers
            .models
            .openai
            .entry("fixture".into())
            .or_default()
            .base
            .model = Some("fixture-model".into());
        config
    }

    #[cfg(feature = "native-calls")]
    async fn open_named_provider_host(dir: &std::path::Path) -> NativeAccountHost {
        NativeAccountHost::open(
            "private".into(),
            "agent".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.join("receipt.sqlite"),
        )
        .await
        .unwrap()
    }

    #[cfg(feature = "native-calls")]
    #[tokio::test]
    async fn named_voice_host_selects_exact_family_without_legacy_or_credential_fallback() {
        use zeroclaw_config::providers::{
            GeminiLiveSpeechProviderConfig, SpeechToSpeechProviderRef,
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = open_named_provider_host(dir.path()).await;
        let mut config = named_provider_config(dir.path());
        let selected = SpeechToSpeechProviderRef::new("gemini_live.personal");
        config.providers.speech_to_speech.gemini_live.insert(
            "personal".into(),
            GeminiLiveSpeechProviderConfig {
                api_key: Some("synthetic-key".into()),
                ..Default::default()
            },
        );
        for missing in ["personal", "gemini_live.unknown", "gpt_live.personal"] {
            assert!(
                host.register_named_voice_provider(
                    &config,
                    &SpeechToSpeechProviderRef::new(missing),
                    true,
                    false,
                )
                .await
                .is_err()
            );
        }
        assert!(
            host.register_named_voice_provider(&config, &selected, false, false)
                .await
                .is_err()
        );
        assert!(!host.registration.has_voice_route());
        let _factory = host
            .register_named_voice_provider(&config, &selected, true, false)
            .await
            .unwrap();
        assert!(host.registration.has_voice_route());
        assert!(!host.control().identity_available().await);
        assert!(
            host.register_named_voice_provider(&config, &selected, true, false)
                .await
                .is_err()
        );
        let channel = host.channel.clone();
        drop(host);
        channel.close().await.unwrap();
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn named_gpt_profile_rejects_missing_or_wrong_profile_and_does_not_open_before_call() {
        use zeroclaw_config::providers::{
            GptLiveSubscriptionSpeechProviderConfig, GptLiveSubscriptionVoice,
            SpeechToSpeechProviderRef,
        };
        use zeroclaw_providers::auth::{AuthService, profiles::TokenSet};
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = open_named_provider_host(dir.path()).await;
        let mut config = named_provider_config(dir.path());
        let reference = SpeechToSpeechProviderRef::new("gpt_live_subscription.personal");
        config
            .providers
            .speech_to_speech
            .gpt_live_subscription
            .insert(
                "personal".into(),
                GptLiveSubscriptionSpeechProviderConfig {
                    auth_profile: Some("openai-codex:fixture".into()),
                    voice: Some(GptLiveSubscriptionVoice::Sol),
                    ..Default::default()
                },
            );
        assert!(
            host.register_named_voice_provider(
                &config,
                &SpeechToSpeechProviderRef::new("gpt_live.personal"),
                true,
                false
            )
            .await
            .is_err()
        );
        assert!(
            host.register_named_voice_provider(&config, &reference, false, false)
                .await
                .is_err()
        );
        assert!(
            host.register_named_voice_provider(&config, &reference, true, false)
                .await
                .is_err()
        );
        assert!(!host.registration.has_voice_route());
        let auth = AuthService::from_config(&config);
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let claim = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(
                &serde_json::json!({"chatgpt_account_id":"synthetic-account","exp":4070908800_u64}),
            )
            .unwrap(),
        );
        let tokens: TokenSet = serde_json::from_value(serde_json::json!({
            "access_token":format!("fixture.{claim}.fixture"), "expires_at":"2099-01-01T00:00:00Z",
            "token_type":"Bearer"
        }))
        .unwrap();
        auth.store_openai_tokens("fixture", tokens, Some("synthetic-account".into()), false)
            .await
            .unwrap();
        let _factory = host
            .register_named_voice_provider(&config, &reference, true, false)
            .await
            .unwrap();
        assert!(host.registration.has_voice_route());
        assert!(!host.control().identity_available().await);
        let channel = host.channel.clone();
        drop(host);
        channel.close().await.unwrap();
    }

    #[cfg(feature = "grok-subscription-ws")]
    #[tokio::test]
    async fn named_grok_profile_requires_attested_supported_subscription() {
        use zeroclaw_config::providers::{
            GrokLiveSubscriptionProviderConfig, SpeechToSpeechProviderRef,
        };
        use zeroclaw_providers::auth::{AuthService, profiles::TokenSet};
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut host = open_named_provider_host(dir.path()).await;
        let mut config = named_provider_config(dir.path());
        let reference = SpeechToSpeechProviderRef::new("grok_live_subscription.personal");
        config
            .providers
            .speech_to_speech
            .grok_live_subscription
            .insert(
                "personal".into(),
                GrokLiveSubscriptionProviderConfig {
                    auth_profile: Some("xai:fixture".into()),
                },
            );
        assert!(
            host.register_named_voice_provider(&config, &reference, true, false)
                .await
                .is_err()
        );
        assert!(
            host.register_named_voice_provider(&config, &reference, true, true)
                .await
                .is_err()
        );
        assert!(!host.registration.has_voice_route());
        let auth = AuthService::from_config(&config);
        let tokens: TokenSet = serde_json::from_value(serde_json::json!({
            "access_token":"synthetic-fixture", "expires_at":"2099-01-01T00:00:00Z",
            "token_type":"Bearer", "scope":"api:access"
        }))
        .unwrap();
        auth.store_xai_tokens("fixture", tokens, None, false)
            .await
            .unwrap();
        config
            .providers
            .speech_to_speech
            .grok_live_subscription
            .get_mut("personal")
            .unwrap()
            .auth_profile = Some("wrong:fixture".into());
        assert!(
            host.register_named_voice_provider(&config, &reference, true, true)
                .await
                .is_err()
        );
        assert!(!host.registration.has_voice_route());
        config
            .providers
            .speech_to_speech
            .grok_live_subscription
            .get_mut("personal")
            .unwrap()
            .auth_profile = Some("xai:fixture".into());
        let _factory = host
            .register_named_voice_provider(&config, &reference, true, true)
            .await
            .unwrap();
        assert!(host.registration.has_voice_route());
        assert!(!host.control().identity_available().await);
        let channel = host.channel.clone();
        drop(host);
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn supervised_bootstrap_failure_seals_only_the_native_generation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let generation = CancellationToken::new();
        let host = NativeAccountHost::open_in_generation(
            "private".into(),
            "agent".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("receipt.sqlite"),
            generation.clone(),
            None,
            zeroclaw_config::schema::StreamMode::Off,
        )
        .await
        .unwrap();
        let channel = host.channel.clone();
        let config = named_provider_config(dir.path());
        let bootstraps = Arc::new(AtomicUsize::new(0));
        let supervisors = Arc::new(AtomicUsize::new(0));
        let b = bootstraps.clone();
        let s = supervisors.clone();
        let error = host
            .run_supervised(
                config,
                move |cancel| {
                    assert!(!cancel.is_cancelled());
                    b.fetch_add(1, Ordering::SeqCst);
                    anyhow::bail!("synthetic native bootstrap refusal")
                },
                None,
                move |snapshot, registration, child| async move {
                    s.fetch_add(1, Ordering::SeqCst);
                    registration.validate_config(&snapshot)?;
                    child.cancelled().await;
                    Ok(())
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "synthetic native bootstrap refusal");
        assert_eq!(bootstraps.load(Ordering::SeqCst), 1);
        assert_eq!(supervisors.load(Ordering::SeqCst), 1);
        assert!(channel.native_transport_is_sealed());
        assert!(!generation.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_parent_prevents_native_bootstrap_and_supervisor() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let generation = CancellationToken::new();
        let host = NativeAccountHost::open_in_generation(
            "private".into(),
            "agent".into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            dir.path().join("receipt.sqlite"),
            generation.clone(),
            None,
            zeroclaw_config::schema::StreamMode::Off,
        )
        .await
        .unwrap();
        let channel = host.channel.clone();
        generation.cancel();
        let error = host
            .run_supervised(
                named_provider_config(dir.path()),
                |_| anyhow::bail!("cancelled generation attempted native bootstrap"),
                None,
                |_, _, _| async { anyhow::bail!("cancelled generation attempted supervisor") },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "native host stopped");
        assert!(channel.native_transport_is_sealed());
        channel.close().await.unwrap();
    }

    #[tokio::test]
    async fn parent_or_child_stop_seals_native_before_join_without_replacing_generation() {
        for parent_stop in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let generation = CancellationToken::new();
            let host = NativeAccountHost::open_in_generation(
                "private".into(),
                "agent".into(),
                AccountEnrollment {
                    account_generation: 1,
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                },
                dir.path().join("receipt.sqlite"),
                generation.clone(),
                None,
                zeroclaw_config::schema::StreamMode::Off,
            )
            .await
            .unwrap();
            let channel = host.channel.clone();
            let child = host.cancel.clone();
            let stop_native = child.clone();
            let registration = host.registration;
            let (done_tx, done_rx) = oneshot::channel();
            let (release, wait) = std::sync::mpsc::sync_channel::<()>(1);
            let (started, started_rx) = oneshot::channel();
            let (finished, finished_rx) = oneshot::channel();
            // Synthetic thread holds an unverified native result until released.
            // It never constructs a native client or claims Close proof.
            let thread = std::thread::spawn(move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                let _ = done_tx.send(Err(anyhow::Error::msg("fixture native close unverified")));
                let _ = finished.send(());
            });
            let supervisor_generation = generation.clone();
            let supervisor = async move {
                supervisor_generation.cancelled().await;
                drop(registration);
                Ok(())
            };
            let channel_for_join = channel.clone();
            let task = ::zeroclaw_spawn::spawn!(async move {
                join_native_supervisor(channel_for_join, child, thread, done_rx, supervisor).await
            });
            started_rx.await.unwrap();
            if parent_stop {
                generation.cancel();
            } else {
                stop_native.cancel();
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                while !channel.native_transport_is_sealed() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                !task.is_finished(),
                "must wait for the still-live native owner"
            );
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), finished_rx)
                .await
                .unwrap()
                .unwrap();
            if !parent_stop {
                assert!(!generation.is_cancelled());
                assert!(
                    !task.is_finished(),
                    "shared generation must remain supervised"
                );
                generation.cancel();
            }
            let error = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(error.to_string(), "fixture native close unverified");
        }
    }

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
