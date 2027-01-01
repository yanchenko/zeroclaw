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
use zeroclaw_config::{
    providers::SpeechToSpeechProviderRef,
    schema::{Config, TelegramAccountCapabilities},
    secrets::SecretStore,
};
use zeroize::{Zeroize, Zeroizing};

pub(super) use zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT as VAULT_FORMAT;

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
    #[serde(default)]
    pub voice_provider: Option<SpeechToSpeechProviderRef>,
    #[serde(default)]
    pub capabilities: TelegramAccountCapabilities,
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
        let profile = config.telegram_account_web_profile(&self.alias, &self.agent)?;
        ensure!(
            !self.operator.is_empty()
                && profile.account_generation == self.account_generation
                && profile.self_id == self.self_id
                && profile.owner_id == self.owner_id
                && profile.owner_chat_id == self.owner_chat_id
                && profile.api_id == self.api_id
                && profile.voice_provider == self.voice_provider
                && profile.capabilities == self.capabilities
                && Path::new(&profile.state_directory).canonicalize()? == self.state_directory
                && Path::new(&profile.native_library).canonicalize()? == self.native_library,
            "Telegram protected enrollment no longer matches configuration"
        );
        ensure!(
            digest_library(&self.native_library)? == self.native_digest,
            "Telegram native library trust changed"
        );
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct VoiceGrant {
    /// A legacy untyped voice marker is never sufficient to restore Voice.
    #[serde(default)]
    pub provider: Option<SpeechToSpeechProviderRef>,
    pub profile: String,
    pub config_digest: [u8; 32],
    #[serde(default)]
    pub account_binding: Option<[u8; 32]>,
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
    #[serde(default)]
    pub voice_grant: Option<VoiceGrant>,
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

pub(super) fn private_dir(path: &Path, create: bool) -> Result<PathBuf> {
    ensure!(
        path.is_absolute(),
        "Telegram private directory must be absolute"
    );
    if create && !path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        #[cfg(not(unix))]
        anyhow::bail!("Telegram web vault platform unsupported");
    }
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Telegram private directory invalid"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "Telegram private directory permissions invalid"
        );
    }
    Ok(path.canonicalize()?)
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

#[cfg(feature = "web-onboarding")]
pub(super) fn clear_grant_marker(root: &Path) -> Result<()> {
    clear_named_grant_marker(root, "chat-grant")
}
#[cfg(feature = "web-onboarding")]
pub(super) fn clear_voice_grant_marker(root: &Path) -> Result<()> {
    clear_named_grant_marker(root, "voice-grant")
}
#[cfg(feature = "web-onboarding")]
fn clear_named_grant_marker(root: &Path, name: &str) -> Result<()> {
    let root = private_dir(root, false)?;
    match fs::remove_file(root.join(name)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    fs::File::open(root)?.sync_all()?;
    Ok(())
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
    pub agent: String,
    /// Resume is bound to the same local principal; an old unbound pending
    /// record cannot be treated as authority for saved credentials.
    pub operator: String,
    #[serde(default)]
    pub voice_provider: Option<SpeechToSpeechProviderRef>,
    #[serde(default)]
    pub capabilities: TelegramAccountCapabilities,
    pub api_id: i32,
    pub generation: u64,
    pub library_digest: [u8; 32],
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
        let record: VaultRecord = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::Error::msg("Telegram vault malformed"))?;
        ensure!(self.scope_matches(&record), "Telegram vault scope mismatch");
        Ok(record)
    }
    fn read_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let path = self.root.join(self.filename());
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 65536,
            "Telegram vault file invalid"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o077 == 0,
                "Telegram vault permissions invalid"
            );
        }
        let encrypted = fs::read_to_string(path)?;
        ensure!(
            encrypted.starts_with("enc2:"),
            "Telegram vault encryption absent"
        );
        let bytes = Zeroizing::new(
            SecretStore::new(&self.config_dir, true)
                .decrypt(&encrypted)?
                .into_bytes(),
        );
        ensure!(bytes.len() <= 32768, "Telegram vault record too large");
        Ok(bytes)
    }
    #[cfg(feature = "web-onboarding")]
    pub fn write(&self, record: &VaultRecord) -> Result<()> {
        // Enrollment publication may save credentials but cannot write a
        // positive grant. Only the marker-coupled operations below may.
        ensure!(
            !record.chat_allowed
                && !record.proactive_text_allowed
                && record.grant_nonce.is_none()
                && record.voice_grant.is_none(),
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
    /// private positive grant marker. Removal of either is fail-closed.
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
        }) && self.marker_matches("chat-grant", nonce)
    }

    #[cfg(feature = "web-onboarding")]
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
            *record = current;
        } else {
            ensure!(
                !record.chat_allowed
                    && !record.proactive_text_allowed
                    && record.grant_nonce.is_none()
                    && record.voice_grant.is_none(),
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
        record.proactive_text_allowed = proactive_text_allowed;
        record.grant_nonce = Some(nonce.clone());
        self.write_protected(record)?;
        if publish(&self.root, "chat-grant", nonce.as_bytes()).is_err() {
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
                Self::voice_grant_matches_scope(record, grant)
                    && self.read().is_ok_and(|current| {
                        current.scope == record.scope
                            && current.voice_grant.as_ref() == Some(*grant)
                    })
                    && self.marker_matches("voice-grant", &grant.nonce)
            })
            .cloned()
    }

    fn voice_grant_matches_scope(record: &VaultRecord, grant: &VoiceGrant) -> bool {
        // The existing durable account-binding contract supports managed GPT
        // subscription only. Other selected provider types are not grants.
        grant.provider.as_ref().is_some_and(|provider| {
            provider
                .as_str()
                .strip_prefix("gpt_live.")
                .is_some_and(|alias| !alias.is_empty())
                && Some(provider) == record.scope.voice_provider.as_ref()
        }) && grant
            .profile
            .strip_prefix("openai-codex:")
            .is_some_and(|name| {
                !name.is_empty()
                    && name.len() <= 128
                    && !name
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == ':')
            })
            && grant.account_binding.is_some()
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

    #[cfg(test)]
    fn remember_voice(&self, record: &mut VaultRecord, grant: VoiceGrant) -> Result<()> {
        self.remember_voice_with_publish(record, grant, atomic_private_write)
    }

    #[cfg(test)]
    fn remember_voice_with_publish(
        &self,
        record: &mut VaultRecord,
        mut grant: VoiceGrant,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.refresh_protected_record(record)?;
        ensure!(
            Self::voice_grant_matches_scope(record, &grant),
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
        self.write_protected(&record)
    }

    #[cfg(feature = "web-onboarding")]
    pub fn revoke_record(&self, scope: &EnrollmentScope) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        record.chat_allowed = false;
        record.proactive_text_allowed = false;
        record.grant_nonce = None;
        self.write_protected(&record)
    }
}

