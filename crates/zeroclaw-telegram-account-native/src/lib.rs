//! Explicit existing-session consumer of the pinned TDLib JSON ABI.
//! All native calls belong to one dedicated owner thread; no native library
//! loads unless a trusted local host invokes the existing-session entrypoint.
#![cfg(feature = "native-projection")]

mod authenticated_bootstrap;
mod call_wire;
#[cfg(feature = "web-onboarding")]
mod enrollment;
mod group_read;
mod identity;
mod native_host;
mod native_owner;
#[cfg(feature = "web-onboarding")]
mod native_trust;
mod selective;
mod send_meta;
mod submission;
mod telegram_formatting;
#[cfg(feature = "native-calls")]
mod tgcalls_engine;
mod voice_call;
#[cfg(feature = "web-onboarding")]
mod web_onboarding;
#[cfg(feature = "web-onboarding")]
mod web_vault;

#[cfg(feature = "web-onboarding")]
pub use authenticated_bootstrap::QrMatrix;
pub use authenticated_bootstrap::{ExistingSessionParameters, LoginPrompt, LoginPromptKind};
pub use call_wire::{VoiceReady, VoiceServer};
#[cfg(feature = "web-onboarding")]
pub use enrollment::{DiscoveredEnrollment, discover_local_enrollment};
pub use native_host::{NativeAccountHost, NativeHostControl};
pub use native_owner::ShutdownStatus;
#[cfg(feature = "web-onboarding")]
pub use native_trust::{
    ArtifactReadiness, NativeArtifactStatus, NativeInstallationTrustRequired, NativeLibraryStatus,
};
#[cfg(feature = "native-calls")]
pub use tgcalls_engine::tgcalls_voice_factory;
pub use voice_call::{VoiceEngine, VoiceEngineFactory};
#[cfg(feature = "web-onboarding")]
pub use web_onboarding::{
    AccountOwnerRequired, AuthenticateEnrollment, ConfigureCredentials, CredentialStatus,
    LoginMethod, ManagedAccount, MissingNativeLibrary, PendingSetupIncompatible,
    PreparedVoiceProviderChange, PreparedVoiceSummary, SetupPreview, SetupStatus,
    VoiceProviderPreview, VoiceUnavailableReason, WebAccountController,
};
#[cfg(feature = "web-onboarding")]
pub use web_vault::EnrollmentScope;

use anyhow::{Result, ensure};
use tdlib_native::Int53;

fn id(value: u64) -> Result<Int53> {
    let value = i64::try_from(value)?;
    ensure!(value > 0, "invalid positive TDLib ID");
    Int53::new(value).ok_or_else(|| anyhow::Error::msg("TDLib ID out of range"))
}

#[cfg(all(test, unix))]
mod test_support {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::Arc,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use tokio::sync::mpsc;
    use zeroclaw_api::channel::{Channel, ChannelMessage};
    use zeroclaw_channels::{
        orchestrator::NativeAccountRegistration,
        telegram_account::{
            AccountEnrollment, NativeIdentityEpoch, OutboundText, TelegramAccountChannel,
            VerifiedIdentity,
        },
    };

