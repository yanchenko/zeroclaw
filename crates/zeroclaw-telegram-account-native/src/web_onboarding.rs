//! The local web onboarding controller, shared by the daemon's gateway and
//! channel supervisor. Neither HTTP handlers nor agent tools own Native.
use super::{
    DiscoveredEnrollment, EnrollmentScope, ExistingSessionParameters, LoginPrompt, LoginPromptKind,
    NativeAccountHost, NativeHostControl, ShutdownStatus,
    authenticated_bootstrap::{QrDisplay, QrMatrix},
    discover_local_enrollment,
    web_vault::{
        PendingCredentials, VAULT_FORMAT, Vault, VaultRecord, clear_grant_marker, digest_library,
        new_database_key, private_dir,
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
use zeroclaw_channels::{
    orchestrator::NativeAccountRegistration, telegram_account::AccountEnrollment,
};
use zeroclaw_config::schema::{Config, TelegramAccountConfig};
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
fn valid_voice_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 64
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn config_dir(config: &Config) -> Result<&Path> {
    config
        .config_path
        .parent()
        .ok_or_else(|| anyhow::Error::msg("Telegram config directory absent"))
}
fn exact_owner(config: &Config, alias: &str, agent: &str, may_add: bool) -> Result<()> {
    ensure!(
        zeroclaw_config::helpers::validate_alias_key(alias).is_ok()
            && config.agents.get(agent).is_some_and(|agent| agent.enabled),
        "Telegram setup alias or enabled agent invalid"
    );
    let key = format!("telegram_account.{alias}");
    let mut count = 0;
    for (owner, profile) in config.agents.iter().filter(|(_, profile)| profile.enabled) {
        for route in &profile.channels {
            let route = route.as_str();
            if route == "telegram_account"
                || route.starts_with("telegram_account.")
                || route.starts_with("telegram_account:")
            {
                ensure!(
                    route == key && owner == agent,
                    "Telegram setup owner collision"
                );
                count += 1;
            }
        }
    }
    ensure!(
        count == 1 || (may_add && count == 0),
        "Telegram setup owner absent or ambiguous"
    );
    Ok(())
}
fn enrollment(profile: &TelegramAccountConfig) -> AccountEnrollment {
    AccountEnrollment {
        account_generation: profile.account_generation,
        self_id: profile.self_id,
        owner_id: profile.owner_id,
        owner_chat_id: profile.owner_chat_id,
    }
}
fn operator_still_allowed(config: &Config, operator: &str) -> bool {
    if !config.gateway.require_pairing {
        return false;
    }
    if operator == "shared-operator" {
        return !zeroclaw_config::pairing::PairingGuard::from_gateway_config(&config.gateway)
            .persisted_tokens()
            .paired_tokens
            .is_empty();
    }
    config.users.iter().any(|(name, user)| {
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
fn scope_matches(config: &Config, scope: &EnrollmentScope) -> Result<()> {
    exact_owner(config, &scope.alias, &scope.agent, false)?;
    let profile = config
        .channels
        .telegram_account
        .get(&scope.alias)
        .ok_or_else(|| anyhow::Error::msg("Telegram managed profile absent"))?;
    ensure!(
        profile.enabled
            && profile.web_vault.as_deref() == Some(VAULT_FORMAT)
            && enrollment(profile) == scope.enrollment()
            && profile.api_id == scope.api_id
            && Path::new(&profile.state_directory).canonicalize()? == scope.state_directory
            && Path::new(&profile.native_library).canonicalize()? == scope.native_library,
        "Telegram protected enrollment no longer matches configuration"
    );
    ensure!(
        profile.voice_channel == scope.voice_channel
            && operator_still_allowed(config, &scope.operator),
        "Telegram voice association or local operator changed"
    );
    ensure!(
        digest_library(&scope.native_library)? == scope.native_digest,
        "Telegram native library trust changed"
    );
    Ok(())
}

#[derive(Clone, Serialize)]
pub struct SetupPreview {
    pub alias: String,
    pub agent: String,
    pub native_library: String,
    pub native_digest: String,
    pub existing: bool,
    pub resumable: bool,
    pub saved_credentials: bool,
    pub existing_api_id: Option<i32>,
}
struct SetupPlan {
    preview: SetupPreview,
    library: PathBuf,
    digest: [u8; 32],
    existing: Option<AccountEnrollment>,
    existing_enabled: Option<bool>,
    existing_vault: Option<String>,
    state: PathBuf,
    voice_channel: Option<String>,
    config_dir: PathBuf,
}
fn plan(config: &Config, alias: &str, agent: &str) -> Result<SetupPlan> {
    exact_owner(config, alias, agent, true)?;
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
    if let Some(profile) = profile {
        if let Some(voice) = &profile.voice_channel {
            ensure!(
                voice
                    .strip_prefix("speech_to_speech.")
                    .is_some_and(valid_voice_alias),
                "Telegram existing voice association invalid"
            );
        }
    }
    // Native code paths are not accepted from an HTTP request. Reuse an
    // explicitly configured local profile or the installed trusted location.
    let library = match profile {
        Some(profile) => PathBuf::from(&profile.native_library),
        None => config
            .install_root_dir()
            .join("lib")
            .join(if cfg!(target_os = "macos") {
                "libtdjson.dylib"
            } else {
                "libtdjson.so"
            }),
    }
    .canonicalize()?;
    let digest = digest_library(&library)?;
    let state = match profile {
        Some(profile) => private_dir(Path::new(&profile.state_directory), false)?,
        None => config
            .data_dir
            .canonicalize()?
            .join("telegram-accounts")
            .join(alias),
    };
    let saved_credentials = if profile.is_some() {
        Vault::open(config_dir(config)?, &state, alias)?.record_exists()?
    } else {
        false
    };
    if let Some(profile) = profile {
        ensure!(
            profile.web_vault.is_none()
                || (profile.web_vault.as_deref() == Some(VAULT_FORMAT) && saved_credentials),
            "Telegram managed credential record unavailable"
        );
    }
    Ok(SetupPlan {
        preview: SetupPreview {
            alias: alias.into(),
            agent: agent.into(),
            native_library: library.to_string_lossy().into_owned(),
            native_digest: hex_digest(&digest),
            existing: profile.is_some(),
            resumable: profile.is_none() && state.exists(),
            saved_credentials,
            existing_api_id: profile.map(|p| p.api_id),
        },
        library,
        digest,
        existing: profile.map(enrollment),
        existing_enabled: profile.map(|p| p.enabled),
        existing_vault: profile.and_then(|p| p.web_vault.clone()),
        state,
        voice_channel: profile.and_then(|p| p.voice_channel.clone()),
        config_dir: config_dir(config)?.canonicalize()?,
    })
}

/// Transient write-only form data. No Debug/Serialize implementation.
pub struct BeginEnrollment {
    pub alias: String,
    pub agent: String,
    pub operator: String,
    pub owner_username: String,
    pub api_id: i32,
    pub api_hash: Zeroizing<String>,
    pub existing_database_key: Option<Zeroizing<String>>,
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
    pub setup_id: Option<String>,
    pub prompt: Option<&'static str>,
    pub prompt_id: Option<String>,
    pub qr_matrix: Option<QrMatrix>,
    pub candidate: Option<EnrollmentScope>,
    pub verified_username: Option<String>,
    pub chat_allowed: bool,
}
struct Draft {
    setup_id: String,
    operator: String,
    owner_username: String,
    plan: SetupPlan,
    api_id: i32,
    api_hash: Zeroizing<String>,
    database_key: Zeroizing<Vec<u8>>,
    cancel: CancellationToken,
    prompts: mpsc::Receiver<LoginPrompt>,
    pending: Option<(String, LoginPrompt)>,
    qr: Option<watch::Receiver<Option<QrMatrix>>>,
    candidate: Option<DiscoveredEnrollment>,
    record: Option<VaultRecord>,
}
struct Active {
    control: NativeHostControl,
    scope: EnrollmentScope,
    config_dir: PathBuf,
    chat_allowed: bool,
    operator_revision: Option<zeroclaw_config::live::ConfigRevision>,
    login_id: String,
    prompts: Option<mpsc::Receiver<LoginPrompt>>,
    pending: Option<(String, LoginPrompt)>,
    qr: Option<watch::Receiver<Option<QrMatrix>>>,
}
struct State {
    phase: &'static str,
    native_claimed: bool,
    draft: Option<Draft>,
    active: Option<Active>,
}

/// One process-lifetime control over the exclusive TDLib owner. Shared
/// across in-process daemon reloads, never across different config roots.
#[derive(Clone)]
pub struct WebAccountController(Arc<Mutex<State>>);
impl Default for WebAccountController {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            phase: "idle",
            native_claimed: false,
            draft: None,
            active: None,
        })))
    }
}
impl WebAccountController {
    pub fn preview(&self, config: &Config, alias: &str, agent: &str) -> Result<SetupPreview> {
        Ok(plan(config, alias, agent)?.preview)
    }
    pub async fn status(&self, operator: &str) -> SetupStatus {
        let mut state = self.0.lock().await;
        if state.phase == "confirm_owner"
            && state.draft.as_ref().is_some_and(|draft| {
                draft
                    .candidate
                    .as_ref()
                    .is_some_and(|candidate| !candidate.is_current())
            })
        {
            state.draft = None;
            state.phase = "restart_required";
        }
        if matches!(state.phase, "connected" | "needs_consent") {
            if let Some(active) = &state.active {
                if !active.control.identity_available().await {
                    state.phase = "needs_reverification";
                }
            }
        }
        let phase = state.phase;
        if let Some(draft) = state
            .draft
            .as_mut()
            .filter(|draft| draft.operator == operator)
        {
            if draft.pending.is_none() {
                if let Ok(prompt) = draft.prompts.try_recv() {
                    if let Ok(id) = nonce() {
                        draft.pending = Some((id, prompt));
                    }
                }
            }
            let (prompt_id, prompt) = draft
                .pending
                .as_ref()
                .map(|(id, p)| {
                    (
                        Some(id.clone()),
                        Some(match p.kind() {
                            LoginPromptKind::PhoneNumber => "phone",
                            LoginPromptKind::Code => "code",
                            LoginPromptKind::Password => "password",
                        }),
                    )
                })
                .unwrap_or((None, None));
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
                setup_id: Some(draft.setup_id.clone()),
                prompt,
                prompt_id,
                qr_matrix,
                candidate: draft.record.as_ref().map(|record| record.scope.clone()),
                verified_username: draft.record.as_ref().map(|_| draft.owner_username.clone()),
                chat_allowed: draft.record.as_ref().is_some_and(|r| r.chat_allowed),
            };
        }
        if let Some(active) = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator)
        {
            if active.pending.is_none() {
                if let Some(prompt) = active
                    .prompts
                    .as_mut()
                    .and_then(|receiver| receiver.try_recv().ok())
                {
                    if let Ok(id) = nonce() {
                        active.pending = Some((id, prompt));
                    }
                }
            }
            if let Some((id, prompt)) = active.pending.as_ref() {
                return SetupStatus {
                    phase: "login",
                    setup_id: Some(active.login_id.clone()),
                    prompt: Some(match prompt.kind() {
                        LoginPromptKind::PhoneNumber => "phone",
                        LoginPromptKind::Code => "code",
                        LoginPromptKind::Password => "password",
                    }),
                    prompt_id: Some(id.clone()),
                    qr_matrix: None,
                    candidate: None,
                    verified_username: None,
                    chat_allowed: false,
                };
            }
            if let Some(qr_matrix) = active.qr.as_ref().and_then(|rx| rx.borrow().clone()) {
                return SetupStatus {
                    phase: "qr",
                    setup_id: Some(active.login_id.clone()),
                    prompt: None,
                    prompt_id: None,
                    qr_matrix: Some(qr_matrix),
                    candidate: None,
                    verified_username: None,
                    chat_allowed: false,
                };
            }
        }
        SetupStatus {
            phase,
            setup_id: None,
            prompt: None,
            prompt_id: None,
            qr_matrix: None,
            candidate: state.active.as_ref().map(|active| active.scope.clone()),
            verified_username: None,
            chat_allowed: state.phase == "connected"
                && state
                    .active
                    .as_ref()
                    .is_some_and(|active| active.chat_allowed),
        }
    }

    pub async fn begin(&self, config: &Config, form: BeginEnrollment) -> Result<()> {
        let mut state = self.0.lock().await;
        ensure!(
            !state.native_claimed && state.draft.is_none() && state.active.is_none(),
            "Telegram owner already active or restart required"
        );
        ensure!(
            operator_still_allowed(config, &form.operator),
            "Telegram local setup operator unavailable"
        );
        let plan = plan(config, &form.alias, &form.agent)?;
        ensure!(
            plan.preview.native_digest == form.trusted_library_digest,
            "Telegram native trust confirmation stale"
        );
        ensure!(
            form.api_id > 0
                && ((form.api_hash.len() == 32
                    && form.api_hash.bytes().all(|b| b.is_ascii_hexdigit()))
                    || ((plan.preview.resumable || plan.preview.saved_credentials)
                        && form.api_hash.is_empty())),
            "Telegram application credentials invalid"
        );
        ensure!(
            {
                let username = form
                    .owner_username
                    .strip_prefix('@')
                    .unwrap_or(&form.owner_username);
                !username.is_empty()
                    && username.len() <= 64
                    && username
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            },
            "Telegram owner username invalid"
        );
        if let Some(expected) = plan.preview.existing_api_id {
            ensure!(
                expected == form.api_id,
                "Existing Telegram API ID must be preserved"
            );
        }
        let (state_dir, key, generation, api_hash) = if let Some(existing) = plan.existing {
            if plan.preview.saved_credentials {
                ensure!(
                    form.existing_database_key.is_none() && form.api_hash.is_empty(),
                    "Telegram managed repair uses stored credentials"
                );
                let state = private_dir(&plan.state, false)?;
                let vault = Vault::open(config_dir(config)?, &state, &form.alias)?;
                let old = vault.read()?;
                ensure!(
                    old.scope.enrollment() == existing
                        && old.scope.alias == form.alias
                        && old.scope.api_id == form.api_id
                        && old.scope.state_directory == state,
                    "Telegram managed repair scope mismatch"
                );
                clear_grant_marker(&state)?;
                vault.revoke_record(&old.scope)?;
                (
                    state,
                    Zeroizing::new(old.database_key.clone()),
                    existing.account_generation,
                    Zeroizing::new(old.api_hash.clone()),
                )
            } else {
                let key = form.existing_database_key.ok_or_else(|| {
                    anyhow::Error::msg("Existing Telegram database key required once")
                })?;
                ensure!(
                    !key.is_empty() && key.len() <= 256,
                    "Telegram database key invalid"
                );
                (
                    private_dir(&plan.state, false)?,
                    Zeroizing::new(key.as_bytes().to_vec()),
                    existing.account_generation,
                    form.api_hash,
                )
            }
        } else {
            ensure!(
                form.existing_database_key.is_none(),
                "Telegram new enrollment key must be generated locally"
            );
            private_dir(
                plan.state
                    .parent()
                    .ok_or_else(|| anyhow::Error::msg("Telegram state parent absent"))?,
                true,
            )?;
            if plan.state.exists() {
                let path = private_dir(&plan.state, false)?;
                let vault = Vault::open(config_dir(config)?, &path, &form.alias)?;
                let pending = vault.read_pending()?;
                ensure!(
                    pending.alias == form.alias
                        && pending.agent == form.agent
                        && pending.api_id == form.api_id
                        && pending.library_digest == plan.digest
                        && (form.api_hash.is_empty() || form.api_hash.as_str() == pending.api_hash),
                    "Telegram pending setup scope mismatch"
                );
                private_dir(&path.join("tdlib"), true)?;
                (
                    path,
                    Zeroizing::new(pending.database_key.clone()),
                    pending.generation,
                    Zeroizing::new(pending.api_hash.clone()),
                )
            } else {
                let path = private_dir(&plan.state, true)?;
                let mut bytes = [0u8; 8];
                getrandom::fill(&mut bytes).map_err(|_| {
                    anyhow::Error::msg("Telegram enrollment generation unavailable")
                })?;
                let generation = u64::from_le_bytes(bytes);
                ensure!(
                    generation != 0,
                    "Telegram enrollment generation unavailable"
                );
                let key = new_database_key()?;
                let vault = Vault::open(config_dir(config)?, &path, &form.alias)?;
                // Store the recovery key before the first native parameter
                // request. A failed/cancelled setup cannot strand the DB.
                vault.write_pending(&PendingCredentials {
                    alias: form.alias.clone(),
                    agent: form.agent.clone(),
                    api_id: form.api_id,
                    generation,
                    library_digest: plan.digest,
                    api_hash: form.api_hash.to_string(),
                    database_key: key.to_vec(),
                })?;
                private_dir(&path.join("tdlib"), true)?;
                (path, key, generation, form.api_hash)
            }
        };
        let parameters = ExistingSessionParameters::new(
            plan.library.clone(),
            state_dir.join("tdlib"),
            form.api_id,
            Zeroizing::new(api_hash.to_string()),
            Zeroizing::new(key.to_vec()),
        )?
        .with_library_digest(plan.digest);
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
        let username = form.owner_username.clone();
        state.native_claimed = true;
        state.phase = "connecting";
        state.draft = Some(Draft {
            setup_id,
            operator: form.operator,
            owner_username: form.owner_username,
            plan,
            api_id: form.api_id,
            api_hash,
            database_key: key,
            cancel,
            prompts,
            pending: None,
            qr,
            candidate: None,
            record: None,
        });
        // This task is intentionally retained if the HTTP request disconnects;
        // the local setup ID, cancellation and native input deadlines own it.
        tokio::spawn(async move {
            // SAFETY: exact digest was explicitly confirmed, checked again at
            // load, and this controller admits one native process owner.
            let candidate = unsafe {
                discover_local_enrollment(parameters, &username, generation, prompt_tx, task_cancel)
            }
            .await;
            let mut state = task_controller.0.lock().await;
            let Some(draft) = state.draft.as_mut().filter(|d| d.setup_id == task_id) else {
                return;
            };
            draft.pending = None;
            draft.qr = None;
            match candidate {
                Ok(candidate)
                    if draft
                        .plan
                        .existing
                        .is_none_or(|old| old == candidate.enrollment()) =>
                {
                    let found = candidate.enrollment();
                    draft.record = Some(VaultRecord {
                        scope: EnrollmentScope {
                            alias: draft.plan.preview.alias.clone(),
                            agent: draft.plan.preview.agent.clone(),
                            operator: draft.operator.clone(),
                            account_generation: found.account_generation,
                            self_id: found.self_id,
                            owner_id: found.owner_id,
                            owner_chat_id: found.owner_chat_id,
                            api_id: draft.api_id,
                            native_library: draft.plan.library.clone(),
                            native_digest: draft.plan.digest,
                            state_directory: state_dir,
                            voice_channel: draft.plan.voice_channel.clone(),
                        },
                        backend: VAULT_FORMAT.into(),
                        api_hash: draft.api_hash.to_string(),
                        database_key: draft.database_key.to_vec(),
                        chat_allowed: false,
                        grant_nonce: None,
                    });
                    draft.candidate = Some(candidate);
                    state.phase = "confirm_owner";
                }
                _ => {
                    state.draft = None;
                    state.phase = "restart_required";
                }
            }
        });
        Ok(())
    }
    pub async fn answer(
        &self,
        operator: &str,
        setup_id: &str,
        prompt_id: &str,
        value: Zeroizing<String>,
    ) -> Result<()> {
        let mut state = self.0.lock().await;
        if let Some(active) = state
            .active
            .as_mut()
            .filter(|active| active.scope.operator == operator && active.login_id == setup_id)
        {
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
    ) -> Result<EnrollmentScope> {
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
        let current = plan(config, &record.scope.alias, &record.scope.agent)?;
        ensure!(
            current.existing == draft.plan.existing
                && current.existing_enabled == draft.plan.existing_enabled
                && current.existing_vault == draft.plan.existing_vault
                && current.library == draft.plan.library
                && current.digest == draft.plan.digest
                && current.state == draft.plan.state
                && current.preview.existing_api_id == draft.plan.preview.existing_api_id
                && current.voice_channel == draft.plan.voice_channel
                && current.config_dir == draft.plan.config_dir,
            "Telegram setup configuration changed during login"
        );
        ensure!(
            operator_still_allowed(config, operator),
            "Telegram setup operator unavailable"
        );
        ensure!(
            digest_library(&record.scope.native_library)? == record.scope.native_digest,
            "Telegram native trust changed"
        );
        let vault = Vault::open(
            config_dir(config)?,
            &record.scope.state_directory,
            &record.scope.alias,
        )?;
        if allow_chat {
            vault.remember(record)?;
        } else {
            clear_grant_marker(&record.scope.state_directory)?;
            record.chat_allowed = false;
            record.grant_nonce = None;
            vault.write(record)?;
        }
        let result = record.scope.clone();
        state.phase = "starting";
        Ok(result)
    }

    pub async fn confirmation_failed(&self, operator: &str, setup_id: &str) {
        let mut state = self.0.lock().await;
        if state.phase != "starting" {
            return;
        }
        let Some(draft) = state.draft.as_mut().filter(|draft| {
            draft.operator == operator
                && draft.setup_id == setup_id
                && draft
                    .candidate
                    .as_ref()
                    .is_some_and(DiscoveredEnrollment::is_current)
        }) else {
            return;
        };
        if let Some(record) = draft.record.as_mut() {
            if revoke_remembered(&draft.plan.config_dir, &record.scope).is_err() {
                draft.cancel.cancel();
                state.draft = None;
                state.phase = "restart_required";
                return;
            }
            record.chat_allowed = false;
            record.grant_nonce = None;
        }
        state.phase = "confirm_owner";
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
            active.control.stop();
            state.phase = "restart_required";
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

    /// Claim one exact daemon channel attempt after protected config reload.
    /// Missing/invalid trust never invokes Native; ordinary channels may
    /// continue through the normal supervisor instead.
    pub async fn claim(
        &self,
        config: &Config,
        generation: CancellationToken,
    ) -> Result<Option<ManagedAccount>> {
        let mut state = self.0.lock().await;
        let mut managed = config
            .channels
            .telegram_account
            .iter()
            .filter(|(_, profile)| profile.enabled && profile.web_vault.is_some());
        let Some((alias, profile)) = managed.next() else {
            return Ok(None);
        };
        ensure!(
            managed.next().is_none(),
            "Multiple managed Telegram accounts are unsupported"
        );
        if state.active.is_some() {
            return Ok(None);
        }
        ensure!(
            profile.web_vault.as_deref() == Some(VAULT_FORMAT),
            "Telegram vault format invalid"
        );
        let vault = Vault::open(
            config_dir(config)?,
            Path::new(&profile.state_directory),
            alias,
        )?;
        let record = vault.read()?;
        scope_matches(config, &record.scope)?;
        ensure!(
            record.scope.alias == *alias,
            "Telegram vault alias mismatch"
        );
        let candidate = if state.phase == "starting" {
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
            let (display, reader) = QrDisplay::subscription();
            (Some(record.parameters()?.with_qr(display)), Some(reader))
        } else {
            (None, None)
        };
        let host = NativeAccountHost::open_in_generation_with_options(
            alias.clone(),
            record.scope.agent.clone(),
            record.scope.enrollment(),
            record.scope.state_directory.join("receipts.sqlite"),
            generation,
            zeroclaw_channels::telegram_account::AccountChannelOptions {
                draft_streaming: profile.draft_streaming_enabled()?,
                voice_notes: profile.voice_notes,
                audio_files: profile.audio_files,
                photos: profile.photos,
            },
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
            scope: record.scope.clone(),
            config_dir: config_dir(config)?.to_path_buf(),
            chat_allowed: vault.remembered(&record),
            operator_revision: None,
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
    pub async fn set_chat(&self, operator: &str, allow: bool) -> Result<()> {
        let mut state = self.0.lock().await;
        ensure!(
            !allow || matches!(state.phase, "connected" | "needs_consent"),
            "Telegram identity not verified"
        );
        let active = state
            .active
            .as_mut()
            .ok_or_else(|| anyhow::Error::msg("Telegram managed account absent"))?;
        ensure!(
            !allow || operator == active.scope.operator,
            "Telegram grant operator mismatch"
        );
        if allow {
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
            active.control.grant_chat_consent(ticket).await?;
            if vault.remember(&mut record).is_err() {
                let _ = active.control.revoke_chat_consent().await;
                active.control.stop();
                anyhow::bail!("Telegram remembered grant could not be stored");
            }
        } else {
            // Live authority must be revoked regardless of any storage failure.
            let revoked = active.control.revoke_chat_consent().await;
            let durable = revoke_remembered(&active.config_dir, &active.scope);
            active.chat_allowed = false;
            if revoked.is_err() || durable.is_err() {
                active.control.stop();
                anyhow::bail!("Telegram revocation could not be fully verified");
            }
        }
        active.chat_allowed = allow;
        state.phase = if allow { "connected" } else { "needs_consent" };
        Ok(())
    }
    async fn restore_consent(&self) -> Result<()> {
        let mut state = self.0.lock().await;
        let active = state
            .active
            .as_ref()
            .ok_or_else(|| anyhow::Error::msg("Telegram managed account absent"))?;
        if active.chat_allowed {
            let ticket = active.control.prepare_chat_consent().await?;
            active.control.grant_chat_consent(ticket).await?;
            state.phase = "connected";
        } else {
            state.phase = "needs_consent";
        }
        Ok(())
    }
    pub async fn record_unavailable(&self) {
        let mut state = self.0.lock().await;
        if state.active.is_none()
            && (state.draft.is_none()
                || state
                    .draft
                    .as_ref()
                    .is_some_and(|draft| state.phase == "starting" && draft.candidate.is_none()))
        {
            state.draft = None;
            state.phase = if state.native_claimed {
                "restart_required"
            } else {
                "needs_setup"
            };
        }
    }
    async fn operator_current(&self, live: &zeroclaw_config::live::LiveConfigHandle) -> bool {
        let mut state = self.0.lock().await;
        let Some(active) = state.active.as_mut() else {
            return false;
        };
        let revision = live.revision();
        if active.operator_revision.as_ref() == Some(&revision) {
            return true;
        }
        let (config, revision) = live.snapshot_with_revision();
        if operator_still_allowed(&config, &active.scope.operator) {
            active.operator_revision = Some(revision);
            return true;
        }
        let _ = active.control.revoke_chat_consent().await;
        let _ = revoke_remembered(&active.config_dir, &active.scope);
        active.chat_allowed = false;
        false
    }
    async fn ended(&self) {
        let mut state = self.0.lock().await;
        state.active = None;
        state.phase = "restart_required";
    }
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
    pub async fn run<S, Fut>(
        self,
        live: zeroclaw_config::live::LiveConfigHandle,
        supervise: S,
    ) -> Result<ShutdownStatus>
    where
        S: FnOnce(NativeAccountRegistration, CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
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
                if !controller.operator_current(&live).await {
                    control.stop();
                    return Err(anyhow::Error::msg("Telegram local operator revoked"));
                }
                if control.identity_available().await {
                    return controller.restore_consent().await;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let worker = async {
            if let Some(candidate) = candidate {
                host.run_discovered_session(candidate, None, supervise)
                    .await
            } else {
                let parameters =
                    parameters.ok_or_else(|| anyhow::Error::msg("Telegram parameters absent"))?;
                // SAFETY: persisted exact scope, library digest and process
                // owner were revalidated by the exclusive controller.
                unsafe { host.run_supervised_session(parameters, prompt_tx, None, supervise) }.await
            }
        };
        tokio::pin!(worker, restore);
        let result = tokio::select! {
            result = &mut worker => result,
            restored = &mut restore => {
                if restored.is_err() {
                    control.stop();
                    worker.await
                } else {
                    let monitor = async {
                        loop {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            if !controller.operator_current(&live).await {
                                control.stop();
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
    use zeroclaw_config::schema::AliasedAgentConfig;

    #[test]
    fn setup_preview_rejects_invalid_account_alias_before_native_bootstrap() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let library = root.join("unloaded-native-fixture");
        std::fs::write(&library, b"native fixture; not loaded").unwrap();
        let limit = "a".repeat(63);
        let too_long = "a".repeat(64);
        let controller = WebAccountController::default();
        for (alias, accepted) in [
            ("local", true),
            ("local_2", true),
            (limit.as_str(), true),
            ("Bad-Alias", false),
            ("foo__bar", false),
            ("_bad", false),
            ("bad_", false),
            (too_long.as_str(), false),
        ] {
            let mut config = Config {
                config_path: root.join("config.toml"),
                ..Default::default()
            };
            config.agents.insert(
                "agent".into(),
                AliasedAgentConfig {
                    channels: vec![format!("telegram_account.{alias}").into()],
                    ..Default::default()
                },
            );
            config.channels.telegram_account.insert(
                alias.into(),
                TelegramAccountConfig {
                    enabled: true,
                    native_library: library.to_string_lossy().into_owned(),
                    state_directory: root.to_string_lossy().into_owned(),
                    // Existing speech association deliberately keeps its own compatibility grammar.
                    voice_channel: Some("speech_to_speech.Legacy-Voice".into()),
                    ..Default::default()
                },
            );
            let result = controller.preview(&config, alias, "agent");
            if accepted {
                assert_eq!(result.unwrap().alias, alias);
            } else {
                assert_eq!(
                    result.err().expect("invalid alias must deny").to_string(),
                    "Telegram setup alias or enabled agent invalid"
                );
            }
        }
    }

    #[test]
    fn remembered_scope_rejects_replaced_library_and_owner_or_operator() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let library = root.join("unloaded-native-fixture");
        std::fs::write(&library, b"known native fixture").unwrap();
        let scope = EnrollmentScope {
            alias: "personal".into(),
            agent: "agent".into(),
            operator: "shared-operator".into(),
            account_generation: 42,
            self_id: 10,
            owner_id: 20,
            owner_chat_id: 20,
            api_id: 1,
            native_library: library.clone(),
            native_digest: digest_library(&library).unwrap(),
            state_directory: root.clone(),
            voice_channel: None,
        };
        let mut config = Config::default();
        config.gateway.require_pairing = true;
        config.gateway.paired_tokens = vec!["synthetic paired token".into()];
        config.agents.insert(
            "agent".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.personal".into()],
                ..Default::default()
            },
        );
        config.channels.telegram_account.insert(
            "personal".into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 42,
                self_id: 10,
                owner_id: 20,
                owner_chat_id: 20,
                api_id: 1,
                native_library: library.to_string_lossy().into_owned(),
                state_directory: root.to_string_lossy().into_owned(),
                web_vault: Some("encrypted_file".into()),
                ..Default::default()
            },
        );
        assert!(scope_matches(&config, &scope).is_ok());
        config
            .channels
            .telegram_account
            .get_mut("personal")
            .unwrap()
            .owner_id = 21;
        assert!(scope_matches(&config, &scope).is_err());
        config
            .channels
            .telegram_account
            .get_mut("personal")
            .unwrap()
            .owner_id = 20;
        config.gateway.paired_tokens.clear();
        assert!(scope_matches(&config, &scope).is_err());
        config
            .gateway
            .paired_tokens
            .push("synthetic paired token".into());
        let hash = zeroclaw_config::pairing::PairingGuard::token_hash("synthetic paired token");
        config
            .gateway
            .paired_token_users
            .insert(hash, "different-operator".into());
        assert!(scope_matches(&config, &scope).is_err());
        config.gateway.paired_token_users.clear();
        std::fs::write(library, b"replacement").unwrap();
        assert!(scope_matches(&config, &scope).is_err());
    }
    #[tokio::test]
    async fn live_revocation_does_not_depend_on_vault_read() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let scope = EnrollmentScope {
            alias: "personal".into(),
            agent: "agent".into(),
            operator: "shared-operator".into(),
            account_generation: 42,
            self_id: 10,
            owner_id: 20,
            owner_chat_id: 20,
            api_id: 1,
            native_library: root.join("no-library-load"),
            native_digest: [0; 32],
            state_directory: root.clone(),
            voice_channel: None,
        };
        let host = NativeAccountHost::open(
            "personal".into(),
            "agent".into(),
            scope.enrollment(),
            root.join("receipts.sqlite"),
        )
        .await
        .unwrap();
        let channel = host.test_channel();
        let identity = channel.begin_authorization().await.unwrap();
        channel
            .verify_identity(
                identity,
                zeroclaw_channels::telegram_account::VerifiedIdentity {
                    self_id: 10,
                    owner_id: 20,
                    owner_chat_id: 20,
                    ordinary_private: true,
                },
            )
            .await
            .unwrap();
        let control = host.control();
        let ticket = control.prepare_chat_consent().await.unwrap();
        control.grant_chat_consent(ticket).await.unwrap();
        assert!(channel.capture_receive_authority().await.is_ok());
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.phase = "connected";
            state.active = Some(Active {
                control,
                scope,
                config_dir: root.clone(),
                chat_allowed: true,
                operator_revision: None,
                login_id: "fixture".into(),
                prompts: None,
                pending: None,
                qr: None,
            });
        }
        // No vault exists: the protected read must fail, but live Chat is
        // revoked and no positive marker exists to restore it.
        assert!(controller.set_chat("shared-operator", false).await.is_ok());
        assert!(channel.capture_receive_authority().await.is_err());
        drop(host);
        channel.close().await.unwrap();
    }
}
