//! The local web onboarding controller, shared by the daemon's gateway and
//! channel supervisor. Neither HTTP handlers nor agent tools own Native.
#[cfg(feature = "native-calls")]
use super::web_vault::SummaryGrant;
use super::{
    DiscoveredEnrollment, EnrollmentScope, ExistingSessionParameters, LoginPrompt, LoginPromptKind,
    NativeAccountHost, NativeHostControl, NativeLibraryStatus, ShutdownStatus, VoiceEngineFactory,
    authenticated_bootstrap::{QrDisplay, QrMatrix, digest_library},
    enrollment::{AuthenticatedEnrollment, authenticate_local_enrollment},
    web_vault::{
        PendingCredentials, VAULT_FORMAT, Vault, VaultRecord, VoiceGrant, clear_grant_marker,
        clear_summary_grant_marker, clear_voice_grant_marker, new_database_key, private_dir,
    },
};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_util::sync::CancellationToken;
#[cfg(feature = "native-calls")]
use zeroclaw_channels::speech_to_speech::voice_transcript::{
    AutoSummaryRoute, VoiceTranscriptCaptureStatus,
};
use zeroclaw_channels::{
    orchestrator::NativeAccountRegistration,
    telegram_account::{AccountEnrollment, NativeConsentTicket, NativeIncomingCallOffer},
};
use zeroclaw_config::{
    live::{ConfigRevision, LiveConfigHandle},
    providers::SpeechToSpeechProviderRef,
    schema::Config,
};
use zeroclaw_kernel::live_config_authority::AgentLifecycleCoordinator;
use zeroize::Zeroizing;

fn nonce() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::Error::msg("Telegram setup nonce unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn hex_digest(digest: &[u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
fn config_dir(config: &Config) -> Result<&Path> {
    config
        .config_path
        .parent()
        .ok_or_else(|| anyhow::Error::msg("Telegram config directory absent"))
}
/// The account must already be explicitly assigned through Agent Channels.
#[derive(Debug)]
pub struct AccountOwnerRequired;
impl std::fmt::Display for AccountOwnerRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Telegram account agent binding required")
    }
}
impl std::error::Error for AccountOwnerRequired {}

#[derive(Debug)]
pub struct PendingSetupIncompatible;
impl std::fmt::Display for PendingSetupIncompatible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Telegram existing pending setup cannot be resumed")
    }
}
impl std::error::Error for PendingSetupIncompatible {}

fn exact_owner<'a>(config: &'a Config, alias: &str, expected: Option<&str>) -> Result<&'a str> {
    let owner = config
        .telegram_account_owner(alias)
        .map_err(|_| AccountOwnerRequired)?;
    if !config.channels.telegram_account.contains_key(alias)
        || expected.is_some_and(|agent| agent != owner)
    {
        return Err(AccountOwnerRequired.into());
    }
    Ok(owner)
}
fn operator_still_allowed(config: &Config, operator: &str) -> bool {
    if !config.gateway.require_pairing {
        return false;
    }
    let tokens = zeroclaw_config::pairing::PairingGuard::from_gateway_config(&config.gateway)
        .persisted_tokens();
    if operator == "shared-operator" {
        return !tokens.paired_tokens.is_empty();
    }
    tokens.paired_token_users.values().any(|id| id == operator)
        && config.users.iter().any(|(name, user)| {
            user.effective_principal_id(name) == operator
                && user.permission_profiles.iter().any(|profile| {
                    config
                        .permission_profiles
                        .get(profile)
                        .is_some_and(|permissions| permissions.admin)
                })
        })
}
fn revoke_remembered(config_dir: &Path, scope: &EnrollmentScope) -> Result<()> {
    let marker = clear_grant_marker(&scope.state_directory);
    let protected = Vault::open(config_dir, &scope.state_directory, &scope.alias)
        .and_then(|vault| vault.revoke_record(scope));
    ensure!(
        marker.is_ok() || protected.is_ok(),
        "Telegram durable revocation outcome unknown"
    );
    Ok(())
}
fn revoke_remembered_voice(config_dir: &Path, scope: &EnrollmentScope) -> Result<()> {
    let marker = clear_voice_grant_marker(&scope.state_directory)
        .and_then(|_| clear_summary_grant_marker(&scope.state_directory));
    let protected = Vault::open(config_dir, &scope.state_directory, &scope.alias)
        .and_then(|vault| vault.revoke_voice_record(scope));
    ensure!(
        marker.is_ok() || protected.is_ok(),
        "Telegram durable voice revocation outcome unknown"
    );
    Ok(())
}

fn scope_matches(config: &Config, scope: &EnrollmentScope) -> Result<()> {
    exact_owner(config, &scope.alias, Some(&scope.agent))?;
    scope.validate_config(config)?;
    ensure!(
        operator_still_allowed(config, &scope.operator),
        "Telegram local operator no longer authorized"
    );
    Ok(())
}

fn scope_bound(config: &Config, scope: &EnrollmentScope) -> Result<()> {
    exact_owner(config, &scope.alias, Some(&scope.agent))?;
    scope.validate_bound_config(config)?;
    ensure!(
        operator_still_allowed(config, &scope.operator),
        "Telegram local operator no longer authorized"
    );
    Ok(())
}

fn selected_voice<'a>(config: &'a Config, alias: &str) -> Option<&'a SpeechToSpeechProviderRef> {
    config
        .channels
        .telegram_account
        .get(alias)?
        .voice_provider
        .as_ref()
}

/// Recompute the exact typed provider binding from local configuration.
/// No credential is exposed, refreshed, imported, or sent by onboarding.
#[cfg(feature = "native-calls")]
async fn voice_binding(config: &Config, scope: &EnrollmentScope) -> Result<VoiceGrant> {
    let selected = selected_voice(config, &scope.alias)
        .ok_or_else(|| anyhow::Error::msg("Telegram voice provider absent"))?;
    voice_binding_for(config, selected).await
}

#[cfg(feature = "native-calls")]
async fn voice_binding_for(
    config: &Config,
    selected: &SpeechToSpeechProviderRef,
) -> Result<VoiceGrant> {
    use super::web_vault::VoiceCredentialKind;
    use sha2::{Digest, Sha256};
    use zeroclaw_config::providers::SpeechToSpeechProviderEntry;
    ensure!(
        !(config.proxy.enabled && config.proxy.has_any_proxy_url()),
        "Telegram voice proxy unsupported"
    );
    let (name, config_digest, account_binding, credential_kind) = match config
        .providers
        .speech_to_speech
        .find(selected)
    {
        Some(SpeechToSpeechProviderEntry::GeminiLive(profile)) => {
            let key = profile
                .api_key
                .as_deref()
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| anyhow::Error::msg("Telegram Gemini key unavailable"))?;
            ensure!(
                profile.model_kind == zeroclaw_config::schema::ModelKind::NativeAudio
                    && profile
                        .model
                        .as_deref()
                        .is_none_or(|model| !model.trim().is_empty())
                    && profile
                        .voice
                        .as_deref()
                        .is_none_or(|voice| !voice.trim().is_empty())
                    && profile.temperature.is_none_or(f32::is_finite)
                    && !zeroclaw_config::schema::websocket_requires_proxy(
                        "channel.speech_to_speech",
                        "wss://generativelanguage.googleapis.com/",
                    ),
                "Telegram Gemini profile unavailable"
            );
            let mut credential = Sha256::new();
            credential.update(b"zeroclaw:gemini-voice-api-key/v1\0");
            credential.update(key.as_bytes());
            (
                selected.as_str().to_owned(),
                Sha256::digest(serde_json::to_vec(&(
                    selected,
                    profile.model_kind,
                    &profile.model,
                    &profile.voice,
                    &profile.language,
                    profile.temperature,
                ))?)
                .into(),
                credential.finalize().into(),
                Some(VoiceCredentialKind::GeminiApiKey),
            )
        }
        #[cfg(feature = "gpt-live-api")]
        Some(SpeechToSpeechProviderEntry::GptLive(profile)) => {
            use zeroclaw_providers::auth::gpt_api_voice::{direct_api_available, validate_api_key};
            ensure!(direct_api_available(), "Telegram GPT API proxy unsupported");
            let key = profile
                .api_key
                .as_deref()
                .ok_or_else(|| anyhow::Error::msg("Telegram GPT API key unavailable"))?;
            validate_api_key(key)?;
            let mut credential = Sha256::new();
            credential.update(b"zeroclaw:gpt-voice-api-key/v1\0");
            credential.update(key.as_bytes());
            (
                selected.as_str().to_owned(),
                Sha256::digest(serde_json::to_vec(&(
                    selected,
                    profile.model,
                    profile.voice,
                ))?)
                .into(),
                credential.finalize().into(),
                Some(VoiceCredentialKind::GptApiKey),
            )
        }
        #[cfg(feature = "gpt-subscription-rtc")]
        Some(SpeechToSpeechProviderEntry::GptLiveSubscription(profile)) => {
            use zeroclaw_providers::auth::{
                AuthService,
                gpt_subscription_voice::{GptSubscriptionExchange, direct_subscription_available},
            };
            ensure!(
                direct_subscription_available(),
                "Telegram GPT subscription proxy unsupported"
            );
            let name = profile.subscription_profile().ok_or_else(|| {
                anyhow::Error::msg("Telegram GPT subscription profile unavailable")
            })?;
            (
                name.to_owned(),
                Sha256::digest(serde_json::to_vec(&(selected, profile))?).into(),
                GptSubscriptionExchange::account_binding(&AuthService::from_config(config), name)
                    .await?,
                None,
            )
        }
        #[cfg(feature = "grok-live-api")]
        Some(SpeechToSpeechProviderEntry::GrokLive(profile)) => {
            use zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel;
            ensure!(
                SpeechToSpeechChannel::named_grok_api_direct_available(profile.model),
                "Telegram Grok API proxy unsupported"
            );
            let (key, _, _) = profile
                .api_credentials()
                .ok_or_else(|| anyhow::Error::msg("Telegram Grok API profile unavailable"))?;
            let mut credential = Sha256::new();
            credential.update(b"zeroclaw:grok-voice-api-key/v1\0");
            credential.update(key.as_bytes());
            (
                selected.as_str().to_owned(),
                Sha256::digest(serde_json::to_vec(&(
                    selected,
                    profile.model,
                    profile.voice,
                ))?)
                .into(),
                credential.finalize().into(),
                Some(VoiceCredentialKind::GrokApiKey),
            )
        }
        #[cfg(feature = "grok-subscription-ws")]
        Some(SpeechToSpeechProviderEntry::GrokLiveSubscription(profile)) => {
            use zeroclaw_channels::speech_to_speech::SpeechToSpeechChannel;
            use zeroclaw_providers::auth::{
                AuthService,
                grok_voice_subscription::{capture_consent_binding, qualified_xai_profile},
            };
            ensure!(
                SpeechToSpeechChannel::named_grok_subscription_direct_available(),
                "Telegram Grok subscription proxy unsupported"
            );
            let name = profile
                .auth_profile
                .as_deref()
                .filter(|name| qualified_xai_profile(name))
                .ok_or_else(|| {
                    anyhow::Error::msg("Telegram Grok subscription profile unavailable")
                })?;
            let binding = capture_consent_binding(&AuthService::from_config(config), name)
                .await?
                .ok_or_else(|| {
                    anyhow::Error::msg("Telegram Grok subscription credential unavailable")
                })?;
            (
                name.to_owned(),
                Sha256::digest(serde_json::to_vec(&(selected, profile))?).into(),
                binding.fingerprint(),
                Some(VoiceCredentialKind::GrokOAuth),
            )
        }
        _ => anyhow::bail!("Telegram selected voice provider unavailable"),
    };
    Ok(VoiceGrant {
        provider: Some(selected.clone()),
        profile: name,
        credential_kind,
        config_digest,
        account_binding: Some(account_binding),
        nonce: String::new(),
    })
}

#[cfg(not(feature = "native-calls"))]
async fn voice_binding(_config: &Config, _scope: &EnrollmentScope) -> Result<VoiceGrant> {
    anyhow::bail!("Telegram native voice not built")
}

/// The caller has validated the exact protected scope at the current
/// configuration revision (or is performing an explicit full preflight).
/// Recheck only the current durable marker and local account/profile here;
/// an already-loaded native image does not need rehashing every poll.
#[cfg(not(feature = "native-calls"))]
async fn voice_binding_for(
    _config: &Config,
    _selected: &SpeechToSpeechProviderRef,
) -> Result<VoiceGrant> {
    anyhow::bail!("Telegram Voice unavailable")
}

async fn inspect_voice_grant(
    config: &Config,
    scope: &EnrollmentScope,
    config_dir: &Path,
) -> (bool, Option<VoiceGrant>) {
    let Some((vault, record, grant)) = (|| {
        if self::config_dir(config).ok()? != config_dir {
            return None;
        }
        let vault = Vault::open(config_dir, &scope.state_directory, &scope.alias).ok()?;
        let record = vault.read().ok()?;
        if record.scope != *scope {
            return None;
        }
        let grant = vault.remembered_voice(&record)?;
        Some((vault, record, grant))
    })() else {
        return (false, None);
    };
    let Ok(mut expected) = voice_binding(config, scope).await else {
        return (true, None);
    };
    expected.nonce.clone_from(&grant.nonce);
    let current = (expected == grant && vault.remembered_voice(&record).as_ref() == Some(&grant))
        .then_some(grant);
    (true, current)
}

async fn current_voice_grant(
    config: &Config,
    scope: &EnrollmentScope,
    config_dir: &Path,
) -> Option<VoiceGrant> {
    inspect_voice_grant(config, scope, config_dir).await.1
}

#[derive(Clone, Serialize)]
pub struct SetupPreview {
    pub alias: String,
    pub native_library: String,
    pub native_digest: String,
    pub existing: bool,
    pub resumable: bool,
    pub saved_credentials: bool,
    pub existing_api_id: Option<i32>,
}
struct SetupPlan {
    preview: SetupPreview,
    /// Fresh authentication has no routing authority; Access binds it later.
    agent: Option<String>,
    library: PathBuf,
    digest: [u8; 32],
    existing: Option<AccountEnrollment>,
    existing_enabled: Option<bool>,
    existing_vault: Option<String>,
    peer_policy: Vec<(String, serde_json::Value)>,
    state: PathBuf,
    config_dir: PathBuf,
}
/// The configured TDLib library is absent. Other setup failures remain private.
#[derive(Debug)]
pub struct MissingNativeLibrary;

impl std::fmt::Display for MissingNativeLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TDLib library missing")
    }
}

impl std::error::Error for MissingNativeLibrary {}

fn account_slot<'a>(
    config: &'a Config,
    alias: &str,
) -> Result<&'a zeroclaw_config::schema::TelegramAccountConfig> {
    ensure!(
        !alias.is_empty()
            && alias.len() <= 64
            && alias
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Telegram alias invalid"
    );
    let profile = config
        .channels
        .telegram_account
        .get(alias)
        .ok_or_else(|| anyhow::Error::msg("Telegram account draft absent"))?;
    ensure!(
        profile.account_generation != 0
            || (!profile.enabled
                && profile.web_vault.is_none()
                && profile.self_id == 0
                && profile.api_id == 0),
        "Telegram authentication requires a disabled unpublished draft"
    );
    Ok(profile)
}

fn auth_plan(config: &Config, alias: &str) -> Result<SetupPlan> {
    let profile = account_slot(config, alias)?;
    let agent = if profile.account_generation != 0 {
        Some(exact_owner(config, alias, None)?)
    } else {
        None
    };
    build_plan(config, alias, agent)
}

fn plan(config: &Config, alias: &str, agent: &str) -> Result<SetupPlan> {
    exact_owner(config, alias, Some(agent))?;
    build_plan(config, alias, Some(agent))
}

fn build_plan(config: &Config, alias: &str, agent: Option<&str>) -> Result<SetupPlan> {
    account_slot(config, alias)?;
    ensure!(
        config
            .channels
            .telegram_account
            .values()
            .filter(|p| p.enabled)
            .count()
            <= 1,
        "Telegram setup currently supports one account"
    );
    ensure!(
        !config
            .channels
            .telegram_account
            .iter()
            .any(|(key, p)| key != alias && p.enabled),
        "Another Telegram account is enabled"
    );
    let profile = config.channels.telegram_account.get(alias);
    // A default-off slot may already contain a local path and named provider.
    // It is not an existing enrollment until an actual identity was saved.
    let existing = profile.filter(|p| p.account_generation != 0);
    // Native code paths are not accepted from an HTTP request. Reuse an
    // explicitly configured local profile or the installed trusted location.
    let library = config.telegram_account_native_library_path(alias);
    ensure!(
        library.is_absolute(),
        "Telegram native library path must be absolute"
    );
    let library = library.canonicalize().map_err(|error| -> anyhow::Error {
        if error.kind() == std::io::ErrorKind::NotFound {
            MissingNativeLibrary.into()
        } else {
            error.into()
        }
    })?;
    let digest = digest_library(&library)?;
    let requested_state = match profile.filter(|p| !p.state_directory.is_empty()) {
        Some(profile) => PathBuf::from(&profile.state_directory),
        None => config
            .data_dir
            .canonicalize()?
            .join("telegram-accounts")
            .join(alias),
    };
    ensure!(requested_state.is_absolute(), "Telegram state path invalid");
    let state = if requested_state.exists() {
        private_dir(&requested_state, false)?
    } else {
        ensure!(existing.is_none(), "Telegram existing private state absent");
        let parent = requested_state
            .parent()
            .ok_or_else(|| anyhow::Error::msg("Telegram state parent absent"))?;
        let name = requested_state
            .file_name()
            .ok_or_else(|| anyhow::Error::msg("Telegram state name absent"))?;
        if parent.exists() {
            private_dir(parent, false)?.join(name)
        } else {
            requested_state
        }
    };
    let saved_credentials = if state.exists() {
        Vault::open(config_dir(config)?, &state, alias)?.record_exists()?
    } else {
        false
    };
    let existing_enrollment = if let Some(profile) = existing {
        ensure!(
            profile.web_vault.as_deref() == Some(VAULT_FORMAT) && saved_credentials,
            "Telegram managed credential record unavailable"
        );
        let record = Vault::open(config_dir(config)?, &state, alias)?.read()?;
        ensure!(
            record.scope.alias == alias && Some(record.scope.agent.as_str()) == agent,
            "Telegram saved enrollment scope mismatch"
        );
        record.scope.validate_repair_profile(profile)?;
        Some(record.scope.enrollment())
    } else {
        None
    };
    let channel = format!("telegram_account.{alias}");
    let mut peer_policy = config
        .peer_groups
        .iter()
        .filter(|(_, group)| {
            group.channel.as_str() == channel || group.channel.as_str() == "telegram_account"
        })
        .map(|(key, group)| Ok((key.clone(), serde_json::to_value(group)?)))
        .collect::<Result<Vec<_>>>()?;
    peer_policy.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(SetupPlan {
        preview: SetupPreview {
            alias: alias.into(),
            native_library: library.to_string_lossy().into_owned(),
            native_digest: hex_digest(&digest),
            existing: existing.is_some(),
            resumable: existing.is_none() && state.exists(),
            saved_credentials,
            existing_api_id: existing.map(|p| p.api_id),
        },
        agent: agent.map(str::to_owned),
        library,
        digest,
        existing: existing_enrollment,
        existing_enabled: profile.map(|p| p.enabled),
        existing_vault: profile.and_then(|p| p.web_vault.clone()),
        peer_policy,
        state,
        config_dir: config_dir(config)?.canonicalize()?,
    })
}

/// Read the exact saved identity and retire both old grants before native
/// repair. The selected supported provider is a new declaration, not an old
/// Voice grant. Its protected scope is only changed after fresh confirmation.
fn saved_repair_record(
    plan: &SetupPlan,
    operator: &str,
    existing: AccountEnrollment,
) -> Result<VaultRecord> {
    let state = private_dir(&plan.state, false)?;
    let vault = Vault::open(&plan.config_dir, &state, &plan.preview.alias)?;
    let old = vault.read()?;
    ensure!(
        old.scope.enrollment() == existing
            && old.scope.alias == plan.preview.alias
            && Some(old.scope.agent.as_str()) == plan.agent.as_deref()
            && old.scope.operator == operator
            && Some(old.scope.api_id) == plan.preview.existing_api_id
            && old.scope.state_directory == state
            && old.scope.native_library == plan.library
            && old.scope.native_digest == plan.digest,
        "Telegram managed repair scope mismatch"
    );
    let chat = revoke_remembered(&plan.config_dir, &old.scope);
    let voice = revoke_remembered_voice(&plan.config_dir, &old.scope);
    chat?;
    voice?;
    Ok(old)
}

impl SetupPlan {
    fn chat_consent_after_binding(&self, config: &Config) -> bool {
        self.existing.as_ref().is_some_and(|existing| {
            self.existing_enabled != Some(true)
                || !config
                    .telegram_account_bound_peer(&self.preview.alias)
                    .is_ok_and(|peer| peer == Some(existing.owner_id))
        })
    }

    fn same_authentication(&self, current: &Self) -> bool {
        self.preview.alias == current.preview.alias
            && self.existing == current.existing
            && self.existing_enabled == current.existing_enabled
            && self.existing_vault == current.existing_vault
            && self.preview.saved_credentials == current.preview.saved_credentials
            && self.library == current.library
            && self.digest == current.digest
            && self.state == current.state
            && self.preview.existing_api_id == current.preview.existing_api_id
            && self.config_dir == current.config_dir
    }

    fn same_binding(&self, current: &Self) -> bool {
        self.same_authentication(current)
            && self.agent == current.agent
            && (self.agent.is_none() || self.peer_policy == current.peer_policy)
    }

    fn current(&self, config: &Config) -> Result<Self> {
        account_slot(config, &self.preview.alias)?;
        // Do not hash a changed configurable path while rechecking an old lease.
        ensure!(
            config
                .telegram_account_native_library_path(&self.preview.alias)
                .canonicalize()?
                == self.library,
            "Telegram native library changed"
        );
        match self.agent.as_deref() {
            Some(agent) => plan(config, &self.preview.alias, agent),
            None => auth_plan(config, &self.preview.alias),
        }
    }
}

fn read_pending_scope(
    plan: &SetupPlan,
    operator: &str,
    api_id: Option<i32>,
    api_hash: &str,
) -> Result<PendingCredentials> {
    let path = private_dir(&plan.state, false)?;
    let vault = Vault::open(&plan.config_dir, &path, &plan.preview.alias)?;
    let pending = vault.read_pending().map_err(|_| PendingSetupIncompatible)?;
    ensure!(
        pending.alias == plan.preview.alias
            && pending.operator == operator
            && api_id.is_none_or(|expected| expected == pending.api_id)
            && pending.library_digest == plan.digest
            && pending.native_library == plan.library
            && (api_hash.is_empty() || api_hash == pending.api_hash),
        "Telegram pending setup scope mismatch"
    );
    Ok(pending)
}

/// Prepare or resume the exact pending credential scope without loading TDLib
/// or enabling the channel. The encrypted recovery key is durable first.
fn prepare_pending(
    plan: &SetupPlan,
    operator: &str,
    api_id: i32,
    api_hash: &str,
) -> Result<PendingCredentials> {
    ensure!(
        plan.existing.is_none(),
        "Telegram saved enrollment cannot be overwritten"
    );
    private_dir(
        plan.state
            .parent()
            .ok_or_else(|| anyhow::Error::msg("Telegram state parent absent"))?,
        true,
    )?;
    if plan.state.exists() {
        return read_pending_scope(plan, operator, Some(api_id), api_hash);
    }
    ensure!(
        api_id > 0 && api_hash.len() == 32 && api_hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Telegram application credentials invalid"
    );
    let path = private_dir(&plan.state, true)?;
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::Error::msg("Telegram enrollment generation unavailable"))?;
    let generation = u64::from_le_bytes(bytes);
    ensure!(
        generation != 0,
        "Telegram enrollment generation unavailable"
    );
    let pending = PendingCredentials {
        alias: plan.preview.alias.clone(),
        operator: operator.into(),
        api_id,
        generation,
        library_digest: plan.digest,
        authenticated_self_id: None,
        native_library: plan.library.clone(),
        api_hash: api_hash.into(),
        database_key: new_database_key()?.to_vec(),
    };
    Vault::open(&plan.config_dir, &path, &plan.preview.alias)?.write_pending(&pending)?;
    Ok(pending)
}

fn record_authenticated_self(
    plan: &SetupPlan,
    operator: &str,
    api_id: i32,
    api_hash: &str,
    generation: u64,
    self_id: u64,
) -> Result<()> {
    ensure!(
        (1..=(1u64 << 53) - 1).contains(&self_id),
        "Telegram authenticated identity invalid"
    );
    // Only update the existing protected pending scope; never create a new
    // credential record at a missing/replaced path after native authentication.
    let mut pending = read_pending_scope(plan, operator, Some(api_id), api_hash)?;
    ensure!(
        pending.generation == generation
            && pending
                .authenticated_self_id
                .is_none_or(|expected| expected == self_id),
        "Telegram authenticated pending account changed"
    );
    pending.authenticated_self_id = Some(self_id);
    let state = private_dir(&plan.state, false)?;
    Vault::open(&plan.config_dir, &state, &plan.preview.alias)?.write_pending(&pending)
}

/// Write-only application credentials prepared independently of account login.
pub struct ConfigureCredentials {
    pub alias: String,
    pub operator: String,
    pub api_id: i32,
    pub api_hash: Zeroizing<String>,
    pub trusted_library_digest: String,
}

/// Exact operator-facing credential preparation state; a stored checkpoint
/// never asserts the native session is currently authenticated.
#[derive(Serialize)]
pub struct CredentialStatus {
    pub configured: bool,
    pub api_id: Option<i32>,
    pub authenticated_checkpoint: bool,
}

/// Login form for a disabled account with separately prepared credentials.
pub struct AuthenticateEnrollment {
    pub alias: String,
    pub operator: String,
    pub trusted_library_digest: String,
    pub login_method: LoginMethod,
}

#[derive(Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    #[default]
    Qr,
    Phone,
}
#[derive(Clone, Serialize)]
pub struct SetupStatus {
    pub phase: &'static str,
    pub alias: Option<String>,
    pub setup_id: Option<String>,
    pub prompt: Option<&'static str>,
    pub prompt_id: Option<String>,
    pub qr_matrix: Option<QrMatrix>,
    #[serde(serialize_with = "serialize_status_candidate")]
    pub candidate: Option<EnrollmentScope>,
    pub verified_identity: Option<String>,
    pub authenticated_self_id: Option<u64>,
    pub chat_allowed: bool,
    pub chat_consent_after_binding: bool,
    pub proactive_text_allowed: bool,
    pub channel_enabled: bool,
    pub voice_provider: Option<SpeechToSpeechProviderRef>,
    pub voice_requested: bool,
    pub voice_allowed: bool,
    pub voice_available: bool,
    pub voice_eligible: bool,
    pub voice_confirmation: Option<String>,
    pub voice_restart_required: bool,
    pub voice_unavailable_reason: Option<VoiceUnavailableReason>,
    #[cfg(feature = "native-calls")]
    pub transcript: Option<VoiceTranscriptCaptureStatus>,
    #[cfg(feature = "native-calls")]
    pub summary: Option<SummaryConsentStatus>,
}

// The public dashboard needs an exact opaque generation, including values
// outside JavaScript's safe integer range. The protected record keeps its u64.
fn serialize_status_candidate<S: serde::Serializer>(
    candidate: &Option<EnrollmentScope>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let Some(scope) = candidate else {
        return serializer.serialize_none();
    };
    let mut value = serde_json::to_value(scope).map_err(serde::ser::Error::custom)?;
    value["account_generation"] = scope.account_generation.to_string().into();
    value.serialize(serializer)
}

