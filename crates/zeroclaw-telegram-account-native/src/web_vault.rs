//! Local operator vault for ordinary Telegram enrollment. Raw credentials
//! never enter the general config document or dashboard response.
use super::authenticated_bootstrap::digest_library;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroclaw_config::{providers::SpeechToSpeechProviderRef, schema::Config, secrets::SecretStore};
use zeroize::{Zeroize, Zeroizing};

pub(super) use zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT as VAULT_FORMAT;
#[cfg(feature = "web-onboarding")]
pub(super) use zeroclaw_config::telegram_account::clear_summary_grant_marker;
pub(super) use zeroclaw_config::telegram_account::private_dir;
#[cfg(feature = "web-onboarding")]
pub(super) use zeroclaw_config::telegram_account::{
    CHAT_GRANT_MARKER, clear_grant_marker, clear_voice_grant_marker,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentScope {
    pub alias: String,
    pub agent: String,
    pub operator: String,
    pub account_generation: u64,
    pub self_id: u64,
    pub owner_id: u64,
    pub owner_chat_id: u64,
    pub api_id: i32,
    pub native_library: PathBuf,
    pub native_digest: [u8; 32],
    pub state_directory: PathBuf,
}
impl EnrollmentScope {
    pub fn enrollment(&self) -> AccountEnrollment {
        AccountEnrollment {
            account_generation: self.account_generation,
            self_id: self.self_id,
            owner_id: self.owner_id,
            owner_chat_id: self.owner_chat_id,
        }
    }

    /// Validate this protected scope against the exact current non-secret
    /// declaration. Operator liveness/entitlement are the controller's
    /// separate authorization decisions, not granted by this lookup.
    pub fn validate_config(&self, config: &Config) -> Result<()> {
        config.telegram_account_web_profile(&self.alias, &self.agent)?;
        self.validate_bound_config(config)
    }

    /// A saved, verified identity can remain bound while its channel is disabled.
    /// This proves identity only, not permission to start a native actor.
    pub(super) fn validate_bound_config(&self, config: &Config) -> Result<()> {
        self.validate_bound_declaration(config)?;
        self.validate_repair_profile(&config.channels.telegram_account[&self.alias])
    }

    // Passive identity status only. Native trust is checked at admission,
    // independently in Native Status, not by hashing TDLib on every poll.
    pub(super) fn validate_bound_declaration(&self, config: &Config) -> Result<()> {
        let profile = config
            .channels
            .telegram_account
            .get(&self.alias)
            .ok_or_else(|| anyhow::Error::msg("Telegram managed profile absent"))?;
        ensure!(
            profile.web_vault.as_deref() == Some(VAULT_FORMAT)
                && config.telegram_account_owner(&self.alias)? == self.agent,
            "Telegram managed profile owner mismatch"
        );
        self.validate_repair_declaration(profile)?;
        ensure!(
            config.telegram_account_bound_peer(&self.alias)? == Some(self.owner_id),
            "Telegram verified peer is not bound"
        );
        Ok(())
    }

    /// The trusted record also identifies a saved enrollment when its public
    /// peer permission is revoked. Repair may verify that enrollment again,
    /// but cannot restore consent without explicit confirmation.
    pub(super) fn validate_repair_profile(
        &self,
        profile: &zeroclaw_config::schema::TelegramAccountConfig,
    ) -> Result<()> {
        self.validate_repair_declaration(profile)?;
        ensure!(
            Path::new(&profile.native_library).canonicalize()? == self.native_library
                && digest_library(&self.native_library)? == self.native_digest,
            "Telegram native library trust changed"
        );
        Ok(())
    }

    fn validate_repair_declaration(
        &self,
        profile: &zeroclaw_config::schema::TelegramAccountConfig,
    ) -> Result<()> {
        ensure!(
            !self.operator.is_empty()
                && profile.account_generation == self.account_generation
                && profile.self_id == self.self_id
                && self.owner_id == self.owner_chat_id
                && self.owner_id != self.self_id
                && (1..=(1u64 << 53) - 1).contains(&self.owner_id)
                && profile.api_id == self.api_id
                && Path::new(&profile.state_directory).canonicalize()? == self.state_directory
                && (Path::new(&profile.native_library) == self.native_library
                    || Path::new(&profile.native_library)
                        .canonicalize()
                        .is_ok_and(|path| path == self.native_library)),
            "Telegram protected enrollment no longer matches configuration"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum VoiceCredentialKind {
    GeminiApiKey,
    GptApiKey,
    GrokApiKey,
    GrokOAuth,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct VoiceGrant {
    /// A legacy untyped voice marker is never sufficient to restore Voice.
    #[serde(default)]
    pub provider: Option<SpeechToSpeechProviderRef>,
    pub profile: String,
    /// Absent only for an explicit typed GPT subscription grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_kind: Option<VoiceCredentialKind>,
    pub config_digest: [u8; 32],
    #[serde(default)]
    pub account_binding: Option<[u8; 32]>,
    pub nonce: String,
}

/// A recap grant is valid only alongside the two exact grants it was
/// issued with. Re-enabling either parent cannot restore a stale recap.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SummaryGrant {
    pub provider_ref: String,
    pub model: String,
    pub route_digest: [u8; 32],
    pub chat_nonce: String,
    pub voice_nonce: String,
    pub nonce: String,
}

/// Intentionally lacks Debug and is never returned from a dashboard handler.
#[derive(Serialize, Deserialize)]
pub(super) struct VaultRecord {
    pub scope: EnrollmentScope,
    pub backend: String,
    pub api_hash: String,
    pub database_key: Vec<u8>,
    pub chat_allowed: bool,
    #[serde(default)]
    pub proactive_text_allowed: bool,
    pub grant_nonce: Option<String>,
    /// Operator intent only, never a permission without the exact positive marker.
    #[serde(default)]
    pub voice_requested: bool,
    #[serde(default)]
    pub voice_grant: Option<VoiceGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_grant: Option<SummaryGrant>,
}
impl Drop for VaultRecord {
    fn drop(&mut self) {
        self.api_hash.zeroize();
        self.database_key.zeroize();
    }
}
impl VaultRecord {
    pub fn parameters(&self) -> Result<super::ExistingSessionParameters> {
        ensure!(
            digest_library(&self.scope.native_library)? == self.scope.native_digest,
            "Telegram native library trust changed"
        );
        super::ExistingSessionParameters::new(
            self.scope.native_library.clone(),
            self.scope.state_directory.join("tdlib"),
            self.scope.api_id,
            Zeroizing::new(self.api_hash.clone()),
            Zeroizing::new(self.database_key.clone()),
        )
        .map(|parameters| parameters.with_library_digest(self.scope.native_digest))
    }
}

#[cfg(feature = "web-onboarding")]
pub(super) fn new_database_key() -> Result<Zeroizing<Vec<u8>>> {
    let mut key = Zeroizing::new(vec![0u8; 32]);
    getrandom::fill(&mut key)
        .map_err(|_| anyhow::Error::msg("Telegram database key generation failed"))?;
    Ok(key)
}

#[cfg(feature = "web-onboarding")]
fn atomic_private_write(root: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut suffix = [0u8; 16];
    getrandom::fill(&mut suffix).map_err(|_| anyhow::Error::msg("Telegram vault nonce failed"))?;
    let suffix = suffix
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let path = root.join(format!(".telegram-{suffix}.tmp"));
    let result = (|| -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&path, root.join(name))?;
        #[cfg(unix)]
        fs::File::open(root)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

pub(super) struct Vault {
    root: PathBuf,
    config_dir: PathBuf,
    alias: String,
    pending: bool,
}
#[cfg(feature = "web-onboarding")]
#[derive(Serialize, Deserialize)]
pub(super) struct PendingCredentials {
    pub alias: String,
    /// Resume is bound to the same local principal; an old unbound pending
    /// record cannot be treated as authority for saved credentials.
    pub operator: String,
    pub api_id: i32,
    pub generation: u64,
    pub library_digest: [u8; 32],
    /// A verified authentication checkpoint is not an enrollment or grant.
    /// Every resume must re-read GetMe on the exact native session.
    pub authenticated_self_id: Option<u64>,
    /// Exactly the protected canonical native library in this setup.
    pub native_library: PathBuf,
    pub api_hash: String,
    pub database_key: Vec<u8>,
}
#[cfg(feature = "web-onboarding")]
impl Drop for PendingCredentials {
    fn drop(&mut self) {
        self.api_hash.zeroize();
        self.database_key.zeroize();
    }
}
impl Vault {
    pub fn open(config_dir: &Path, state: &Path, alias: &str) -> Result<Self> {
        ensure!(
            !alias.is_empty()
                && alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Telegram alias invalid"
        );
        let root = private_dir(state, false)?;
        let config_dir = config_dir.canonicalize()?;
        Ok(Self {
            root,
            config_dir,
            alias: alias.to_owned(),
            pending: false,
        })
    }
    #[cfg(feature = "web-onboarding")]
    fn pending(&self) -> Self {
        Self {
            root: self.root.clone(),
            config_dir: self.config_dir.clone(),
            alias: self.alias.clone(),
            pending: true,
        }
    }
    fn filename(&self) -> &'static str {
        if self.pending {
            "web-vault-pending.enc"
        } else {
            "web-vault.enc"
        }
    }
    #[cfg(feature = "web-onboarding")]
    pub fn read_pending(&self) -> Result<PendingCredentials> {
        let bytes = self.pending().read_bytes()?;
        let record: PendingCredentials = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::Error::msg("Telegram pending credentials malformed"))?;
        ensure!(
            record.alias == self.alias && !record.operator.is_empty(),
            "Telegram pending credentials scope mismatch"
        );
        Ok(record)
    }
    #[cfg(feature = "web-onboarding")]
    pub fn write_pending(&self, record: &PendingCredentials) -> Result<()> {
        ensure!(
            record.alias == self.alias && !record.operator.is_empty(),
            "Telegram pending credentials scope mismatch"
        );
        let bytes = Zeroizing::new(
            serde_json::to_vec(record)
                .map_err(|_| anyhow::Error::msg("Telegram pending credentials malformed"))?,
        );
        self.pending().write_bytes(&bytes)
    }
    fn scope_matches(&self, record: &VaultRecord) -> bool {
        record.backend == VAULT_FORMAT
            && record.scope.alias == self.alias
            && record.scope.state_directory == self.root
    }

    pub fn read(&self) -> Result<VaultRecord> {
        let bytes = self.read_bytes()?;
        let mut record: VaultRecord = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::Error::msg("Telegram vault malformed"))?;
        ensure!(self.scope_matches(&record), "Telegram vault scope mismatch");
        // Older records only represented intent through an explicitly stored grant.
        record.voice_requested |= record.voice_grant.is_some();
        Ok(record)
    }
    fn read_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        zeroclaw_config::telegram_account::read_vault_bytes(
            &self.config_dir,
            &self.root,
            self.pending,
        )
    }
    #[cfg(feature = "web-onboarding")]
    pub fn write(&self, record: &VaultRecord) -> Result<()> {
        // Enrollment publication may save credentials but cannot write a
        // positive grant. Only the marker-coupled operations below may.
        ensure!(
            !record.chat_allowed
                && !record.proactive_text_allowed
                && record.grant_nonce.is_none()
                && record.voice_grant.is_none()
                && record.summary_grant.is_none(),
            "Telegram positive grants require explicit marker publication"
        );
        if self.record_exists()? {
            ensure!(
                self.read()?.scope == record.scope,
                "Telegram protected scope changed"
            );
        }
        self.write_protected(record)
    }

    fn write_protected(&self, record: &VaultRecord) -> Result<()> {
        ensure!(self.scope_matches(record), "Telegram vault scope mismatch");
        let bytes = Zeroizing::new(
            serde_json::to_vec(record)
                .map_err(|_| anyhow::Error::msg("Telegram vault serialization failed"))?,
        );
        self.write_bytes(&bytes)
    }
    #[cfg(feature = "web-onboarding")]
    fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
        ensure!(bytes.len() <= 32768, "Telegram vault record too large");
        let plain = std::str::from_utf8(bytes)?;
        let cipher = SecretStore::new(&self.config_dir, true).encrypt_required(plain)?;
        ensure!(
            cipher.starts_with("enc2:"),
            "Telegram vault encryption unavailable"
        );
        atomic_private_write(&self.root, self.filename(), cipher.as_bytes())
    }

    /// Distinguish first enrollment from an existing protected record.
    pub fn record_exists(&self) -> Result<bool> {
        match fs::symlink_metadata(self.root.join(self.filename())) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Durable opt-in requires BOTH the protected exact record and this
    /// private positive supported-content marker. Older text-only markers
    /// never authorize this Chat policy. Removal of either current half fails closed.
    #[cfg(feature = "web-onboarding")]
    pub fn remembered(&self, record: &VaultRecord) -> bool {
        if !self.scope_matches(record) || !record.chat_allowed {
            return false;
        }
        let Some(nonce) = record.grant_nonce.as_deref() else {
            return false;
        };
        self.read().is_ok_and(|current| {
            current.scope == record.scope
                && current.chat_allowed
                && current.proactive_text_allowed == record.proactive_text_allowed
                && current.grant_nonce.as_deref() == Some(nonce)
        }) && self.marker_matches(CHAT_GRANT_MARKER, nonce)
    }

    #[cfg(feature = "web-onboarding")]
    /// A marker check for an already verified, installed Voice grant.
    pub(super) fn voice_marker_matches(&self, nonce: &str) -> bool {
        self.marker_matches("voice-grant", nonce)
    }

    fn marker_matches(&self, name: &str, nonce: &str) -> bool {
        if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let marker = self.root.join(name);
        let Ok(meta) = fs::symlink_metadata(&marker) else {
            return false;
        };
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != 32 {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return false;
            }
        }
        fs::read_to_string(marker).is_ok_and(|value| value == nonce)
    }

    /// Refresh from the encrypted current record before changing one grant,
    /// so a stale snapshot cannot resurrect the other revoked grant.
    fn refresh_protected_record(&self, record: &mut VaultRecord) -> Result<()> {
        ensure!(self.scope_matches(record), "Telegram vault scope mismatch");
        if self.record_exists()? {
            let mut current = self.read()?;
            ensure!(
                current.scope == record.scope,
                "Telegram protected scope changed"
            );
            if !self.remembered(&current) {
                current.chat_allowed = false;
                current.proactive_text_allowed = false;
                current.grant_nonce = None;
            }
            if self.remembered_voice(&current).is_none() {
                current.voice_grant = None;
            }
            if self.remembered_summary(&current).is_none() {
                current.summary_grant = None;
            }
            *record = current;
        } else {
            ensure!(
                !record.chat_allowed
                    && !record.proactive_text_allowed
                    && record.grant_nonce.is_none()
                    && record.voice_grant.is_none()
                    && record.summary_grant.is_none(),
                "Telegram initial enrollment cannot carry positive grants"
            );
        }
        Ok(())
    }

    /// Store the exact protected record, then publish a fresh positive marker.
    /// An interrupted or failed publication cannot create a remembered grant.
    #[cfg(feature = "web-onboarding")]
    pub fn remember(&self, record: &mut VaultRecord, proactive_text_allowed: bool) -> Result<()> {
        self.remember_with_publish(record, proactive_text_allowed, atomic_private_write)
    }

    #[cfg(feature = "web-onboarding")]
    fn remember_with_publish(
        &self,
        record: &mut VaultRecord,
        proactive_text_allowed: bool,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.refresh_protected_record(record)?;
        if clear_grant_marker(&self.root).is_err() {
            let _ = self.revoke_record(&record.scope);
            anyhow::bail!("Telegram remembered grant marker could not be retired");
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| anyhow::Error::msg("Telegram grant nonce unavailable"))?;
        let nonce = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        record.chat_allowed = true;
        record.summary_grant = None;
        record.proactive_text_allowed = proactive_text_allowed;
        record.grant_nonce = Some(nonce.clone());
        self.write_protected(record)?;
        if publish(&self.root, CHAT_GRANT_MARKER, nonce.as_bytes()).is_err() {
            // A rename may already be visible even when the directory sync
            // reports failure. Retire BOTH halves; either confirmed cleanup
            // denies auto-restore. Never report success on uncertain storage.
            let marker = clear_grant_marker(&self.root);
            record.chat_allowed = false;
            record.proactive_text_allowed = false;
            record.grant_nonce = None;
            let protected = self.write_protected(record);
            if marker.is_err() && protected.is_err() {
                anyhow::bail!("Telegram remembered grant outcome unknown");
            }
            anyhow::bail!("Telegram remembered grant publication failed");
        }
        Ok(())
    }
    #[cfg(feature = "web-onboarding")]
    pub fn remembered_voice(&self, record: &VaultRecord) -> Option<VoiceGrant> {
        if !self.scope_matches(record) {
            return None;
        }
        record
            .voice_grant
            .as_ref()
            .filter(|grant| {
                Self::valid_voice_grant(grant)
                    && self.read().is_ok_and(|current| {
                        current.scope == record.scope
                            && current.voice_grant.as_ref() == Some(*grant)
                    })
                    && self.voice_marker_matches(&grant.nonce)
            })
            .cloned()
    }

    fn valid_voice_grant(grant: &VoiceGrant) -> bool {
        let Some(provider) = grant.provider.as_ref() else {
            return false;
        };
        if grant.account_binding.is_none() {
            return false;
        }
        let Some((family, alias)) = provider.as_str().split_once('.') else {
            return false;
        };
        if alias.is_empty() {
            return false;
        }
        let qualified = |prefix: &str| {
            grant.profile.strip_prefix(prefix).is_some_and(|name| {
                !name.is_empty()
                    && name.len() <= 128
                    && !name
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == ':')
            })
        };
        match (family, grant.credential_kind) {
            ("gpt_live_subscription", None) => qualified("openai-codex:"),
            ("gemini_live", Some(VoiceCredentialKind::GeminiApiKey)) => {
                grant.profile == provider.as_str()
            }
            ("gpt_live", Some(VoiceCredentialKind::GptApiKey))
            | ("grok_live", Some(VoiceCredentialKind::GrokApiKey)) => {
                grant.profile == provider.as_str()
            }
            ("grok_live_subscription", Some(VoiceCredentialKind::GrokOAuth)) => qualified("xai:"),
            _ => false,
        }
    }

    /// Compare with the controller's independently verified current provider
    /// identity, configuration and account binding. No access is established
    /// by a matching marker alone. Fixture-only until a production provider
    /// activation path exists.
    #[cfg(test)]
    fn remembered_voice_matching(
        &self,
        record: &VaultRecord,
        provider: &SpeechToSpeechProviderRef,
        profile: &str,
        config_digest: [u8; 32],
        account_binding: [u8; 32],
    ) -> bool {
        self.remembered_voice(record).is_some_and(|grant| {
            grant.provider.as_ref() == Some(provider)
                && grant.profile == profile
                && grant.config_digest == config_digest
                && grant.account_binding == Some(account_binding)
        })
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn remember_voice(
        &self,
        record: &mut VaultRecord,
        selected: &SpeechToSpeechProviderRef,
        grant: VoiceGrant,
    ) -> Result<()> {
        self.remember_voice_with_publish(record, selected, grant, atomic_private_write)
    }

    #[cfg(feature = "web-onboarding")]
    fn remember_voice_with_publish(
        &self,
        record: &mut VaultRecord,
        selected: &SpeechToSpeechProviderRef,
        mut grant: VoiceGrant,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.refresh_protected_record(record)?;
        ensure!(
            Self::valid_voice_grant(&grant) && grant.provider.as_ref() == Some(selected),
            "Telegram voice grant scope mismatch"
        );
        if clear_voice_grant_marker(&self.root).is_err() {
            let _ = self.revoke_voice_record(&record.scope);
            anyhow::bail!("Telegram remembered voice marker could not be retired");
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| anyhow::Error::msg("Telegram voice grant nonce unavailable"))?;
        grant.nonce = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let nonce = grant.nonce.clone();
        record.summary_grant = None;
        record.voice_requested = true;
        record.voice_grant = Some(grant);
        self.write_protected(record)?;
        if publish(&self.root, "voice-grant", nonce.as_bytes()).is_err() {
            let marker = clear_voice_grant_marker(&self.root);
            record.voice_grant = None;
            let protected = self.write_protected(record);
            ensure!(
                marker.is_ok() || protected.is_ok(),
                "Telegram voice grant outcome unknown"
            );
            anyhow::bail!("Telegram remembered voice grant publication failed");
        }
        Ok(())
    }

    #[cfg(feature = "web-onboarding")]
    pub fn revoke_voice_record(&self, scope: &EnrollmentScope) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        record.voice_grant = None;
        record.summary_grant = None;
        self.write_protected(&record)
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn set_voice_requested(
        &self,
        scope: &EnrollmentScope,
        requested: bool,
    ) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        // This setter never writes a grant or changes Chat. Off retires the
        // marker and bound recap before storing the local preference.
        if !requested {
            clear_voice_grant_marker(&self.root)?;
            clear_summary_grant_marker(&self.root)?;
            record.voice_grant = None;
            record.summary_grant = None;
        }
        record.voice_requested = requested;
        self.write_protected(&record)
    }

    #[cfg(feature = "web-onboarding")]
    pub fn revoke_record(&self, scope: &EnrollmentScope) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        record.chat_allowed = false;
        record.proactive_text_allowed = false;
        record.grant_nonce = None;
        record.summary_grant = None;
        self.write_protected(&record)
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn summary_markers_match(&self, grant: &SummaryGrant) -> bool {
        self.marker_matches(CHAT_GRANT_MARKER, &grant.chat_nonce)
            && self.voice_marker_matches(&grant.voice_nonce)
            && self.marker_matches("summary-grant", &grant.nonce)
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn remembered_summary(&self, record: &VaultRecord) -> Option<SummaryGrant> {
        if !self.scope_matches(record) || !record.chat_allowed {
            return None;
        }
        record
            .summary_grant
            .as_ref()
            .filter(|grant| {
                record.grant_nonce.as_ref() == Some(&grant.chat_nonce)
                    && record.voice_grant.as_ref().is_some_and(|voice| {
                        voice.nonce == grant.voice_nonce && Self::valid_voice_grant(voice)
                    })
                    && self.read().is_ok_and(|current| {
                        current.scope == record.scope
                            && current.chat_allowed
                            && current.grant_nonce == record.grant_nonce
                            && current.voice_grant == record.voice_grant
                            && current.summary_grant.as_ref() == Some(*grant)
                    })
                    && self.summary_markers_match(grant)
            })
            .cloned()
    }

    #[cfg(all(
        feature = "web-onboarding",
        any(feature = "native-calls", all(test, unix))
    ))]
    pub(super) fn remember_summary(
        &self,
        record: &mut VaultRecord,
        grant: SummaryGrant,
    ) -> Result<()> {
        self.remember_summary_with_publish(record, grant, atomic_private_write)
    }

    #[cfg(all(
        feature = "web-onboarding",
        any(feature = "native-calls", all(test, unix))
    ))]
    fn remember_summary_with_publish(
        &self,
        record: &mut VaultRecord,
        mut grant: SummaryGrant,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.refresh_protected_record(record)?;
        ensure!(
            record.chat_allowed
                && record.grant_nonce.as_ref() == Some(&grant.chat_nonce)
                && record
                    .voice_grant
                    .as_ref()
                    .is_some_and(|voice| voice.nonce == grant.voice_nonce),
            "Telegram summary requires current Chat and Voice grants"
        );
        if clear_summary_grant_marker(&self.root).is_err() {
            let _ = self.revoke_summary_record(&record.scope);
            anyhow::bail!("Telegram remembered summary marker could not be retired");
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| anyhow::Error::msg("Telegram summary grant nonce unavailable"))?;
        grant.nonce = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let nonce = grant.nonce.clone();
        record.summary_grant = Some(grant);
        self.write_protected(record)?;
        if publish(&self.root, "summary-grant", nonce.as_bytes()).is_err() {
            let marker = clear_summary_grant_marker(&self.root);
            record.summary_grant = None;
            let protected = self.write_protected(record);
            ensure!(
                marker.is_ok() || protected.is_ok(),
                "Telegram summary grant outcome unknown"
            );
            anyhow::bail!("Telegram summary grant publication failed");
        }
        Ok(())
    }

    #[cfg(all(
        feature = "web-onboarding",
        any(feature = "native-calls", all(test, unix))
    ))]
    pub(super) fn revoke_summary_record(&self, scope: &EnrollmentScope) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        record.summary_grant = None;
        self.write_protected(&record)
    }
}

