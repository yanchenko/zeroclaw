//! Managed Telegram enrollment storage shared with the configuration writer.
use crate::{
    multi_agent::PeerGroupConfig,
    schema::{Config, TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT, TelegramAccountConfig},
    secrets::SecretStore,
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub fn private_dir(path: &Path, create: bool) -> Result<PathBuf> {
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

pub const CHAT_GRANT_MARKER: &str = "chat-grant-supported-content";

pub fn clear_grant_marker(root: &Path) -> Result<()> {
    clear_named_grant_marker(root, CHAT_GRANT_MARKER)
}
pub fn clear_voice_grant_marker(root: &Path) -> Result<()> {
    clear_named_grant_marker(root, "voice-grant")
}
pub fn clear_summary_grant_marker(root: &Path) -> Result<()> {
    clear_named_grant_marker(root, "summary-grant")
}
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

pub fn read_vault_bytes(
    config_dir: &Path,
    root: &Path,
    pending: bool,
) -> Result<Zeroizing<Vec<u8>>> {
    let root = private_dir(root, false)?;
    let path = root.join(if pending {
        "web-vault-pending.enc"
    } else {
        "web-vault.enc"
    });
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
        SecretStore::new(config_dir, true)
            .decrypt(&encrypted)?
            .into_bytes(),
    );
    ensure!(bytes.len() <= 32768, "Telegram vault record too large");
    Ok(bytes)
}

#[derive(Default)]
struct BindingDocument {
    profiles: HashMap<String, TelegramAccountConfig>,
    peer_groups: HashMap<String, PeerGroupConfig>,
    voice_profiles: Option<toml::Value>,
}

impl BindingDocument {
    fn parse(text: &str) -> Result<Self> {
        let doc: toml::Value = toml::from_str(text)?;
        let Some(accounts) = doc.get("channels").and_then(|v| v.get("telegram_account")) else {
            return Ok(Self::default());
        };
        let profiles = accounts.clone().try_into()?;
        let mut peer_groups = HashMap::new();
        if let Some(groups) = doc.get("peer_groups").and_then(toml::Value::as_table) {
            for (name, group) in groups {
                if group
                    .get("channel")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|channel| {
                        channel == "telegram_account" || channel.starts_with("telegram_account.")
                    })
                {
                    peer_groups.insert(name.clone(), group.clone().try_into()?);
                }
            }
        }
        Ok(Self {
            profiles,
            peer_groups,
            voice_profiles: doc
                .get("providers")
                .and_then(|v| v.get("speech_to_speech"))
                .cloned(),
        })
    }
    fn voice_profile(&self, selected: &str) -> Option<&toml::Value> {
        let (family, alias) = selected.split_once('.')?;
        self.voice_profiles.as_ref()?.get(family)?.get(alias)
    }
}

#[derive(Deserialize)]
struct VaultProof {
    backend: String,
    scope: ScopeProof,
}

#[derive(Deserialize)]
struct ScopeProof {
    alias: String,
    account_generation: u64,
    self_id: u64,
    owner_id: u64,
    owner_chat_id: u64,
    api_id: i32,
    state_directory: PathBuf,
}

