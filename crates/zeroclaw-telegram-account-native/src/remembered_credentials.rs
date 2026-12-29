//! Foreground adapter for the same existing SecretStore-backed record used
//! by web enrollment. Foreground storage never grants Chat or Voice.
use super::{
    ExistingSessionParameters, NativeHostControl,
    web_vault::{EnrollmentScope, VAULT_FORMAT, Vault, VaultRecord, digest_library},
};
use anyhow::{Result, ensure};
use std::path::{Path, PathBuf};
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroize::Zeroizing;

const OPERATOR: &str = "foreground-local";

/// Exact local profile identity; no credential fields.
pub struct ForegroundCredentialScope {
    scope: EnrollmentScope,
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
        let config_dir = config_path
            .parent()
            .ok_or_else(|| anyhow::Error::msg("Telegram config directory absent"))?
            .canonicalize()?;
        let library = library.canonicalize()?;
        let state_directory = state_directory.canonicalize()?;
        let scope = EnrollmentScope {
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
        let _ = Vault::open(&config_dir, &scope.state_directory, &scope.alias)?;
        Ok(Self { scope, config_dir })
    }
    pub fn load(&self) -> Result<Option<RememberedCredentials>> {
        let vault = Vault::open(
            &self.config_dir,
            &self.scope.state_directory,
            &self.scope.alias,
        )?;
        if !vault.record_exists()? {
            return Ok(None);
        }
        let record = vault.read()?;
        ensure!(
            record.scope == self.scope && !record.chat_allowed && record.grant_nonce.is_none(),
            "Telegram encrypted credential scope mismatch; stored credentials not used"
        );
        Ok(Some(RememberedCredentials {
            record,
            config_dir: self.config_dir.clone(),
        }))
    }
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
            record: VaultRecord {
                scope: self.scope.clone(),
                backend: VAULT_FORMAT.into(),
                api_hash: api_hash.to_string(),
                database_key: database_key.to_vec(),
                chat_allowed: false,
                grant_nonce: None,
            },
            config_dir: self.config_dir.clone(),
        })
    }
}

/// Opaque local credential pair; no Debug/Serialize.
pub struct RememberedCredentials {
    record: VaultRecord,
    config_dir: PathBuf,
}
impl RememberedCredentials {
    pub fn parameters(&self) -> Result<ExistingSessionParameters> {
        self.record.parameters()
    }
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
        let vault = Vault::open(
            &self.config_dir,
            &self.record.scope.state_directory,
            &self.record.scope.alias,
        )?;
        vault.write_new(&self.record)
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