#[cfg(all(test, unix, feature = "web-onboarding"))]
mod tests {
    use super::*;
    #[test]
    fn protected_scope_rejects_changed_owner_generation_provider_and_library() {
        use std::os::unix::fs::PermissionsExt;
        use zeroclaw_config::schema::{AliasedAgentConfig, TelegramAccountConfig};
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let library = root.join("not-loaded-native-fixture");
        fs::write(&library, b"fixture v1").unwrap();
        let provider = SpeechToSpeechProviderRef::new("gpt_live.personal");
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
            voice_provider: Some(provider.clone()),
            capabilities: Default::default(),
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
            .gpt_live
            .insert("personal".into(), Default::default());
        cfg.providers
            .speech_to_speech
            .gpt_live
            .insert("other".into(), Default::default());
        cfg.channels.telegram_account.insert(
            "private".into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: library.to_str().unwrap().into(),
                state_directory: root.to_str().unwrap().into(),
                voice_provider: Some(provider.clone()),
                capabilities: Default::default(),
                excluded_tools: Vec::new(),
                web_vault: Some(VAULT_FORMAT.into()),
            },
        );
        assert!(scope.validate_config(&cfg).is_ok());
        let mut legacy = serde_json::to_value(&scope).unwrap();
        legacy.as_object_mut().unwrap().remove("capabilities");
        let old_scope: EnrollmentScope = serde_json::from_value(legacy).unwrap();
        assert_eq!(old_scope.capabilities, Default::default());
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .capabilities
            .photos = true;
        assert!(scope.validate_config(&cfg).is_err());
        cfg.channels
            .telegram_account
            .get_mut("private")
            .unwrap()
            .capabilities
            .photos = false;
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
            .voice_provider = Some(SpeechToSpeechProviderRef::new("gpt_live.other"));
        assert!(scope.validate_config(&cfg).is_err());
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
                voice_provider: Some(SpeechToSpeechProviderRef::new("gpt_live.personal")),
                capabilities: Default::default(),
            },
            backend: VAULT_FORMAT.into(),
            api_hash: "fixture-secret".into(),
            database_key: key.to_vec(),
            chat_allowed: false,
            proactive_text_allowed: false,
            grant_nonce: None,
            voice_grant: None,
        };
        // A pre-voice serialized vault is accepted without creating Voice.
        let mut legacy = serde_json::to_value(&record).unwrap();
        legacy.as_object_mut().unwrap().remove("voice_grant");
        assert!(
            serde_json::from_value::<VaultRecord>(legacy)
                .unwrap()
                .voice_grant
                .is_none()
        );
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
        assert!(!root.join("chat-grant").exists());
        assert!(!vault.read().unwrap().chat_allowed);
        assert!(!vault.read().unwrap().proactive_text_allowed);
        assert!(!vault.remembered(&vault.read().unwrap()));
        // Voice uses the same two independent positive halves, separate from Chat.
        vault.remember(&mut record, true).unwrap();
        let provider = record.scope.voice_provider.clone();
        let grant = || VoiceGrant {
            provider: provider.clone(),
            profile: "openai-codex:fixture".into(),
            config_digest: [7; 32],
            account_binding: Some([8; 32]),
            nonce: String::new(),
        };
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        let mut wrong_grant = grant();
        wrong_grant.provider = Some(SpeechToSpeechProviderRef::new("gpt_live.other"));
        assert!(vault.remember_voice(&mut record, wrong_grant).is_err());
        assert!(vault.remembered(&vault.read().unwrap()));
        vault.remember_voice(&mut record, grant()).unwrap();
        assert_eq!(
            vault
                .remembered_voice(&vault.read().unwrap())
                .unwrap()
                .profile,
            "openai-codex:fixture"
        );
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
        let wrong = zeroclaw_config::providers::SpeechToSpeechProviderRef::new("gpt_live.other");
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
        vault.remember_voice(&mut record, grant()).unwrap();
        let stale_voice = vault.read().unwrap();
        vault.revoke_voice_record(&record.scope).unwrap();
        assert!(vault.remembered_voice(&stale_voice).is_none());
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
        let failed =
            vault.remember_voice_with_publish(&mut record, grant(), |root, name, bytes| {
                atomic_private_write(root, name, bytes)?;
                Err(anyhow::Error::msg(
                    "injected post-rename voice durability failure",
                ))
            });
        assert!(failed.is_err());
        assert!(!root.join("voice-grant").exists());
        assert!(vault.read().unwrap().voice_grant.is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
    }
}