fn has_marker(root: &Path, name: &str) -> Result<bool> {
    match fs::symlink_metadata(root.join(name)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn same_voice_declaration(
    config_dir: &Path,
    previous: Option<&toml::Value>,
    current: Option<&toml::Value>,
) -> Result<bool> {
    let (Some(previous), Some(current)) = (previous, current) else {
        return Ok(false);
    };
    if previous == current {
        return Ok(true);
    }
    let (Some(mut previous), Some(mut current)) =
        (previous.as_table().cloned(), current.as_table().cloned())
    else {
        return Ok(false);
    };
    let previous_key = previous.remove("api_key");
    let current_key = current.remove("api_key");
    if previous != current {
        return Ok(false);
    }
    if previous_key == current_key {
        return Ok(true);
    }
    let (Some(previous), Some(current)) = (
        previous_key.as_ref().and_then(toml::Value::as_str),
        current_key.as_ref().and_then(toml::Value::as_str),
    ) else {
        return Ok(false);
    };
    let store = SecretStore::for_local_comparison(config_dir, true);
    let previous = Zeroizing::new(store.decrypt(previous)?);
    let current = Zeroizing::new(store.decrypt(current)?);
    Ok(previous == current)
}

fn revoke_binding(
    config_dir: &Path,
    alias: &str,
    profile: &TelegramAccountConfig,
    peer: Option<u64>,
    voice_only: bool,
) -> Result<()> {
    let state = Path::new(&profile.state_directory);
    match fs::symlink_metadata(state) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let root = private_dir(state, false)?;
    // A broken enrollment without either positive marker has nothing to revoke.
    if (voice_only || !has_marker(&root, CHAT_GRANT_MARKER)?)
        && !has_marker(&root, "voice-grant")?
        && !has_marker(&root, "summary-grant")?
    {
        return Ok(());
    }
    // Never unlink from a directory supplied merely by the public config.
    // The encrypted record authenticates the exact managed enrollment root.
    let bytes = read_vault_bytes(config_dir, &root, false)?;
    let proof: VaultProof = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::Error::msg("Telegram vault proof malformed"))?;
    let scope = proof.scope;
    ensure!(
        proof.backend == TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT
            && scope.alias == alias
            && scope.state_directory == root
            && scope.account_generation == profile.account_generation
            && scope.self_id == profile.self_id
            && scope.api_id == profile.api_id
            && peer.is_none_or(|peer| peer == scope.owner_id)
            && (1..=(1u64 << 53) - 1).contains(&scope.owner_id)
            && scope.owner_chat_id == scope.owner_id
            && scope.self_id != scope.owner_id,
        "Telegram vault proof does not match binding"
    );
    if !voice_only {
        clear_grant_marker(&root)?;
    }
    clear_voice_grant_marker(&root)?;
    clear_summary_grant_marker(&root)
}

/// Retire positive grant markers before a persisted exact binding disappears.
/// A later save restoring that peer cannot restore the earlier consent.
#[derive(Debug, thiserror::Error)]
#[error("Telegram binding change refused: protected consent could not be revoked")]
pub struct BindingRevocationError;

pub(crate) fn revoke_removed_bindings(
    config_path: &Path,
    old: Option<&str>,
    new: &str,
) -> Result<()> {
    revoke_removed_bindings_inner(config_path, old, new).map_err(|_| BindingRevocationError.into())
}

fn revoke_removed_bindings_inner(config_path: &Path, old: Option<&str>, new: &str) -> Result<()> {
    let Some(old) = old else {
        return Ok(());
    };
    // Avoid touching other channels or unrelated legacy documents.
    if !old.contains("telegram_account") {
        return Ok(());
    }
    let old = BindingDocument::parse(old)?;
    if old.profiles.is_empty() {
        return Ok(());
    }
    let new = BindingDocument::parse(new)?;
    let old_policy = Config {
        peer_groups: old.peer_groups.clone(),
        ..Default::default()
    };
    let new_policy = Config {
        peer_groups: new.peer_groups.clone(),
        ..Default::default()
    };
    for (alias, profile) in &old.profiles {
        if profile.account_generation == 0
            || profile.web_vault.as_deref() != Some(TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT)
        {
            continue;
        }
        let before = old_policy
            .telegram_account_bound_peer(alias)
            .ok()
            .flatten()
            .filter(|_| profile.enabled);
        let current = new.profiles.get(alias);
        let after = new_policy
            .telegram_account_bound_peer(alias)
            .ok()
            .flatten()
            .filter(|_| {
                current.is_some_and(|profile| {
                    profile.enabled
                        && profile.web_vault.as_deref() == Some(TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT)
                })
            });
        let same_enrollment = current.is_some_and(|current| {
            current.web_vault == profile.web_vault
                && current.account_generation == profile.account_generation
                && current.self_id == profile.self_id
                && current.api_id == profile.api_id
                && current.state_directory == profile.state_directory
        });
        // If the original document already lost its binding, a supported save
        // restoring it must also retire any positive markers missed by the watcher.
        let revoked = !same_enrollment || before != after;
        let peer = before.or_else(|| same_enrollment.then_some(after).flatten());
        let config_dir = config_path
            .parent()
            .ok_or_else(|| anyhow::Error::msg("Config directory missing"))?;
        if revoked {
            revoke_binding(config_dir, alias, profile, peer, false)?;
        } else if let Some(current) = current {
            let voice_changed = profile.voice_provider != current.voice_provider
                || match profile.voice_provider.as_ref() {
                    Some(selected) => !same_voice_declaration(
                        config_dir,
                        old.voice_profile(selected.as_str()),
                        new.voice_profile(selected.as_str()),
                    )?,
                    None => false,
                };
            if voice_changed {
                revoke_binding(config_dir, alias, profile, peer, true)?;
            }
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(base: &Path) -> (Config, PathBuf) {
        let root = private_dir(&base.join("account"), true).unwrap();
        let mut config = Config::default();
        config.config_path = base.join("config.toml");
        config.data_dir = base.join("data");
        config.channels.telegram_account.insert(
            "personal".into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 7,
                self_id: 11,
                api_id: 1,
                native_library: root.join("tdlib.so").to_string_lossy().into_owned(),
                state_directory: root.to_string_lossy().into_owned(),
                web_vault: Some(TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into()),
                ..Default::default()
            },
        );
        config.peer_groups.insert(
            "private".into(),
            PeerGroupConfig {
                channel: "telegram_account.personal".into(),
                external_peers: vec!["42".into()],
                ..Default::default()
            },
        );
        let proof = serde_json::json!({"backend": TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT, "chat_allowed": true,
            "grant_nonce": "0123456789abcdef0123456789abcdef",
            "scope": {"alias": "personal", "account_generation": 7, "self_id": 11,
                "api_id": 1, "owner_id": 42, "owner_chat_id": 42, "state_directory": root}});
        let encrypted = SecretStore::new(base, true)
            .encrypt_required(&proof.to_string())
            .unwrap();
        let vault = root.join("web-vault.enc");
        fs::write(&vault, encrypted).unwrap();
        fs::set_permissions(vault, fs::Permissions::from_mode(0o600)).unwrap();
        for marker in [CHAT_GRANT_MARKER, "voice-grant"] {
            fs::write(root.join(marker), "0123456789abcdef0123456789abcdef").unwrap();
        }
        (config, root)
    }

    #[tokio::test]
    async fn persisted_binding_removal_cannot_restore_consent_on_readd() {
        let temp = tempfile::tempdir().unwrap();
        let (mut config, root) = fixture(temp.path());
        config.force_save().await.unwrap();
        config
            .channels
            .telegram_account
            .get_mut("personal")
            .unwrap()
            .excluded_tools
            .push("tool".into());
        config.mark_dirty("channels.telegram_account.personal.excluded_tools");
        config.save_dirty().await.unwrap();
        assert!(has_marker(&root, CHAT_GRANT_MARKER).unwrap());
        assert!(has_marker(&root, "voice-grant").unwrap());
        // Use the same incremental config save as HTTP/RPC/CLI.
        let group = config.peer_groups.remove("private").unwrap();
        config.mark_dirty("peer_groups");
        config.save_dirty().await.unwrap();
        config.peer_groups.insert("private".into(), group);
        config.mark_dirty("peer_groups");
        config.save_dirty().await.unwrap();
        assert!(!has_marker(&root, CHAT_GRANT_MARKER).unwrap());
        assert!(!has_marker(&root, "voice-grant").unwrap());
    }

    #[tokio::test]
    async fn selected_voice_changes_retire_only_voice_and_summary_before_persisting() {
        use crate::providers::{
            GptLiveSubscriptionSpeechProviderConfig, SpeechToSpeechProviderRef,
        };
        for change_selection in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let (mut config, root) = fixture(temp.path());
            for alias in ["first", "second", "unrelated"] {
                config
                    .providers
                    .speech_to_speech
                    .gpt_live_subscription
                    .insert(
                        alias.into(),
                        GptLiveSubscriptionSpeechProviderConfig {
                            auth_profile: Some(format!("openai-codex:{alias}")),
                            ..Default::default()
                        },
                    );
            }
            config
                .channels
                .telegram_account
                .get_mut("personal")
                .unwrap()
                .voice_provider = Some(SpeechToSpeechProviderRef::new(
                "gpt_live_subscription.first",
            ));
            fs::write(
                root.join("summary-grant"),
                "0123456789abcdef0123456789abcdef",
            )
            .unwrap();
            config.force_save().await.unwrap();
            let old = config.clone();
            // Changes to a provider this account did not select must not
            // retire its independently granted text or voice.
            config
                .providers
                .speech_to_speech
                .gpt_live_subscription
                .get_mut("unrelated")
                .unwrap()
                .auth_profile = Some("openai-codex:another".into());
            config.mark_dirty(
                "providers.speech_to_speech.gpt_live_subscription.unrelated.auth_profile",
            );
            config.save_dirty().await.unwrap();
            for marker in [CHAT_GRANT_MARKER, "voice-grant", "summary-grant"] {
                assert!(has_marker(&root, marker).unwrap());
            }
            if change_selection {
                config
                    .channels
                    .telegram_account
                    .get_mut("personal")
                    .unwrap()
                    .voice_provider = Some(SpeechToSpeechProviderRef::new(
                    "gpt_live_subscription.second",
                ));
                config.mark_dirty("channels.telegram_account.personal.voice_provider");
            } else {
                config
                    .providers
                    .speech_to_speech
                    .gpt_live_subscription
                    .get_mut("first")
                    .unwrap()
                    .auth_profile = Some("openai-codex:changed".into());
                config.mark_dirty(
                    "providers.speech_to_speech.gpt_live_subscription.first.auth_profile",
                );
            }
            config.save_dirty().await.unwrap();
            assert!(has_marker(&root, CHAT_GRANT_MARKER).unwrap());
            assert!(!has_marker(&root, "voice-grant").unwrap());
            assert!(!has_marker(&root, "summary-grant").unwrap());
            // A -> B -> A through the real persisted writer, even before any
            // native watcher notices the intermediate publication.
            old.force_save().await.unwrap();
            assert!(has_marker(&root, CHAT_GRANT_MARKER).unwrap());
            assert!(!has_marker(&root, "voice-grant").unwrap());
            assert!(!has_marker(&root, "summary-grant").unwrap());
        }
    }

    #[tokio::test]
    async fn supported_save_observes_binding_already_removed_on_disk() {
        for delete_profile in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut config, root) = fixture(temp.path());
            config.force_save().await.unwrap();
            // A file edit removes the grant before the live watcher sees it.
            let current = fs::read_to_string(&config.config_path).unwrap();
            let mut doc: toml_edit::DocumentMut = current.parse().unwrap();
            doc.as_table_mut().remove("peer_groups");
            fs::write(&config.config_path, doc.to_string()).unwrap();
            if delete_profile {
                let profile = config.channels.telegram_account.remove("personal").unwrap();
                config.force_save().await.unwrap();
                config
                    .channels
                    .telegram_account
                    .insert("personal".into(), profile);
                config.force_save().await.unwrap();
            } else {
                config.mark_dirty("peer_groups");
                config.save_dirty().await.unwrap();
            }
            assert!(!has_marker(&root, CHAT_GRANT_MARKER).unwrap());
            assert!(!has_marker(&root, "voice-grant").unwrap());
        }
    }

    #[tokio::test]
    async fn force_save_denial_does_not_unlink_unproven_markers() {
        let temp = tempfile::tempdir().unwrap();
        let (mut config, root) = fixture(temp.path());
        config.force_save().await.unwrap();
        let original = fs::read(&config.config_path).unwrap();
        fs::write(root.join("web-vault.enc"), "invalid ciphertext").unwrap();
        config
            .peer_groups
            .get_mut("private")
            .unwrap()
            .ignore
            .push("42".into());
        assert!(config.force_save().await.is_err());
        assert_eq!(fs::read(&config.config_path).unwrap(), original);
        assert!(has_marker(&root, CHAT_GRANT_MARKER).unwrap());
        assert!(has_marker(&root, "voice-grant").unwrap());
        // If neither positive marker exists, a broken record cannot restore consent.
        fs::remove_file(root.join(CHAT_GRANT_MARKER)).unwrap();
        fs::remove_file(root.join("voice-grant")).unwrap();
        config.force_save().await.unwrap();
    }
}