struct Draft {
    setup_id: String,
    operator: String,
    owner_identity: String,
    plan: SetupPlan,
    config_revision: Option<ConfigRevision>,
    account_generation: u64,
    pending_self_id: Option<u64>,
    api_id: i32,
    api_hash: Zeroizing<String>,
    database_key: Zeroizing<Vec<u8>>,
    cancel: CancellationToken,
    prompts: mpsc::Receiver<LoginPrompt>,
    pending: Option<(String, LoginPrompt)>,
    qr: Option<watch::Receiver<Option<QrMatrix>>>,
    authenticated: Option<AuthenticatedEnrollment>,
    candidate: Option<DiscoveredEnrollment>,
    record: Option<VaultRecord>,
}
#[cfg(feature = "native-calls")]
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
struct VoiceSummaryRoute {
    provider_ref: String,
    model: String,
}

#[cfg(feature = "native-calls")]
fn voice_summary_route(config: &Config, agent: &str) -> Option<VoiceSummaryRoute> {
    let reference = config.effective_summary_provider(agent)?;
    let provider_ref = reference.trim();
    let entry = config
        .providers
        .models
        .find_exact_auxiliary_model(provider_ref)?;
    let model = entry.model.as_deref()?.trim();
    Some(VoiceSummaryRoute {
        provider_ref: provider_ref.to_owned(),
        model: model.to_owned(),
    })
}

#[cfg(feature = "native-calls")]
#[derive(Clone, Serialize)]
pub struct SummaryConsentStatus {
    enabled: bool,
    available: bool,
    provider_ref: String,
    model: String,
    confirmation: Option<String>,
}

#[cfg(feature = "native-calls")]
struct SummaryPresentation {
    id: String,
    revision: ConfigRevision,
    grant: SummaryGrant,
}

#[cfg(feature = "native-calls")]
struct SummaryBinding {
    grant: SummaryGrant,
    ready: bool,
    codex_account: Option<zeroclaw_providers::auth::ExactCodexAccount>,
}

#[cfg(feature = "native-calls")]
async fn summary_binding(config: &Config, record: &VaultRecord) -> Result<SummaryBinding> {
    use sha2::{Digest, Sha256};
    let route = voice_summary_route(config, &record.scope.agent)
        .ok_or_else(|| anyhow::Error::msg("Telegram Summary Provider unavailable"))?;
    let entry = config
        .providers
        .models
        .find_exact_auxiliary_model(&route.provider_ref)
        .ok_or_else(|| anyhow::Error::msg("Telegram Summary Provider unavailable"))?;
    let (codex_account, ready) =
        zeroclaw_providers::auth::exact_auxiliary_account(config, &route.provider_ref).await?;
    // Value serialization gives deterministic ordered object keys. The
    // credential-bearing input is hashed in memory, never returned or logged.
    let endpoint = route
        .provider_ref
        .split_once('.')
        .and_then(|(family, alias)| config.providers.models.resolved_endpoint_uri(family, alias));
    let digest: [u8; 32] = Sha256::digest(serde_json::to_vec(&serde_json::to_value((
        &route.provider_ref,
        entry,
        endpoint,
        &codex_account,
    ))?)?)
    .into();
    Ok(SummaryBinding {
        grant: SummaryGrant {
            provider_ref: route.provider_ref,
            model: route.model,
            route_digest: digest,
            chat_nonce: record
                .grant_nonce
                .clone()
                .ok_or_else(|| anyhow::Error::msg("Telegram Chat grant absent"))?,
            voice_nonce: record
                .voice_grant
                .as_ref()
                .ok_or_else(|| anyhow::Error::msg("Telegram Voice grant absent"))?
                .nonce
                .clone(),
            nonce: String::new(),
        },
        codex_account,
        ready,
    })
}

/// Exact one-shot actor custody passed only to the paired local gateway.
pub struct PreparedVoiceSummary {
    pub agent_alias: String,
    pub provider_ref: String,
    pub model: String,
    pub cancellation: CancellationToken,
    pub deadline: std::time::Instant,
    #[cfg(feature = "native-calls")]
    claim: zeroclaw_channels::speech_to_speech::voice_transcript::VoiceSummaryClaim,
}

impl PreparedVoiceSummary {
    pub fn transcript(&self) -> Result<serde_json::Value> {
        #[cfg(feature = "native-calls")]
        {
            Ok(serde_json::to_value(self.claim.snapshot())?)
        }
        #[cfg(not(feature = "native-calls"))]
        {
            anyhow::bail!("native Voice unavailable")
        }
    }
}

#[derive(Serialize)]
pub struct VoiceProviderPreview {
    pub provider: Option<SpeechToSpeechProviderRef>,
    pub confirmation: String,
    pub retain_voice: bool,
    pub available: bool,
    pub unavailable_reason: Option<VoiceUnavailableReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceUnavailableReason {
    NoProvider,
    ProfileUnavailable,
    FeatureUnavailable,
    ProxyUnsupported,
    FactoryUnavailable,
}

fn voice_unavailable_reason(
    config: &Config,
    provider: Option<&SpeechToSpeechProviderRef>,
) -> VoiceUnavailableReason {
    let Some(provider) = provider else {
        return VoiceUnavailableReason::NoProvider;
    };
    if !cfg!(feature = "native-calls") {
        return VoiceUnavailableReason::FeatureUnavailable;
    }
    if config.proxy.enabled && config.proxy.has_any_proxy_url() {
        return VoiceUnavailableReason::ProxyUnsupported;
    }
    let family = provider.as_str().split_once('.').map(|(family, _)| family);
    if matches!(family, Some("gpt_live")) && !cfg!(feature = "gpt-live-api")
        || matches!(family, Some("gpt_live_subscription"))
            && !cfg!(feature = "gpt-subscription-rtc")
        || matches!(family, Some("grok_live")) && !cfg!(feature = "grok-live-api")
        || matches!(family, Some("grok_live_subscription"))
            && !cfg!(feature = "grok-subscription-ws")
    {
        return VoiceUnavailableReason::FeatureUnavailable;
    }
    VoiceUnavailableReason::ProfileUnavailable
}

struct ProviderSelectionPresentation {
    confirmation: String,
    alias: String,
    operator: String,
    revision: ConfigRevision,
    provider: Option<SpeechToSpeechProviderRef>,
    previous: Option<SpeechToSpeechProviderRef>,
    scope: Option<EnrollmentScope>,
    ticket: Option<NativeConsentTicket>,
    retain_voice: bool,
    grant: Option<VoiceGrant>,
}

pub struct PreparedVoiceProviderChange {
    presentation: ProviderSelectionPresentation,
    publish_grant: bool,
}

async fn proposed_voice_binding(
    config: &Config,
    provider: Option<&SpeechToSpeechProviderRef>,
) -> Option<VoiceGrant> {
    voice_binding_for(config, provider?).await.ok()
}

struct VoicePresentation {
    id: String,
    revision: ConfigRevision,
    grant: VoiceGrant,
    ticket: NativeConsentTicket,
}
impl Draft {
    fn auth_only(&self) -> bool {
        self.plan.agent.is_none() && self.record.is_none() && self.candidate.is_none()
    }

    fn check_pending(&self) -> Result<()> {
        let pending = read_pending_scope(
            &self.plan,
            &self.operator,
            Some(self.api_id),
            &self.api_hash,
        )?;
        ensure!(
            pending.generation == self.account_generation
                && pending.database_key.as_slice() == self.database_key.as_slice()
                && pending.authenticated_self_id == self.pending_self_id,
            "Telegram protected pending authentication changed"
        );
        Ok(())
    }

    /// A pending GetMe checkpoint is a durable identity proof, never a grant.
    /// The caller owns the current generation's write admission and writer lock.
    fn persist_auth_checkpoint(&mut self) -> Result<()> {
        let Some(auth) = self.authenticated.as_ref() else {
            return Ok(());
        };
        ensure!(auth.is_current(), "Telegram authenticated setup stale");
        if self.plan.existing.is_some() {
            return Ok(());
        }
        self.check_pending()?;
        let self_id = auth.self_id();
        if self.pending_self_id != Some(self_id) {
            record_authenticated_self(
                &self.plan,
                &self.operator,
                self.api_id,
                &self.api_hash,
                self.account_generation,
                self_id,
            )?;
            self.pending_self_id = Some(self_id);
        }
        Ok(())
    }
}

#[derive(Clone)]
struct SetupGeneration {
    live: LiveConfigHandle,
    lifecycle: AgentLifecycleCoordinator,
}

struct Active {
    control: NativeHostControl,
    // Parent daemon generation, not the native child that can fail alone.
    generation: CancellationToken,
    scope: EnrollmentScope,
    config_dir: PathBuf,
    chat_allowed: bool,
    voice_allowed: bool,
    installed_voice_grant: Option<VoiceGrant>,
    failed_voice_factory_nonce: Option<String>,
    voice_presentation: Option<VoicePresentation>,
    #[cfg(feature = "native-calls")]
    summary_presentation: Option<SummaryPresentation>,
    #[cfg(feature = "native-calls")]
    installed_summary: Option<(SummaryGrant, ConfigRevision)>,
    voice_offer: Option<(String, NativeIncomingCallOffer)>,
    proactive_text_allowed: bool,
    chat_grant_nonce: Option<String>,
    operator_revision: Option<zeroclaw_config::live::ConfigRevision>,
    voice_verified_revision: watch::Sender<Option<ConfigRevision>>,
    login_id: String,
    prompts: Option<mpsc::Receiver<LoginPrompt>>,
    pending: Option<(String, LoginPrompt)>,
    qr: Option<watch::Receiver<Option<QrMatrix>>>,
}

impl Active {
    // Graceful generation shutdown retires live state, not durable consent.
    // Call only when the loss of identity is the sole reason to revoke.
    fn retire_cancelled_generation(&mut self) -> bool {
        if !self.generation.is_cancelled() {
            return false;
        }
        self.chat_allowed = false;
        self.voice_allowed = false;
        self.voice_verified_revision.send_replace(None);
        self.voice_offer = None;
        self.voice_presentation = None;
        self.pending = None;
        self.qr = None;
        true
    }
}

#[cfg(feature = "native-calls")]
fn record_voice_factory_result(
    active: &mut Active,
    grant: VoiceGrant,
    result: Result<VoiceEngineFactory>,
) -> Option<VoiceEngineFactory> {
    match result {
        Ok(factory) => {
            active.failed_voice_factory_nonce = None;
            active.installed_voice_grant = Some(grant);
            Some(factory)
        }
        Err(_) => {
            active.failed_voice_factory_nonce = Some(grant.nonce);
            active.installed_voice_grant = None;
            None
        }
    }
}

struct State {
    generation: Option<SetupGeneration>,
    phase: &'static str,
    native_claimed: bool,
    draft: Option<Draft>,
    active: Option<Active>,
    provider_presentation: Option<ProviderSelectionPresentation>,
}

/// One process-lifetime control over the exclusive TDLib owner. Shared
/// across in-process daemon reloads, never across different config roots.
#[derive(Clone)]
pub struct WebAccountController(Arc<Mutex<State>>);
impl Default for WebAccountController {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            generation: None,
            phase: "idle",
            native_claimed: false,
            draft: None,
            active: None,
            provider_presentation: None,
        })))
    }
}
impl WebAccountController {
    /// HTTP-facing read/credential preparation requires the administrator's
    /// exact protected declaration before any arbitrary configured path is hashed.
    /// Full loader-context validation is repeated before native load.
    pub fn verify_web_installation(&self, config: &Config, alias: &str) -> Result<()> {
        account_slot(config, alias)?;
        let requested = config.telegram_account_native_library_path(alias);
        let library = requested.canonicalize().map_err(|error| -> anyhow::Error {
            if error.kind() == std::io::ErrorKind::NotFound {
                MissingNativeLibrary.into()
            } else {
                error.into()
            }
        })?;
        super::native_trust::verify_declared_trust(&library)?;
        Ok(())
    }

    pub fn preview(&self, config: &Config, alias: &str) -> Result<SetupPreview> {
        Ok(auth_plan(config, alias)?.preview)
    }
    /// The process-lifetime controller adopts only the authority installed by
    /// the daemon composition root. HTTP requests and old watchers cannot
    /// reverse-adopt a retired generation. No lease is held while TDLib waits.
    pub async fn adopt_generation(
        &self,
        live: LiveConfigHandle,
        lifecycle: AgentLifecycleCoordinator,
    ) -> Result<()> {
        let _writer = zeroclaw_config::write_lock::shared_config_write_lock()
            .lock_owned()
            .await;
        let _admission = lifecycle.reserve_config_write()?;
        let mut state = self.0.lock().await;
        let (config, revision) = live.snapshot_with_revision();
        let replacing = state
            .generation
            .as_ref()
            .is_some_and(|old| !old.live.same_storage(&live));
        if replacing {
            state.provider_presentation = None;
        }
        state.generation = Some(SetupGeneration {
            live: live.clone(),
            lifecycle,
        });
        Self::recheck_draft(&mut state, &config, revision, replacing);
        let bound_disabled = state.phase == "bound_disabled";
        let Some(draft) = state
            .draft
            .as_mut()
            .filter(|draft| draft.auth_only() || bound_disabled)
        else {
            return Ok(());
        };
        // A QR/GetMe result received during the gap can now be persisted under
        // the newly adopted authority, after exact pending-scope revalidation.
        if draft.auth_only()
            && draft
                .check_pending()
                .and_then(|_| draft.persist_auth_checkpoint())
                .is_err()
        {
            Self::retire_draft(&mut state);
            return Ok(());
        }
        draft.config_revision = Some(revision);
        let watcher =
            self.clone()
                .watch_draft(live, draft.setup_id.clone(), draft.cancel.clone(), revision);
        ::zeroclaw_spawn::spawn!(watcher);
        Ok(())
    }

    pub async fn retire_unfinished_authentication(&self) {
        let mut state = self.0.lock().await;
        state.generation = None;
        state.provider_presentation = None;
        if state.draft.is_some() && state.phase != "starting" {
            Self::retire_draft(&mut state);
        }
    }

    fn retire_draft(state: &mut State) {
        if let Some(draft) = state.draft.take() {
            draft.cancel.cancel();
            if let Some(record) = draft.record.as_ref() {
                let _ = revoke_remembered(&draft.plan.config_dir, &record.scope);
                let _ = revoke_remembered_voice(&draft.plan.config_dir, &record.scope);
            }
        }
        state.phase = "restart_required";
    }

    fn current_generation(state: &State, live: &LiveConfigHandle) -> bool {
        state
            .generation
            .as_ref()
            .is_none_or(|generation| generation.live.same_storage(live))
    }

    fn generation_accepting_requests(state: &State, live: &LiveConfigHandle) -> bool {
        Self::current_generation(state, live)
            && state
                .generation
                .as_ref()
                .is_none_or(|generation| generation.lifecycle.reserve_config_write().is_ok())
    }

    /// Retire a draft if its exact owner/configuration binding is no longer
    /// valid. A successful confirmation changes the shape of config itself,
    /// so the published protected scope is the sole valid handoff on close.
    fn recheck_draft(
        state: &mut State,
        config: &Config,
        revision: ConfigRevision,
        generation_closed: bool,
    ) {
        let phase = state.phase;
        let Some(draft) = state.draft.as_mut() else {
            return;
        };
        let candidate_expired = draft
            .authenticated
            .as_ref()
            .is_some_and(|auth| !auth.is_current())
            || matches!(phase, "confirm_owner" | "starting" | "bound_disabled")
                && draft
                    .candidate
                    .as_ref()
                    .is_some_and(|candidate| !candidate.is_current());
        let stale = if candidate_expired || !operator_still_allowed(config, &draft.operator) {
            true
        } else if generation_closed || draft.config_revision != Some(revision) {
            let published = matches!(phase, "starting" | "bound_disabled")
                && draft
                    .record
                    .as_ref()
                    .is_some_and(|record| scope_bound(config, &record.scope).is_ok());
            if published {
                let enabled = draft
                    .record
                    .as_ref()
                    .and_then(|record| config.channels.telegram_account.get(&record.scope.alias))
                    .is_some_and(|profile| profile.enabled);
                state.phase = if enabled {
                    "starting"
                } else {
                    "bound_disabled"
                };
            }
            let previous = (!generation_closed || draft.auth_only())
                && draft
                    .plan
                    .current(config)
                    .is_ok_and(|current| draft.plan.same_binding(&current))
                && (!draft.auth_only() || draft.check_pending().is_ok());
            !published && !previous
        } else {
            false
        };
        if stale {
            Self::retire_draft(state);
        } else {
            // An auth-only worker can wait for explicit adoption, but a
            // retired generation cannot persist a checkpoint or act on it.
            draft.config_revision = if generation_closed && draft.auth_only() {
                None
            } else {
                Some(revision)
            };
        }
    }

    async fn recheck_active_scope(
        active: &mut Active,
        config: &Config,
        revision: ConfigRevision,
    ) -> bool {
        if active.operator_revision != Some(revision) {
            if scope_matches(config, &active.scope).is_err() {
                active.voice_verified_revision.send_replace(None);
                // Chat must not survive a changed owner/account/provider/path,
                // even when no Voice grant was ever present.
                let _ = active.control.revoke_chat_consent().await;
                let _ = revoke_remembered(&active.config_dir, &active.scope);
                let _ = revoke_remembered_voice(&active.config_dir, &active.scope);
                active.chat_allowed = false;
                active.voice_allowed = false;
                active.voice_presentation = None;
                active.voice_offer = None;
                active.proactive_text_allowed = false;
                active.chat_grant_nonce = None;
                active.pending = None;
                active.qr = None;
                active.control.stop();
                return false;
            }
            active.operator_revision = Some(revision);
        }
        true
    }