#[cfg(all(test, unix, feature = "web-onboarding"))]
mod tests {
    use super::*;
    #[test]
    fn protected_scope_rejects_changed_owner_generation_library_but_not_voice_provider() {
        use std::os::unix::fs::PermissionsExt;
        use zeroclaw_config::schema::{AliasedAgentConfig, TelegramAccountConfig};
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let library = root.join("not-loaded-native-fixture");
        fs::write(&library, b"fixture v1").unwrap();
        let provider = SpeechToSpeechProviderRef::new("gpt_live_subscription.personal");
        let scope = EnrollmentScope {
            alias: "private".into(),
            agent: "owner".into(),
            operator: "test-operator".into(),
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
            api_id: 1,
            native_library: library.clone(),
            native_digest: digest_library(&library).unwrap(),
            state_directory: root.clone(),
        };
        let mut cfg = Config::default();
        cfg.agents.insert(
            "owner".into(),
            AliasedAgentConfig {
                channels: vec!["telegram_account.private".into()],
                ..Default::default()
            },
        );
        cfg.providers
            .speech_to_speech
            .gpt_live_subscription
            .insert("personal".into(), Default::default());
        cfg.providers
            .speech_to_speech
            .gpt_live_subscription
            .insert("other".into(), Default::default());
        cfg.channels.telegram_account.insert(
            "private".into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 1,
                self_id: 11,
                api_id: 1,
                native_library: library.to_str().unwrap().into(),
                state_directory: root.to_str().unwrap().into(),
                voice_provider: Some(provider.clone()),
                excluded_tools: Vec::new(),
                stream_mode: Default::default(),
                trusted_dm_users: Vec::new(),
                trusted_groups: Vec::new(),
                web_vault: Some(VAULT_FORMAT.into()),
            },
        );
        assert!(
            scope.validate_config(&cfg).is_err(),
            "an enrolled account without a bound peer must not activate"
        );
        cfg.peer_groups.insert(
            "custom".into(),
            zeroclaw_config::multi_agent::PeerGroupConfig {
                channel: "telegram_account.private".into(),
                external_peers: vec!["42".into()],
                ..Default::default()
            },
        );
        assert!(scope.validate_config(&cfg).is_ok());
        let mut other_alias = cfg.clone();
        other_alias.peer_groups.get_mut("custom").unwrap().channel =
            "telegram_account.other".into();
        assert!(scope.validate_config(&other_alias).is_err());
        let mut multiple = cfg.clone();
        multiple
            .peer_groups
            .get_mut("custom")
            .unwrap()
            .external_peers
            .push("43".into());
        assert!(scope.validate_config(&multiple).is_err());
        let mut denied = cfg.clone();
        denied.peer_groups.insert(
            "deny".into(),
            zeroclaw_config::multi_agent::PeerGroupConfig {
                channel: "telegram_account".into(),
                ignore: vec!["*".into()],
                ..Default::default()
            },
        );
        assert!(scope.validate_config(&denied).is_err());
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .account_generation = 2;
        assert!(scope.validate_config(&cfg).is_err());
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .account_generation = 1;
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = Some(SpeechToSpeechProviderRef::new(
            "gpt_live_subscription.other",
        ));
        assert!(scope.validate_config(&cfg).is_ok());
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .voice_provider = Some(provider);
        cfg.agents.get_mut("owner").unwrap().enabled = false;
        assert!(scope.validate_config(&cfg).is_err());
        cfg.agents.get_mut("owner").unwrap().enabled = true;
        assert!(scope.validate_config(&cfg).is_ok());
        fs::write(&library, b"fixture v2").unwrap();
        assert!(scope.validate_config(&cfg).is_err());
    }

    #[test]
    fn explicit_file_vault_keeps_database_key_and_grant_out_of_plaintext() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let vault = Vault::open(&root, &root, "test").unwrap();
        let key = new_database_key().unwrap();
        let mut record = VaultRecord {
            scope: EnrollmentScope {
                alias: "test".into(),
                agent: "owner".into(),
                operator: "operator".into(),
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: root.join("unloaded-library"),
                native_digest: [0; 32],
                state_directory: root.clone(),
            },
            backend: VAULT_FORMAT.into(),
            api_hash: "fixture-secret".into(),
            database_key: key.to_vec(),
            chat_allowed: false,
            proactive_text_allowed: false,
            grant_nonce: None,
            voice_requested: false,
            voice_grant: None,
            summary_grant: None,
        };
        // A pre-voice serialized vault is accepted without creating Voice.
        let mut legacy = serde_json::to_value(&record).unwrap();
        // Existing experimental protected account scope carried the selected voice profile.
        legacy["scope"]["voice_provider"] = "gpt_live_subscription.personal".into();
        legacy.as_object_mut().unwrap().remove("voice_grant");
        assert!(
            serde_json::from_value::<VaultRecord>(legacy)
                .unwrap()
                .voice_grant
                .is_none()
        );
        // Old development Chat markers never authorize the expanded
        // supported-private-content consent, with or without capability fields.
        for has_flags in [false, true] {
            let mut old = serde_json::to_value(&record).unwrap();
            old["chat_allowed"] = true.into();
            old["grant_nonce"] = "0123456789abcdef0123456789abcdef".into();
            if has_flags {
                old["scope"]["capabilities"] = serde_json::json!({"photos":false});
            } else {
                old["scope"].as_object_mut().unwrap().remove("capabilities");
            }
            vault
                .write_bytes(&serde_json::to_vec(&old).unwrap())
                .unwrap();
            atomic_private_write(&root, "chat-grant", b"0123456789abcdef0123456789abcdef").unwrap();
            let old_record = vault.read().unwrap();
            assert_eq!(old_record.database_key.as_slice(), key.as_slice());
            assert!(!vault.remembered(&old_record));
        }
        vault.remember(&mut record, false).unwrap();
        let mut legacy = serde_json::to_value(&record).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("proactive_text_allowed");
        vault
            .write_bytes(&serde_json::to_vec(&legacy).unwrap())
            .unwrap();
        let legacy = vault.read().unwrap();
        assert!(vault.remembered(&legacy));
        assert!(!legacy.proactive_text_allowed);
        vault.remember(&mut record, true).unwrap();
        let mut legacy = serde_json::to_value(&record).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("proactive_text_allowed");
        let legacy = serde_json::from_value::<VaultRecord>(legacy).unwrap();
        assert!(legacy.chat_allowed);
        assert!(!legacy.proactive_text_allowed);
        // A stale snapshot with a different bit cannot match the live marker.
        assert!(!vault.remembered(&legacy));
        assert!(vault.read().unwrap().proactive_text_allowed);
        let encrypted = fs::read_to_string(root.join("web-vault.enc")).unwrap();
        assert!(encrypted.starts_with("enc2:"));
        assert!(!encrypted.contains("fixture-secret"));
        assert!(vault.remembered(&vault.read().unwrap()));
        assert_eq!(
            vault.read().unwrap().database_key.as_slice(),
            key.as_slice()
        );
        // Vault still contains the old true record. Removing the separate
        // marker alone prevents auto-restore, including temporary vault failure.
        clear_grant_marker(&root).unwrap();
        assert!(vault.read().unwrap().chat_allowed);
        assert!(!vault.remembered(&vault.read().unwrap()));
        vault.remember(&mut record, true).unwrap();
        // Conversely a failed marker removal cannot restore a revoked record.
        let stale_chat = vault.read().unwrap();
        vault.revoke_record(&record.scope).unwrap();
        assert!(!vault.remembered(&stale_chat));
        assert!(!vault.remembered(&vault.read().unwrap()));
        // A marker rename can be visible even if a later directory sync
        // reports failure. The production remember helper must roll it back.
        let failed = vault.remember_with_publish(&mut record, true, |root, name, bytes| {
            atomic_private_write(root, name, bytes)?;
            Err(anyhow::Error::msg(
                "injected post-rename durability failure",
            ))
        });
        assert!(failed.is_err());
        assert!(!root.join(CHAT_GRANT_MARKER).exists());
        assert!(!vault.read().unwrap().chat_allowed);
        assert!(!vault.read().unwrap().proactive_text_allowed);
        assert!(!vault.remembered(&vault.read().unwrap()));
        // Voice uses the same two independent positive halves, separate from Chat.
        vault.remember(&mut record, true).unwrap();
        let provider = SpeechToSpeechProviderRef::new("gpt_live_subscription.personal");
        let grant = || VoiceGrant {
            provider: Some(provider.clone()),
            profile: "openai-codex:fixture".into(),
            credential_kind: None,
            config_digest: [7; 32],
            account_binding: Some([8; 32]),
            nonce: String::new(),
        };
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        let mut wrong_grant = grant();
        wrong_grant.provider = Some(SpeechToSpeechProviderRef::new(
            "gpt_live_subscription.other",
        ));
        assert!(
            vault
                .remember_voice(&mut record, &provider, wrong_grant)
                .is_err()
        );
        assert!(vault.remembered(&vault.read().unwrap()));
        vault
            .remember_voice(&mut record, &provider, grant())
            .unwrap();
        assert!(vault.read().unwrap().voice_requested);
        assert_eq!(
            vault
                .remembered_voice(&vault.read().unwrap())
                .unwrap()
                .profile,
            "openai-codex:fixture"
        );
        let make_summary = |record: &VaultRecord| SummaryGrant {
            provider_ref: "openai.summary".into(),
            model: "fixture".into(),
            route_digest: [9; 32],
            chat_nonce: record.grant_nonce.clone().unwrap(),
            voice_nonce: record.voice_grant.as_ref().unwrap().nonce.clone(),
            nonce: String::new(),
        };
        let summary = make_summary(&record);
        let failed =
            vault.remember_summary_with_publish(&mut record, summary, |root, name, bytes| {
                atomic_private_write(root, name, bytes)?;
                anyhow::bail!("injected post-rename summary durability failure")
            });
        assert!(failed.is_err());
        assert!(vault.remembered_summary(&vault.read().unwrap()).is_none());
        let summary = make_summary(&record);
        vault.remember_summary(&mut record, summary).unwrap();
        assert!(vault.remembered_summary(&vault.read().unwrap()).is_some());
        let stale_summary = vault.read().unwrap();
        clear_summary_grant_marker(&root).unwrap();
        assert!(vault.remembered_summary(&stale_summary).is_none());
        let summary = make_summary(&record);
        vault.remember_summary(&mut record, summary).unwrap();
        let stale_summary = vault.read().unwrap();
        vault
            .remember_voice(&mut record, &provider, grant())
            .unwrap();
        assert!(vault.remembered_summary(&stale_summary).is_none());
        assert!(vault.remembered_summary(&vault.read().unwrap()).is_none());
        let summary = make_summary(&record);
        vault.remember_summary(&mut record, summary).unwrap();
        let stale_summary = vault.read().unwrap();
        vault.remember(&mut record, false).unwrap();
        assert!(vault.remembered_summary(&stale_summary).is_none());
        assert!(vault.remembered_summary(&vault.read().unwrap()).is_none());
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_some());
        let read = vault.read().unwrap();
        let selected = provider.as_ref().unwrap();
        assert!(vault.remembered_voice_matching(
            &read,
            selected,
            "openai-codex:fixture",
            [7; 32],
            [8; 32]
        ));
        assert!(!vault.remembered_voice_matching(
            &read,
            selected,
            "openai-codex:other",
            [7; 32],
            [8; 32]
        ));
        assert!(!vault.remembered_voice_matching(
            &read,
            selected,
            "openai-codex:fixture",
            [9; 32],
            [8; 32]
        ));
        assert!(!vault.remembered_voice_matching(
            &read,
            selected,
            "openai-codex:fixture",
            [7; 32],
            [9; 32]
        ));
        let wrong = zeroclaw_config::providers::SpeechToSpeechProviderRef::new(
            "gpt_live_subscription.other",
        );
        assert!(!vault.remembered_voice_matching(
            &read,
            &wrong,
            "openai-codex:fixture",
            [7; 32],
            [8; 32]
        ));
        let same_dir_wrong_alias = Vault::open(&root, &root, "other").unwrap();
        assert!(same_dir_wrong_alias.read().is_err());
        let mut no_grants = vault.read().unwrap();
        no_grants.chat_allowed = false;
        no_grants.proactive_text_allowed = false;
        no_grants.grant_nonce = None;
        no_grants.voice_grant = None;
        assert!(same_dir_wrong_alias.write(&no_grants).is_err());
        let mut legacy_grant = serde_json::to_value(&record).unwrap();
        legacy_grant["voice_grant"]
            .as_object_mut()
            .unwrap()
            .remove("provider");
        let legacy = serde_json::from_value::<VaultRecord>(legacy_grant).unwrap();
        assert!(vault.remembered_voice(&legacy).is_none());
        assert!(vault.remembered(&legacy));
        clear_voice_grant_marker(&root).unwrap();
        assert!(vault.read().unwrap().voice_grant.is_some());
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
        vault
            .remember_voice(&mut record, &provider, grant())
            .unwrap();
        let stale_voice = vault.read().unwrap();
        vault.revoke_voice_record(&record.scope).unwrap();
        let retained = vault.read().unwrap();
        assert!(retained.voice_requested);
        assert!(retained.voice_grant.is_none());
        assert!(vault.remembered(&retained));
        vault.set_voice_requested(&record.scope, false).unwrap();
        assert!(!vault.read().unwrap().voice_requested);
        assert!(vault.remembered_voice(&stale_voice).is_none());
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
        let failed = vault.remember_voice_with_publish(
            &mut record,
            &provider,
            grant(),
            |root, name, bytes| {
                atomic_private_write(root, name, bytes)?;
                Err(anyhow::Error::msg(
                    "injected post-rename voice durability failure",
                ))
            },
        );
        assert!(failed.is_err());
        assert!(!root.join("voice-grant").exists());
        assert!(vault.read().unwrap().voice_grant.is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
    }
}
