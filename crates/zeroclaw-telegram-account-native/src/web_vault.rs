#[cfg(all(test, unix, feature = "web-onboarding"))]
mod tests {
    use super::*;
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
                voice_provider: Some(zeroclaw_config::providers::SpeechToSpeechProviderRef::new("gpt_live.personal")),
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
        let provider = record.scope.voice_provider.clone();
        let grant = || VoiceGrant {
            provider: provider.clone(),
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
        let read = vault.read().unwrap();
        let selected = provider.as_ref().unwrap();
        assert!(vault.remembered_voice_matching(&read, selected, "openai-codex:fixture", [7; 32], [8; 32]));
        assert!(!vault.remembered_voice_matching(&read, selected, "openai-codex:other", [7; 32], [8; 32]));
        assert!(!vault.remembered_voice_matching(&read, selected, "openai-codex:fixture", [9; 32], [8; 32]));
        assert!(!vault.remembered_voice_matching(&read, selected, "openai-codex:fixture", [7; 32], [9; 32]));
        let wrong = zeroclaw_config::providers::SpeechToSpeechProviderRef::new("gpt_live.other");
        assert!(!vault.remembered_voice_matching(&read, &wrong, "openai-codex:fixture", [7; 32], [8; 32]));
        let same_dir_wrong_alias = Vault::open(&root, &root, "other").unwrap();
        assert!(same_dir_wrong_alias.read().is_err());
        assert!(same_dir_wrong_alias.write(&record).is_err());
        let mut legacy_grant = serde_json::to_value(&record).unwrap();
        legacy_grant["voice_grant"].as_object_mut().unwrap().remove("provider");
        let legacy = serde_json::from_value::<VaultRecord>(legacy_grant).unwrap();
        assert!(vault.remembered_voice(&legacy).is_none());
        assert!(vault.remembered(&legacy));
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