    /// The exact setup owns a publication subscription, independent of HTTP
    /// polling and native prompt callbacks. No timer or second native owner.
    async fn watch_draft(
        self,
        live: LiveConfigHandle,
        setup_id: String,
        cancel: CancellationToken,
        mut revision: ConfigRevision,
    ) {
        loop {
            let change = tokio::select! {
                _ = cancel.cancelled() => return,
                change = live.changed_since(revision) => change,
            };
            let mut state = self.0.lock().await;
            if !Self::current_generation(&state, &live)
                || !state
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.setup_id == setup_id)
            {
                return;
            }
            let (config, current) = live.snapshot_with_revision();
            Self::recheck_draft(&mut state, &config, current, change.is_none());
            if change.is_none() || state.draft.is_none() {
                return;
            }
            revision = current;
        }
    }

    /// The native auth-only lease can expire while no browser is polling
    /// and no config publication occurs. Retire only this exact idle draft;
    /// an in-progress peer discovery owns its own terminal result.
    async fn watch_authenticated_expiry(self, setup_id: String, native_cancel: CancellationToken) {
        native_cancel.cancelled().await;
        let mut state = self.0.lock().await;
        if state.phase == "authenticated_unbound"
            && state
                .draft
                .as_ref()
                .is_some_and(|draft| draft.setup_id == setup_id)
        {
            if let Some(draft) = state.draft.take() {
                draft.cancel.cancel();
            }
            state.phase = "restart_required";
        }
    }

    /// Only the exact current controller owner sees enrollment or prompts.
    pub async fn status(&self, live: &LiveConfigHandle, operator: &str) -> SetupStatus {
        let mut state = self.0.lock().await;
        if !Self::generation_accepting_requests(&state, live) {
            return empty_status("unavailable");
        }
        let (config, revision) = live.snapshot_with_revision();
        let config = &config;
        Self::recheck_draft(&mut state, config, revision, false);
        if !operator_still_allowed(config, operator) {
            return empty_status("unavailable");
        }
        let phase = state.phase;
        if let Some(draft) = state.draft.as_mut() {
            if draft.operator != operator {
                return empty_status("unavailable");
            }
            poll_prompt(&mut draft.pending, Some(&mut draft.prompts));
            let (prompt_id, prompt) = prompt_status(draft.pending.as_ref());
            let qr_matrix = if prompt.is_none() {
                draft.qr.as_ref().and_then(|rx| rx.borrow().clone())
            } else {
                None
            };
            return SetupStatus {
                phase: if prompt.is_some() {
                    "login"
                } else if qr_matrix.is_some() {
                    "qr"
                } else {
                    phase
                },
                alias: Some(draft.plan.preview.alias.clone()),
                setup_id: Some(draft.setup_id.clone()),
                prompt,
                prompt_id,
                qr_matrix,
                candidate: draft.record.as_ref().map(|record| record.scope.clone()),
                verified_identity: draft.record.as_ref().map(|_| draft.owner_identity.clone()),
                authenticated_self_id: draft
                    .authenticated
                    .as_ref()
                    .map(AuthenticatedEnrollment::self_id)
                    .or_else(|| draft.record.as_ref().map(|record| record.scope.self_id)),
                chat_allowed: false,
                chat_consent_after_binding: draft.plan.chat_consent_after_binding(config),
                proactive_text_allowed: false,
                channel_enabled: config
                    .channels
                    .telegram_account
                    .get(&draft.plan.preview.alias)
                    .is_some_and(|p| p.enabled),
                voice_provider: selected_voice(config, &draft.plan.preview.alias).cloned(),
                voice_requested: false,
                voice_allowed: false,
                voice_available: false,
                voice_eligible: false,
                voice_confirmation: None,
                voice_restart_required: false,
                voice_unavailable_reason: None,
                #[cfg(feature = "native-calls")]
                transcript: None,
                #[cfg(feature = "native-calls")]
                summary: None,
            };
        }
        if let Some(active) = state.active.as_mut() {
            if active.scope.operator != operator {
                return empty_status("unavailable");
            }
            if !Self::recheck_active_scope(active, config, revision).await {
                state.phase = "restart_required";
                return disabled_bound_status(config, operator)
                    .unwrap_or_else(|| empty_status("unavailable"));
            }
            let mut phase = phase;
            if active.control.native_transport_stopped() {
                active.chat_allowed = false;
                active.voice_allowed = false;
                active.voice_verified_revision.send_replace(None);
                active.voice_presentation = None;
                active.voice_offer = None;
                active.proactive_text_allowed = false;
                active.chat_grant_nonce = None;
                active.pending = None;
                active.qr = None;
                phase = "restart_required";
            } else if matches!(phase, "connected" | "needs_consent")
                && (!active.control.identity_available().await
                    || (active.chat_allowed && !Self::active_grant_current(active)))
            {
                active.voice_verified_revision.send_replace(None);
                if active.retire_cancelled_generation() {
                    phase = "restart_required";
                } else {
                    let revoked = active.control.revoke_chat_consent().await;
                    let voice = active.control.revoke_voice_consent().await;
                    if active.retire_cancelled_generation() {
                        phase = "restart_required";
                    } else {
                        let durable = revoke_remembered(&active.config_dir, &active.scope);
                        let durable_voice =
                            revoke_remembered_voice(&active.config_dir, &active.scope);
                        active.chat_allowed = false;
                        active.proactive_text_allowed = false;
                        active.chat_grant_nonce = None;
                        active.voice_allowed = false;
                        active.voice_offer = None;
                        if revoked.is_err()
                            || durable.is_err()
                            || voice.is_err()
                            || durable_voice.is_err()
                        {
                            active.control.stop();
                            phase = "restart_required";
                        } else {
                            phase = "needs_reverification";
                        }
                    }
                }
            } else if phase == "needs_reverification" && active.control.identity_available().await {
                phase = "needs_consent";
            }
            poll_prompt(&mut active.pending, active.prompts.as_mut());
            let (prompt_id, prompt) = prompt_status(active.pending.as_ref());
            let qr_matrix = if prompt.is_none() {
                active.qr.as_ref().and_then(|rx| rx.borrow().clone())
            } else {
                None
            };
            let expose_prompt =
                !matches!(phase, "restart_required" | "connected" | "needs_consent");
            let mut result = empty_status(phase);
            result.alias = Some(active.scope.alias.clone());
            result.candidate = Some(active.scope.clone());
            result.channel_enabled = true;
            result.voice_provider = selected_voice(config, &active.scope.alias).cloned();
            result.voice_requested = Vault::open(
                &active.config_dir,
                &active.scope.state_directory,
                &active.scope.alias,
            )
            .and_then(|vault| vault.read())
            .is_ok_and(|record| record.scope == active.scope && record.voice_requested);
            result.chat_allowed = phase == "connected" && active.chat_allowed;
            if matches!(phase, "connected" | "needs_consent") {
                let current = current_voice_grant(config, &active.scope, &active.config_dir).await;
                result.voice_allowed = active.voice_allowed
                    && current.is_some()
                    && current == active.installed_voice_grant
                    && live.revision() == revision;
                active
                    .voice_verified_revision
                    .send_replace(result.voice_allowed.then_some(revision));
                result.voice_available = result.voice_allowed;
                let factory_failed = current.as_ref().is_some_and(|grant| {
                    active.failed_voice_factory_nonce.as_deref() == Some(grant.nonce.as_str())
                });
                result.voice_restart_required =
                    current.is_some() && !result.voice_allowed && !factory_failed;
                let binding = if current.is_none() && !result.voice_allowed {
                    proposed_voice_binding(config, selected_voice(config, &active.scope.alias))
                        .await
                } else {
                    None
                };
                if factory_failed {
                    result.voice_unavailable_reason =
                        Some(VoiceUnavailableReason::FactoryUnavailable);
                } else if current.is_none() && !result.voice_allowed && binding.is_none() {
                    result.voice_unavailable_reason = Some(voice_unavailable_reason(
                        config,
                        selected_voice(config, &active.scope.alias),
                    ));
                }
                #[cfg(feature = "native-calls")]
                if result.voice_allowed {
                    result.transcript = active.control.voice_transcript_capture_status().await.ok();
                    if active.generation.is_cancelled() || live.revision() != revision {
                        result.transcript = None;
                    }
                    if result.chat_allowed {
                        result.summary =
                            Box::pin(Self::summary_status(active, config, live, revision, true))
                                .await;
                    }
                }
                if !active.voice_allowed
                    && !result.voice_allowed
                    && current.is_none()
                    && !result.voice_restart_required
                    && let Some(grant) = binding
                    && live.revision() == revision
                {
                    let keep = if let Some(old) = active.voice_presentation.as_ref() {
                        old.revision == revision
                            && old.grant == grant
                            && active
                                .control
                                .voice_consent_ticket_current(&old.ticket)
                                .await
                                .is_ok()
                    } else {
                        false
                    };
                    if !keep {
                        active.voice_presentation = None;
                        if let (Ok(id), Ok(ticket)) =
                            (nonce(), active.control.prepare_voice_consent().await)
                        {
                            active.voice_presentation = Some(VoicePresentation {
                                id,
                                revision,
                                grant,
                                ticket,
                            });
                        }
                    }
                    if live.revision() == revision {
                        result.voice_confirmation =
                            active.voice_presentation.as_ref().map(|p| p.id.clone());
                        result.voice_eligible = result.voice_confirmation.is_some();
                    }
                }
            } else {
                active.voice_verified_revision.send_replace(None);
            }
            if !result.voice_eligible {
                active.voice_presentation = None;
            }
            result.proactive_text_allowed = result.chat_allowed && active.proactive_text_allowed;
            if expose_prompt && (prompt.is_some() || qr_matrix.is_some()) {
                result.phase = if prompt.is_some() { "login" } else { "qr" };
                result.setup_id = Some(active.login_id.clone());
                result.prompt_id = prompt_id;
                result.prompt = prompt;
                result.qr_matrix = qr_matrix;
                result.candidate = None;
            }
            state.phase = phase;
            return result;
        }
        disabled_bound_status(config, operator).unwrap_or_else(|| empty_status(phase))
    }
    pub fn native_library_status(
        &self,
        config: &Config,
        alias: &str,
        operator: &str,
    ) -> Result<NativeLibraryStatus> {
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram local setup operator unavailable"
        );
        ensure!(
            config.channels.telegram_account.contains_key(alias),
            "Telegram account draft absent"
        );
        let requested = config.telegram_account_native_library_path(alias);
        let library = requested.canonicalize().unwrap_or(requested);
        Ok(super::native_trust::diagnose_installed_trust(&library))
    }

    pub fn credential_status(
        &self,
        config: &Config,
        alias: &str,
        operator: &str,
    ) -> Result<CredentialStatus> {
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram local setup operator unavailable"
        );
        let plan = auth_plan(config, alias)?;
        if plan.preview.saved_credentials {
            ensure!(
                plan.existing.is_some(),
                "Telegram incomplete protected enrollment requires repair"
            );
            let record = Vault::open(&plan.config_dir, &plan.state, alias)?.read()?;
            ensure!(
                record.scope.operator == operator
                    && Some(record.scope.agent.as_str()) == plan.agent.as_deref(),
                "Telegram saved enrollment scope mismatch"
            );
            return Ok(CredentialStatus {
                configured: true,
                api_id: Some(record.scope.api_id),
                authenticated_checkpoint: false,
            });
        }
        if !plan.state.exists() {
            return Ok(CredentialStatus {
                configured: false,
                api_id: None,
                authenticated_checkpoint: false,
            });
        }
        let pending = read_pending_scope(&plan, operator, None, "")?;
        Ok(CredentialStatus {
            configured: true,
            api_id: Some(pending.api_id),
            authenticated_checkpoint: pending.authenticated_self_id.is_some(),
        })
    }

    pub async fn configure_credentials(
        &self,
        live: &LiveConfigHandle,
        form: ConfigureCredentials,
    ) -> Result<()> {
        let state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram setup generation stale"
        );
        let config = live.read();
        ensure!(
            !state.native_claimed && state.draft.is_none() && state.active.is_none(),
            "Telegram owner already active or restart required"
        );
        ensure!(
            operator_still_allowed(&config, &form.operator),
            "Telegram local setup operator unavailable"
        );
        let plan = auth_plan(&config, &form.alias)?;
        ensure!(
            plan.existing.is_none()
                && !plan.preview.saved_credentials
                && plan.existing_enabled == Some(false),
            "Telegram credentials require a disabled draft"
        );
        ensure!(
            plan.preview.native_digest == form.trusted_library_digest,
            "Telegram native trust confirmation stale"
        );
        ensure!(
            form.api_id > 0
                && form.api_hash.len() == 32
                && form.api_hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Telegram application credentials invalid"
        );
        prepare_pending(&plan, &form.operator, form.api_id, &form.api_hash)?;
        Ok(())
    }
    pub async fn begin_authentication(
        &self,
        live: &LiveConfigHandle,
        form: AuthenticateEnrollment,
    ) -> Result<()> {
        let mut state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram setup generation stale"
        );
        let (config, revision) = live.snapshot_with_revision();
        let config = &config;
        ensure!(
            !state.native_claimed && state.draft.is_none() && state.active.is_none(),
            "Telegram owner already active or restart required"
        );
        ensure!(
            operator_still_allowed(config, &form.operator),
            "Telegram local setup operator unavailable"
        );
        let mut plan = auth_plan(config, &form.alias)?;
        ensure!(
            plan.preview.native_digest == form.trusted_library_digest,
            "Telegram native trust confirmation stale"
        );
        ensure!(
            (plan.existing.is_some() && plan.preview.saved_credentials)
                || (plan.existing.is_none()
                    && !plan.preview.saved_credentials
                    && plan.existing_enabled == Some(false)),
            "Telegram authentication requires a disabled draft or saved exact enrollment"
        );
        // The only source of application credentials is the protected
        // pending or saved scope; login never accepts another secret or peer.
        let pending = if plan.existing.is_none() {
            Some(read_pending_scope(&plan, &form.operator, None, "")?)
        } else {
            None
        };
        ensure!(
            super::native_trust::verify_installed_trust(&plan.library)? == plan.digest,
            "Telegram installed native library changed"
        );
        ensure!(
            state
                .generation
                .as_ref()
                .is_some_and(|generation| generation.live.same_storage(live)),
            "Telegram daemon generation unavailable"
        );
        let (state_dir, key, generation, api_id, api_hash, expected_self_id) =
            if let Some(existing) = plan.existing {
                let old = saved_repair_record(&plan, &form.operator, existing)?;
                (
                    old.scope.state_directory.clone(),
                    Zeroizing::new(old.database_key.clone()),
                    existing.account_generation,
                    old.scope.api_id,
                    Zeroizing::new(old.api_hash.clone()),
                    Some(existing.self_id),
                )
            } else {
                let pending = pending
                    .ok_or_else(|| anyhow::Error::msg("Telegram pending credentials absent"))?;
                let path = private_dir(&plan.state, false)?;
                private_dir(&path.join("tdlib"), true)?;
                (
                    path,
                    Zeroizing::new(pending.database_key.clone()),
                    pending.generation,
                    pending.api_id,
                    Zeroizing::new(pending.api_hash.clone()),
                    pending.authenticated_self_id,
                )
            };
        // The exact canonical path used by TDLib and the vault is also
        // the stable plan scope for subsequent publication checks.
        plan.state = state_dir.clone();
        let parameters = ExistingSessionParameters::new(
            plan.library.clone(),
            state_dir.join("tdlib"),
            api_id,
            Zeroizing::new(api_hash.to_string()),
            Zeroizing::new(key.to_vec()),
        )?
        .with_library_digest(plan.digest);
        let parameters = parameters.require_installed_trust();
        let (parameters, qr) = match form.login_method {
            LoginMethod::Qr => {
                let (display, reader) = QrDisplay::subscription();
                (parameters.with_qr(display), Some(reader))
            }
            LoginMethod::Phone => (parameters, None),
        };
        let setup_id = nonce()?;
        let cancel = CancellationToken::new();
        let (prompt_tx, prompts) = mpsc::channel(1);
        let task_controller = self.clone();
        let task_cancel = cancel.clone();
        let task_id = setup_id.clone();
        state.native_claimed = true;
        state.phase = "connecting";
        state.draft = Some(Draft {
            setup_id,
            operator: form.operator,
            owner_identity: String::new(),
            plan,
            config_revision: Some(revision),
            account_generation: generation,
            pending_self_id: expected_self_id,
            api_id,
            api_hash,
            database_key: key,
            cancel,
            prompts,
            pending: None,
            qr,
            authenticated: None,
            candidate: None,
            record: None,
        });
        // The live publication observer owns stale-scope cancellation even
        // if the browser disconnects or scans a QR without a prompt callback.
        // Construct the future before the attributed spawn captures it.
        // Both detached tasks need their own owned handles to the same setup.
        let watcher =
            self.clone()
                .watch_draft(live.clone(), task_id.clone(), task_cancel.clone(), revision);
        ::zeroclaw_spawn::spawn!(watcher);
        // This task owns the exact setup through authenticated login. Never
        // persist GetMe under a captured retired authority.
        ::zeroclaw_spawn::spawn!(async move {
            // SAFETY: exact digest was confirmed and checked before native load.
            let authenticated = unsafe {
                authenticate_local_enrollment(
                    parameters,
                    generation,
                    expected_self_id,
                    prompt_tx,
                    task_cancel,
                )
            }
            .await;
            task_controller
                .complete_authentication(&task_id, authenticated)
                .await;
        });
        Ok(())
    }

    async fn complete_authentication(
        &self,
        setup_id: &str,
        authenticated: Result<AuthenticatedEnrollment>,
    ) {
        let _writer = zeroclaw_config::write_lock::shared_config_write_lock()
            .lock_owned()
            .await;
        let mut state = self.0.lock().await;
        if state.phase != "connecting"
            || !state
                .draft
                .as_ref()
                .is_some_and(|draft| draft.setup_id == setup_id)
        {
            return;
        }
        let Some(current) = state.generation.clone() else {
            return;
        };
        let admission = current.lifecycle.reserve_config_write();
        let (config, revision) = current.live.snapshot_with_revision();
        Self::recheck_draft(&mut state, &config, revision, admission.is_err());
        let Some(draft) = state.draft.as_mut().filter(|d| d.setup_id == setup_id) else {
            return;
        };
        draft.pending = None;
        draft.qr = None;
        match authenticated {
            Ok(auth) if auth.is_current() => {
                let expiry = self
                    .clone()
                    .watch_authenticated_expiry(setup_id.to_owned(), auth.cancellation());
                draft.authenticated = Some(auth);
                if admission.is_ok() && draft.persist_auth_checkpoint().is_err() {
                    Self::retire_draft(&mut state);
                    return;
                }
                // No actor or consent exists until separate peer proof.
                state.phase = "authenticated_unbound";
                ::zeroclaw_spawn::spawn!(expiry);
            }
            _ => Self::retire_draft(&mut state),
        }
    }

    /// Separate access decision. The exact pending native thread proves the
    /// operator-selected user and private chat before any grant can be minted.
    pub async fn select_access(
        &self,
        live: &LiveConfigHandle,
        operator: &str,
        setup_id: &str,
        identity: &str,
    ) -> Result<()> {
        super::enrollment::PeerIdentity::parse(identity)?;
        let mut state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram setup generation stale"
        );
        let (config, revision) = live.snapshot_with_revision();
        Self::recheck_draft(&mut state, &config, revision, false);
        ensure!(
            operator_still_allowed(&config, operator),
            "Telegram local setup operator unavailable"
        );
        ensure!(
            state.phase == "authenticated_unbound",
            "Telegram account is not awaiting access selection"
        );
        let draft = state
            .draft
            .as_mut()
            .filter(|draft| draft.operator == operator && draft.setup_id == setup_id)
            .ok_or_else(|| anyhow::Error::msg("Telegram authenticated setup absent"))?;
        ensure!(
            draft.config_revision == Some(revision),
            "Telegram setup generation unavailable"
        );
        if draft.auth_only() && draft.check_pending().is_err() {
            Self::retire_draft(&mut state);
            anyhow::bail!("Telegram protected pending authentication changed");
        }
        // Routing is selected only for Access; a missing or ambiguous owner
        // must leave the authenticated lease untouched so the operator can bind it.
        let owner = exact_owner(
            &config,
            &draft.plan.preview.alias,
            draft.plan.agent.as_deref(),
        )?;
        let access = plan(&config, &draft.plan.preview.alias, owner)?;
        ensure!(
            draft.plan.same_authentication(&access)
                && (draft.plan.agent.is_none() || draft.plan.same_binding(&access)),
            "Telegram authentication scope changed"
        );
        let Some(auth) = draft
            .authenticated
            .take()
            .filter(AuthenticatedEnrollment::is_current)
        else {
            draft.cancel.cancel();
            state.draft = None;
            state.phase = "restart_required";
            anyhow::bail!("Telegram authenticated setup stale");
        };
        draft.plan = access;
        draft.owner_identity = identity.into();
        state.phase = "discovering_owner";
        let task_controller = self.clone();
        let task_live = live.clone();
        let task_id = setup_id.to_owned();
        let identity = identity.to_owned();
        ::zeroclaw_spawn::spawn!(async move {
            let candidate = auth.select(&identity).await;
            task_controller
                .finish_peer_discovery(&task_live, &task_id, candidate)
                .await;
        });
        Ok(())
    }

    async fn finish_peer_discovery(
        &self,
        live: &LiveConfigHandle,
        setup_id: &str,
        candidate: Result<DiscoveredEnrollment>,
    ) {
        let mut state = self.0.lock().await;
        if !Self::current_generation(&state, live) {
            return;
        }
        let (config, revision) = live.snapshot_with_revision();
        Self::recheck_draft(&mut state, &config, revision, false);
        let Some(draft) = state.draft.as_mut().filter(|d| d.setup_id == setup_id) else {
            return;
        };
        draft.pending = None;
        draft.qr = None;
        match candidate {
            Ok(candidate)
                if candidate.is_current()
                    && draft
                        .plan
                        .existing
                        .is_none_or(|old| old == candidate.enrollment()) =>
            {
                let found = candidate.enrollment();
                draft.record = Some(VaultRecord {
                    scope: EnrollmentScope {
                        alias: draft.plan.preview.alias.clone(),
                        agent: draft
                            .plan
                            .agent
                            .clone()
                            .expect("access selection has exact owner"),
                        operator: draft.operator.clone(),
                        account_generation: found.account_generation,
                        self_id: found.self_id,
                        owner_id: found.owner_id,
                        owner_chat_id: found.owner_chat_id,
                        api_id: draft.api_id,
                        native_library: draft.plan.library.clone(),
                        native_digest: draft.plan.digest,
                        state_directory: draft.plan.state.clone(),
                    },
                    backend: VAULT_FORMAT.into(),
                    api_hash: draft.api_hash.to_string(),
                    database_key: draft.database_key.to_vec(),
                    chat_allowed: false,
                    proactive_text_allowed: false,
                    grant_nonce: None,
                    voice_requested: false,
                    voice_grant: None,
                    summary_grant: None,
                });
                draft.candidate = Some(candidate);
                state.phase = "confirm_owner";
            }
            result => {
                let unavailable = result.as_ref().err().is_some_and(|error| {
                    error
                        .downcast_ref::<super::enrollment::PeerVerificationFailed>()
                        .is_some()
                });
                draft.cancel.cancel();
                state.draft = None;
                state.phase = if unavailable {
                    "peer_unavailable"
                } else {
                    "restart_required"
                };
            }
        }
    }

    pub async fn answer(
        &self,
        config: &Config,
        operator: &str,
        setup_id: &str,
        prompt_id: &str,
        value: Zeroizing<String>,
    ) -> Result<()> {
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram operator unavailable"
        );
        let mut state = self.0.lock().await;
        if let Some(active) = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator && active.login_id == setup_id)
        {
            scope_matches(config, &active.scope)?;
            ensure!(
                !active.control.native_transport_stopped(),
                "Telegram native login stopped"
            );
            ensure!(
                !value.is_empty()
                    && value.len() <= 256
                    && active
                        .pending
                        .as_ref()
                        .is_some_and(|(id, _)| id == prompt_id),
                "Telegram login prompt stale or invalid"
            );
            let (_, prompt) = active
                .pending
                .take()
                .ok_or_else(|| anyhow::Error::msg("Telegram login prompt absent"))?;
            return prompt.respond(value);
        }

        let draft = state
            .draft
            .as_mut()
            .filter(|d| {
                d.operator == operator && d.setup_id == setup_id && !d.cancel.is_cancelled()
            })
            .ok_or_else(|| anyhow::Error::msg("Telegram setup no longer active"))?;
        if draft.config_revision.is_none()
            || !draft
                .plan
                .current(config)
                .is_ok_and(|current| draft.plan.same_binding(&current))
        {
            draft.cancel.cancel();
            anyhow::bail!("Telegram setup configuration changed during login");
        }
        ensure!(
            !value.is_empty()
                && value.len() <= 256
                && draft
                    .pending
                    .as_ref()
                    .is_some_and(|(id, _)| id == prompt_id),
            "Telegram login prompt stale or invalid"
        );
        let (_, prompt) = draft
            .pending
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram login prompt absent"))?;
        prompt.respond(value)
    }
    /// Prepare the exact persisted scope before the gateway publishes its
    /// canonical configuration update. The next daemon generation must
    /// independently compare the protected record and reverify identity.
    pub async fn confirm(
        &self,
        config: &Config,
        operator: &str,
        setup_id: &str,
        allow_chat: bool,
        prepare_config: impl FnOnce(&EnrollmentScope) -> Result<()>,
    ) -> Result<EnrollmentScope> {
        self.confirm_with_proactive(
            config,
            operator,
            setup_id,
            allow_chat,
            false,
            prepare_config,
        )
        .await
    }

    pub async fn confirm_with_proactive(
        &self,
        config: &Config,
        operator: &str,
        setup_id: &str,
        allow_chat: bool,
        proactive_text_allowed: bool,
        prepare_config: impl FnOnce(&EnrollmentScope) -> Result<()>,
    ) -> Result<EnrollmentScope> {
        ensure!(
            !allow_chat && !proactive_text_allowed,
            "Telegram messaging consent requires the active verified channel"
        );
        let mut state = self.0.lock().await;
        ensure!(
            state.phase == "confirm_owner",
            "Telegram setup not awaiting owner confirmation"
        );
        let draft = state
            .draft
            .as_mut()
            .filter(|d| {
                d.operator == operator
                    && d.setup_id == setup_id
                    && d.candidate
                        .as_ref()
                        .is_some_and(DiscoveredEnrollment::is_current)
            })
            .ok_or_else(|| anyhow::Error::msg("Telegram setup candidate absent"))?;
        let record = draft
            .record
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("Telegram setup record absent"))?;
        if !plan(config, &record.scope.alias, &record.scope.agent)
            .is_ok_and(|current| draft.plan.same_binding(&current))
            || !operator_still_allowed(config, operator)
        {
            draft.cancel.cancel();
            anyhow::bail!("Telegram setup scope or operator changed during login");
        }
        ensure!(
            digest_library(&record.scope.native_library)? == record.scope.native_digest,
            "Telegram native trust changed"
        );
        prepare_config(&record.scope)?;
        let vault = Vault::open(
            config_dir(config)?,
            &record.scope.state_directory,
            &record.scope.alias,
        )?;
        if vault.record_exists()? {
            let old = vault.read()?;
            ensure!(
                old.scope == record.scope
                    && old.backend == record.backend
                    && old.api_hash == record.api_hash
                    && old.database_key == record.database_key,
                "Telegram protected scope changed"
            );
            record.voice_requested = old.voice_requested;
        }
        clear_voice_grant_marker(&record.scope.state_directory)?;
        record.voice_grant = None;
        record.summary_grant = None;
        clear_grant_marker(&record.scope.state_directory)?;
        record.chat_allowed = false;
        record.proactive_text_allowed = false;
        record.grant_nonce = None;
        vault.write(record)?;
        let result = record.scope.clone();
        state.phase = "starting";
        Ok(result)
    }

    pub async fn confirmation_failed(&self, operator: &str, setup_id: &str) {
        let mut state = self.0.lock().await;
        if state.phase != "starting" {
            return;
        }
        let Some(draft) = state
            .draft
            .as_mut()
            .filter(|draft| draft.operator == operator && draft.setup_id == setup_id)
        else {
            return;
        };
        let mut usable = false;
        if let Some(record) = draft.record.as_mut() {
            let chat = revoke_remembered(&draft.plan.config_dir, &record.scope);
            let voice = revoke_remembered_voice(&draft.plan.config_dir, &record.scope);
            record.chat_allowed = false;
            record.proactive_text_allowed = false;
            record.grant_nonce = None;
            record.voice_grant = None;
            record.summary_grant = None;
            usable = !draft.cancel.is_cancelled()
                && draft.candidate.as_ref().is_some_and(|candidate| {
                    candidate.is_current() && candidate.enrollment() == record.scope.enrollment()
                })
                && chat.is_ok()
                && voice.is_ok()
                && Vault::open(
                    &draft.plan.config_dir,
                    &record.scope.state_directory,
                    &record.scope.alias,
                )
                .and_then(|vault| vault.read())
                .is_ok_and(|saved| {
                    saved.scope == record.scope
                        && saved.backend == record.backend
                        && saved.api_hash == record.api_hash
                        && saved.database_key == record.database_key
                        && !saved.chat_allowed
                        && !saved.proactive_text_allowed
                        && saved.grant_nonce.is_none()
                        && saved.voice_grant.is_none()
                        && saved.summary_grant.is_none()
                });
        }
        if usable {
            draft.plan.preview.saved_credentials = true;
            state.phase = "confirm_owner";
        } else {
            draft.cancel.cancel();
            state.draft = None;
            state.phase = "restart_required";
        }
    }
    pub async fn cancel(&self, operator: &str, setup_id: &str) -> Result<()> {
        let mut state = self.0.lock().await;
        if let Some(active) = state.active.as_mut().filter(|active| {
            active.scope.operator == operator
                && active.login_id == setup_id
                && (active.pending.is_some()
                    || active.qr.as_ref().is_some_and(|rx| rx.borrow().is_some()))
        }) {
            active.pending = None;
            active.qr = None;
            active.voice_verified_revision.send_replace(None);
            active.control.stop();
            let chat = revoke_remembered(&active.config_dir, &active.scope);
            let voice = revoke_remembered_voice(&active.config_dir, &active.scope);
            active.chat_allowed = false;
            active.voice_allowed = false;
            active.voice_offer = None;
            active.proactive_text_allowed = false;
            active.chat_grant_nonce = None;
            state.phase = "restart_required";
            ensure!(
                chat.is_ok() && voice.is_ok(),
                "Telegram cancelled grant revocation unverified"
            );
            return Ok(());
        }

        ensure!(
            state.phase != "starting",
            "Telegram configuration activation already committed"
        );
        ensure!(
            state
                .draft
                .as_ref()
                .is_some_and(|d| d.operator == operator && d.setup_id == setup_id),
            "Telegram setup stale"
        );
        if let Some(draft) = state.draft.take() {
            draft.cancel.cancel();
        }
        state.phase = "restart_required";
        Ok(())
    }

    /// Gate for the shared daemon supervisor. A configured declaration
    /// without an exact protected candidate starts no native work; an
    /// observed missing binding also invalidates remembered grants.
    pub async fn has_claim_candidate(&self, config: &Config) -> bool {
        let state = self.0.lock().await;
        if state.active.is_some() {
            return false;
        }
        let Ok(Some(record)) = managed_record(config) else {
            return false;
        };
        if state.native_claimed || state.phase == "starting" {
            return candidate_matches(&state, &record);
        }
        super::native_trust::verify_declared_trust(&record.scope.native_library)
            .is_ok_and(|digest| digest == record.scope.native_digest)
            && record.parameters().is_ok()
    }

    /// Claim exactly one configured managed enrollment into the existing
    /// daemon generation. Verification failure does not start native code.
    pub async fn claim(
        &self,
        config: &Config,
        live: LiveConfigHandle,
        generation: CancellationToken,
    ) -> Result<Option<ManagedAccount>> {
        self.claim_with_native_verifier(
            config,
            live,
            generation,
            super::native_trust::verify_installed_trust,
        )
        .await
    }

    // The synthetic transport tests exercise the same state transitions after
    // the installed-artifact verification boundary. Their fake fixture never
    // loads TDLib; keep the actual loader parameters protected even there.
    #[cfg(test)]
    async fn claim_synthetic_native(
        &self,
        config: &Config,
        live: LiveConfigHandle,
        generation: CancellationToken,
    ) -> Result<Option<ManagedAccount>> {
        self.claim_with_native_verifier(config, live, generation, digest_library)
            .await
    }

    async fn claim_with_native_verifier(
        &self,
        config: &Config,
        live: LiveConfigHandle,
        generation: CancellationToken,
        verify_native: fn(&Path) -> Result<[u8; 32]>,
    ) -> Result<Option<ManagedAccount>> {
        let mut state = self.0.lock().await;
        if state.active.is_some() {
            return Ok(None);
        }
        ensure!(
            !generation.is_cancelled(),
            "Telegram daemon generation cancelled"
        );
        let Some(record) = managed_record(config)? else {
            return Ok(None);
        };
        let stream_mode = config
            .telegram_account_web_profile(&record.scope.alias, &record.scope.agent)?
            .stream_mode;
        let candidate = if state.phase == "starting" {
            ensure!(
                candidate_matches(&state, &record),
                "Telegram setup scope changed before activation"
            );
            state
                .draft
                .as_mut()
                .and_then(|draft| draft.candidate.take())
        } else {
            None
        };
        if state.native_claimed && candidate.is_none() {
            state.phase = "restart_required";
            return Ok(None);
        }
        let (parameters, qr) = if candidate.is_none() {
            ensure!(
                verify_native(&record.scope.native_library)? == record.scope.native_digest,
                "Telegram saved native installation changed"
            );
            let (display, reader) = QrDisplay::subscription();
            (
                Some(
                    record
                        .parameters()?
                        .require_installed_trust()
                        .with_qr(display),
                ),
                Some(reader),
            )
        } else {
            (None, None)
        };
        let host = NativeAccountHost::open_in_generation(
            record.scope.alias.clone(),
            record.scope.agent.clone(),
            record.scope.enrollment(),
            record.scope.state_directory.join("receipts.sqlite"),
            generation.clone(),
            Some(live),
            stream_mode,
        )
        .await?;
        let control = host.control();
        let (prompt_tx, prompts) = if candidate.is_none() {
            let (tx, rx) = mpsc::channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let login_id = nonce()?;
        state.native_claimed = true;
        state.phase = "verifying";
        state.draft = None;
        state.active = Some(Active {
            control: control.clone(),
            generation,
            scope: record.scope.clone(),
            config_dir: config_dir(config)?.to_path_buf(),
            chat_allowed: false,
            voice_allowed: false,
            installed_voice_grant: None,
            failed_voice_factory_nonce: None,
            voice_presentation: None,
            #[cfg(feature = "native-calls")]
            summary_presentation: None,
            #[cfg(feature = "native-calls")]
            installed_summary: None,
            voice_offer: None,
            proactive_text_allowed: false,
            chat_grant_nonce: None,
            operator_revision: None,
            voice_verified_revision: watch::channel(None).0,
            login_id,
            prompts,
            pending: None,
            qr,
        });
        Ok(Some(ManagedAccount {
            host,
            candidate,
            parameters,
            prompt_tx,
            controller: self.clone(),
            control,
        }))
    }

    /// Explicit current paired operator Chat grant/revoke; never Voice.
    pub async fn set_chat(&self, config: &Config, operator: &str, allow: bool) -> Result<()> {
        self.set_chat_with_proactive(config, operator, allow, false)
            .await
    }

    pub async fn set_chat_with_proactive(
        &self,
        config: &Config,
        operator: &str,
        allow: bool,
        proactive_text_allowed: bool,
    ) -> Result<()> {
        ensure!(
            allow || !proactive_text_allowed,
            "Telegram proactive text requires Chat consent"
        );
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram operator unavailable"
        );
        let mut state = self.0.lock().await;
        ensure!(
            !allow || matches!(state.phase, "connected" | "needs_consent"),
            "Telegram identity not verified"
        );
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        if allow {
            scope_matches(config, &active.scope)?;
            ensure!(
                active.control.identity_available().await,
                "Telegram identity not verified"
            );
            // Retire the old live decision before touching protected storage.
            // In particular, withdrawing proactive permission never waits on disk.
            let revoked = active.control.revoke_chat_consent().await;
            active.chat_allowed = false;
            active.proactive_text_allowed = false;
            active.chat_grant_nonce = None;
            let result = async {
                revoked?;
                let vault = Vault::open(
                    &active.config_dir,
                    &active.scope.state_directory,
                    &active.scope.alias,
                )?;
                let mut record = vault.read()?;
                ensure!(
                    record.scope == active.scope,
                    "Telegram protected scope changed"
                );
                let ticket = active.control.prepare_chat_consent().await?;
                vault.remember(&mut record, proactive_text_allowed)?;
                active
                    .control
                    .grant_chat_consent(ticket, proactive_text_allowed)
                    .await?;
                ensure!(
                    vault.remembered(&record),
                    "Telegram Chat grant changed during activation"
                );
                Ok::<_, anyhow::Error>(record.grant_nonce.clone())
            }
            .await;
            if let Ok(nonce) = result {
                active.chat_grant_nonce = nonce;
            } else {
                active.voice_verified_revision.send_replace(None);
                let _ = active.control.revoke_chat_consent().await;
                let _ = revoke_remembered(&active.config_dir, &active.scope);
                active.control.stop();
                active.chat_allowed = false;
                active.proactive_text_allowed = false;
                active.chat_grant_nonce = None;
                state.phase = "restart_required";
                anyhow::bail!("Telegram remembered grant could not be stored");
            }
        } else {
            // Live revocation is not contingent on protected storage.
            let revoked = active.control.revoke_chat_consent().await;
            let durable = revoke_remembered(&active.config_dir, &active.scope);
            active.chat_allowed = false;
            active.proactive_text_allowed = false;
            active.chat_grant_nonce = None;
            if revoked.is_err() || durable.is_err() {
                active.voice_verified_revision.send_replace(None);
                active.control.stop();
                state.phase = "restart_required";
                anyhow::bail!("Telegram revocation could not be fully verified");
            }
        }
        active.chat_allowed = allow;
        active.proactive_text_allowed = allow && proactive_text_allowed;
        state.phase = if allow { "connected" } else { "needs_consent" };
        Ok(())
    }

    /// The explicit selector Save is an affirmative decision only for this
    /// exact proposal. Status polls cannot replace or refresh this proof.
    pub async fn preview_voice_provider_change(
        &self,
        live: &LiveConfigHandle,
        operator: &str,
        alias: &str,
        provider: Option<&SpeechToSpeechProviderRef>,
    ) -> Result<VoiceProviderPreview> {
        let (config, revision) = live.snapshot_with_revision();
        account_slot(&config, alias)?;
        ensure!(
            operator_still_allowed(&config, operator),
            "Telegram operator unavailable"
        );
        ensure!(
            provider.is_none_or(|p| config.providers.speech_to_speech.find(p).is_some()),
            "Telegram voice provider unknown"
        );
        let mut state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram generation unavailable"
        );
        let grant = proposed_voice_binding(&config, provider).await;
        let active_phase = matches!(state.phase, "connected" | "needs_consent");
        let (scope, ticket, retain_voice) =
            if let Some(active) = state.active.as_ref().filter(|a| a.scope.alias == alias) {
                ensure!(
                    active.scope.operator == operator,
                    "Telegram operator mismatch"
                );
                scope_matches(&config, &active.scope)?;
                let vault = Vault::open(&active.config_dir, &active.scope.state_directory, alias)?;
                let record = vault.read()?;
                ensure!(
                    record.scope == active.scope,
                    "Telegram protected scope changed"
                );
                let ticket = if record.voice_requested
                    && active_phase
                    && !active.generation.is_cancelled()
                    && !active.control.native_transport_stopped()
                    && active.control.identity_available().await
                {
                    Some(active.control.prepare_voice_consent().await?)
                } else {
                    None
                };
                (Some(active.scope.clone()), ticket, record.voice_requested)
            } else {
                (None, None, false)
            };
        ensure!(
            live.revision() == revision,
            "Telegram configuration changed"
        );
        let confirmation = nonce()?;
        let available = grant.is_some();
        state.provider_presentation = Some(ProviderSelectionPresentation {
            confirmation: confirmation.clone(),
            alias: alias.into(),
            operator: operator.into(),
            revision,
            provider: provider.cloned(),
            previous: selected_voice(&config, alias).cloned(),
            scope,
            ticket,
            retain_voice,
            grant,
        });
        Ok(VoiceProviderPreview {
            provider: provider.cloned(),
            confirmation,
            retain_voice,
            available,
            unavailable_reason: (!available).then(|| voice_unavailable_reason(&config, provider)),
        })
    }

    /// Caller retains the paired config writer through begin, publication and
    /// finish. Retire old live/durable Voice authority before selection changes.
    pub async fn begin_voice_provider_change(
        &self,
        live: &LiveConfigHandle,
        operator: &str,
        alias: &str,
        provider: Option<&SpeechToSpeechProviderRef>,
        confirmation: &str,
    ) -> Result<PreparedVoiceProviderChange> {
        let (config, revision) = live.snapshot_with_revision();
        account_slot(&config, alias)?;
        ensure!(
            operator_still_allowed(&config, operator),
            "Telegram operator unavailable"
        );
        let mut state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram generation unavailable"
        );
        ensure!(
            state
                .provider_presentation
                .as_ref()
                .is_some_and(|p| p.confirmation == confirmation
                    && p.alias == alias
                    && p.operator == operator
                    && p.revision == revision
                    && p.provider.as_ref() == provider),
            "Telegram proposed Voice selection stale"
        );
        let mut presentation = state
            .provider_presentation
            .take()
            .expect("checked presentation");
        ensure!(
            presentation.grant == proposed_voice_binding(&config, provider).await
                && live.revision() == revision,
            "Telegram proposed Voice binding changed"
        );
        let mut publish_grant = false;
        let active_phase = matches!(state.phase, "connected" | "needs_consent");
        if let Some(active) = state.active.as_mut().filter(|a| a.scope.alias == alias) {
            ensure!(
                presentation.scope.as_ref() == Some(&active.scope)
                    && active.scope.operator == operator,
                "Telegram identity changed"
            );
            scope_matches(&config, &active.scope)?;
            let vault = Vault::open(&active.config_dir, &active.scope.state_directory, alias)?;
            let record = vault.read()?;
            ensure!(
                record.scope == active.scope && record.voice_requested == presentation.retain_voice,
                "Telegram Voice intent changed"
            );
            let transport_live =
                !active.generation.is_cancelled() && !active.control.native_transport_stopped();
            let actor_ready =
                active_phase && transport_live && active.control.identity_available().await;
            ensure!(
                !presentation.retain_voice || actor_ready == presentation.ticket.is_some(),
                "Telegram identity state changed"
            );
            if let Some(ticket) = presentation.ticket.as_ref() {
                active.control.voice_consent_ticket_current(ticket).await?;
            }
            let current = current_voice_grant(&config, &active.scope, &active.config_dir).await;
            let same = presentation.previous == presentation.provider;
            if !same
                || (presentation.retain_voice && current.is_none() && presentation.grant.is_some())
            {
                if transport_live {
                    // An unverified live actor may have a timed-out identity
                    // observation; still retire its old call before publishing.
                    Self::revoke_voice_after_validation(active, true).await?;
                } else {
                    active.voice_verified_revision.send_replace(None);
                    active.voice_allowed = false;
                    active.voice_offer = None;
                    active.voice_presentation = None;
                    revoke_remembered_voice(&active.config_dir, &active.scope)?;
                }
                if actor_ready && presentation.retain_voice && presentation.grant.is_some() {
                    let ticket = active.control.prepare_voice_consent().await?;
                    ensure!(
                        presentation
                            .ticket
                            .as_ref()
                            .is_some_and(|old| old.same_voice_identity_epoch(&ticket)),
                        "Telegram identity changed during Voice retirement"
                    );
                    presentation.ticket = Some(ticket);
                    publish_grant = true;
                }
            }
        } else {
            ensure!(presentation.scope.is_none(), "Telegram identity changed");
        }
        Ok(PreparedVoiceProviderChange {
            presentation,
            publish_grant,
        })
    }

    /// Publish permission last, under the same exact config writer. Generic
    /// PATCH/CLI never takes this path or mints a replacement marker.
    pub async fn finish_voice_provider_change(
        &self,
        live: &LiveConfigHandle,
        prepared: PreparedVoiceProviderChange,
    ) -> Result<()> {
        let PreparedVoiceProviderChange {
            presentation: p,
            publish_grant,
        } = prepared;
        let (config, revision) = live.snapshot_with_revision();
        let expected_revision = if p.previous == p.provider {
            revision == p.revision
        } else {
            revision.same_epoch(&p.revision)
                && p.revision.sequence().checked_add(1) == Some(revision.sequence())
        };
        ensure!(
            expected_revision
                && operator_still_allowed(&config, &p.operator)
                && selected_voice(&config, &p.alias) == p.provider.as_ref(),
            "Telegram Voice publication changed"
        );
        if !publish_grant {
            return Ok(());
        }
        let mut state = self.0.lock().await;
        ensure!(
            Self::generation_accepting_requests(&state, live),
            "Telegram generation unavailable"
        );
        let active = state
            .active
            .as_mut()
            .filter(|a| p.scope.as_ref() == Some(&a.scope))
            .ok_or_else(|| anyhow::Error::msg("Telegram identity changed"))?;
        scope_matches(&config, &active.scope)?;
        let ticket = p
            .ticket
            .ok_or_else(|| anyhow::Error::msg("Telegram Voice proof absent"))?;
        active.control.voice_consent_ticket_current(&ticket).await?;
        let grant = p
            .grant
            .ok_or_else(|| anyhow::Error::msg("Telegram proposed Voice binding absent"))?;
        let provider = p
            .provider
            .ok_or_else(|| anyhow::Error::msg("Telegram provider absent"))?;
        ensure!(
            proposed_voice_binding(&config, Some(&provider))
                .await
                .as_ref()
                == Some(&grant)
                && live.revision() == revision,
            "Telegram proposed Voice binding changed"
        );
        let vault = Vault::open(&active.config_dir, &active.scope.state_directory, &p.alias)?;
        let mut record = vault.read()?;
        ensure!(
            record.scope == active.scope && record.voice_requested,
            "Telegram Voice intent changed"
        );
        let result = async {
            vault.remember_voice(&mut record, &provider, grant)?;
            ensure!(
                live.revision() == revision
                    && current_voice_grant(&config, &active.scope, &active.config_dir)
                        .await
                        .as_ref()
                        == record.voice_grant.as_ref(),
                "Telegram Voice grant changed during publication"
            );
            active.control.voice_consent_ticket_current(&ticket).await?;
            ensure!(
                live.revision() == revision,
                "Telegram Voice configuration changed"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if result.is_err() {
            if revoke_remembered_voice(&active.config_dir, &active.scope).is_err() {
                active.control.stop();
                state.phase = "restart_required";
            }
            anyhow::bail!("Telegram Voice publication could not be verified");
        }
        Ok(())
    }

    /// Independent paired Voice choice. A host without the exact installed
    /// provider only records consent for a later process; never grants live
    /// Voice merely because the named profile exists.
    pub async fn set_voice_for_provider(
        &self,
        live: &LiveConfigHandle,
        operator: &str,
        allow: bool,
        selected: Option<&SpeechToSpeechProviderRef>,
        confirmation: Option<&str>,
        confirm_provider: bool,
    ) -> Result<()> {
        let (config, revision) = live.snapshot_with_revision();
        let config = &config;
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram operator unavailable"
        );
        let mut state = self.0.lock().await;
        ensure!(
            !allow || matches!(state.phase, "connected" | "needs_consent"),
            "Telegram identity not verified"
        );
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        if !allow {
            active.voice_verified_revision.send_replace(None);
            active.voice_presentation = None;
            let revoked = active.control.revoke_voice_consent().await;
            let durable =
                revoke_remembered_voice(&active.config_dir, &active.scope).and_then(|_| {
                    Vault::open(
                        &active.config_dir,
                        &active.scope.state_directory,
                        &active.scope.alias,
                    )?
                    .set_voice_requested(&active.scope, false)
                });
            active.voice_allowed = false;
            active.voice_offer = None;
            if revoked.is_err() || durable.is_err() {
                active.control.stop();
                state.phase = "restart_required";
                anyhow::bail!("Telegram Voice revocation could not be fully verified");
            }
            return Ok(());
        }
        scope_matches(config, &active.scope)?;
        ensure!(
            active.control.identity_available().await,
            "Telegram identity not verified"
        );
        let grant = voice_binding(config, &active.scope).await?;
        ensure!(
            active
                .voice_presentation
                .as_ref()
                .is_some_and(
                    |presentation| Some(presentation.id.as_str()) == confirmation
                        && presentation.revision == revision
                        && presentation.grant == grant
                )
                && selected == grant.provider.as_ref()
                && (grant.credential_kind.is_none() || confirm_provider)
                && live.revision() == revision,
            "Telegram Voice confirmation stale or mismatched"
        );
        let presentation = active
            .voice_presentation
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram Voice confirmation absent"))?;
        active
            .control
            .voice_consent_ticket_current(&presentation.ticket)
            .await?;
        ensure!(
            active.control.identity_available().await,
            "Telegram identity changed"
        );
        let vault = Vault::open(
            &active.config_dir,
            &active.scope.state_directory,
            &active.scope.alias,
        )?;
        let mut record = vault.read()?;
        ensure!(
            record.scope == active.scope,
            "Telegram protected scope changed"
        );
        // Replacing a marker never silently authorizes an older factory.
        if active.voice_allowed {
            active.voice_verified_revision.send_replace(None);
            if active.control.revoke_voice_consent().await.is_err() {
                active.control.stop();
                active.voice_allowed = false;
                active.voice_offer = None;
                let _ = revoke_remembered_voice(&active.config_dir, &active.scope);
                state.phase = "restart_required";
                anyhow::bail!("Telegram Voice revocation unverified");
            }
            active.voice_allowed = false;
            active.voice_offer = None;
            revoke_remembered_voice(&active.config_dir, &active.scope)?;
            anyhow::bail!("Telegram Voice grant retired; confirm current profile again");
        }
        ensure!(
            live.revision() == revision,
            "Telegram Voice configuration changed"
        );
        active
            .control
            .voice_consent_ticket_current(&presentation.ticket)
            .await?;
        if vault
            .remember_voice(
                &mut record,
                selected.ok_or_else(|| anyhow::Error::msg("Telegram provider absent"))?,
                grant,
            )
            .is_err()
        {
            if revoke_remembered_voice(&active.config_dir, &active.scope).is_err() {
                active.voice_verified_revision.send_replace(None);
                active.control.stop();
                state.phase = "restart_required";
            }
            anyhow::bail!("Telegram remembered Voice grant could not be stored");
        }
        if live.revision() != revision
            || active
                .control
                .voice_consent_ticket_current(&presentation.ticket)
                .await
                .is_err()
            || current_voice_grant(config, &active.scope, &active.config_dir)
                .await
                .as_ref()
                != record.voice_grant.as_ref()
            || active
                .control
                .voice_consent_ticket_current(&presentation.ticket)
                .await
                .is_err()
            || live.revision() != revision
        {
            if revoke_remembered_voice(&active.config_dir, &active.scope).is_err() {
                active.voice_verified_revision.send_replace(None);
                active.control.stop();
                state.phase = "restart_required";
            }
            anyhow::bail!("Telegram Voice confirmation changed during publication");
        }
        Ok(())
    }

    /// Actual incoming offers are presented only by an explicit paired local
    /// request. Never poll/mint offer identifiers from ordinary status.
    pub async fn review_incoming(&self, config: &Config, operator: &str) -> Result<Option<String>> {
        let mut state = self.0.lock().await;
        ensure!(
            matches!(state.phase, "connected" | "needs_consent"),
            "Telegram identity not verified"
        );
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        Self::check_current_voice(active, config).await?;
        // At most one held presentation. A new review retires the previous
        // nonce even if the underlying native offer is still pending.
        active.voice_offer = None;
        let Some(offer) = active.control.incoming_call().await? else {
            return Ok(None);
        };
        let nonce = nonce()?;
        active.voice_offer = Some((nonce.clone(), offer));
        Ok(Some(nonce))
    }

    /// Decide the exact move-only offer once. Native actor rechecks its
    /// identity, call id, unique id and expiry before accepting/declining.
    /// Local decline prevents acceptance; it does not promise a native
    /// remote hang-up for a never-accepted call.
    pub async fn decide_incoming(
        &self,
        config: &Config,
        operator: &str,
        offer_id: &str,
        accept: bool,
    ) -> Result<()> {
        let mut state = self.0.lock().await;
        ensure!(
            matches!(state.phase, "connected" | "needs_consent"),
            "Telegram identity not verified"
        );
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        Self::check_current_voice(active, config).await?;
        ensure!(
            active
                .voice_offer
                .as_ref()
                .is_some_and(|(id, _)| id == offer_id),
            "Telegram incoming offer stale"
        );
        let (_, offer) = active
            .voice_offer
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram incoming offer absent"))?;
        if accept {
            active.control.accept_incoming_call(offer).await
        } else {
            active.control.decline_incoming_call(offer).await
        }
    }

    #[cfg(feature = "native-calls")]
    async fn retire_summary(active: &mut Active) -> Result<()> {
        active.summary_presentation = None;
        if active.installed_summary.take().is_some() {
            active.control.set_auto_summary(None).await?;
        }
        Ok(())
    }

    #[cfg(feature = "native-calls")]
    fn revoke_summary(active: &Active, vault: &Vault) -> Result<()> {
        let marker = clear_summary_grant_marker(&active.scope.state_directory);
        let record = vault.revoke_summary_record(&active.scope);
        ensure!(
            marker.is_ok() || record.is_ok(),
            "Telegram durable summary revocation outcome unknown"
        );
        Ok(())
    }

    #[cfg(feature = "native-calls")]
    async fn install_summary(
        active: &mut Active,
        live: &LiveConfigHandle,
        revision: ConfigRevision,
        grant: SummaryGrant,
        codex_account: Option<zeroclaw_providers::auth::ExactCodexAccount>,
    ) -> Result<()> {
        ensure!(
            live.revision() == revision && !active.generation.is_cancelled(),
            "Telegram summary scope changed"
        );
        if active
            .installed_summary
            .as_ref()
            .is_some_and(|(old, old_revision)| old == &grant && *old_revision == revision)
        {
            return Ok(());
        }
        let current = {
            let live = live.clone();
            let scope = active.scope.clone();
            let root = active.config_dir.clone();
            let generation = active.generation.clone();
            let voice = active.voice_verified_revision.subscribe();
            let proof = grant.clone();
            Arc::new(move || {
                let verified = || *voice.borrow() == Some(revision) && voice.has_changed().is_ok();
                !generation.is_cancelled()
                    && live.revision() == revision
                    && verified()
                    && Vault::open(&root, &scope.state_directory, &scope.alias)
                        .is_ok_and(|vault| vault.summary_markers_match(&proof))
                    && live.revision() == revision
                    && verified()
                    && !generation.is_cancelled()
            })
        };
        active
            .control
            .set_auto_summary(Some(AutoSummaryRoute {
                provider_ref: grant.provider_ref.clone(),
                model: grant.model.clone(),
                consent_nonce: grant.nonce.clone(),
                revision,
                current,
                codex_account,
            }))
            .await?;
        active.installed_summary = Some((grant, revision));
        Ok(())
    }

    /// Reconcile only the existing protected opt-in. A poll may restore an
    /// exact remembered grant, but cannot create one.
    #[cfg(feature = "native-calls")]
    async fn summary_status(
        active: &mut Active,
        config: &Config,
        live: &LiveConfigHandle,
        revision: ConfigRevision,
        present: bool,
    ) -> Option<SummaryConsentStatus> {
        if active.generation.is_cancelled() || live.revision() != revision {
            return None;
        }
        let vault = Vault::open(
            &active.config_dir,
            &active.scope.state_directory,
            &active.scope.alias,
        )
        .ok()?;
        let record = vault.read().ok()?;
        if record.scope != active.scope
            || !active.chat_allowed
            || !active.voice_allowed
            || !vault.remembered(&record)
            || vault.remembered_voice(&record).as_ref() != active.installed_voice_grant.as_ref()
        {
            let _ = Self::retire_summary(active).await;
            return None;
        }
        let remembered = vault.remembered_summary(&record);
        if remembered.is_none() && !present {
            if active.installed_summary.is_some() {
                let _ = Self::retire_summary(active).await;
            }
            return None;
        }
        let binding = summary_binding(config, &record).await.ok();
        if live.revision() != revision || active.generation.is_cancelled() {
            return None;
        }
        if let Some(grant) = remembered {
            let matches = binding.as_ref().is_some_and(|b| {
                let mut expected = b.grant.clone();
                expected.nonce.clone_from(&grant.nonce);
                expected == grant
            });
            if matches {
                let binding = binding.as_ref()?;
                if !binding.ready {
                    // Expiry suspends processing, not the exact durable opt-in.
                    let _ = Self::retire_summary(active).await;
                    return Some(SummaryConsentStatus {
                        enabled: true,
                        available: false,
                        provider_ref: grant.provider_ref,
                        model: grant.model,
                        confirmation: None,
                    });
                }
                if Self::install_summary(
                    active,
                    live,
                    revision,
                    grant.clone(),
                    binding.codex_account.clone(),
                )
                .await
                .is_ok()
                {
                    active.summary_presentation = None;
                    return Some(SummaryConsentStatus {
                        enabled: true,
                        available: true,
                        provider_ref: grant.provider_ref,
                        model: grant.model,
                        confirmation: None,
                    });
                }
                return None;
            }
            // Do not transfer consent to another current provider or restore
            // a changed provider later by merely selecting the old name.
            let _ = Self::retire_summary(active).await;
            if Self::revoke_summary(active, &vault).is_err() {
                return None;
            }
        } else if active.installed_summary.is_some() {
            let _ = Self::retire_summary(active).await;
        }
        let binding = binding?;
        if !present {
            return None;
        }
        if !binding.ready {
            active.summary_presentation = None;
            return Some(SummaryConsentStatus {
                enabled: false,
                available: false,
                provider_ref: binding.grant.provider_ref,
                model: binding.grant.model,
                confirmation: None,
            });
        }
        if !active
            .summary_presentation
            .as_ref()
            .is_some_and(|p| p.revision == revision && p.grant == binding.grant)
        {
            active.summary_presentation = Some(SummaryPresentation {
                id: nonce().ok()?,
                revision,
                grant: binding.grant.clone(),
            });
        }
        Some(SummaryConsentStatus {
            enabled: false,
            available: true,
            provider_ref: binding.grant.provider_ref,
            model: binding.grant.model,
            confirmation: active.summary_presentation.as_ref().map(|p| p.id.clone()),
        })
    }

    #[cfg(feature = "native-calls")]
    pub async fn set_summary_consent(
        &self,
        live: &LiveConfigHandle,
        operator: &str,
        account_generation: &str,
        allow: bool,
        confirmation: Option<&str>,
    ) -> Result<()> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .filter(|active| {
                active.scope.operator == operator
                    && active.scope.account_generation.to_string() == account_generation
            })
            .ok_or_else(|| anyhow::Error::msg("Telegram summary scope changed"))?;
        let vault = Vault::open(
            &active.config_dir,
            &active.scope.state_directory,
            &active.scope.alias,
        )?;
        if !allow {
            let retired = Self::retire_summary(active).await;
            let revoked = Self::revoke_summary(active, &vault);
            if retired.is_err() && revoked.is_err() {
                active.control.stop();
            }
            return revoked.and(retired);
        }
        let (config, revision) = live.snapshot_with_revision();
        Self::check_current_voice(active, &config).await?;
        ensure!(
            active.chat_allowed && live.revision() == revision,
            "Telegram Chat grant absent"
        );
        let mut record = vault.read()?;
        ensure!(
            record.scope == active.scope
                && vault.remembered(&record)
                && vault.remembered_voice(&record).as_ref()
                    == active.installed_voice_grant.as_ref(),
            "Telegram summary parent grants changed"
        );
        let binding = summary_binding(&config, &record).await?;
        ensure!(binding.ready, "Telegram Summary Provider sign-in required");
        let presentation = active
            .summary_presentation
            .take()
            .filter(|p| {
                Some(p.id.as_str()) == confirmation
                    && p.revision == revision
                    && p.grant == binding.grant
            })
            .ok_or_else(|| anyhow::Error::msg("Telegram summary confirmation stale"))?;
        ensure!(
            live.revision() == revision && !active.generation.is_cancelled(),
            "Telegram summary configuration changed"
        );
        vault.remember_summary(&mut record, presentation.grant)?;
        let grant = record
            .summary_grant
            .clone()
            .ok_or_else(|| anyhow::Error::msg("Telegram summary grant absent"))?;
        if let Err(error) =
            Self::install_summary(active, live, revision, grant, binding.codex_account).await
        {
            let _ = Self::revoke_summary(active, &vault);
            return Err(error);
        }
        Ok(())
    }

    #[cfg(not(feature = "native-calls"))]
    pub async fn set_summary_consent(
        &self,
        _live: &LiveConfigHandle,
        _operator: &str,
        _account_generation: &str,
        _allow: bool,
        _confirmation: Option<&str>,
    ) -> Result<()> {
        anyhow::bail!("native Voice unavailable")
    }

    #[cfg(feature = "native-calls")]
    pub async fn set_voice_transcript(
        &self,
        config: &Config,
        operator: &str,
        enabled: bool,
    ) -> Result<()> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        if enabled {
            Self::check_current_voice(active, config).await?;
        }
        active.control.set_voice_transcript_enabled(enabled).await
    }

    #[cfg(not(feature = "native-calls"))]
    pub async fn set_voice_transcript(
        &self,
        _config: &Config,
        _operator: &str,
        _enabled: bool,
    ) -> Result<()> {
        anyhow::bail!("native Voice unavailable")
    }

    #[cfg(feature = "native-calls")]
    pub async fn voice_transcript(
        &self,
        config: &Config,
        operator: &str,
    ) -> Result<serde_json::Value> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        Self::check_current_voice(active, config).await?;
        let status = active.control.voice_transcript_status().await?;
        let route = status
            .last
            .as_ref()
            .filter(|last| !last.turns.is_empty())
            .and_then(|_| voice_summary_route(config, &active.scope.agent));
        let mut result = serde_json::to_value(status)?;
        result["summary_route"] = serde_json::to_value(route)?;
        Ok(result)
    }

    #[cfg(not(feature = "native-calls"))]
    pub async fn voice_transcript(
        &self,
        _config: &Config,
        _operator: &str,
    ) -> Result<serde_json::Value> {
        anyhow::bail!("native Voice unavailable")
    }

    #[cfg(feature = "native-calls")]
    pub async fn prepare_voice_summary(
        &self,
        config: &Config,
        operator: &str,
        call_id: String,
        provider_ref: String,
        model: String,
    ) -> Result<PreparedVoiceSummary> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        Self::check_current_voice(active, config).await?;
        ensure!(call_id.len() <= 128 && voice_summary_route(config, &active.scope.agent).as_ref().is_some_and(|route| route.provider_ref == provider_ref && route.model == model),
            "Telegram Voice summary route changed");
        let claim = active
            .control
            .claim_voice_summary(call_id, provider_ref.clone(), model.clone())
            .await?;
        Ok(PreparedVoiceSummary {
            agent_alias: active.scope.agent.clone(),
            provider_ref,
            model,
            cancellation: claim.cancellation(),
            deadline: claim.deadline(),
            claim,
        })
    }

    #[cfg(not(feature = "native-calls"))]
    pub async fn prepare_voice_summary(
        &self,
        _config: &Config,
        _operator: &str,
        _call_id: String,
        _provider_ref: String,
        _model: String,
    ) -> Result<PreparedVoiceSummary> {
        anyhow::bail!("native Voice unavailable")
    }

    #[cfg(feature = "native-calls")]
    pub async fn complete_voice_summary(
        &self,
        config: &Config,
        operator: &str,
        prepared: PreparedVoiceSummary,
        text: String,
    ) -> Result<serde_json::Value> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .filter(|active| {
                active.scope.operator == operator && active.scope.agent == prepared.agent_alias
            })
            .ok_or_else(|| {
                anyhow::Error::msg("Telegram managed account absent or operator mismatch")
            })?;
        Self::check_current_voice(active, config).await?;
        let route = voice_summary_route(config, &active.scope.agent);
        ensure!(
            route
                .as_ref()
                .is_some_and(|route| route.provider_ref == prepared.provider_ref
                    && route.model == prepared.model),
            "Telegram Voice summary route changed"
        );
        let status = active
            .control
            .complete_voice_summary(prepared.claim, text)
            .await?;
        let mut result = serde_json::to_value(status)?;
        result["summary_route"] = serde_json::to_value(route)?;
        Ok(result)
    }

    #[cfg(not(feature = "native-calls"))]
    pub async fn complete_voice_summary(
        &self,
        _config: &Config,
        _operator: &str,
        _prepared: PreparedVoiceSummary,
        _text: String,
    ) -> Result<serde_json::Value> {
        anyhow::bail!("native Voice unavailable")
    }

    async fn check_current_voice(active: &mut Active, config: &Config) -> Result<()> {
        ensure!(
            active.voice_allowed && active.installed_voice_grant.is_some(),
            "Telegram Voice grant absent"
        );
        let invalid_grant = scope_matches(config, &active.scope).is_err()
            || current_voice_grant(config, &active.scope, &active.config_dir).await
                != active.installed_voice_grant;
        if invalid_grant || !active.control.identity_available().await {
            let _ = Self::revoke_voice_after_validation(active, invalid_grant).await;
            anyhow::bail!("Telegram Voice grant changed");
        }
        Ok(())
    }

    // Identity can disappear while the monitor is suspended across graceful
    // shutdown. Independently proved grant/scope changes still revoke.
    async fn revoke_voice_after_validation(
        active: &mut Active,
        invalid_grant: bool,
    ) -> Result<bool> {
        if !invalid_grant && active.retire_cancelled_generation() {
            return Ok(false);
        }
        active.voice_offer = None;
        active.voice_presentation = None;
        active.voice_allowed = false;
        active.voice_verified_revision.send_replace(None);
        let revoked = active.control.revoke_voice_consent().await;
        if !invalid_grant && active.retire_cancelled_generation() {
            return Ok(false);
        }
        let durable = revoke_remembered_voice(&active.config_dir, &active.scope);
        if revoked.is_err() || durable.is_err() {
            active.control.stop();
            anyhow::bail!("Telegram Voice revocation failed");
        }
        Ok(true)
    }

    async fn restore_consent(&self, live: &zeroclaw_config::live::LiveConfigHandle) -> Result<()> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("Telegram managed account absent"))?;
        let (config, revision) = live.snapshot_with_revision();
        scope_matches(&config, &active.scope)?;
        ensure!(
            active.control.identity_available().await,
            "Telegram identity not verified"
        );
        let vault = Vault::open(
            &active.config_dir,
            &active.scope.state_directory,
            &active.scope.alias,
        )?;
        let record = vault.read()?;
        ensure!(
            record.scope == active.scope,
            "Telegram protected scope changed"
        );
        active.chat_allowed = false;
        active.proactive_text_allowed = false;
        active.chat_grant_nonce = None;
        if vault.remembered(&record) {
            let ticket = active.control.prepare_chat_consent().await?;
            active
                .control
                .grant_chat_consent(ticket, record.proactive_text_allowed)
                .await?;
            if live.revision() != revision || !vault.remembered(&record) {
                let _ = active.control.revoke_chat_consent().await;
                anyhow::bail!("Telegram Chat grant changed during restore");
            }
            active.chat_allowed = true;
            active.proactive_text_allowed = record.proactive_text_allowed;
            active.chat_grant_nonce = record.grant_nonce.clone();
        }
        active.voice_allowed = false;
        active.voice_verified_revision.send_replace(None);
        active.voice_offer = None;
        if let Some(installed) = active.installed_voice_grant.as_ref()
            && current_voice_grant(&config, &active.scope, &active.config_dir)
                .await
                .as_ref()
                == Some(installed)
            && live.revision() == revision
        {
            let ticket = active.control.prepare_voice_consent().await?;
            active.control.grant_voice_consent(ticket).await?;
            if live.revision() != revision
                || current_voice_grant(&config, &active.scope, &active.config_dir)
                    .await
                    .as_ref()
                    != Some(installed)
                || live.revision() != revision
            {
                active.control.revoke_voice_consent().await?;
                let _ = revoke_remembered_voice(&active.config_dir, &active.scope);
            } else {
                active.voice_allowed = true;
            }
        }
        active.operator_revision = Some(revision);
        let phase = if active.chat_allowed {
            "connected"
        } else {
            "needs_consent"
        };
        let verified = active.voice_verified_revision.clone();
        let verified_revision = active.voice_allowed.then_some(revision);
        verified.send_replace(verified_revision);
        #[cfg(feature = "native-calls")]
        let _ = Box::pin(Self::summary_status(active, &config, live, revision, false)).await;
        state.phase = phase;
        Ok(())
    }

    pub async fn record_unavailable(&self) {
        let mut state = self.0.lock().await;
        if let Some(active) = state.active.as_mut() {
            active.chat_allowed = false;
            active.voice_allowed = false;
            active.voice_verified_revision.send_replace(None);
            active.voice_offer = None;
            active.proactive_text_allowed = false;
            active.chat_grant_nonce = None;
            active.pending = None;
            active.qr = None;
            state.phase = "restart_required";
            return;
        }
        if state.phase == "starting"
            && let Some(draft) = state.draft.take()
        {
            if let Some(record) = draft.record.as_ref() {
                let _ = revoke_remembered(&draft.plan.config_dir, &record.scope);
                let _ = revoke_remembered_voice(&draft.plan.config_dir, &record.scope);
            }
            draft.cancel.cancel();
        }
        if state.draft.is_none() {
            state.phase = if state.native_claimed {
                "restart_required"
            } else {
                "needs_setup"
            };
        }
    }

    fn active_grant_current(active: &Active) -> bool {
        Vault::open(
            &active.config_dir,
            &active.scope.state_directory,
            &active.scope.alias,
        )
        .and_then(|vault| {
            let record = vault.read()?;
            Ok(record.scope == active.scope
                && record.proactive_text_allowed == active.proactive_text_allowed
                && record.grant_nonce == active.chat_grant_nonce
                && vault.remembered(&record))
        })
        .unwrap_or(false)
    }

    async fn apply_monitor_voice_observation(
        active: &mut Active,
        live: &LiveConfigHandle,
        revision: ConfigRevision,
        voice_phase: bool,
        has_voice_marker: bool,
        current: Option<&VoiceGrant>,
    ) -> Result<bool> {
        let identity_current = !active.voice_allowed || active.control.identity_available().await;
        if live.revision() != revision {
            active.voice_verified_revision.send_replace(None);
            return Ok(false);
        }
        if active.voice_allowed || has_voice_marker {
            let invalid_grant = current.is_none()
                || (active.voice_allowed && current != active.installed_voice_grant.as_ref());
            if invalid_grant || !identity_current {
                ensure!(
                    Self::revoke_voice_after_validation(active, invalid_grant).await?,
                    "Telegram Voice generation retired"
                );
            }
        }
        active.voice_verified_revision.send_replace(
            (voice_phase
                && active.voice_allowed
                && current.is_some()
                && current == active.installed_voice_grant.as_ref()
                && live.revision() == revision)
                .then_some(revision),
        );
        Ok(true)
    }

    async fn operator_current(&self, live: &zeroclaw_config::live::LiveConfigHandle) -> bool {
        let mut state = self.0.lock().await;
        let voice_phase = matches!(state.phase, "connected" | "needs_consent");
        let monitor_voice = voice_phase || state.phase == "needs_reverification";
        let Some(active) = state.active.as_mut() else {
            return false;
        };
        if active.control.native_transport_stopped() {
            active.chat_allowed = false;
            active.voice_allowed = false;
            active.voice_verified_revision.send_replace(None);
            active.voice_offer = None;
            active.proactive_text_allowed = false;
            active.chat_grant_nonce = None;
            return false;
        }
        let (config, revision) = live.snapshot_with_revision();
        if !Self::recheck_active_scope(active, &config, revision).await {
            state.phase = "restart_required";
            return false;
        }
        let (has_voice_marker, current) = if active.voice_allowed || monitor_voice {
            inspect_voice_grant(&config, &active.scope, &active.config_dir).await
        } else {
            (false, None)
        };
        match Self::apply_monitor_voice_observation(
            active,
            live,
            revision,
            voice_phase,
            has_voice_marker,
            current.as_ref(),
        )
        .await
        {
            Ok(true) => {}
            // Discard stale observations without mutating durable grants.
            // The existing bounded monitor will inspect the new revision.
            Ok(false) => return true,
            Err(_) => {
                state.phase = "restart_required";
                return false;
            }
        }
        #[cfg(feature = "native-calls")]
        let mut summary_needs_sync = active.installed_summary.is_some();
        if active.chat_allowed {
            let (_, _has_summary_record) = Vault::open(
                &active.config_dir,
                &active.scope.state_directory,
                &active.scope.alias,
            )
            .and_then(|vault| {
                let record = vault.read()?;
                Ok((
                    record.scope == active.scope && vault.remembered(&record),
                    record.scope == active.scope && record.summary_grant.is_some(),
                ))
            })
            .unwrap_or((false, false));
            #[cfg(feature = "native-calls")]
            {
                summary_needs_sync |= _has_summary_record;
            }
            let current = Self::active_grant_current(active);
            if !current || !active.control.identity_available().await {
                if current && active.retire_cancelled_generation() {
                    state.phase = "restart_required";
                    return false;
                }
                let revoked = active.control.revoke_chat_consent().await;
                if current && active.retire_cancelled_generation() {
                    state.phase = "restart_required";
                    return false;
                }
                let durable = revoke_remembered(&active.config_dir, &active.scope);
                active.chat_allowed = false;
                active.proactive_text_allowed = false;
                active.chat_grant_nonce = None;
                if revoked.is_err() || durable.is_err() {
                    active.voice_verified_revision.send_replace(None);
                    active.control.stop();
                    state.phase = "restart_required";
                    return false;
                }
                state.phase = "needs_consent";
            }
        }
        #[cfg(feature = "native-calls")]
        if summary_needs_sync && let Some(active) = state.active.as_mut() {
            let _ = Box::pin(Self::summary_status(active, &config, live, revision, false)).await;
        }
        true
    }

    async fn ended(&self) {
        let mut state = self.0.lock().await;
        state.active = None;
        state.phase = "restart_required";
    }
}

