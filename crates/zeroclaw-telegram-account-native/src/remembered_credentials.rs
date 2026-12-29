//! Explicit local foreground credentials using ZeroClaw's existing SecretStore.
//! The same protected enrollment record is shared with web onboarding,
//! but this foreground record never grants or remembers Chat or Voice.
use super::{ExistingSessionParameters, NativeHostControl};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroclaw_config::secrets::SecretStore;
use zeroize::{Zeroize, Zeroizing};

const OPERATOR: &str = "foreground-local";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Scope {
    alias: String,
    agent: String,
    operator: String,
    account_generation: u64,
    self_id: u64,
    owner_id: u64,
    owner_chat_id: u64,
    api_id: i32,
    native_library: PathBuf,
    native_digest: [u8; 32],
    state_directory: PathBuf,
    voice_channel: Option<String>,
}
impl Scope {
    fn enrollment(&self) -> AccountEnrollment {
        AccountEnrollment {
            account_generation: self.account_generation,
            self_id: self.self_id,
            owner_id: self.owner_id,
            owner_chat_id: self.owner_chat_id,
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Record {
    scope: Scope,
    backend: String,
    api_hash: String,
    database_key: Vec<u8>,
    chat_allowed: bool,
    grant_nonce: Option<String>,
}
impl Drop for Record {
    fn drop(&mut self) {
        self.api_hash.zeroize();
        self.database_key.zeroize();
    }
}

fn digest_library(path: &Path) -> Result<[u8; 32]> {
    let mut file = std::fs::File::open(path)?;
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

/// Exact local profile identity, with no credentials in its fields or Debug.
pub struct ForegroundCredentialScope {
    scope: Scope,
    config_dir: PathBuf,
}
impl ForegroundCredentialScope {
    #[expect(
        clippy::too_many_arguments,
        reason = "one exact existing CLI enrollment scope"
    )]
    pub fn new(
        config_path: &Path,
        alias: &str,
        agent: &str,
        enrollment: AccountEnrollment,
        api_id: i32,
        library: &Path,
        state_directory: &Path,
        voice_channel: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            !alias.is_empty()
                && alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Telegram secret store alias invalid"
        );
        let config = config_path
            .parent()
            .ok_or_else(|| anyhow::Error::msg("Telegram config directory absent"))?
            .canonicalize()?;
        let library = library.canonicalize()?;
        let state_directory = state_directory.canonicalize()?;
        ensure!(
            library.is_file() && state_directory.is_dir(),
            "Telegram secret store profile path invalid"
        );
        let scope = Scope {
            alias: alias.into(),
            agent: agent.into(),
            operator: OPERATOR.into(),
            account_generation: enrollment.account_generation,
            self_id: enrollment.self_id,
            owner_id: enrollment.owner_id,
            owner_chat_id: enrollment.owner_chat_id,
            api_id,
            native_digest: digest_library(&library)?,
            native_library: library,
            state_directory,
            voice_channel: voice_channel.map(str::to_owned),
        };
        Ok(Self {
            scope,
            config_dir: config,
        })
    }

    /// Returns None only when the private record is absent. Corruption,
    /// unavailable existing master key, plaintext or scope mismatch fails
    /// closed; never silently replace saved credentials.
    pub fn load(&self) -> Result<Option<RememberedCredentials>> {
        let path = self.scope.state_directory.join("web-vault.enc");
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => anyhow::bail!("Telegram encrypted credential record unavailable"),
        };
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 65536,
            "Telegram encrypted credential record invalid"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o077 == 0,
                "Telegram encrypted credential record permissions invalid"
            );
        }
        let ciphertext = std::fs::read_to_string(path)
            .map_err(|_| anyhow::Error::msg("Telegram encrypted credential record unavailable"))?;
        ensure!(
            ciphertext.starts_with("enc2:"),
            "Telegram credential record encryption required"
        );
        let plaintext = Zeroizing::new(
            SecretStore::new(&self.config_dir, true)
                .decrypt(&ciphertext)
                .map_err(|_| {
                    anyhow::Error::msg("Telegram existing secret store unavailable or corrupted")
                })?,
        );
        let record: Record = serde_json::from_str(&plaintext)
            .map_err(|_| anyhow::Error::msg("Telegram encrypted credential record invalid"))?;
        ensure!(
            record.scope == self.scope
                && record.backend == "encrypted_file"
                && !record.chat_allowed
                && record.grant_nonce.is_none(),
            "Telegram encrypted credential scope mismatch; stored credentials not used"
        );
        Ok(Some(RememberedCredentials {
            record,
            config_dir: self.config_dir.clone(),
        }))
    }

    /// Collect the explicitly entered masked values. This has no persistence
    /// side effect; the exact verified host must approve saving later.
    pub fn prepare(
        &self,
        api_hash: Zeroizing<String>,
        database_key: Zeroizing<Vec<u8>>,
    ) -> Result<RememberedCredentials> {
        ensure!(
            api_hash.len() == 32
                && api_hash.bytes().all(|b| b.is_ascii_hexdigit())
                && !database_key.is_empty()
                && database_key.len() <= 256,
            "Telegram credentials invalid"
        );
        Ok(RememberedCredentials {
            record: Record {
                scope: self.scope.clone(),
                backend: "encrypted_file".into(),
                api_hash: api_hash.to_string(),
                database_key: database_key.to_vec(),
                chat_allowed: false,
                grant_nonce: None,
            },
            config_dir: self.config_dir.clone(),
        })
    }
}

