//! Explicit existing-session consumer of the pinned TDLib JSON ABI.
//! All native calls belong to one dedicated owner thread; no native library
//! loads unless a trusted local host invokes the existing-session entrypoint.
#![cfg(feature = "native-projection")]

mod authenticated_bootstrap;
mod call_wire;
#[cfg(feature = "web-onboarding")]
mod enrollment;
mod identity;
mod native_host;
mod native_owner;
#[cfg(feature = "web-onboarding")]
mod native_trust;
mod selective;
mod send_meta;
mod submission;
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
pub use native_trust::NativeInstallationTrustRequired;
#[cfg(feature = "native-calls")]
pub use tgcalls_engine::tgcalls_voice_factory;
pub use voice_call::{VoiceEngine, VoiceEngineFactory};
#[cfg(feature = "web-onboarding")]
pub use web_onboarding::{
    AccountOwnerRequired, AuthenticateEnrollment, ConfigureCredentials, CredentialStatus,
    LoginMethod, ManagedAccount, MissingNativeLibrary, NativeLibraryStatus,
    PendingSetupIncompatible, SetupPreview, SetupStatus, WebAccountController,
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
        _dir: tempfile::TempDir,
    }
    impl Actor {
        pub async fn open() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let (channel, outbound) = TelegramAccountChannel::open(
                "private".into(),
                ENROLLMENT,
                dir.path().join("receipts.sqlite"),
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
                _dir: dir,
            }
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