fn disabled_bound_status(config: &Config, operator: &str) -> Option<SetupStatus> {
    let root = config_dir(config).ok()?;
    let mut disabled = config
        .channels
        .telegram_account
        .iter()
        .filter_map(|(alias, profile)| {
            if profile.enabled
                || profile.account_generation == 0
                || profile.web_vault.as_deref() != Some(VAULT_FORMAT)
            {
                return None;
            }
            let record = Vault::open(root, Path::new(&profile.state_directory), alias)
                .ok()?
                .read()
                .ok()?;
            (record.scope.operator == operator
                && operator_still_allowed(config, operator)
                && record.scope.validate_bound_declaration(config).is_ok())
            .then_some((alias, record))
        });
    let (alias, record) = disabled.next()?;
    if disabled.next().is_some() {
        return None;
    }
    let mut status = empty_status("bound_disabled");
    status.alias = Some(alias.clone());
    status.authenticated_self_id = Some(record.scope.self_id);
    status.voice_provider = selected_voice(config, alias).cloned();
    status.voice_requested = record.voice_requested;
    status.candidate = Some(record.scope.clone());
    Some(status)
}

fn managed_record(config: &Config) -> Result<Option<VaultRecord>> {
    let mut managed = config
        .channels
        .telegram_account
        .iter()
        .filter(|(_, profile)| {
            profile.enabled && profile.web_vault.as_deref() == Some(VAULT_FORMAT)
        });
    let Some((alias, profile)) = managed.next() else {
        return Ok(None);
    };
    ensure!(
        managed.next().is_none(),
        "Multiple managed Telegram accounts unsupported"
    );
    let vault = Vault::open(
        config_dir(config)?,
        Path::new(&profile.state_directory),
        alias,
    )?;
    let record = vault.read()?;
    if let Err(error) = scope_matches(config, &record.scope) {
        let chat = revoke_remembered(config_dir(config)?, &record.scope);
        let voice = revoke_remembered_voice(config_dir(config)?, &record.scope);
        chat?;
        voice?;
        return Err(error);
    }
    Ok(Some(record))
}

