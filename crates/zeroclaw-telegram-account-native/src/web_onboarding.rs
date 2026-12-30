#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use zeroclaw_config::schema::AliasedAgentConfig;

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
        cfg.agents.insert(
            "agent".into(),
            AliasedAgentConfig::default(),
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

    fn record(plan: &SetupPlan) -> VaultRecord {
        VaultRecord {
            scope: EnrollmentScope {
                alias: plan.preview.alias.clone(),
                agent: plan.preview.agent.clone(),
                operator: "shared-operator".into(),
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: plan.library.clone(),
                native_digest: plan.digest,
                state_directory: plan.state.clone(),
                voice_provider: plan.voice_provider.clone(),
            },
            backend: VAULT_FORMAT.into(),
            api_hash: "synthetic-fixture-secret".into(),
            database_key: vec![7; 32],
            chat_allowed: false,
            grant_nonce: None,
            voice_grant: None,
        }
    }

    fn draft(cfg: &Config) -> (Draft, mpsc::Sender<LoginPrompt>) {
        let plan = plan(cfg, "private", "agent").unwrap();
        private_dir(&plan.state, true).unwrap();
        let (tx, prompts) = mpsc::channel(1);
        let record = record(&plan);
        (
            Draft {
                setup_id: "setup-fixture".into(),
                operator: "shared-operator".into(),
                owner_username: "fixture_owner".into(),
                plan,
                api_id: 1,
                api_hash: Zeroizing::new("synthetic-fixture-secret".into()),
                database_key: Zeroizing::new(vec![7; 32]),
                cancel: CancellationToken::new(),
                prompts,
                pending: None,
                qr: None,
                candidate: None,
                record: Some(record),
            },
            tx,
        )
    }

    fn committed_config(cfg: &Config, scope: &EnrollmentScope) -> Config {
        let mut cfg = cfg.clone();
        cfg.channels.telegram_account.insert(
            scope.alias.clone(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: scope.account_generation,
                self_id: scope.self_id,
                owner_id: scope.owner_id,
                owner_chat_id: scope.owner_chat_id,
                api_id: scope.api_id,
                native_library: scope.native_library.to_str().unwrap().into(),
                state_directory: scope.state_directory.to_str().unwrap().into(),
                voice_provider: scope.voice_provider.clone(),
                web_vault: Some(VAULT_FORMAT.into()),
            },
        );
        cfg.agents.get_mut(&scope.agent).unwrap().channels.push(
            format!("telegram_account.{}", scope.alias).into()
        );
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
        let own = controller.status(&cfg, "shared-operator").await;
        assert_eq!(own.prompt, Some("code"));
        let id = own.prompt_id.unwrap();
        let other = controller.status(&cfg, "other-operator").await;
        assert!(other.prompt_id.is_none() && other.candidate.is_none());
        assert!(controller.answer(&cfg, "other-operator", "setup-fixture", &id, Zeroizing::new("test".into())).await.is_err());
        assert!(controller.answer(&cfg, "shared-operator", "wrong", &id, Zeroizing::new("test".into())).await.is_err());
        controller.answer(&cfg, "shared-operator", "setup-fixture", &id, Zeroizing::new("test".into())).await.unwrap();
        assert_eq!(receiver.try_recv().unwrap().as_str(), "test");
        assert!(controller.answer(&cfg, "shared-operator", "setup-fixture", &id, Zeroizing::new("test".into())).await.is_err());
        assert!(controller.cancel("shared-operator", "wrong").await.is_err());
        controller.cancel("shared-operator", "setup-fixture").await.unwrap();
        assert!(cancel.is_cancelled());
        assert_eq!(controller.status(&cfg, "shared-operator").await.phase, "restart_required");
        assert!(controller.cancel("shared-operator", "setup-fixture").await.is_err());
    }

    #[tokio::test]
    async fn confirm_has_no_replay_and_claim_uses_exact_persisted_scope() {
        let (_dir, cfg) = fixture();
        let (mut draft, _tx) = draft(&cfg);
        let scope = draft.record.as_ref().unwrap().scope.clone();
        draft.candidate = Some(super::super::enrollment::synthetic_discovered_enrollment(scope.enrollment()));
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.native_claimed = true;
            state.phase = "confirm_owner";
            state.draft = Some(draft);
        }
        assert!(controller.confirm(&cfg, "other-operator", "setup-fixture", true).await.is_err());
        assert!(controller.confirm(&cfg, "shared-operator", "wrong", true).await.is_err());
        assert_eq!(controller.confirm(&cfg, "shared-operator", "setup-fixture", true).await.unwrap(), scope);
        let vault = Vault::open(config_dir(&cfg).unwrap(), &scope.state_directory, &scope.alias).unwrap();
        assert!(vault.remembered(&vault.read().unwrap()));
        assert!(controller.confirm(&cfg, "shared-operator", "setup-fixture", true).await.is_err());
        assert!(controller.cancel("shared-operator", "setup-fixture").await.is_err());
        controller.confirmation_failed("shared-operator", "wrong").await;
        assert!(vault.remembered(&vault.read().unwrap()));
        controller.confirmation_failed("shared-operator", "setup-fixture").await;
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert_eq!(controller.confirm(&cfg, "shared-operator", "setup-fixture", true).await.unwrap(), scope);
        let committed = committed_config(&cfg, &scope);
        let mut wrong = committed.clone();
        wrong.channels.telegram_account.get_mut("private").unwrap().owner_id = 43;
        assert!(controller.claim(&wrong, CancellationToken::new()).await.is_err());
        let managed = controller.claim(&committed, CancellationToken::new()).await.unwrap().unwrap();
        assert!(controller.claim(&committed, CancellationToken::new()).await.unwrap().is_none());
        assert!(controller.status(&committed, "other-operator").await.candidate.is_none());
        drop(managed);
    }

    #[tokio::test]
    async fn restore_checks_fresh_vault_and_revoke_on_chat_scope_change_without_voice() {
        let (_dir, cfg) = fixture();
        let (mut draft, _tx) = draft(&cfg);
        let mut record = draft.record.take().unwrap();
        let scope = record.scope.clone();
        let vault = Vault::open(config_dir(&cfg).unwrap(), &scope.state_directory, &scope.alias).unwrap();
        vault.remember(&mut record).unwrap();
        let cfg = committed_config(&cfg, &scope);
        let live = zeroclaw_config::live::LiveConfig::new(cfg.clone());
        let host = NativeAccountHost::open(
            scope.alias.clone(), scope.agent.clone(), scope.enrollment(),
            scope.state_directory.join("receipts.sqlite"),
        ).await.unwrap();
        let channel = host.test_channel();
        channel.bind_owner_route(scope.agent.clone(), "history".into()).await.unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let epoch = channel.verify_native_identity(ticket, zeroclaw_channels::telegram_account::VerifiedIdentity {
            self_id: 11, owner_id: 42, owner_chat_id: 42, ordinary_private: true,
        }).await.unwrap();
        let controller = WebAccountController::default();
        {
            let mut state = controller.0.lock().await;
            state.phase = "verifying";
            state.active = Some(Active {
                scope: scope.clone(), config_dir: config_dir(&cfg).unwrap().to_owned(),
                control: host.control(), chat_allowed: false,
                operator_revision: None, login_id: "fixture".into(),
                prompts: None, pending: None, qr: None,
            });
        }
        controller.restore_consent(&live.handle()).await.unwrap();
        assert!(controller.status(&cfg, "shared-operator").await.chat_allowed);
        assert!(channel.begin_native_call_observation(epoch).await.is_err());
        vault.revoke_record(&scope).unwrap();
        assert!(controller.operator_current(&live.handle()).await);
        assert!(!controller.status(&cfg, "shared-operator").await.chat_allowed);
        controller.set_chat(&cfg, "shared-operator", true).await.unwrap();
        let mut changed = cfg.clone();
        changed.channels.telegram_account.get_mut("private").unwrap().owner_id = 43;
        live.publish(live.next_revision().unwrap(), changed).unwrap();
        assert!(!controller.operator_current(&live.handle()).await);
        assert!(!vault.remembered(&vault.read().unwrap()));
        assert!(!host.control().identity_available().await);
        drop(host);
        channel.close().await.unwrap();
    }
}