    pub const ENROLLMENT: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    pub fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// Real SQLite actor and one verified synthetic native identity. This
    /// fixture never constructs a native ClientId or claims a live login.
    pub struct Actor {
        pub channel: Arc<TelegramAccountChannel>,
        pub epoch: NativeIdentityEpoch,
        pub outbound: mpsc::Receiver<OutboundText>,
        _registration: NativeAccountRegistration,
        pub live_tts: Option<zeroclaw_config::live::LiveConfig>,
        _dir: tempfile::TempDir,
    }
    impl Actor {
        pub async fn open() -> Self {
            Self::open_with_media(None, None, zeroclaw_config::schema::StreamMode::Off).await
        }
        pub async fn open_with_documents(permission: Option<bool>) -> Self {
            Self::open_with_media(permission, None, zeroclaw_config::schema::StreamMode::Off).await
        }
        pub async fn open_with_voice_config(config: &zeroclaw_config::schema::Config) -> Self {
            Self::open_with_media(None, Some(config), zeroclaw_config::schema::StreamMode::Off)
                .await
        }
        pub async fn open_with_stream_mode(
            stream_mode: zeroclaw_config::schema::StreamMode,
        ) -> Self {
            Self::open_with_media(None, None, stream_mode).await
        }
        async fn open_with_media(
            permission: Option<bool>,
            voice_config: Option<&zeroclaw_config::schema::Config>,
            stream_mode: zeroclaw_config::schema::StreamMode,
        ) -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let live_tts = voice_config.map(|config| {
                let mut config = config.clone();
                config
                    .agents
                    .get_mut("agent")
                    .unwrap()
                    .channels
                    .push("telegram_account.private".into());
                let trusted_dm_users = config
                    .channels
                    .telegram_account
                    .get("private")
                    .map_or_else(Vec::new, |profile| profile.trusted_dm_users.clone());
                let trusted_groups = config
                    .channels
                    .telegram_account
                    .get("private")
                    .map_or_else(Vec::new, |profile| profile.trusted_groups.clone());
                config.channels.telegram_account.insert(
                    "private".into(),
                    zeroclaw_config::schema::TelegramAccountConfig {
                        trusted_dm_users,
                        trusted_groups,
                        enabled: true,
                        account_generation: ENROLLMENT.account_generation,
                        self_id: ENROLLMENT.self_id,
                        api_id: 1,
                        native_library: dir
                            .path()
                            .join("native-fixture")
                            .to_string_lossy()
                            .into_owned(),
                        state_directory: dir.path().to_string_lossy().into_owned(),
                        web_vault: Some(
                            zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into(),
                        ),
                        ..Default::default()
                    },
                );
                zeroclaw_channels::orchestrator::bind_verified_telegram_account_peer(
                    &mut config,
                    "private",
                    ENROLLMENT.owner_id,
                )
                .unwrap();
                zeroclaw_config::live::LiveConfig::new(config)
            });
            let (channel, outbound) = TelegramAccountChannel::open_with_tts_and_stream_mode(
                "private".into(),
                ENROLLMENT,
                dir.path().join("receipts.sqlite"),
                live_tts
                    .as_ref()
                    .map(|live| ("agent".to_owned(), live.handle())),
                stream_mode,
            )
            .await
            .unwrap();
            let channel = Arc::new(channel);
            let registration = NativeAccountRegistration::new(channel.clone(), "agent".into())
                .await
                .unwrap();
            // Runtime registration's canonical history is covered at the real
            // dispatcher boundary; native reducer tests exercise the actor's
            // exact bound-ingress and final-reply contracts independently.
            channel
                .bind_owner_route("agent".into(), "history".into())
                .await
                .unwrap();
            let ticket = channel.begin_authorization().await.unwrap();
            let epoch = channel
                .verify_native_identity_with_document_permission(
                    ticket,
                    VerifiedIdentity {
                        self_id: 11,
                        owner_id: 42,
                        owner_chat_id: 42,
                        ordinary_private: true,
                    },
                    permission,
                )
                .await
                .unwrap();
            let consent = channel.prepare_native_chat_consent().await.unwrap();
            channel.grant_native_chat_consent(consent).await.unwrap();
            let cutoff = now();
            tokio::time::timeout(Duration::from_secs(2), async {
                while now() <= cutoff {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            Self {
                channel,
                epoch,
                outbound,
                _registration: registration,
                live_tts,
                _dir: dir,
            }
        }

        #[cfg(feature = "native-calls")]
        pub async fn accepted_voice_route(
            &mut self,
            mode: zeroclaw_channels::speech_to_speech::media::PlaybackMode,
        ) -> (
            zeroclaw_channels::speech_to_speech::native_account_route::NativeVoiceRoute,
            zeroclaw_channels::telegram_account::NativeCallLease,
            tokio::task::JoinHandle<anyhow::Result<()>>,
            mpsc::Receiver<ChannelMessage>,
        ) {
            let route = self._registration.register_voice_route(mode).unwrap();
            let voice = self.channel.prepare_native_voice_consent().await.unwrap();
            self.channel
                .grant_native_voice_consent(voice)
                .await
                .unwrap();
            let observed = self
                .channel
                .begin_native_call_observation(self.epoch)
                .await
                .unwrap();
            assert!(
                self.channel
                    .record_native_incoming_call(observed, 42, 7, -9)
                    .await
                    .unwrap()
            );
            let offer = self
                .channel
                .prepare_native_incoming_call()
                .await
                .unwrap()
                .unwrap();
            self.channel
                .accept_native_incoming_call(offer)
                .await
                .unwrap();
            let lease = self
                .channel
                .take_native_incoming_call(self.epoch)
                .await
                .unwrap()
                .unwrap();
            let cutoff = now();
            tokio::time::timeout(Duration::from_secs(3), async {
                while now() <= cutoff {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let (tx, rx) = mpsc::channel(1);
            let broker = route.broker().clone();
            let listener = ::zeroclaw_spawn::spawn!(async move { broker.listen(tx).await });
            tokio::time::timeout(Duration::from_secs(2), async {
                while !route.is_ready() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            (route, lease, listener, rx)
        }

        #[cfg(feature = "native-calls")]
        pub async fn unsupported_live_input(
            &mut self,
        ) -> zeroclaw_channels::telegram_account::LiveInputNotice {
            use zeroclaw_channels::speech_to_speech::media::PlaybackMode;
            use zeroclaw_channels::telegram_account::LiveInputNotice;
            let (route, lease, listener, _rx) =
                self.accepted_voice_route(PlaybackMode::Legacy).await;
            let authority = lease.authority();
            let channel = self.channel.clone();
            let epoch = self.epoch;
            let notice = std::thread::spawn(move || {
                let (_endpoint, _media, ingress) = route.admit_live_text_media_now(&lease).unwrap();
                let window = ingress.begin_receive(epoch).unwrap();
                let receipt = channel
                    .capture_selective_receive(window, 19, now())
                    .unwrap();
                LiveInputNotice::unsupported(receipt)
            })
            .join()
            .unwrap();
            self.channel.stop_native_call(authority).await.unwrap();
            listener.abort();
            notice
        }

        pub async fn bound_text(
            &self,
        ) -> (ChannelMessage, tokio::task::JoinHandle<anyhow::Result<()>>) {
            let (tx, mut rx) = mpsc::channel(1);
            let worker = self.channel.clone();
            let listener = ::zeroclaw_spawn::spawn!(async move { worker.listen(tx).await });
            let channel = self.channel.clone();
            let epoch = self.epoch;
            let (receipt, update) = std::thread::spawn(move || {
                super::selective::capture_fixture(
                    &channel,
                    epoch,
                    super::selective::raw_fixture(now()),
                )
            })
            .join()
            .unwrap()
            .unwrap();
            self.channel
                .submit_selective_text(receipt, update)
                .await
                .unwrap();
            let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(self.channel.admit_inbound(&msg).await.unwrap());
            let projection = ChannelMessage {
                content: String::new(),
                platform_sender_id: None,
                ..msg.clone()
            };
            self.channel
                .inbound_runtime_bound(&projection, "agent", "history")
                .await
                .unwrap();
            (msg, listener)
        }
    }
}