fn candidate_matches(state: &State, record: &VaultRecord) -> bool {
    state.phase == "starting"
        && state.draft.as_ref().is_some_and(|draft| {
            draft
                .record
                .as_ref()
                .is_some_and(|expected| expected.scope == record.scope)
                && draft.candidate.as_ref().is_some_and(|candidate| {
                    candidate.is_current() && candidate.enrollment() == record.scope.enrollment()
                })
        })
}

fn empty_status(phase: &'static str) -> SetupStatus {
    SetupStatus {
        phase,
        alias: None,
        setup_id: None,
        prompt: None,
        prompt_id: None,
        qr_matrix: None,
        candidate: None,
        verified_identity: None,
        authenticated_self_id: None,
        chat_allowed: false,
        chat_consent_after_binding: false,
        proactive_text_allowed: false,
        channel_enabled: false,
        voice_provider: None,
        voice_requested: false,
        voice_allowed: false,
        voice_available: false,
        voice_eligible: false,
        voice_confirmation: None,
        voice_restart_required: false,
        voice_unavailable_reason: None,
        #[cfg(feature = "native-calls")]
        transcript: None,
        #[cfg(feature = "native-calls")]
        summary: None,
    }
}

fn poll_prompt(
    pending: &mut Option<(String, LoginPrompt)>,
    prompts: Option<&mut mpsc::Receiver<LoginPrompt>>,
) {
    if pending.is_none()
        && let Some(prompt) = prompts.and_then(|rx| rx.try_recv().ok())
        && let Ok(id) = nonce()
    {
        *pending = Some((id, prompt));
    }
}

fn prompt_status(
    pending: Option<&(String, LoginPrompt)>,
) -> (Option<String>, Option<&'static str>) {
    pending
        .map(|(id, prompt)| {
            (
                Some(id.clone()),
                Some(match prompt.kind() {
                    LoginPromptKind::PhoneNumber => "phone",
                    LoginPromptKind::Code => "code",
                    LoginPromptKind::Password => "password",
                }),
            )
        })
        .unwrap_or((None, None))
}

pub struct ManagedAccount {
    host: NativeAccountHost,
    candidate: Option<DiscoveredEnrollment>,
    parameters: Option<ExistingSessionParameters>,
    prompt_tx: Option<mpsc::Sender<LoginPrompt>>,
    controller: WebAccountController,
    control: NativeHostControl,
}
impl ManagedAccount {
    /// Register once on the existing native host. The callback checks fresh
    /// live config and the identical durable positive marker before each
    /// actual accepted call; the exchange independently checks account and
    /// endpoint policy before its only request.
    #[cfg(feature = "native-calls")]
    async fn prepare_voice(
        &mut self,
        config: &Config,
        live: &LiveConfigHandle,
    ) -> Option<VoiceEngineFactory> {
        use super::web_vault::VoiceCredentialKind;
        let mut state = self.controller.0.lock().await;
        let active = state.active.as_mut()?;
        let scope = active.scope.clone();
        let root = active.config_dir.clone();
        scope_matches(config, &scope).ok()?;
        let grant = current_voice_grant(config, &scope, &root).await?;
        let selected = grant.provider.clone()?;
        // Only this factory can observe the proof set by the active owner.
        // Replacing the sender retires any earlier factory, even if registration fails.
        let (verified, proof) = watch::channel(None);
        active.voice_verified_revision = verified;
        let answer = {
            let live = live.clone();
            let scope = scope.clone();
            let root = root.clone();
            let nonce = grant.nonce.clone();
            let generation = active.generation.clone();
            move || {
                let revision = live.revision();
                let current = || {
                    let verified = *proof.borrow();
                    verified == Some(revision) && proof.has_changed().is_ok()
                };
                !generation.is_cancelled()
                    && current()
                    && Vault::open(&root, &scope.state_directory, &scope.alias)
                        .is_ok_and(|vault| vault.voice_marker_matches(&nonce))
                    && current()
                    && !generation.is_cancelled()
                    && live.revision() == revision
            }
        };
        let expected = grant.clone();
        let live = live.clone();
        let authorize: super::tgcalls_engine::ProviderAuthorization = Arc::new(move || {
            let (live, scope, root, expected) =
                (live.clone(), scope.clone(), root.clone(), expected.clone());
            Box::pin(async move {
                let (config, revision) = live.snapshot_with_revision();
                scope_matches(&config, &scope)?;
                ensure!(
                    current_voice_grant(&config, &scope, &root).await.as_ref() == Some(&expected)
                        && live.revision() == revision,
                    "Telegram Voice grant changed"
                );
                Ok(())
            })
        });
        let is_grok_subscription = grant.credential_kind == Some(VoiceCredentialKind::GrokOAuth);
        let expected_binding = match grant.credential_kind {
            None | Some(VoiceCredentialKind::GrokOAuth) => Some(grant.account_binding?),
            _ => None,
        };
        let factory = self
            .host
            .register_named_voice_provider_checked(
                config,
                &selected,
                true,
                is_grok_subscription,
                authorize,
                expected_binding,
            )
            .await;
        record_voice_factory_result(active, grant, factory)
            .map(|factory| factory.with_managed_answer(answer))
    }

    #[cfg(not(feature = "native-calls"))]
    async fn prepare_voice(
        &mut self,
        _config: &Config,
        _live: &LiveConfigHandle,
    ) -> Option<VoiceEngineFactory> {
        None
    }