/// Opaque write-only credential pair; Debug/Serialize intentionally absent.
pub struct RememberedCredentials {
    record: Record,
    config_dir: PathBuf,
}
impl RememberedCredentials {
    pub fn parameters(&self) -> Result<ExistingSessionParameters> {
        let scope = &self.record.scope;
        ensure!(
            digest_library(&scope.native_library)? == scope.native_digest,
            "Telegram native library changed since secret-store scope was confirmed"
        );
        ExistingSessionParameters::new(
            scope.native_library.clone(),
            scope.state_directory.join("tdlib"),
            scope.api_id,
            Zeroizing::new(self.record.api_hash.clone()),
            Zeroizing::new(self.record.database_key.clone()),
        )
    }

    /// Save only after the already-running exact account reports verified
    /// identity. This does not grant/remember Chat or Voice.
    pub async fn save_verified(self, control: &NativeHostControl) -> Result<()> {
        control
            .check_verified_enrollment(self.record.scope.enrollment())
            .await?;
        self.save_record()
    }

    fn save_record(self) -> Result<()> {
        let scope = ForegroundCredentialScope {
            scope: self.record.scope.clone(),
            config_dir: self.config_dir.clone(),
        };
        if let Some(existing) = scope.load()? {
            ensure!(
                existing.record.api_hash == self.record.api_hash
                    && existing.record.database_key == self.record.database_key,
                "Telegram encrypted credential record already exists with different data"
            );
            return Ok(());
        }
        let plaintext = Zeroizing::new(
            serde_json::to_string(&self.record)
                .map_err(|_| anyhow::Error::msg("Telegram credential serialization failed"))?,
        );
        let cipher = SecretStore::new(&self.config_dir, true)
            .encrypt_required(&plaintext)
            .map_err(|_| anyhow::Error::msg("Telegram secret store encryption unavailable"))?;
        ensure!(
            cipher.starts_with("enc2:") && cipher.len() <= 65536,
            "Telegram credential encryption failed"
        );
        let root = &self.record.scope.state_directory;
        let mut file = tempfile::NamedTempFile::new_in(root)
            .map_err(|_| anyhow::Error::msg("Telegram credential temporary file unavailable"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                file.as_file().metadata()?.permissions().mode() & 0o077 == 0,
                "Telegram credential temporary file must be private"
            );
        }
        file.write_all(cipher.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(root.join("web-vault.enc"))
            .map_err(|_| {
                anyhow::Error::msg("Telegram encrypted credential record publication refused")
            })?;
        #[cfg(unix)]
        std::fs::File::open(root)?.sync_all()?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn foreground_existing_secret_store_roundtrip_scope_and_corruption() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let state = root.join("private-state");
        std::fs::create_dir(&state).unwrap();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(state.join("tdlib")).unwrap();
        std::fs::set_permissions(state.join("tdlib"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let library = root.join("unloaded-fixture-library");
        std::fs::write(&library, b"fake native library, never loaded").unwrap();
        let enrolled = AccountEnrollment {
            account_generation: 1,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let scope = ForegroundCredentialScope::new(
            &root.join("config.toml"),
            "test",
            "agent",
            enrolled,
            123,
            &library,
            &state,
            None,
        )
        .unwrap();
        assert!(scope.load().unwrap().is_none());
        let hash = "a".repeat(32);
        let key = b"synthetic-db-key";
        let prepared = scope
            .prepare(Zeroizing::new(hash.clone()), Zeroizing::new(key.to_vec()))
            .unwrap();
        prepared.save_record().unwrap();
        let path = state.join("web-vault.enc");
        let cipher = std::fs::read_to_string(&path).unwrap();
        assert!(cipher.starts_with("enc2:"));
        assert!(!cipher.contains(&hash) && !cipher.contains("synthetic-db-key"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
        assert!(root.join(".secret_key").is_file());
        let loaded = scope.load().unwrap().unwrap();
        assert_eq!(loaded.record.api_hash, hash);
        assert_eq!(loaded.record.database_key, key);
        assert!(loaded.parameters().is_ok());
        let wrong = ForegroundCredentialScope::new(
            &root.join("config.toml"),
            "different",
            "agent",
            enrolled,
            123,
            &library,
            &state,
            None,
        )
        .unwrap();
        assert!(wrong.load().is_err());
        std::fs::write(&path, b"enc2:broken").unwrap();
        assert!(scope.load().is_err());
    }
}
