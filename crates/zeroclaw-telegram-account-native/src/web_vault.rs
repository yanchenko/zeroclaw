//! Local operator vault for ordinary Telegram enrollment. Raw credentials
//! never enter the general config document or dashboard response.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroclaw_config::secrets::SecretStore;
use zeroize::{Zeroize, Zeroizing};

pub(super) const VAULT_FORMAT: &str = "encrypted_file";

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
    pub voice_channel: Option<String>,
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
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct VoiceGrant {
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

pub(super) fn digest_library(path: &Path) -> Result<[u8; 32]> {
    ensure!(path.is_absolute(), "Telegram native library path invalid");
    let canonical = path.canonicalize()?;
    ensure!(
        canonical == path && canonical.is_file(),
        "Telegram native library path changed"
    );
    let mut file = fs::File::open(canonical)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 32768];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(digest.finalize().into())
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
    pending: bool,
}
#[cfg(feature = "web-onboarding")]
#[derive(Serialize, Deserialize)]
pub(super) struct PendingCredentials {
    pub alias: String,
    pub agent: String,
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
            zeroclaw_config::helpers::validate_alias_key(alias).is_ok(),
            "Telegram alias invalid"
        );
        let root = private_dir(state, false)?;
        let config_dir = config_dir.canonicalize()?;
        Ok(Self {
            root,
            config_dir,
            pending: false,
        })
    }
    #[cfg(feature = "web-onboarding")]
    fn pending(&self) -> Self {
        Self {
            root: self.root.clone(),
            config_dir: self.config_dir.clone(),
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
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::Error::msg("Telegram pending credentials malformed"))
    }
    #[cfg(feature = "web-onboarding")]
    pub fn write_pending(&self, record: &PendingCredentials) -> Result<()> {
        let bytes = Zeroizing::new(
            serde_json::to_vec(record)
                .map_err(|_| anyhow::Error::msg("Telegram pending credentials malformed"))?,
        );
        self.pending().write_bytes(&bytes)
    }
    pub fn read(&self) -> Result<VaultRecord> {
        let bytes = self.read_bytes()?;
        let record: VaultRecord = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::Error::msg("Telegram vault malformed"))?;
        ensure!(
            record.backend == VAULT_FORMAT && record.scope.state_directory == self.root,
            "Telegram vault scope mismatch"
        );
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
        ensure!(
            record.backend == VAULT_FORMAT && record.scope.state_directory == self.root,
            "Telegram vault scope mismatch"
        );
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

    /// An absent record is the only case where foreground prompts are allowed.
    pub fn record_exists(&self) -> Result<bool> {
        match fs::symlink_metadata(self.root.join(self.filename())) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Publish the first encrypted record without replacing an existing item.
    #[cfg(feature = "remember-credentials")]
    pub fn write_new(&self, record: &VaultRecord) -> Result<()> {
        ensure!(
            record.backend == VAULT_FORMAT && record.scope.state_directory == self.root,
            "Telegram vault scope mismatch"
        );
        let plaintext = Zeroizing::new(
            serde_json::to_string(record)
                .map_err(|_| anyhow::Error::msg("Telegram vault serialization failed"))?,
        );
        let cipher = SecretStore::new(&self.config_dir, true).encrypt_required(&plaintext)?;
        ensure!(
            cipher.starts_with("enc2:") && cipher.len() <= 65536,
            "Telegram vault encryption unavailable"
        );
        let mut file = tempfile::NamedTempFile::new_in(&self.root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                file.as_file().metadata()?.permissions().mode() & 0o077 == 0,
                "Telegram vault file permissions invalid"
            );
        }
        file.write_all(cipher.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(self.root.join(self.filename()))
            .map_err(|_| anyhow::Error::msg("Telegram vault first publication refused"))?;
        #[cfg(unix)]
        fs::File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    /// Durable opt-in requires BOTH the protected exact record and this
    /// private positive grant marker. Removal of either is fail-closed.
    #[cfg(feature = "web-onboarding")]
    pub fn remembered(&self, record: &VaultRecord) -> bool {
        if !record.chat_allowed {
            return false;
        }
        let Some(nonce) = record.grant_nonce.as_deref() else {
            return false;
        };
        self.marker_matches("chat-grant", nonce)
    }

    #[cfg(feature = "web-onboarding")]
    fn marker_matches(&self, name: &str, nonce: &str) -> bool {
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

    /// Store the exact protected record, then publish a fresh positive marker.
    /// An interrupted or failed publication cannot create a remembered grant.
    #[cfg(feature = "web-onboarding")]
    pub fn remember(&self, record: &mut VaultRecord) -> Result<()> {
        self.remember_with_publish(record, atomic_private_write)
    }

    #[cfg(feature = "web-onboarding")]
    fn remember_with_publish(
        &self,
        record: &mut VaultRecord,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
        if clear_grant_marker(&self.root).is_err() {
            let _ = self.revoke_record(&record.scope);
            anyhow::bail!("Telegram remembered grant marker could not be retired");
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| anyhow::Error::msg("Telegram grant nonce unavailable"))?;
        let nonce = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        record.chat_allowed = true;
        record.grant_nonce = Some(nonce.clone());
        self.write(record)?;
        if publish(&self.root, "chat-grant", nonce.as_bytes()).is_err() {
            // A rename may already be visible even when the directory sync
            // reports failure. Retire BOTH halves; either confirmed cleanup
            // denies auto-restore. Never report success on uncertain storage.
            let marker = clear_grant_marker(&self.root);
            record.chat_allowed = false;
            record.grant_nonce = None;
            let protected = self.write(record);
            if marker.is_err() && protected.is_err() {
                anyhow::bail!("Telegram remembered grant outcome unknown");
            }
            anyhow::bail!("Telegram remembered grant publication failed");
        }
        Ok(())
    }
    #[cfg(feature = "web-onboarding")]
    pub fn remembered_voice(&self, record: &VaultRecord) -> Option<VoiceGrant> {
        record
            .voice_grant
            .as_ref()
            .filter(|grant| {
                grant.account_binding.is_some() && self.marker_matches("voice-grant", &grant.nonce)
            })
            .cloned()
    }

    #[cfg(feature = "web-onboarding")]
    pub fn remember_voice(&self, record: &mut VaultRecord, grant: VoiceGrant) -> Result<()> {
        self.remember_voice_with_publish(record, grant, atomic_private_write)
    }

    #[cfg(feature = "web-onboarding")]
    fn remember_voice_with_publish(
        &self,
        record: &mut VaultRecord,
        mut grant: VoiceGrant,
        publish: impl FnOnce(&Path, &str, &[u8]) -> Result<()>,
    ) -> Result<()> {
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
        self.write(record)?;
        if publish(&self.root, "voice-grant", nonce.as_bytes()).is_err() {
            let marker = clear_voice_grant_marker(&self.root);
            record.voice_grant = None;
            let protected = self.write(record);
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
        self.write(&record)
    }

    #[cfg(feature = "web-onboarding")]
    pub fn revoke_record(&self, scope: &EnrollmentScope) -> Result<()> {
        let mut record = self.read()?;
        ensure!(&record.scope == scope, "Telegram protected scope changed");
        record.chat_allowed = false;
        record.grant_nonce = None;
        self.write(&record)
    }
}

#[cfg(all(test, unix, feature = "web-onboarding"))]
mod tests {
    use super::*;
    #[test]
    fn vault_open_uses_canonical_account_alias_grammar() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let limit = "a".repeat(63);
        let too_long = "a".repeat(64);
        for alias in ["local", "local_2", limit.as_str()] {
            assert!(Vault::open(&root, &root, alias).is_ok());
        }
        // An invalid alias must deny before even probing a nonexistent state directory.
        for alias in ["Bad-Alias", "foo__bar", "_bad", "bad_", too_long.as_str()] {
            let error = Vault::open(&root, &root.join("nonexistent"), alias)
                .err()
                .expect("invalid alias must deny");
            assert_eq!(error.to_string(), "Telegram alias invalid");
        }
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
                voice_channel: None,
            },
            backend: VAULT_FORMAT.into(),
            api_hash: "fixture-secret".into(),
            database_key: key.to_vec(),
            chat_allowed: false,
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
        vault.remember(&mut record).unwrap();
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
        vault.remember(&mut record).unwrap();
        // Conversely a failed marker removal cannot restore a revoked record.
        vault.revoke_record(&record.scope).unwrap();
        assert!(!vault.remembered(&vault.read().unwrap()));
        // A marker rename can be visible even if a later directory sync
        // reports failure. The production remember helper must roll it back.
        let failed = vault.remember_with_publish(&mut record, |root, name, bytes| {
            atomic_private_write(root, name, bytes)?;
            Err(anyhow::Error::msg(
                "injected post-rename durability failure",
            ))
        });
        assert!(failed.is_err());
        assert!(!root.join("chat-grant").exists());
        assert!(!vault.read().unwrap().chat_allowed);
        assert!(!vault.remembered(&vault.read().unwrap()));
        // Voice uses the same two independent positive halves, separate from Chat.
        vault.remember(&mut record).unwrap();
        let grant = || VoiceGrant {
            profile: "openai-codex:fixture".into(),
            config_digest: [7; 32],
            account_binding: Some([8; 32]),
            nonce: String::new(),
        };
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        vault.remember_voice(&mut record, grant()).unwrap();
        assert_eq!(
            vault
                .remembered_voice(&vault.read().unwrap())
                .unwrap()
                .profile,
            "openai-codex:fixture"
        );
        clear_voice_grant_marker(&root).unwrap();
        assert!(vault.read().unwrap().voice_grant.is_some());
        assert!(vault.remembered_voice(&vault.read().unwrap()).is_none());
        assert!(vault.remembered(&vault.read().unwrap()));
        vault.remember_voice(&mut record, grant()).unwrap();
        vault.revoke_voice_record(&record.scope).unwrap();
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