    pub async fn run<S, Fut>(
        mut self,
        config: Config,
        live: zeroclaw_config::live::LiveConfigHandle,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(Config, NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let voice_factory = self.prepare_voice(&config, &live).await;
        let Self {
            host,
            candidate,
            parameters,
            prompt_tx,
            controller,
            control,
        } = self;
        let restore = async {
            loop {
                ensure!(
                    !control.native_transport_stopped(),
                    "Telegram native transport stopped"
                );
                ensure!(
                    controller.operator_current(&live).await,
                    "Telegram local operator revoked"
                );
                if control.identity_available().await {
                    return controller.restore_consent(&live).await;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let worker = async {
            if let Some(candidate) = candidate {
                host.run_discovered_session(config, candidate, voice_factory, supervise)
                    .await
            } else {
                let parameters =
                    parameters.ok_or_else(|| anyhow::Error::msg("Telegram parameters absent"))?;
                // SAFETY: the exact persisted scope and library digest were
                // validated by the one process-lifetime exclusive controller.
                unsafe {
                    host.run_supervised_login_session(
                        config,
                        parameters,
                        prompt_tx,
                        voice_factory,
                        supervise,
                    )
                    .await
                }
            }
        };
        tokio::pin!(worker, restore);
        let result = tokio::select! {
            result = &mut worker => result,
            restored = &mut restore => {
                if restored.is_err() {
                    control.stop();
                    controller.record_unavailable().await;
                    worker.await
                } else {
                    let monitor = async {
                        loop {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            if control.native_transport_stopped() || !controller.operator_current(&live).await {
                                control.stop();
                                controller.record_unavailable().await;
                                break;
                            }
                        }
                    };
                    tokio::select! {
                        result = &mut worker => result,
                        () = monitor => worker.await,
                    }
                }
            }
        };
        controller.ended().await;
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use zeroclaw_config::schema::{AliasedAgentConfig, TelegramAccountConfig};

    #[cfg(feature = "gpt-subscription-rtc")]
    fn paired_gpt_fixture() -> (
        tempfile::TempDir,
        Box<Config>,
        EnrollmentScope,
        Vault,
        SpeechToSpeechProviderRef,
    ) {
        use zeroclaw_config::providers::GptLiveSubscriptionSpeechProviderConfig;
        let (_dir, mut config) = fixture();
        // The actual named voice factory validates its owning main agent route.
        config.agents.get_mut("agent").unwrap().model_provider =
            zeroclaw_config::providers::ModelProviderRef::new("openai.fixture");
        config
            .providers
            .models
            .openai
            .entry("fixture".into())
            .or_default()
            .base
            .model = Some("fixture-model".into());
        let reference = SpeechToSpeechProviderRef::new("gpt_live_subscription.fixture");
        config
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = Some(reference.clone());
        config
            .providers
            .speech_to_speech
            .gpt_live_subscription
            .insert(
                "fixture".into(),
                GptLiveSubscriptionSpeechProviderConfig {
                    auth_profile: Some("openai-codex:fixture".into()),
                    voice: Some(zeroclaw_config::providers::GptLiveSubscriptionVoice::Sol),
                    ..Default::default()
                },
            );
        let (mut draft, _tx) = draft(&config);
        let mut record = draft.record.take().unwrap();
        let scope = record.scope.clone();
        let vault = Vault::open(
            config_dir(&config).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        vault.remember(&mut record, false).unwrap();
        let config = Box::new(committed_config(&config, &scope));
        (_dir, config, scope, vault, reference)
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    async fn store_gpt_account(config: &Config, account: &str, expired: bool) {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use zeroclaw_providers::auth::{AuthService, profiles::TokenSet};
        let (exp, expires_at) = if expired {
            (946684800_u64, "2000-01-01T00:00:00Z")
        } else {
            (4070908800_u64, "2099-01-01T00:00:00Z")
        };
        let claim = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&serde_json::json!({
                "chatgpt_account_id": account, "exp": exp
            }))
            .unwrap(),
        );
        let token: TokenSet = serde_json::from_value(serde_json::json!({
            "access_token": format!("fixture.{claim}.fixture"),
            "expires_at": expires_at, "token_type": "Bearer"
        }))
        .unwrap();
        AuthService::from_config(config)
            .store_openai_tokens("fixture", token, Some(account.to_owned()), false)
            .await
            .unwrap();
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    async fn verify_gpt_owner(
        channel: Arc<zeroclaw_channels::telegram_account::TelegramAccountChannel>,
    ) -> zeroclaw_channels::telegram_account::NativeIdentityEpoch {
        channel
            .bind_owner_route("agent".into(), "history".into())
            .await
            .unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        channel
            .verify_native_identity(
                ticket,
                zeroclaw_channels::telegram_account::VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn saved_untrusted_native_installation_cannot_claim_or_grant() {
        let (_dir, cfg) = fixture();
        let (mut pending, _tx) = draft(&cfg);
        let record = pending.record.take().unwrap();
        let scope = record.scope.clone();
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        vault.write(&record).unwrap();
        let config = committed_config(&cfg, &scope);
        let live = zeroclaw_config::live::LiveConfig::new(config.clone());
        let controller = WebAccountController::default();
        assert!(!controller.has_claim_candidate(&config).await);
        assert!(
            matches!(controller.claim(&config, live.handle(), CancellationToken::new()).await,
            Err(error) if error.is::<super::super::native_trust::NativeInstallationTrustRequired>())
        );
        let state = controller.0.lock().await;
        assert!(!state.native_claimed && state.active.is_none());
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn deliberate_provider_save_replaces_only_voice_authorization_and_keeps_chat() {
        use zeroclaw_kernel::live_config_authority::LiveConfigAuthority;
        let (_dir, mut config, scope, vault, first_provider) = paired_gpt_fixture();
        let second_provider = SpeechToSpeechProviderRef::new("gpt_live_subscription.second");
        let mut second = config.providers.speech_to_speech.gpt_live_subscription["fixture"].clone();
        second.voice = Some(zeroclaw_config::providers::GptLiveSubscriptionVoice::Maple);
        config
            .providers
            .speech_to_speech
            .gpt_live_subscription
            .insert("second".into(), second);
        store_gpt_account(&config, "account-a", false).await;
        config.force_save().await.unwrap();
        let authority = LiveConfigAuthority::new((*config).clone());
        let live = authority.live_handle();
        let controller = WebAccountController::default();
        let managed = controller
            .claim_synthetic_native(&config, live.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let channel = managed.host.test_channel();
        let epoch = verify_gpt_owner(channel.clone()).await;
        controller.restore_consent(&live).await.unwrap();
        let token = controller
            .status(&live, "shared-operator")
            .await
            .voice_confirmation
            .unwrap();
        controller
            .set_voice_for_provider(
                &live,
                "shared-operator",
                true,
                Some(&first_provider),
                Some(&token),
                false,
            )
            .await
            .unwrap();
        let original = vault.read().unwrap();
        let chat_nonce = original.grant_nonce.clone();
        let old_voice = vault.remembered_voice(&original).unwrap();
        assert!(original.voice_requested);
        assert!(vault.remembered(&original));

        // The actual config commit owns the selection and positive marker
        // publication. A preview or status poll alone cannot grant anything.
        let preview = controller
            .preview_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&second_provider),
            )
            .await
            .unwrap();
        assert!(preview.retain_voice && preview.available);
        assert!(vault.remembered_voice(&vault.read().unwrap()).unwrap() == old_voice);
        let _ = controller.status(&live, "shared-operator").await;
        let guard = authority.begin_config_commit().await.unwrap();
        assert!(
            controller
                .begin_voice_provider_change(
                    &live,
                    "other-operator",
                    "private",
                    Some(&second_provider),
                    &preview.confirmation
                )
                .await
                .is_err()
        );
        let prepared = controller
            .begin_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&second_provider),
                &preview.confirmation,
            )
            .await
            .unwrap();
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
        let mut working = guard.current_config();
        working
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = Some(second_provider.clone());
        working.mark_dirty("channels.telegram_account.private.voice_provider");
        let revision = guard.next_revision().unwrap();
        working.save_dirty().await.unwrap();
        guard.publish(revision, working).unwrap();
        controller
            .finish_voice_provider_change(&live, prepared)
            .await
            .unwrap();
        drop(guard);
        let changed = vault.read().unwrap();
        let new_voice = vault.remembered_voice(&changed).unwrap();
        assert_eq!(new_voice.provider.as_ref(), Some(&second_provider));
        assert_ne!(new_voice.nonce, old_voice.nonce);
        assert_eq!(changed.grant_nonce, chat_nonce);
        assert!(vault.remembered(&changed) && changed.voice_requested);
        assert_eq!(changed.scope, scope);
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        let status = controller.status(&live, "shared-operator").await;
        assert!(
            status.chat_allowed
                && status.voice_requested
                && status.voice_restart_required
                && !status.voice_allowed
        );
        assert!(
            controller
                .begin_voice_provider_change(
                    &live,
                    "shared-operator",
                    "private",
                    Some(&second_provider),
                    &preview.confirmation
                )
                .await
                .is_err()
        );

        // A valid same-ref save is a no-op. An explicit clear retains only the
        // desired On state, not the old marker. A later new selection needs
        // fresh affirmative proof.
        let preview = controller
            .preview_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&second_provider),
            )
            .await
            .unwrap();
        let guard = authority.begin_config_commit().await.unwrap();
        let prepared = controller
            .begin_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&second_provider),
                &preview.confirmation,
            )
            .await
            .unwrap();
        controller
            .finish_voice_provider_change(&live, prepared)
            .await
            .unwrap();
        drop(guard);
        assert!(vault.remembered_voice(&vault.read().unwrap()).unwrap() == new_voice);
        let preview = controller
            .preview_voice_provider_change(&live, "shared-operator", "private", None)
            .await
            .unwrap();
        assert!(preview.retain_voice && !preview.available);
        let guard = authority.begin_config_commit().await.unwrap();
        let prepared = controller
            .begin_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                None,
                &preview.confirmation,
            )
            .await
            .unwrap();
        let mut working = guard.current_config();
        working
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = None;
        working.mark_dirty("channels.telegram_account.private.voice_provider");
        let revision = guard.next_revision().unwrap();
        working.save_dirty().await.unwrap();
        guard.publish(revision, working).unwrap();
        controller
            .finish_voice_provider_change(&live, prepared)
            .await
            .unwrap();
        drop(guard);
        let cleared = vault.read().unwrap();
        assert!(cleared.voice_requested && vault.remembered(&cleared));
        assert!(vault.remembered_voice(&cleared).is_none());
        assert_eq!(cleared.grant_nonce, chat_nonce);

        // Explicit re-add after clear uses fresh exact consent, never the
        // previous A marker, and preserves the already verified Chat grant.
        let preview = controller
            .preview_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&first_provider),
            )
            .await
            .unwrap();
        assert!(preview.retain_voice && preview.available);
        let guard = authority.begin_config_commit().await.unwrap();
        let prepared = controller
            .begin_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                Some(&first_provider),
                &preview.confirmation,
            )
            .await
            .unwrap();
        let mut working = guard.current_config();
        working
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = Some(first_provider.clone());
        working.mark_dirty("channels.telegram_account.private.voice_provider");
        let revision = guard.next_revision().unwrap();
        working.save_dirty().await.unwrap();
        guard.publish(revision, working).unwrap();
        controller
            .finish_voice_provider_change(&live, prepared)
            .await
            .unwrap();
        drop(guard);
        let restored = vault.read().unwrap();
        let third = vault.remembered_voice(&restored).unwrap();
        assert_eq!(third.provider.as_ref(), Some(&first_provider));
        assert_ne!(third.nonce, old_voice.nonce);
        assert_ne!(third.nonce, new_voice.nonce);
        assert_eq!(restored.grant_nonce, chat_nonce);
        assert_eq!(restored.scope, scope);
        assert!(vault.remembered(&restored) && restored.voice_requested);
        drop(managed);
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn superseded_voice_monitor_observation_does_not_revoke_unchanged_grant() {
        use zeroclaw_kernel::live_config_authority::LiveConfigAuthority;
        let (_dir, config, scope, vault, provider) = paired_gpt_fixture();
        store_gpt_account(&config, "account-a", false).await;
        config.force_save().await.unwrap();
        let authority = LiveConfigAuthority::new((*config).clone());
        let live = authority.live_handle();
        let controller = WebAccountController::default();
        let managed = controller
            .claim_synthetic_native(&config, live.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let channel = managed.host.test_channel();
        verify_gpt_owner(channel.clone()).await;
        controller.restore_consent(&live).await.unwrap();
        let token = controller
            .status(&live, "shared-operator")
            .await
            .voice_confirmation
            .unwrap();
        controller
            .set_voice_for_provider(
                &live,
                "shared-operator",
                true,
                Some(&provider),
                Some(&token),
                false,
            )
            .await
            .unwrap();
        let record = vault.read().unwrap();
        let original = vault.remembered_voice(&record).unwrap();
        let (snapshot, old_revision) = live.snapshot_with_revision();
        let (has_marker, observed) =
            inspect_voice_grant(&snapshot, &scope, config_dir(&snapshot).unwrap()).await;
        assert!(has_marker && observed.as_ref() == Some(&original));

        // The monitor's asynchronous observation was obtained under an
        // earlier revision; a real unrelated config publication wins first.
        let guard = authority.begin_config_commit().await.unwrap();
        let revision = guard.next_revision().unwrap();
        let mut updated = guard.current_config();
        updated.pacing.step_timeout_secs = Some(120);
        // A Pacing edit does not alter the channel-generation projection.
        updated.mark_dirty("pacing.step_timeout_secs");
        updated.save_dirty().await.unwrap();
        guard.publish(revision, updated).unwrap();
        drop(guard);
        {
            let mut state = controller.0.lock().await;
            let active = state.active.as_mut().unwrap();
            assert!(
                !WebAccountController::apply_monitor_voice_observation(
                    active,
                    &live,
                    old_revision,
                    true,
                    has_marker,
                    observed.as_ref()
                )
                .await
                .unwrap()
            );
        }
        assert!(vault.remembered_voice(&vault.read().unwrap()).as_ref() == Some(&original));
        assert!(controller.operator_current(&live).await);
        assert!(vault.remembered_voice(&vault.read().unwrap()).as_ref() == Some(&original));
        assert!(vault.remembered(&vault.read().unwrap()));
        drop(managed);
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn failed_factory_is_unavailable_and_disconnected_owner_can_clear_selection() {
        use zeroclaw_kernel::live_config_authority::LiveConfigAuthority;
        let (_dir, config, scope, vault, provider) = paired_gpt_fixture();
        store_gpt_account(&config, "account-a", false).await;
        config.force_save().await.unwrap();
        let authority = LiveConfigAuthority::new((*config).clone());
        let live = authority.live_handle();
        let controller = WebAccountController::default();
        let managed = controller
            .claim_synthetic_native(&config, live.clone(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let channel = managed.host.test_channel();
        verify_gpt_owner(channel.clone()).await;
        controller.restore_consent(&live).await.unwrap();
        let token = controller
            .status(&live, "shared-operator")
            .await
            .voice_confirmation
            .unwrap();
        controller
            .set_voice_for_provider(
                &live,
                "shared-operator",
                true,
                Some(&provider),
                Some(&token),
                false,
            )
            .await
            .unwrap();
        let record = vault.read().unwrap();
        let grant = vault.remembered_voice(&record).unwrap();
        let chat = record.grant_nonce.clone();
        {
            // Inject failure at the actual local startup factory result, not
            // at the consent or provider credential boundary.
            let mut state = controller.0.lock().await;
            let active = state.active.as_mut().unwrap();
            assert!(
                record_voice_factory_result(
                    active,
                    grant,
                    Err(anyhow::anyhow!("fixture factory startup failed"))
                )
                .is_none()
            );
        }
        let status = controller.status(&live, "shared-operator").await;
        assert!(
            status.chat_allowed
                && status.voice_requested
                && !status.voice_restart_required
                && !status.voice_allowed
                && !status.voice_eligible
        );
        assert_eq!(
            status.voice_unavailable_reason,
            Some(VoiceUnavailableReason::FactoryUnavailable)
        );

        // Actual stopped native owner must not block configuring the selector.
        managed.control.stop();
        let status = controller.status(&live, "shared-operator").await;
        assert_eq!(status.phase, "restart_required");
        let preview = controller
            .preview_voice_provider_change(&live, "shared-operator", "private", None)
            .await
            .unwrap();
        assert!(preview.retain_voice && !preview.available);
        let guard = authority.begin_config_commit().await.unwrap();
        let prepared = controller
            .begin_voice_provider_change(
                &live,
                "shared-operator",
                "private",
                None,
                &preview.confirmation,
            )
            .await
            .unwrap();
        let mut working = guard.current_config();
        working
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = None;
        working.mark_dirty("channels.telegram_account.private.voice_provider");
        let revision = guard.next_revision().unwrap();
        working.save_dirty().await.unwrap();
        guard.publish(revision, working).unwrap();
        controller
            .finish_voice_provider_change(&live, prepared)
            .await
            .unwrap();
        drop(guard);
        let retained = vault.read().unwrap();
        assert_eq!(retained.scope, scope);
        assert_eq!(retained.grant_nonce, chat);
        assert!(vault.remembered(&retained) && retained.voice_requested);
        assert!(vault.remembered_voice(&retained).is_none());
        drop(managed);
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn paired_voice_consent_is_restart_scoped_and_account_bound() {
        let (_dir, config, scope, vault, reference) = paired_gpt_fixture();
        let live = zeroclaw_config::live::LiveConfig::new((*config).clone());
        store_gpt_account(&config, "account-a", false).await;
        Box::pin(async {
            let first = WebAccountController::default();
            let mut managed = first
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            assert!(
                managed
                    .prepare_voice(&config, &live.handle())
                    .await
                    .is_none()
            );
            let channel = managed.host.test_channel();
            let epoch = verify_gpt_owner(channel.clone()).await;
            first.restore_consent(&live.handle()).await.unwrap();
            let old = first
                .status(&live.handle(), "shared-operator")
                .await
                .voice_confirmation
                .unwrap();
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "other-operator",
                        true,
                        Some(&reference),
                        Some(&old),
                        false
                    )
                    .await
                    .is_err()
            );
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&reference),
                        Some("foreign-nonce"),
                        false
                    )
                    .await
                    .is_err()
            );
            live.publish(live.next_revision().unwrap(), (*config).clone())
                .unwrap();
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&reference),
                        Some(&old),
                        false
                    )
                    .await
                    .is_err()
            );
            let current = first
                .status(&live.handle(), "shared-operator")
                .await
                .voice_confirmation
                .unwrap();
            assert_ne!(old, current);
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            first
                .set_voice_for_provider(
                    &live.handle(),
                    "shared-operator",
                    true,
                    Some(&reference),
                    Some(&current),
                    false,
                )
                .await
                .unwrap();
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&reference),
                        Some(&current),
                        false
                    )
                    .await
                    .is_err()
            );
            let status = first.status(&live.handle(), "shared-operator").await;
            assert!(status.chat_allowed && status.voice_restart_required && !status.voice_allowed);
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            assert!(vault.remembered_voice(&vault.read().unwrap()).is_some());

            // Status on an unchanged live revision observes the running host,
            // not a newly loaded file. A fresh explicit grant must still verify
            // the on-disk native library before promising a later activation.
            std::fs::write(&scope.native_library, b"different native bytes").unwrap();
            assert!(
                first
                    .status(&live.handle(), "shared-operator")
                    .await
                    .voice_restart_required
            );
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&reference),
                        Some(&current),
                        false
                    )
                    .await
                    .is_err()
            );
            assert!(scope_matches(&config, &scope).is_err());
            std::fs::write(&scope.native_library, b"fixture native bytes").unwrap();
            drop(managed);
            channel.close().await.unwrap();
        })
        .await;
        Box::pin(async {
            let fresh = WebAccountController::default();
            let mut managed = fresh
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let factory = managed
                .prepare_voice(&config, &live.handle())
                .await
                .unwrap();
            let channel = managed.host.test_channel();
            let epoch = verify_gpt_owner(channel.clone()).await;
            fresh.restore_consent(&live.handle()).await.unwrap();
            let status = fresh.status(&live.handle(), "shared-operator").await;
            assert!(status.chat_allowed && status.voice_allowed && status.voice_available);
            assert!(!status.voice_restart_required);
            assert!(
                fresh
                    .set_voice_transcript(&config, "other-operator", true)
                    .await
                    .is_err()
            );
            assert!(
                fresh
                    .voice_transcript(&config, "other-operator")
                    .await
                    .is_err()
            );
            assert_eq!(
                fresh
                    .voice_transcript(&config, "shared-operator")
                    .await
                    .unwrap()["enabled"],
                false
            );
            fresh
                .set_voice_transcript(&config, "shared-operator", true)
                .await
                .unwrap();
            let transcript = fresh
                .voice_transcript(&config, "shared-operator")
                .await
                .unwrap();
            assert_eq!(transcript["enabled"], true);
            assert!(transcript["last"].is_null());
            assert!(transcript["summary_route"].is_null()); // no fallback to configured main model
            assert!(
                fresh
                    .prepare_voice_summary(
                        &config,
                        "shared-operator",
                        "unseen".into(),
                        "openai.fixture".into(),
                        "fixture-model".into()
                    )
                    .await
                    .is_err()
            );
            let transport = super::super::voice_call::VoiceTransport::new(factory);
            assert!(transport.managed_answer_current());
            // Same selected alias, changed profile: a status refresh validates scope
            // but must not mark an obsolete Voice grant current for automatic acceptance.
            let mut changed = (*config).clone();
            changed
                .providers
                .speech_to_speech
                .gpt_live_subscription
                .get_mut("fixture")
                .unwrap()
                .voice = Some(zeroclaw_config::providers::GptLiveSubscriptionVoice::Juniper);
            live.publish(live.next_revision().unwrap(), changed)
                .unwrap();
            assert!(
                !fresh
                    .status(&live.handle(), "shared-operator")
                    .await
                    .voice_allowed
            );
            assert!(!transport.managed_answer_current());
            live.publish(live.next_revision().unwrap(), (*config).clone())
                .unwrap();
            assert!(
                fresh
                    .status(&live.handle(), "shared-operator")
                    .await
                    .voice_allowed
            );
            assert!(transport.managed_answer_current());
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                transport
                    .record_incoming_offer(&channel, observed, 43, 21, -31)
                    .await
                    .is_err()
            );
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                transport
                    .record_incoming_offer(&channel, observed, 42, 21, -31)
                    .await
                    .unwrap()
            );
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                !transport
                    .record_incoming_offer(&channel, observed, 42, 21, -31)
                    .await
                    .unwrap()
            );
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                transport
                    .record_incoming_offer(&channel, observed, 42, 22, -32)
                    .await
                    .is_err()
            );
            let automatic = channel
                .take_native_incoming_call(epoch)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((automatic.call_id(), automatic.unique_id()), (21, -31));
            // The web status/monitor may hold the controller while awaiting I/O.
            // The already verified exact Voice grant still admits this native lease.
            let controller_busy = fresh.0.lock().await;
            assert!(transport.managed_answer_current());
            assert!(automatic.check_current(epoch).is_ok());
            drop(controller_busy);
            assert!(
                channel
                    .take_native_incoming_call(epoch)
                    .await
                    .unwrap()
                    .is_none()
            );
            // A supported config save can unlink the positive marker before the actor
            // observes revocation. Exercise that exact native pre-accept boundary.
            let marker = scope.state_directory.join("voice-grant");
            let saved_marker = scope.state_directory.join("test-saved-voice-grant");
            std::fs::rename(&marker, &saved_marker).unwrap();
            assert!(!automatic.cancellation().is_cancelled());
            assert!(!transport.managed_answer_current());
            // Restore the fixture for the independent explicit-offer/credential tests below.
            std::fs::rename(&saved_marker, &marker).unwrap();
            channel
                .stop_native_call(automatic.authority())
                .await
                .unwrap();
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                channel
                    .record_native_incoming_call(observed, 42, 7, -9)
                    .await
                    .unwrap()
            );
            assert!(
                fresh
                    .review_incoming(&config, "other-operator")
                    .await
                    .is_err()
            );
            let old = fresh
                .review_incoming(&config, "shared-operator")
                .await
                .unwrap()
                .unwrap();
            let current = fresh
                .review_incoming(&config, "shared-operator")
                .await
                .unwrap()
                .unwrap();
            assert_ne!(old, current);
            assert!(
                fresh
                    .decide_incoming(&config, "shared-operator", &old, true)
                    .await
                    .is_err()
            );
            assert!(
                channel
                    .take_native_incoming_call(epoch)
                    .await
                    .unwrap()
                    .is_none()
            );
            fresh
                .decide_incoming(&config, "shared-operator", &current, false)
                .await
                .unwrap();
            assert!(
                fresh
                    .decide_incoming(&config, "shared-operator", &current, true)
                    .await
                    .is_err()
            );
            assert!(
                channel
                    .take_native_incoming_call(epoch)
                    .await
                    .unwrap()
                    .is_none()
            );

            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                channel
                    .record_native_incoming_call(observed, 42, 8, -10)
                    .await
                    .unwrap()
            );
            let withdrawn = fresh
                .review_incoming(&config, "shared-operator")
                .await
                .unwrap()
                .unwrap();
            channel
                .withdraw_native_incoming_call(epoch, 8, -10)
                .await
                .unwrap();
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                channel
                    .record_native_incoming_call(observed, 42, 9, -11)
                    .await
                    .unwrap()
            );
            assert!(
                fresh
                    .decide_incoming(&config, "shared-operator", &withdrawn, true)
                    .await
                    .is_err()
            );
            let exact = fresh
                .review_incoming(&config, "shared-operator")
                .await
                .unwrap()
                .unwrap();
            assert!(
                fresh
                    .decide_incoming(&config, "other-operator", &exact, true)
                    .await
                    .is_err()
            );
            fresh
                .decide_incoming(&config, "shared-operator", &exact, true)
                .await
                .unwrap();
            assert!(
                fresh
                    .decide_incoming(&config, "shared-operator", &exact, true)
                    .await
                    .is_err()
            );
            let lease = channel
                .take_native_incoming_call(epoch)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(lease.unique_id(), -11);
            assert!(
                channel
                    .take_native_incoming_call(epoch)
                    .await
                    .unwrap()
                    .is_none()
            );

            // The selected profile can change independent of the Config revision.
            store_gpt_account(&config, "account-b", false).await;
            assert!(
                fresh
                    .voice_transcript(&config, "shared-operator")
                    .await
                    .is_err()
            );
            assert!(fresh.operator_current(&live.handle()).await);
            assert!(lease.cancellation().is_cancelled());
            assert!(
                fresh
                    .review_incoming(&config, "shared-operator")
                    .await
                    .is_err()
            );
            let status = fresh.status(&live.handle(), "shared-operator").await;
            assert!(status.chat_allowed && !status.voice_allowed && !status.voice_restart_required);
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
            // Explicitly enable the now-selected account once, then distinguish
            // parent generation shutdown from genuine live identity loss.
            fresh
                .set_voice_for_provider(
                    &live.handle(),
                    "shared-operator",
                    true,
                    Some(&reference),
                    status.voice_confirmation.as_deref(),
                    false,
                )
                .await
                .unwrap();
            assert!(vault.remembered_voice(&vault.read().unwrap()).is_some());
            drop(transport);
            drop(managed);
            channel.close().await.unwrap();
        })
        .await;
        Box::pin(async {
            for shutdown in [true, false] {
                let fresh = WebAccountController::default();
                let generation = CancellationToken::new();
                let mut managed = fresh
                    .claim_synthetic_native(&config, live.handle(), generation.clone())
                    .await
                    .unwrap()
                    .unwrap();
                let factory = managed
                    .prepare_voice(&config, &live.handle())
                    .await
                    .unwrap();
                let channel = managed.host.test_channel();
                verify_gpt_owner(channel.clone()).await;
                fresh.restore_consent(&live.handle()).await.unwrap();
                let status = fresh.status(&live.handle(), "shared-operator").await;
                assert!(status.chat_allowed && status.voice_allowed && status.voice_available);
                let transport = super::super::voice_call::VoiceTransport::new(factory);
                assert!(transport.managed_answer_current());
                if shutdown {
                    // Exercise the monitor's identity-only post-await revoke seam
                    // while the actual parent generation is now cancelled.
                    generation.cancel();
                    assert!(!managed.control.identity_available().await);
                    assert!(!transport.managed_answer_current());
                    {
                        let mut state = fresh.0.lock().await;
                        let active = state.active.as_mut().unwrap();
                        assert!(
                            !WebAccountController::revoke_voice_after_validation(active, false)
                                .await
                                .unwrap()
                        );
                    }
                    assert!(!fresh.operator_current(&live.handle()).await);
                    assert!(vault.remembered_voice(&vault.read().unwrap()).is_some());
                    assert!(vault.remembered(&vault.read().unwrap()));
                } else {
                    channel.begin_authorization().await.unwrap();
                    assert!(!generation.is_cancelled());
                    assert!(!managed.control.identity_available().await);
                    let _ = fresh.operator_current(&live.handle()).await;
                    assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
                }
                drop(transport);
                drop(managed);
                channel.close().await.unwrap();
            }
        })
        .await;
    }

    #[cfg(feature = "gpt-subscription-rtc")]
    #[tokio::test]
    async fn paired_summary_consent_survives_restart_and_suspends_on_expiry() {
        let (_dir, mut config, scope, vault, reference) = paired_gpt_fixture();
        // Summary Provider is independent of the text agent and viewer.
        config.agents.get_mut("agent").unwrap().summary_provider =
            zeroclaw_config::providers::ModelProviderRef::new("openai.recap");
        let recap = &mut config
            .providers
            .models
            .openai
            .entry("recap".into())
            .or_default()
            .base;
        recap.requires_openai_auth = true;
        recap.model = Some("recap-model".into());
        let live = zeroclaw_config::live::LiveConfig::new((*config).clone());
        let generation_id = scope.account_generation.to_string();
        store_gpt_account(&config, "account-a", false).await;
        Box::pin(async {
            let controller = WebAccountController::default();
            let managed = controller
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let channel = managed.host.test_channel();
            verify_gpt_owner(channel.clone()).await;
            controller.restore_consent(&live.handle()).await.unwrap();
            let confirmation = controller
                .status(&live.handle(), "shared-operator")
                .await
                .voice_confirmation
                .unwrap();
            controller
                .set_voice_for_provider(
                    &live.handle(),
                    "shared-operator",
                    true,
                    Some(&reference),
                    Some(&confirmation),
                    false,
                )
                .await
                .unwrap();
            drop(managed);
            channel.close().await.unwrap();
        })
        .await;
        Box::pin(async {
            let fresh = WebAccountController::default();
            let mut managed = fresh
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let _factory = managed
                .prepare_voice(&config, &live.handle())
                .await
                .unwrap();
            let channel = managed.host.test_channel();
            verify_gpt_owner(channel.clone()).await;
            fresh.restore_consent(&live.handle()).await.unwrap();
            fresh
                .set_voice_transcript(&config, "shared-operator", true)
                .await
                .unwrap();
            let presented = fresh
                .status(&live.handle(), "shared-operator")
                .await
                .summary
                .unwrap();
            assert!(!presented.enabled);
            assert_eq!(presented.provider_ref, "openai.recap");
            // The production monitor runs between rendering the button and clicking
            // it; the ungranted presentation must remain usable.
            assert!(fresh.operator_current(&live.handle()).await);
            fresh
                .set_summary_consent(
                    &live.handle(),
                    "shared-operator",
                    &generation_id,
                    true,
                    presented.confirmation.as_deref(),
                )
                .await
                .unwrap();
            assert!(
                fresh
                    .status(&live.handle(), "shared-operator")
                    .await
                    .summary
                    .unwrap()
                    .enabled
            );
            assert!(vault.remembered_summary(&vault.read().unwrap()).is_some());
            // The same profile/account can temporarily expire without changing
            // durable opt-in or exposing new captured text to a provider.
            store_gpt_account(&config, "account-a", true).await;
            let suspended = fresh
                .status(&live.handle(), "shared-operator")
                .await
                .summary
                .unwrap();
            assert!(suspended.enabled && !suspended.available);
            assert!(vault.remembered_summary(&vault.read().unwrap()).is_some());
            store_gpt_account(&config, "account-a", false).await;
            assert!(fresh.operator_current(&live.handle()).await);
            let restored = fresh
                .status(&live.handle(), "shared-operator")
                .await
                .summary
                .unwrap();
            assert!(restored.enabled && restored.available);
            fresh
                .set_summary_consent(
                    &live.handle(),
                    "shared-operator",
                    &generation_id,
                    false,
                    None,
                )
                .await
                .unwrap();
            assert!(vault.remembered_summary(&vault.read().unwrap()).is_none());
            assert_eq!(
                fresh
                    .voice_transcript(&config, "shared-operator")
                    .await
                    .unwrap()["enabled"],
                true
            );
            drop(managed);
            channel.close().await.unwrap();
        })
        .await;
        Box::pin(async {
            for shutdown in [true, false] {
                let fresh = WebAccountController::default();
                let generation = CancellationToken::new();
                let mut managed = fresh
                    .claim_synthetic_native(&config, live.handle(), generation.clone())
                    .await
                    .unwrap()
                    .unwrap();
                let factory = managed
                    .prepare_voice(&config, &live.handle())
                    .await
                    .unwrap();
                let channel = managed.host.test_channel();
                verify_gpt_owner(channel.clone()).await;
                fresh.restore_consent(&live.handle()).await.unwrap();
                let status = fresh.status(&live.handle(), "shared-operator").await;
                assert!(status.chat_allowed && status.voice_allowed && status.voice_available);
                let _factory = factory;
                if shutdown {
                    let presented = status.summary.unwrap();
                    assert!(!presented.enabled);
                    Box::pin(fresh.set_summary_consent(
                        &live.handle(),
                        "shared-operator",
                        &generation_id,
                        true,
                        presented.confirmation.as_deref(),
                    ))
                    .await
                    .unwrap();
                    assert!(vault.remembered_summary(&vault.read().unwrap()).is_some());
                    // Exercise the monitor's identity-only post-await revoke seam
                    // while the actual parent generation is now cancelled.
                    generation.cancel();
                    assert!(!managed.control.identity_available().await);
                    {
                        let mut state = fresh.0.lock().await;
                        let active = state.active.as_mut().unwrap();
                        assert!(
                            !WebAccountController::revoke_voice_after_validation(active, false)
                                .await
                                .unwrap()
                        );
                    }
                    assert!(!fresh.operator_current(&live.handle()).await);
                    assert!(vault.remembered_voice(&vault.read().unwrap()).is_some());
                    assert!(vault.remembered(&vault.read().unwrap()));
                    assert!(vault.remembered_summary(&vault.read().unwrap()).is_some());
                } else {
                    // A normal restart restores durable recap, but a new
                    // ungranted presentation cannot authorize a lost identity.
                    assert!(status.summary.unwrap().enabled);
                    Box::pin(fresh.set_summary_consent(
                        &live.handle(),
                        "shared-operator",
                        &generation_id,
                        false,
                        None,
                    ))
                    .await
                    .unwrap();
                    let presentation = fresh
                        .status(&live.handle(), "shared-operator")
                        .await
                        .summary
                        .unwrap();
                    channel.begin_authorization().await.unwrap();
                    assert!(
                        fresh
                            .set_summary_consent(
                                &live.handle(),
                                "shared-operator",
                                &generation_id,
                                true,
                                presentation.confirmation.as_deref(),
                            )
                            .await
                            .is_err()
                    );
                    assert!(vault.remembered_summary(&vault.read().unwrap()).is_none());
                    assert!(!generation.is_cancelled());
                    assert!(!managed.control.identity_available().await);
                    let _ = fresh.operator_current(&live.handle()).await;
                    assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
                }
                drop(managed);
                channel.close().await.unwrap();
            }
        })
        .await;
    }

    #[cfg(feature = "grok-subscription-ws")]
    #[tokio::test]
    async fn paired_gemini_and_grok_voice_use_exact_provider_consent_and_restart() {
        use zeroclaw_config::providers::{
            GeminiLiveSpeechProviderConfig, GrokLiveSubscriptionProviderConfig,
        };
        use zeroclaw_providers::auth::{AuthService, profiles::TokenSet};

        for family in ["gemini_live", "grok_live_subscription"] {
            let (_dir, mut config) = fixture();
            config.agents.get_mut("agent").unwrap().model_provider =
                zeroclaw_config::providers::ModelProviderRef::new("openai.fixture");
            config
                .providers
                .models
                .openai
                .entry("fixture".into())
                .or_default()
                .base
                .model = Some("fixture-model".into());
            let reference = SpeechToSpeechProviderRef::new(format!("{family}.fixture"));
            config
                .channels
                .telegram_account
                .get_mut("private")
                .unwrap()
                .voice_provider = Some(reference.clone());
            config.providers.speech_to_speech.gemini_live.insert(
                "fixture".into(),
                GeminiLiveSpeechProviderConfig {
                    api_key: Some("fixture-api-key".into()),
                    ..Default::default()
                },
            );
            config
                .providers
                .speech_to_speech
                .grok_live_subscription
                .insert(
                    "fixture".into(),
                    GrokLiveSubscriptionProviderConfig {
                        auth_profile: Some("xai:fixture".into()),
                    },
                );
            let (mut draft, _tx) = draft(&config);
            let mut record = draft.record.take().unwrap();
            let scope = record.scope.clone();
            let vault = Vault::open(
                config_dir(&config).unwrap(),
                &scope.state_directory,
                &scope.alias,
            )
            .unwrap();
            vault.remember(&mut record, false).unwrap();
            let config = committed_config(&config, &scope);
            let live = zeroclaw_config::live::LiveConfig::new(config.clone());
            let auth = AuthService::from_config(&config);
            let store = |key: &str| {
                let token: TokenSet = serde_json::from_value(serde_json::json!({
                    "access_token":key, "expires_at":"2099-01-01T00:00:00Z",
                    "token_type":"Bearer", "scope":"api:access"
                }))
                .unwrap();
                let auth = auth.clone();
                async move {
                    auth.store_xai_tokens("fixture", token, None, false)
                        .await
                        .unwrap();
                }
            };
            if family == "grok_live_subscription" {
                store("fixture-access-one").await;
            }
            let verify = |channel: Arc<
                zeroclaw_channels::telegram_account::TelegramAccountChannel,
            >| async move {
                channel
                    .bind_owner_route("agent".into(), "history".into())
                    .await
                    .unwrap();
                let ticket = channel.begin_authorization().await.unwrap();
                channel
                    .verify_native_identity(
                        ticket,
                        zeroclaw_channels::telegram_account::VerifiedIdentity {
                            self_id: 11,
                            owner_id: 42,
                            owner_chat_id: 42,
                            ordinary_private: true,
                        },
                    )
                    .await
                    .unwrap()
            };
            let first = WebAccountController::default();
            let mut managed = first
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let channel = managed.host.test_channel();
            let epoch = verify(channel.clone()).await;
            first.restore_consent(&live.handle()).await.unwrap();
            let presentation = first.status(&live.handle(), "shared-operator").await;
            assert!(presentation.voice_eligible);
            let confirmation = presentation.voice_confirmation.unwrap();
            assert!(
                managed
                    .prepare_voice(&config, &live.handle())
                    .await
                    .is_none()
            );
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&reference),
                        Some(&confirmation),
                        false
                    )
                    .await
                    .is_err()
            );
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "other-operator",
                        true,
                        Some(&reference),
                        Some(&confirmation),
                        true
                    )
                    .await
                    .is_err()
            );
            assert!(
                first
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        true,
                        Some(&SpeechToSpeechProviderRef::new("gemini_live.other")),
                        Some(&confirmation),
                        true
                    )
                    .await
                    .is_err()
            );
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            first
                .set_voice_for_provider(
                    &live.handle(),
                    "shared-operator",
                    true,
                    Some(&reference),
                    Some(&confirmation),
                    true,
                )
                .await
                .unwrap();
            let status = first.status(&live.handle(), "shared-operator").await;
            assert!(status.chat_allowed && status.voice_restart_required && !status.voice_allowed);
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            drop(managed);
            channel.close().await.unwrap();

            let fresh = WebAccountController::default();
            let mut managed = fresh
                .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let factory = managed
                .prepare_voice(&config, &live.handle())
                .await
                .unwrap();
            let channel = managed.host.test_channel();
            let epoch = verify(channel.clone()).await;
            fresh.restore_consent(&live.handle()).await.unwrap();
            let status = fresh.status(&live.handle(), "shared-operator").await;
            assert!(status.chat_allowed && status.voice_allowed && status.voice_available);
            let transport = super::super::voice_call::VoiceTransport::new(factory);
            assert!(transport.managed_answer_current());
            let observed = channel.begin_native_call_observation(epoch).await.unwrap();
            assert!(
                channel
                    .record_native_incoming_call(observed, 42, 8, -9)
                    .await
                    .unwrap()
            );
            let offer = fresh
                .review_incoming(&config, "shared-operator")
                .await
                .unwrap()
                .unwrap();
            if family == "grok_live_subscription" {
                store("fixture-access-two").await;
                assert!(fresh.operator_current(&live.handle()).await);
                assert!(
                    fresh
                        .decide_incoming(&config, "shared-operator", &offer, true)
                        .await
                        .is_err()
                );
                assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
            } else {
                let mut replaced = config.clone();
                replaced
                    .providers
                    .speech_to_speech
                    .gemini_live
                    .get_mut("fixture")
                    .unwrap()
                    .api_key = Some("replacement-key".into());
                assert!(
                    current_voice_grant(&replaced, &scope, config_dir(&config).unwrap())
                        .await
                        .is_none()
                );
                fresh
                    .set_voice_for_provider(
                        &live.handle(),
                        "shared-operator",
                        false,
                        None,
                        None,
                        false,
                    )
                    .await
                    .unwrap();
            }
            assert!(channel.begin_native_call_observation(epoch).await.is_err());
            assert!(
                fresh
                    .status(&live.handle(), "shared-operator")
                    .await
                    .chat_allowed
            );
            assert!(!transport.managed_answer_current());
            drop(transport);
            drop(managed);
            channel.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn managed_native_host_derives_selected_tts_and_stays_chat_gated() {
        use zeroclaw_api::channel::Channel;
        use zeroclaw_config::schema::{OpenAITtsProviderConfig, TtsProviderConfig};
        let (_dir, mut config) = fixture();
        config.tts.enabled = true;
        config.providers.tts.openai.insert(
            "fixture".into(),
            OpenAITtsProviderConfig {
                base: TtsProviderConfig {
                    api_key: Some("fixture-key".into()),
                    model: Some("fixture-model".into()),
                    uri: Some("http://127.0.0.1:1/v1/audio/speech".into()),
                    response_format: Some("opus".into()),
                    ..Default::default()
                },
            },
        );
        config.agents.get_mut("agent").unwrap().tts_provider = "openai.fixture".into();
        let (mut draft, _tx) = draft(&config);
        let record = draft.record.take().unwrap();
        let scope = record.scope.clone();
        let vault = Vault::open(
            config_dir(&config).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        vault.write(&record).unwrap();
        let config = committed_config(&config, &scope);
        let live = zeroclaw_config::live::LiveConfig::new(config.clone());
        let controller = WebAccountController::default();
        let managed = controller
            .claim_synthetic_native(&config, live.handle(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let channel = managed.host.test_channel();
        assert!(channel.outbound_voice_notes_enabled());
        assert_eq!(
            channel.final_reply_attachment_max_bytes(),
            Some(2 * 1024 * 1024)
        );
        channel
            .bind_owner_route(scope.agent.clone(), "history".into())
            .await
            .unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let epoch = channel
            .verify_native_identity(
                ticket,
                zeroclaw_channels::telegram_account::VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        controller.restore_consent(&live.handle()).await.unwrap();
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || worker.begin_selective_receive_for(epoch).map(|_| ()))
                .join()
                .unwrap()
                .is_err()
        );
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        controller
            .set_chat(&config, "shared-operator", true)
            .await
            .unwrap();
        let worker = channel.clone();
        assert!(
            std::thread::spawn(move || worker.begin_selective_receive_for(epoch).map(|_| ()))
                .join()
                .unwrap()
                .is_ok()
        );
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        drop(managed);
        channel.close().await.unwrap();
    }

    fn fixture() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let library = root.join("not-loaded-native-fixture");
        std::fs::write(&library, b"fixture native bytes").unwrap();
        let mut cfg = Config::default();
        cfg.config_path = root.join("config.toml");
        cfg.data_dir = root.clone();
        cfg.gateway.require_pairing = true;
        cfg.gateway.paired_tokens = vec!["synthetic paired token".into()];
        cfg.gateway.paired_token_users.insert(
            zeroclaw_config::pairing::PairingGuard::token_hash("synthetic other paired token"),
            "other-operator".into(),
        );
        cfg.users.insert(
            "other-operator".into(),
            zeroclaw_config::schema::UserConfig {
                principal_id: None,
                uid: Some(1001),
                password_hash: None,
                permission_profiles: vec!["fixture-admin".into()],
            },
        );
        cfg.permission_profiles.insert(
            "fixture-admin".into(),
            zeroclaw_config::schema::PermissionProfileConfig {
                admin: true,
                ..Default::default()
            },
        );
        assert!(operator_still_allowed(&cfg, "other-operator"));
        cfg.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.private".into()],
                ..Default::default()
            },
        );
        cfg.channels.telegram_account.insert(
            "private".into(),
            TelegramAccountConfig {
                native_library: library.to_str().unwrap().into(),
                state_directory: root.join("enrollment").to_str().unwrap().into(),
                ..Default::default()
            },
        );
        (dir, cfg)
    }

    #[tokio::test]
    async fn separate_application_credentials_prepare_encrypted_pending_without_native_claim() {
        let (_dir, mut cfg) = fixture();
        cfg.agents.clear();
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        let controller = WebAccountController::default();
        let preview = controller.preview(&cfg, "private").unwrap();
        let form = |operator: &str, api_id, secret: &str| ConfigureCredentials {
            alias: "private".into(),
            operator: operator.into(),
            api_id,
            api_hash: Zeroizing::new(secret.into()),
            trusted_library_digest: preview.native_digest.clone(),
        };
        let before = controller
            .credential_status(&cfg, "private", "shared-operator")
            .unwrap();
        assert!(!before.configured && before.api_id.is_none());
        let hash = "0123456789abcdef0123456789abcdef";
        assert!(
            controller
                .configure_credentials(&live.handle(), form("not-paired", 1, hash))
                .await
                .is_err()
        );
        controller
            .configure_credentials(&live.handle(), form("shared-operator", 1, hash))
            .await
            .unwrap();
        let plan = auth_plan(&cfg, "private").unwrap();
        let vault = Vault::open(config_dir(&cfg).unwrap(), &plan.state, "private").unwrap();
        let pending = vault.read_pending().unwrap();
        assert_eq!(pending.api_id, 1);
        assert_eq!(pending.api_hash, hash);
        assert_eq!(pending.operator, "shared-operator");
        let status = controller
            .credential_status(&cfg, "private", "shared-operator")
            .unwrap();
        assert!(status.configured);
        assert_eq!(status.api_id, Some(1));
        assert!(!status.authenticated_checkpoint);
        assert!(!serde_json::to_string(&status).unwrap().contains(hash));
        assert!(
            controller
                .credential_status(&cfg, "private", "other-operator")
                .is_err()
        );

        assert!(!vault.record_exists().unwrap());
        assert!(!controller.0.lock().await.native_claimed);
        assert!(!cfg.channels.telegram_account["private"].enabled);
        assert!(
            cfg.telegram_account_bound_peer("private")
                .unwrap()
                .is_none()
        );
        let raw = std::fs::read(plan.state.join("web-vault-pending.enc")).unwrap();
        assert!(!raw.windows(hash.len()).any(|part| part == hash.as_bytes()));
        controller
            .configure_credentials(&live.handle(), form("shared-operator", 1, hash))
            .await
            .unwrap();
        assert_eq!(vault.read_pending().unwrap().generation, pending.generation);
        assert!(
            controller
                .configure_credentials(&live.handle(), form("other-operator", 1, hash))
                .await
                .is_err()
        );
        assert!(
            controller
                .configure_credentials(&live.handle(), form("shared-operator", 2, hash))
                .await
                .is_err()
        );
        assert!(
            controller
                .configure_credentials(
                    &live.handle(),
                    form("shared-operator", 1, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                )
                .await
                .is_err()
        );
        assert_eq!(vault.read_pending().unwrap().generation, pending.generation);
    }

    #[test]
    fn current_pending_credentials_keep_exact_authentication_when_route_fields_are_removed() {
        let (_dir, mut cfg) = fixture();
        cfg.agents.clear();
        let plan = auth_plan(&cfg, "private").unwrap();
        let pending = prepare_pending(
            &plan,
            "shared-operator",
            1,
            "0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        let mut previous = serde_json::to_value(&pending).unwrap();
        previous["agent"] = "former-agent".into();
        previous["voice_provider"] = "gpt_live.former".into();
        let encrypted = zeroclaw_config::secrets::SecretStore::new(&plan.config_dir, true)
            .encrypt_required(&serde_json::to_string(&previous).unwrap())
            .unwrap();
        let path = plan.state.join("web-vault-pending.enc");
        std::fs::write(&path, &encrypted).unwrap();
        let controller = WebAccountController::default();
        let status = controller
            .credential_status(&cfg, "private", "shared-operator")
            .unwrap();
        assert_eq!(status.api_id, Some(1));
        let restored = read_pending_scope(&plan, "shared-operator", Some(1), "").unwrap();
        assert_eq!(restored.generation, pending.generation);
        assert_eq!(restored.database_key, pending.database_key);
        assert_eq!(std::fs::read_to_string(path).unwrap(), encrypted);
        assert!(
            !Vault::open(&plan.config_dir, &plan.state, "private")
                .unwrap()
                .record_exists()
                .unwrap()
        );
        assert!(!cfg.channels.telegram_account["private"].enabled);
    }

    #[tokio::test]
    async fn old_pending_without_exact_native_path_requires_explicit_reenrollment() {
        let (_dir, cfg) = fixture();
        let plan = plan(&cfg, "private", "agent").unwrap();
        let hash = "0123456789abcdef0123456789abcdef";
        let pending = prepare_pending(&plan, "shared-operator", 1, hash).unwrap();
        let mut legacy = serde_json::to_value(&pending).unwrap();
        legacy.as_object_mut().unwrap().remove("native_library");
        let old = zeroclaw_config::secrets::SecretStore::new(&plan.config_dir, true)
            .encrypt_required(&serde_json::to_string(&legacy).unwrap())
            .unwrap();
        let path = plan.state.join("web-vault-pending.enc");
        std::fs::write(&path, &old).unwrap();
        let controller = WebAccountController::default();
        assert!(matches!(
            controller.credential_status(&cfg, "private", "shared-operator"),
            Err(error) if error.is::<PendingSetupIncompatible>()
        ));
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        assert!(
            controller
                .configure_credentials(
                    &live.handle(),
                    ConfigureCredentials {
                        alias: "private".into(),
                        operator: "shared-operator".into(),
                        api_id: 1,
                        api_hash: Zeroizing::new(hash.into()),
                        trusted_library_digest: plan.preview.native_digest,
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), old);
        assert!(!controller.0.lock().await.native_claimed);
        assert!(!cfg.channels.telegram_account["private"].enabled);
    }

    #[tokio::test]
    async fn authenticated_pending_identity_is_durable_without_owner_grant_and_cannot_change() {
        let (_dir, cfg) = fixture();
        let plan = plan(&cfg, "private", "agent").unwrap();
        let hash = "0123456789abcdef0123456789abcdef";
        let pending = prepare_pending(&plan, "shared-operator", 1, hash).unwrap();
        assert_eq!(pending.authenticated_self_id, None);
        let vault = Vault::open(&plan.config_dir, &plan.state, "private").unwrap();
        record_authenticated_self(&plan, "shared-operator", 1, hash, pending.generation, 11)
            .unwrap();
        assert_eq!(
            vault.read_pending().unwrap().authenticated_self_id,
            Some(11)
        );
        assert!(!vault.record_exists().unwrap());
        assert!(
            record_authenticated_self(&plan, "shared-operator", 1, hash, pending.generation, 12)
                .is_err()
        );
        assert!(
            record_authenticated_self(&plan, "other-operator", 1, hash, pending.generation, 11)
                .is_err()
        );
        assert!(
            record_authenticated_self(
                &plan,
                "shared-operator",
                1,
                hash,
                pending.generation.wrapping_add(1),
                11
            )
            .is_err()
        );
        assert_eq!(
            vault.read_pending().unwrap().authenticated_self_id,
            Some(11)
        );
        let resumed = prepare_pending(&plan, "shared-operator", 1, "").unwrap();
        assert_eq!(resumed.authenticated_self_id, Some(11));
        assert!(!cfg.channels.telegram_account["private"].enabled);
        assert!(
            cfg.telegram_account_bound_peer("private")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn login_only_requires_prepared_credentials_and_access_requires_authenticated_setup() {
        let (_dir, cfg) = fixture();
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        let controller = WebAccountController::default();
        let preview = controller.preview(&cfg, "private").unwrap();
        assert!(
            controller
                .begin_authentication(
                    &live.handle(),
                    AuthenticateEnrollment {
                        alias: "private".into(),
                        operator: "shared-operator".into(),
                        trusted_library_digest: preview.native_digest,
                        login_method: LoginMethod::Qr,
                    }
                )
                .await
                .is_err()
        );
        assert!(
            controller
                .select_access(&live.handle(), "shared-operator", "missing-setup", "42")
                .await
                .is_err()
        );
        assert!(!controller.0.lock().await.native_claimed);
        let status = controller.status(&live.handle(), "shared-operator").await;
        assert!(
            status.authenticated_self_id.is_none()
                && status.candidate.is_none()
                && !status.chat_allowed
        );
        assert!(
            cfg.telegram_account_bound_peer("private")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn authenticated_owner_expiry_retires_exact_draft_without_browser_poll() {
        let (_dir, cfg) = fixture();
        let (mut draft, _tx) = draft(&cfg);
        let child = draft.cancel.child_token();
        let parent = draft.cancel.clone();
        draft.record = None;
        draft.authenticated =
            Some(super::super::enrollment::synthetic_authenticated_enrollment(11, child.clone()));
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.native_claimed = true;
            state.phase = "authenticated_unbound";
            state.draft = Some(draft);
        }
        let watch = controller
            .clone()
            .watch_authenticated_expiry("setup-fixture".into(), child.clone());
        let task = ::zeroclaw_spawn::spawn!(watch);
        child.cancel();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        let state = controller.0.lock().await;
        assert!(state.draft.is_none());
        assert!(state.native_claimed);
        assert_eq!(state.phase, "restart_required");
        assert!(parent.is_cancelled());
    }

    #[test]
    fn new_explicit_state_directory_is_canonical_before_pending_publication() {
        let (_dir, mut cfg) = fixture();
        let real = cfg.data_dir.join("real");
        let child = real.join("child");
        private_dir(&real, true).unwrap();
        private_dir(&child, true).unwrap();
        let alias = cfg.data_dir.join("link");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .state_directory = alias
            .join("child")
            .join("enrollment")
            .to_string_lossy()
            .into_owned();
        let mut direct = cfg.clone();
        direct
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .state_directory = alias.join("enrollment").to_string_lossy().into_owned();
        assert!(plan(&direct, "private", "agent").is_err());
        let original = plan(&cfg, "private", "agent").unwrap();
        assert_eq!(original.state, child.join("enrollment"));
        prepare_pending(
            &original,
            "shared-operator",
            1,
            "0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        let current = plan(&cfg, "private", "agent").unwrap();
        assert!(original.same_binding(&current));
    }

    #[tokio::test]
    async fn untrusted_native_artifact_reports_path_but_cannot_claim_native_lease() {
        let (_dir, cfg) = fixture();
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        let controller = WebAccountController::default();
        let preview = controller.preview(&cfg, "private").unwrap();
        let diagnostic = controller
            .native_library_status(&cfg, "private", "shared-operator")
            .unwrap();
        let diagnostic = serde_json::to_value(diagnostic).unwrap();
        assert_eq!(
            diagnostic["tdlib"]["path"].as_str(),
            plan(&cfg, "private", "agent").unwrap().library.to_str()
        );
        assert_eq!(diagnostic["tdlib"]["status"], "untrusted");
        assert!(diagnostic["tdlib"].get("sha256").is_none());
        assert_eq!(
            diagnostic["tgcalls"].is_null(),
            !cfg!(feature = "native-calls")
        );
        assert!(
            controller
                .native_library_status(&cfg, "private", "not-paired")
                .is_err()
        );
        controller
            .configure_credentials(
                &live.handle(),
                ConfigureCredentials {
                    alias: "private".into(),
                    operator: "shared-operator".into(),
                    api_id: 1,
                    api_hash: Zeroizing::new("0123456789abcdef0123456789abcdef".into()),
                    trusted_library_digest: preview.native_digest.clone(),
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(controller.begin_authentication(&live.handle(), AuthenticateEnrollment {
            alias: "private".into(), operator: "shared-operator".into(),
            trusted_library_digest: preview.native_digest, login_method: LoginMethod::Qr,
        }).await, Err(error) if error.is::<super::super::native_trust::NativeInstallationTrustRequired>())
        );
        assert!(!controller.0.lock().await.native_claimed);
        assert!(!cfg.channels.telegram_account["private"].enabled);
    }

    #[test]
    fn access_owner_uses_only_existing_explicit_enabled_account_route() {
        let (_dir, cfg) = fixture();
        assert_eq!(exact_owner(&cfg, "private", None).unwrap(), "agent");
        assert!(exact_owner(&cfg, "private", Some("other")).is_err());
        for routes in [
            vec![],
            vec!["telegram_account"],
            vec!["telegram_account:private"],
            vec!["telegram_account.other"],
            vec!["telegram_account.private", "telegram_account.private"],
            vec!["telegram_account.private", "telegram_account.other"],
        ] {
            let mut changed = cfg.clone();
            changed.agents.get_mut("agent").unwrap().channels =
                routes.into_iter().map(Into::into).collect();
            assert!(exact_owner(&changed, "private", None).is_err());
            assert!(auth_plan(&changed, "private").is_ok());
        }
        let mut changed = cfg.clone();
        changed.agents.get_mut("agent").unwrap().enabled = false;
        assert!(exact_owner(&changed, "private", None).is_err());
        changed.agents.get_mut("agent").unwrap().enabled = true;
        changed.agents.insert(
            "other".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.private".into()],
                ..Default::default()
            },
        );
        assert!(exact_owner(&changed, "private", None).is_err());
        changed.agents.get_mut("agent").unwrap().channels.clear();
        assert_eq!(exact_owner(&changed, "private", None).unwrap(), "other");
        assert!(exact_owner(&changed, "private", Some("agent")).is_err());
    }

    #[tokio::test]
    async fn fresh_login_preserves_exact_identity_across_route_commit_and_generation_reload() {
        use zeroclaw_kernel::live_config_authority::LiveConfigAuthority;
        for when in ["before", "gap", "after"] {
            let (_dir, mut cfg) = fixture();
            cfg.agents.get_mut("agent").unwrap().channels.clear();
            cfg.providers.models.ensure("anthropic", "default").unwrap();
            cfg.risk_profiles.entry("default".into()).or_default();
            cfg.runtime_profiles.entry("default".into()).or_default();
            let agent = cfg.agents.get_mut("agent").unwrap();
            agent.model_provider = "anthropic.default".into();
            agent.risk_profile = "default".into();
            agent.runtime_profile = "default".into();
            cfg.save().await.unwrap();
            let controller = WebAccountController::default();
            let authority = LiveConfigAuthority::new(cfg.clone());
            let live = authority.live_handle();
            let plan = auth_plan(&cfg, "private").unwrap();
            let hash = "0123456789abcdef0123456789abcdef";
            let pending = prepare_pending(&plan, "shared-operator", 1, hash).unwrap();
            let cancel = CancellationToken::new();
            let (_tx, prompts) = mpsc::channel(1);
            let setup_id = "fresh-login-fixture";
            controller
                .adopt_generation(live.clone(), authority.agent_lifecycle())
                .await
                .unwrap();
            {
                let mut state = controller.0.lock().await;
                state.native_claimed = true;
                state.phase = "connecting";
                state.draft = Some(Draft {
                    setup_id: setup_id.into(),
                    operator: "shared-operator".into(),
                    owner_identity: String::new(),
                    plan,
                    account_generation: pending.generation,
                    pending_self_id: None,
                    config_revision: Some(live.revision()),
                    api_id: 1,
                    api_hash: Zeroizing::new(hash.into()),
                    database_key: Zeroizing::new(pending.database_key.clone()),
                    cancel: cancel.clone(),
                    prompts,
                    pending: None,
                    qr: None,
                    authenticated: None,
                    candidate: None,
                    record: None,
                });
            }
            let old_watch = controller.clone().watch_draft(
                live.clone(),
                setup_id.into(),
                cancel.clone(),
                live.revision(),
            );
            let old_watch = ::zeroclaw_spawn::spawn!(old_watch);
            let vault = Vault::open(
                config_dir(&cfg).unwrap(),
                &cfg.data_dir.join("enrollment"),
                "private",
            )
            .unwrap();
            let authentication = || {
                Ok(
                    super::super::enrollment::synthetic_authenticated_enrollment(
                        11,
                        cancel.child_token(),
                    ),
                )
            };
            if when == "before" {
                controller
                    .complete_authentication(setup_id, authentication())
                    .await;
                assert_eq!(
                    vault.read_pending().unwrap().authenticated_self_id,
                    Some(11)
                );
                assert!(
                    controller
                        .select_access(&live, "shared-operator", setup_id, "42")
                        .await
                        .is_err()
                );
                assert!(
                    controller
                        .0
                        .lock()
                        .await
                        .draft
                        .as_ref()
                        .unwrap()
                        .authenticated
                        .is_some()
                );
            }

            // The gateway's channel-generation change uses the actual config
            // writer, persistence, serialized publication and admission close.
            let commit = authority.begin_config_commit().await.unwrap();
            let mut cfg = commit.current_config();
            cfg.set_prop_persistent("agents.agent.channels", r#"["telegram_account.private"]"#)
                .unwrap();
            cfg.save_dirty().await.unwrap();
            let revision = commit.next_revision().unwrap();
            commit.publish(revision, cfg.clone()).unwrap();
            drop(commit);
            authority.close_agent_lifecycle();
            authority.drain_agent_lifecycle().await;
            drop(authority);
            if when == "gap" {
                controller
                    .complete_authentication(setup_id, authentication())
                    .await;
                assert_eq!(vault.read_pending().unwrap().authenticated_self_id, None);
            }

            let replacement = LiveConfigAuthority::new(cfg.clone());
            let new_live = replacement.live_handle();
            controller
                .adopt_generation(new_live.clone(), replacement.agent_lifecycle())
                .await
                .unwrap();
            if when == "after" {
                assert_eq!(vault.read_pending().unwrap().authenticated_self_id, None);
                controller
                    .complete_authentication(setup_id, authentication())
                    .await;
            }
            // The old observer may notice closure late, after replacement.
            tokio::time::timeout(Duration::from_secs(2), old_watch)
                .await
                .unwrap()
                .unwrap();
            // A late request from the previous generation cannot reverse adoption.
            let stale = controller.status(&live, "shared-operator").await;
            assert_eq!(stale.phase, "unavailable");
            tokio::task::yield_now().await;
            let status = controller.status(&new_live, "shared-operator").await;
            assert_eq!(status.phase, "authenticated_unbound", "{when}");
            assert_eq!(status.authenticated_self_id, Some(11));
            assert!(!cancel.is_cancelled() && !status.chat_allowed && status.candidate.is_none());
            assert_eq!(
                vault.read_pending().unwrap().authenticated_self_id,
                Some(11)
            );
            assert!(!vault.record_exists().unwrap());
            assert!(
                cfg.telegram_account_bound_peer("private")
                    .unwrap()
                    .is_none()
            );
            assert!(!cfg.channels.telegram_account["private"].enabled);
            if when == "after" {
                let mut changed = vault.read_pending().unwrap();
                changed.database_key[0] ^= 1;
                vault.write_pending(&changed).unwrap();
                assert!(
                    controller
                        .select_access(&new_live, "shared-operator", setup_id, "42")
                        .await
                        .is_err()
                );
                assert!(controller.0.lock().await.draft.is_none());
                assert!(!vault.record_exists().unwrap());
            } else {
                controller
                    .select_access(&new_live, "shared-operator", setup_id, "42")
                    .await
                    .unwrap();
                assert_eq!(controller.0.lock().await.phase, "discovering_owner");
            }
            controller.retire_unfinished_authentication().await;
            assert!(cancel.is_cancelled());
            assert!(controller.0.lock().await.native_claimed);
        }
    }

    fn record(plan: &SetupPlan) -> VaultRecord {
        VaultRecord {
            scope: EnrollmentScope {
                alias: plan.preview.alias.clone(),
                agent: plan.agent.clone().unwrap(),
                operator: "shared-operator".into(),
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: plan.library.clone(),
                native_digest: plan.digest,
                state_directory: plan.state.clone(),
            },
            backend: VAULT_FORMAT.into(),
            api_hash: "0123456789abcdef0123456789abcdef".into(),
            database_key: vec![7; 32],
            chat_allowed: false,
            proactive_text_allowed: false,
            grant_nonce: None,
            voice_requested: false,
            voice_grant: None,
            summary_grant: None,
        }
    }

    fn draft(cfg: &Config) -> (Draft, mpsc::Sender<LoginPrompt>) {
        let plan = plan(cfg, "private", "agent").unwrap();
        private_dir(&plan.state, true).unwrap();
        // A persisted enrollment has the same private TDLib child as real setup.
        private_dir(&plan.state.join("tdlib"), true).unwrap();
        let (tx, prompts) = mpsc::channel(1);
        let record = record(&plan);
        (
            Draft {
                setup_id: "setup-fixture".into(),
                operator: "shared-operator".into(),
                owner_identity: "fixture_owner".into(),
                plan,
                config_revision: None,
                account_generation: 1,
                pending_self_id: None,
                api_id: 1,
                api_hash: Zeroizing::new("0123456789abcdef0123456789abcdef".into()),
                database_key: Zeroizing::new(vec![7; 32]),
                cancel: CancellationToken::new(),
                prompts,
                pending: None,
                qr: None,
                authenticated: None,
                candidate: None,
                record: Some(record),
            },
            tx,
        )
    }

    fn committed_config(cfg: &Config, scope: &EnrollmentScope) -> Config {
        let mut cfg = cfg.clone();
        let excluded_tools = cfg
            .channels
            .telegram_account
            .get(&scope.alias)
            .map_or_else(Vec::new, |profile| profile.excluded_tools.clone());
        let stream_mode = cfg
            .channels
            .telegram_account
            .get(&scope.alias)
            .map_or_else(Default::default, |profile| profile.stream_mode);
        let voice_provider = selected_voice(&cfg, &scope.alias).cloned();
        cfg.channels.telegram_account.insert(
            scope.alias.clone(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: scope.account_generation,
                self_id: scope.self_id,
                api_id: scope.api_id,
                native_library: scope.native_library.to_str().unwrap().into(),
                state_directory: scope.state_directory.to_str().unwrap().into(),
                voice_provider,
                excluded_tools,
                stream_mode,
                trusted_dm_users: Vec::new(),
                trusted_groups: Vec::new(),
                web_vault: Some(VAULT_FORMAT.into()),
            },
        );
        let route = format!("telegram_account.{}", scope.alias);
        let channels = &mut cfg.agents.get_mut(&scope.agent).unwrap().channels;
        if !channels.iter().any(|channel| channel.as_str() == route) {
            channels.push(route.into());
        }
        zeroclaw_channels::orchestrator::bind_verified_telegram_account_peer(
            &mut cfg,
            &scope.alias,
            scope.owner_id,
        )
        .unwrap();
        cfg
    }

    #[tokio::test]
    async fn one_use_prompt_and_cancel_are_exact_operator_and_setup_bound() {
        let (_dir, cfg) = fixture();
        let (draft, tx) = draft(&cfg);
        let cancel = draft.cancel.clone();
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.native_claimed = true;
            state.phase = "connecting";
            state.draft = Some(draft);
        }
        let (prompt, receiver) =
            super::super::authenticated_bootstrap::test_login_prompt(LoginPromptKind::Code);
        tx.send(prompt).await.unwrap();
        let own = controller
            .status(
                &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                "shared-operator",
            )
            .await;
        assert_eq!(own.prompt, Some("code"));
        let id = own.prompt_id.unwrap();
        let other = controller
            .status(
                &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                "other-operator",
            )
            .await;
        assert!(other.prompt_id.is_none() && other.candidate.is_none());
        assert!(
            controller
                .answer(
                    &cfg,
                    "other-operator",
                    "setup-fixture",
                    &id,
                    Zeroizing::new("test".into())
                )
                .await
                .is_err()
        );
        assert!(
            controller
                .answer(
                    &cfg,
                    "shared-operator",
                    "wrong",
                    &id,
                    Zeroizing::new("test".into())
                )
                .await
                .is_err()
        );
        controller
            .answer(
                &cfg,
                "shared-operator",
                "setup-fixture",
                &id,
                Zeroizing::new("test".into()),
            )
            .await
            .unwrap();
        assert_eq!(receiver.try_recv().unwrap().as_str(), "test");
        assert!(
            controller
                .answer(
                    &cfg,
                    "shared-operator",
                    "setup-fixture",
                    &id,
                    Zeroizing::new("test".into())
                )
                .await
                .is_err()
        );
        assert!(controller.cancel("shared-operator", "wrong").await.is_err());
        controller
            .cancel("shared-operator", "setup-fixture")
            .await
            .unwrap();
        assert!(cancel.is_cancelled());
        assert_eq!(
            controller
                .status(
                    &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                    "shared-operator"
                )
                .await
                .phase,
            "restart_required"
        );
        assert!(
            controller
                .cancel("shared-operator", "setup-fixture")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn published_scope_changes_cancel_pending_qr_without_status_poll() {
        for change in [0, 2] {
            let (_dir, cfg) = fixture();
            let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
            let (mut draft, _tx) = draft(&cfg);
            let cancel = draft.cancel.clone();
            let (_qr_tx, qr) = watch::channel(Some(vec!["010".to_string()]));
            draft.qr = Some(qr);
            draft.config_revision = Some(live.published_revision());
            let controller = WebAccountController::default();
            {
                let mut state = controller.0.lock().await;
                state.native_claimed = true;
                state.phase = "connecting";
                state.draft = Some(draft);
            }
            let watch = controller.clone().watch_draft(
                live.handle(),
                "setup-fixture".into(),
                cancel.clone(),
                live.published_revision(),
            );
            let watcher = ::zeroclaw_spawn::spawn!(watch);
            let own = controller.status(&live.handle(), "shared-operator").await;
            assert!(own.qr_matrix.is_some());
            let mut changed = cfg;
            if change == 2 {
                changed.agents.get_mut("agent").unwrap().channels.clear();
                changed.agents.insert(
                    "other".into(),
                    AliasedAgentConfig {
                        channels: vec!["telegram_account.private".into()],
                        ..Default::default()
                    },
                );
            } else {
                changed.agents.get_mut("agent").unwrap().enabled = false;
            }
            live.publish(live.next_revision().unwrap(), changed)
                .unwrap();
            // No status/answer/confirm call drives cancellation.
            tokio::time::timeout(Duration::from_secs(2), cancel.cancelled())
                .await
                .unwrap();
            watcher.await.unwrap();
            let status = controller.status(&live.handle(), "shared-operator").await;
            assert_eq!(status.phase, "restart_required");
            assert!(
                status.qr_matrix.is_none() && status.prompt.is_none() && status.candidate.is_none()
            );
        }
    }

    #[tokio::test]
    async fn generation_close_retires_unconfirmed_draft_but_preserves_confirmed_handoff() {
        for confirmed in [false, true] {
            let (_dir, cfg) = fixture();
            let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
            let (mut draft, _tx) = draft(&cfg);
            let cancel = draft.cancel.clone();
            let scope = draft.record.as_ref().unwrap().scope.clone();
            draft.config_revision = Some(live.published_revision());
            if confirmed {
                draft.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
                    scope.enrollment(),
                ));
            }
            let controller = WebAccountController::default();
            {
                let mut state = controller.0.lock().await;
                state.native_claimed = true;
                state.phase = if confirmed {
                    "confirm_owner"
                } else {
                    "connecting"
                };
                state.draft = Some(draft);
            }
            let watch = controller.clone().watch_draft(
                live.handle(),
                "setup-fixture".into(),
                cancel.clone(),
                live.published_revision(),
            );
            let watcher = ::zeroclaw_spawn::spawn!(watch);
            let committed = if confirmed {
                controller
                    .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                    .await
                    .unwrap();
                let vault = Vault::open(
                    config_dir(&cfg).unwrap(),
                    &scope.state_directory,
                    &scope.alias,
                )
                .unwrap();
                let record = vault.read().unwrap();
                assert_eq!(record.scope, scope);
                assert!(!vault.remembered(&record));
                assert!(record.voice_grant.is_none());
                let config = committed_config(&cfg, &scope);
                live.publish(live.next_revision().unwrap(), config.clone())
                    .unwrap();
                Some(config)
            } else {
                None
            };
            drop(live);
            tokio::time::timeout(Duration::from_secs(2), watcher)
                .await
                .unwrap()
                .unwrap();
            if let Some(committed) = committed {
                assert!(!cancel.is_cancelled());
                assert!(controller.has_claim_candidate(&committed).await);
            } else {
                assert!(cancel.is_cancelled());
            }
        }
    }

    #[tokio::test]
    async fn pending_credentials_cannot_resume_under_changed_operator_or_library() {
        let (_dir, cfg) = fixture();
        let plan = plan(&cfg, "private", "agent").unwrap();
        private_dir(&plan.state, true).unwrap();
        let vault = Vault::open(config_dir(&cfg).unwrap(), &plan.state, "private").unwrap();
        let mut pending = PendingCredentials {
            alias: "private".into(),
            operator: "other-operator".into(),
            api_id: 1,
            generation: 1,
            library_digest: plan.digest,
            authenticated_self_id: None,
            native_library: plan.library.clone(),
            api_hash: "0123456789abcdef0123456789abcdef".into(),
            database_key: vec![7; 32],
        };
        vault.write_pending(&pending).unwrap();
        let form = || AuthenticateEnrollment {
            alias: "private".into(),
            operator: "shared-operator".into(),
            trusted_library_digest: plan.preview.native_digest.clone(),
            login_method: LoginMethod::Qr,
        };
        let controller = WebAccountController::default();
        assert!(
            controller
                .begin_authentication(
                    &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                    form()
                )
                .await
                .is_err()
        );
        assert!(!controller.0.lock().await.native_claimed);
        pending.operator = "shared-operator".into();
        pending.library_digest = [0xff; 32];
        vault.write_pending(&pending).unwrap();
        assert!(
            controller
                .begin_authentication(
                    &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                    form()
                )
                .await
                .is_err()
        );
        assert!(!controller.0.lock().await.native_claimed);
        pending.library_digest = [9; 32];
        vault.write_pending(&pending).unwrap();
        assert!(
            controller
                .begin_authentication(
                    &zeroclaw_config::live::LiveConfig::new(cfg.clone()).handle(),
                    form(),
                )
                .await
                .is_err()
        );
        assert!(!controller.0.lock().await.native_claimed);
        // Never call begin with the correct pending scope: that would reach
        // the native loading boundary, which this offline fixture cannot prove.
    }

    #[tokio::test]
    async fn saved_repair_keeps_exact_identity_and_rejects_other_credentials_after_voice_change() {
        use zeroclaw_config::providers::GptLiveSubscriptionSpeechProviderConfig;
        for old_selection in [
            None,
            Some(SpeechToSpeechProviderRef::new("gpt_live_subscription.old")),
        ] {
            let (_dir, mut initial) = fixture();
            for alias in ["old", "new"] {
                initial
                    .providers
                    .speech_to_speech
                    .gpt_live_subscription
                    .insert(
                        alias.into(),
                        GptLiveSubscriptionSpeechProviderConfig {
                            auth_profile: Some(format!("openai-codex:{alias}")),
                            voice: Some(zeroclaw_config::providers::GptLiveSubscriptionVoice::Sol),
                            ..Default::default()
                        },
                    );
            }
            initial
                .channels
                .telegram_account
                .get_mut("private")
                .unwrap()
                .voice_provider = old_selection.clone();
            let (mut previous, _tx) = draft(&initial);
            let mut old = previous.record.take().unwrap();
            let vault = Vault::open(
                config_dir(&initial).unwrap(),
                &old.scope.state_directory,
                &old.scope.alias,
            )
            .unwrap();
            vault.remember(&mut old, false).unwrap();
            if let Some(provider) = old_selection.clone() {
                vault
                    .remember_voice(
                        &mut old,
                        &provider,
                        VoiceGrant {
                            provider: Some(provider.clone()),
                            profile: "openai-codex:old".into(),
                            credential_kind: None,
                            config_digest: [1; 32],
                            account_binding: Some([2; 32]),
                            nonce: String::new(),
                        },
                    )
                    .unwrap();
            }
            let mut current = committed_config(&initial, &old.scope);
            let selected = SpeechToSpeechProviderRef::new("gpt_live_subscription.new");
            current
                .channels
                .telegram_account
                .get_mut("private")
                .unwrap()
                .voice_provider = Some(selected.clone());
            // Selecting another voice provider does not change the protected
            // saved identity or the text authorization.
            assert!(old.scope.validate_config(&current).is_ok());
            let setup = plan(&current, "private", "agent").unwrap();
            let mut reassign = current.clone();
            reassign.agents.get_mut("agent").unwrap().channels.clear();
            reassign.agents.insert(
                "other".into(),
                AliasedAgentConfig {
                    channels: vec!["telegram_account.private".into()],
                    ..Default::default()
                },
            );
            assert!(plan(&reassign, "private", "other").is_err());
            assert!(vault.remembered(&vault.read().unwrap()));
            // Rebinding a provider is not permission to transfer the owner or operator.
            assert!(saved_repair_record(&setup, "other-operator", old.scope.enrollment()).is_err());
            assert!(vault.remembered(&vault.read().unwrap()));
            let mut wrong = old.scope.enrollment();
            wrong.owner_id += 1;
            assert!(saved_repair_record(&setup, "shared-operator", wrong).is_err());
            assert!(vault.remembered(&vault.read().unwrap()));
            let saved =
                saved_repair_record(&setup, "shared-operator", old.scope.enrollment()).unwrap();
            assert_eq!(saved.scope, old.scope);
            let retired = vault.read().unwrap();
            assert_eq!(retired.scope, old.scope);
            assert!(!vault.remembered(&retired));
            assert!(vault.remembered_voice(&retired).is_none());

            // The actual discovery path creates an ungranted record from the
            // verified enrollment and the exact selected setup plan.
            let (mut discovered, _tx) = draft(&current);
            let new_scope = discovered.record.as_ref().unwrap().scope.clone();
            discovered.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
                new_scope.enrollment(),
            ));
            let controller = WebAccountController::default();
            {
                let mut state = controller.0.lock().await;
                state.phase = "confirm_owner";
                state.native_claimed = true;
                // An unrelated key is not permitted through this dedicated repair.
                discovered.record.as_mut().unwrap().database_key[0] ^= 1;
                state.draft = Some(discovered);
            }
            assert!(
                controller
                    .confirm(&current, "shared-operator", "setup-fixture", false, |_| Ok(
                        ()
                    ))
                    .await
                    .is_err()
            );
            assert_eq!(vault.read().unwrap().scope, old.scope);
            {
                let mut state = controller.0.lock().await;
                state
                    .draft
                    .as_mut()
                    .unwrap()
                    .record
                    .as_mut()
                    .unwrap()
                    .database_key[0] ^= 1;
            }
            let allow_chat = false;
            let confirmed = controller
                .confirm(
                    &current,
                    "shared-operator",
                    "setup-fixture",
                    allow_chat,
                    |_| Ok(()),
                )
                .await
                .unwrap();
            assert_eq!(confirmed, old.scope);
            let persisted = vault.read().unwrap();
            assert_eq!(persisted.scope, confirmed);
            assert_eq!(persisted.api_hash, old.api_hash);
            assert_eq!(persisted.database_key, old.database_key);
            assert_eq!(vault.remembered(&persisted), allow_chat);
            assert!(persisted.voice_grant.is_none());
            assert!(vault.remembered_voice(&persisted).is_none());
        }
    }

    #[tokio::test]
    async fn saved_account_rebinding_requires_chat_consent_after_verification() {
        let (_dir, cfg) = fixture();
        let (mut initial, _tx) = draft(&cfg);
        let record = initial.record.as_mut().unwrap();
        let scope = record.scope.clone();
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        vault.remember(record, false).unwrap();
        let mut revoked = committed_config(&cfg, &scope);
        revoked.peer_groups.clear();
        let (mut repair, _tx) = draft(&revoked);
        repair.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
            scope.enrollment(),
        ));
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.native_claimed = true;
            state.phase = "confirm_owner";
            state.draft = Some(repair);
        }
        let live = zeroclaw_config::live::LiveConfig::new(revoked.clone());
        assert!(
            controller
                .status(&live.handle(), "shared-operator")
                .await
                .chat_consent_after_binding
        );
        assert!(
            controller
                .confirm(&revoked, "shared-operator", "setup-fixture", true, |_| Ok(
                    ()
                ))
                .await
                .is_err()
        );
        controller
            .confirm(&revoked, "shared-operator", "setup-fixture", false, |_| {
                Ok(())
            })
            .await
            .unwrap();
        assert!(!vault.remembered(&vault.read().unwrap()));
        let restored = committed_config(&revoked, &scope);
        let restored_live = zeroclaw_config::live::LiveConfig::new(restored.clone());
        let _managed = controller
            .claim(&restored, restored_live.handle(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert!(
            controller
                .set_chat(&restored, "shared-operator", true)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn disabled_bound_status_ignores_old_unassigned_enrollment_after_restart() {
        let (_dir, cfg) = fixture();
        let (draft, _tx) = draft(&cfg);
        let record = draft.record.unwrap();
        let current = Vault::open(
            config_dir(&cfg).unwrap(),
            &record.scope.state_directory,
            "private",
        )
        .unwrap();
        current.write(&record).unwrap();
        let mut config = committed_config(&cfg, &record.scope);
        config
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .enabled = false;
        let mut old = current.read().unwrap();
        old.scope.alias = "old".into();
        old.scope.account_generation = 2;
        old.scope.self_id = 12;
        old.scope.state_directory =
            private_dir(&config_dir(&cfg).unwrap().join("old-enrollment"), true).unwrap();
        private_dir(&old.scope.state_directory.join("tdlib"), true).unwrap();
        let old_vault =
            Vault::open(config_dir(&cfg).unwrap(), &old.scope.state_directory, "old").unwrap();
        old_vault.write(&old).unwrap();
        let mut old_profile = config.channels.telegram_account["private"].clone();
        old_profile.account_generation = old.scope.account_generation;
        old_profile.self_id = old.scope.self_id;
        old_profile.state_directory = old.scope.state_directory.to_string_lossy().into_owned();
        config
            .channels
            .telegram_account
            .insert("old".into(), old_profile);
        config.force_save().await.unwrap();
        let live = zeroclaw_config::live::LiveConfig::new(config);
        let controller = WebAccountController::default();
        let status = controller.status(&live.handle(), "shared-operator").await;
        assert_eq!(status.phase, "bound_disabled");
        assert_eq!(status.alias.as_deref(), Some("private"));
        assert!(!status.chat_allowed);
        let other = controller.status(&live.handle(), "other-operator").await;
        assert!(other.candidate.is_none());
    }

    #[tokio::test]
    async fn verified_owner_stays_disabled_through_publication_until_explicit_enable() {
        let (_dir, cfg) = fixture();
        let (mut draft, _tx) = draft(&cfg);
        let scope = draft.record.as_ref().unwrap().scope.clone();
        draft.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
            scope.enrollment(),
        ));
        let controller = WebAccountController::default();
        let first = zeroclaw_kernel::live_config_authority::LiveConfigAuthority::new(cfg.clone());
        controller
            .adopt_generation(first.live_handle(), first.agent_lifecycle())
            .await
            .unwrap();
        {
            let mut state = controller.0.lock().await;
            state.phase = "confirm_owner";
            state.native_claimed = true;
            draft.config_revision = Some(first.published_revision());
            state.draft = Some(draft);
        }
        assert!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", true, |_| Ok(()))
                .await
                .is_err()
        );
        assert_eq!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .unwrap(),
            scope
        );
        let mut disabled = committed_config(&cfg, &scope);
        disabled
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .enabled = false;
        let commit = first.begin_config_commit().await.unwrap();
        let revision = commit.next_revision().unwrap();
        disabled.force_save().await.unwrap();
        commit.publish(revision, disabled.clone()).unwrap();
        drop(commit);
        first.close_agent_lifecycle();
        let second =
            zeroclaw_kernel::live_config_authority::LiveConfigAuthority::new(disabled.clone());
        controller
            .adopt_generation(second.live_handle(), second.agent_lifecycle())
            .await
            .unwrap();
        let status = controller
            .status(&second.live_handle(), "shared-operator")
            .await;
        assert_eq!(status.phase, "bound_disabled");
        assert!(status.candidate.is_some());
        assert!(!status.chat_allowed);
        assert!(!controller.has_claim_candidate(&disabled).await);
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        let mut enabled = disabled;
        enabled
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .enabled = true;
        let commit = second.begin_config_commit().await.unwrap();
        let revision = commit.next_revision().unwrap();
        enabled.force_save().await.unwrap();
        commit.publish(revision, enabled.clone()).unwrap();
        drop(commit);
        second.close_agent_lifecycle();
        let third =
            zeroclaw_kernel::live_config_authority::LiveConfigAuthority::new(enabled.clone());
        controller
            .adopt_generation(third.live_handle(), third.agent_lifecycle())
            .await
            .unwrap();
        assert!(controller.has_claim_candidate(&enabled).await);
        let managed = controller
            .claim(&enabled, third.live_handle(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(
            controller
                .claim(&enabled, third.live_handle(), CancellationToken::new())
                .await
                .unwrap()
                .is_none()
        );
        drop(managed);
    }

    #[tokio::test]
    async fn confirm_has_no_replay_and_claim_uses_exact_persisted_scope() {
        use zeroclaw_api::channel::Channel;
        let (_dir, mut cfg) = fixture();
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .stream_mode = zeroclaw_config::schema::StreamMode::Partial;
        let (mut draft, _tx) = draft(&cfg);
        let scope = draft.record.as_ref().unwrap().scope.clone();
        draft.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
            scope.enrollment(),
        ));
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.native_claimed = true;
            state.phase = "confirm_owner";
            state.draft = Some(draft);
        }
        assert!(
            controller
                .confirm(&cfg, "other-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .is_err()
        );
        assert!(
            controller
                .confirm(&cfg, "shared-operator", "wrong", false, |_| Ok(()))
                .await
                .is_err()
        );
        assert!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| {
                    anyhow::bail!("fixture config authorization denied")
                })
                .await
                .is_err()
        );
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        assert!(!vault.record_exists().unwrap());
        assert_eq!(
            controller
                .confirm_with_proactive(
                    &cfg,
                    "shared-operator",
                    "setup-fixture",
                    false,
                    false,
                    |_| Ok(())
                )
                .await
                .unwrap(),
            scope
        );
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        let persisted = vault.read().unwrap();
        assert_eq!(persisted.scope, scope);
        assert!(!persisted.proactive_text_allowed);
        assert!(persisted.voice_grant.is_none());
        assert!(!vault.remembered(&persisted));
        assert!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .is_err()
        );
        assert!(
            controller
                .cancel("shared-operator", "setup-fixture")
                .await
                .is_err()
        );
        controller
            .confirmation_failed("shared-operator", "wrong")
            .await;
        assert!(!vault.remembered(&vault.read().unwrap()));
        controller
            .confirmation_failed("shared-operator", "setup-fixture")
            .await;
        assert!(!vault.remembered(&vault.read().unwrap()));
        let original = vault.read().unwrap();
        let mut changed = vault.read().unwrap();
        changed.database_key[0] ^= 1;
        vault.write(&changed).unwrap();
        assert!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .is_err()
        );
        assert_eq!(vault.read().unwrap().database_key, changed.database_key);
        vault.write(&original).unwrap();
        assert_eq!(
            controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .unwrap(),
            scope
        );
        let committed = committed_config(&cfg, &scope);
        assert_eq!(
            committed.channels.telegram_account["private"].stream_mode,
            zeroclaw_config::schema::StreamMode::Partial
        );
        let mut wrong = committed.clone();
        wrong
            .peer_groups
            .get_mut("telegram_account_private")
            .unwrap()
            .external_peers = vec!["43".into()];
        assert!(
            controller
                .claim(
                    &wrong,
                    zeroclaw_config::live::LiveConfig::new(wrong.clone()).handle(),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert!(!controller.has_claim_candidate(&wrong).await);
        assert!(!vault.remembered(&vault.read().unwrap()));
        let mut changed = committed.clone();
        changed
            .channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .self_id = 99;
        assert!(!controller.has_claim_candidate(&changed).await);
        assert!(
            controller
                .claim(
                    &changed,
                    zeroclaw_config::live::LiveConfig::new(changed.clone()).handle(),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert!(controller.has_claim_candidate(&committed).await);
        let live = zeroclaw_config::live::LiveConfig::new(committed.clone());
        let managed = controller
            .claim(&committed, live.handle(), CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert!(managed.host.test_channel().supports_draft_updates());
        assert!(!controller.has_claim_candidate(&committed).await);
        assert!(
            controller
                .claim(&committed, live.handle(), CancellationToken::new())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            controller
                .status(&live.handle(), "other-operator")
                .await
                .candidate
                .is_none()
        );
        drop(managed);
    }

    #[tokio::test]
    async fn interrupted_first_publication_preserves_exact_scope_and_requires_new_consent() {
        let (_dir, cfg) = fixture();
        let (mut first, _tx) = draft(&cfg);
        let enrollment = first.record.as_ref().unwrap().scope.enrollment();
        first.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
            enrollment,
        ));
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.phase = "confirm_owner";
            state.native_claimed = true;
            state.draft = Some(first);
        }
        let scope = controller
            .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
            .await
            .unwrap();
        // Config was never published. Reopen the controller after dropping
        // the old candidate and freshly verify the same enrolled identity.
        drop(controller);
        let (mut resumed, _tx) = draft(&cfg);
        resumed.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(
            enrollment,
        ));
        let resumed_controller = WebAccountController::default();
        {
            let mut state = resumed_controller.0.lock().await;
            state.phase = "confirm_owner";
            state.native_claimed = true;
            state.draft = Some(resumed);
        }
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        let unchanged = vault.read().unwrap();
        assert_eq!(unchanged.scope, scope);
        assert!(!vault.remembered(&unchanged));
        assert_eq!(
            resumed_controller
                .confirm(&cfg, "shared-operator", "setup-fixture", false, |_| Ok(()))
                .await
                .unwrap(),
            scope
        );
        let confirmed = vault.read().unwrap();
        assert_eq!(confirmed.scope, scope);
        assert!(!vault.remembered(&confirmed));
        assert!(confirmed.voice_grant.is_none());
        assert!(
            resumed_controller
                .has_claim_candidate(&committed_config(&cfg, &scope))
                .await
        );
    }

    #[tokio::test]
    async fn restore_checks_fresh_vault_and_revoke_on_chat_scope_change_without_voice() {
        let (_dir, cfg) = fixture();
        let (mut draft, _tx) = draft(&cfg);
        let mut record = draft.record.take().unwrap();
        record.scope.account_generation = 9_007_199_254_740_993;
        let scope = record.scope.clone();
        let vault = Vault::open(
            config_dir(&cfg).unwrap(),
            &scope.state_directory,
            &scope.alias,
        )
        .unwrap();
        vault.remember(&mut record, true).unwrap();
        let cfg = committed_config(&cfg, &scope);
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        let host = NativeAccountHost::open(
            scope.alias.clone(),
            scope.agent.clone(),
            scope.enrollment(),
            scope.state_directory.join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let channel = host.test_channel();
        channel
            .bind_owner_route(scope.agent.clone(), "history".into())
            .await
            .unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let epoch = channel
            .verify_native_identity(
                ticket,
                zeroclaw_channels::telegram_account::VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.phase = "verifying";
            state.active = Some(Active {
                scope: scope.clone(),
                config_dir: config_dir(&cfg).unwrap().to_owned(),
                control: host.control(),
                generation: CancellationToken::new(),
                chat_allowed: false,
                voice_allowed: false,
                installed_voice_grant: None,
                failed_voice_factory_nonce: None,
                voice_presentation: None,
                #[cfg(feature = "native-calls")]
                summary_presentation: None,
                #[cfg(feature = "native-calls")]
                installed_summary: None,
                voice_offer: None,
                proactive_text_allowed: false,
                chat_grant_nonce: None,
                operator_revision: None,
                voice_verified_revision: watch::channel(None).0,
                login_id: "fixture".into(),
                prompts: None,
                pending: None,
                qr: None,
            });
        }
        controller.restore_consent(&live.handle()).await.unwrap();
        let status = controller.status(&live.handle(), "shared-operator").await;
        assert!(status.chat_allowed);
        assert_eq!(
            serde_json::to_value(&status).unwrap()["candidate"]["account_generation"],
            "9007199254740993",
        );
        assert!(
            controller
                .status(&live.handle(), "shared-operator")
                .await
                .proactive_text_allowed
        );
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        assert!(vault.read().unwrap().proactive_text_allowed);
        assert!(controller.operator_current(&live.handle()).await);
        // A durable bit change is not a new live grant. The monitor revokes
        // the old authority and never promotes or restores the changed bit.
        vault.remember(&mut record, false).unwrap();
        assert!(controller.operator_current(&live.handle()).await);
        assert!(
            !controller
                .status(&live.handle(), "shared-operator")
                .await
                .chat_allowed
        );
        controller
            .set_chat_with_proactive(&cfg, "shared-operator", true, true)
            .await
            .unwrap();
        controller
            .set_chat(&cfg, "shared-operator", true)
            .await
            .unwrap();
        assert!(!vault.read().unwrap().proactive_text_allowed);
        assert!(
            !controller
                .status(&live.handle(), "shared-operator")
                .await
                .proactive_text_allowed
        );
        controller
            .set_chat_with_proactive(&cfg, "shared-operator", true, true)
            .await
            .unwrap();
        vault.revoke_record(&scope).unwrap();
        assert!(!vault.read().unwrap().proactive_text_allowed);
        assert!(controller.operator_current(&live.handle()).await);
        assert!(
            !controller
                .status(&live.handle(), "shared-operator")
                .await
                .chat_allowed
        );
        controller
            .set_chat_with_proactive(&cfg, "shared-operator", true, true)
            .await
            .unwrap();
        let mut changed = cfg.clone();
        changed
            .peer_groups
            .get_mut("telegram_account_private")
            .unwrap()
            .ignore = vec!["42".into()];
        live.publish(live.next_revision().unwrap(), changed)
            .unwrap();
        assert!(!controller.operator_current(&live.handle()).await);
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert!(!vault.read().unwrap().proactive_text_allowed);
        assert!(!host.control().identity_available().await);
        drop(host);
        channel.close().await.unwrap();
    }
}
