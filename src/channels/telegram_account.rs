//! Explicit local foreground activation; never auto-loaded by the daemon.
use crate::{cli_input::SecretInput, config::Config};
use anyhow::{Result, anyhow, ensure};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use std::{
    io::IsTerminal,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroclaw_runtime::i18n::{get_required_cli_string, get_required_cli_string_with_args};
use zeroclaw_telegram_account_native::{
    ExistingSessionParameters, ForegroundCredentialScope, LoginPrompt, LoginPromptKind,
    NativeAccountHost, NativeHostControl, RememberedCredentials, ShutdownStatus,
};
use zeroize::Zeroizing;

fn text(key: &str) -> String {
    get_required_cli_string(key)
}

struct Activation {
    alias: String,
    agent: String,
    enrollment: AccountEnrollment,
    library: PathBuf,
    state: PathBuf,
    api_id: i32,
    draft_streaming: bool,
    voice_notes: bool,
    photos: bool,
    voice_channel: Option<String>,
}
impl Activation {
    fn from_config(config: &Config, alias: &str) -> Result<Self> {
        ensure!(
            !alias.is_empty()
                && alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            text("cli-telegram-account-profile-invalid")
        );
        let profile = config
            .channels
            .telegram_account
            .get(alias)
            .filter(|profile| profile.enabled && profile.web_vault.is_none())
            .ok_or_else(|| anyhow::Error::msg(text("cli-telegram-account-profile-invalid")))?;
        const MAX_ID: u64 = (1 << 53) - 1;
        ensure!(
            profile.account_generation != 0
                && (1..=MAX_ID).contains(&profile.self_id)
                && (1..=MAX_ID).contains(&profile.owner_id)
                && (1..=MAX_ID).contains(&profile.owner_chat_id)
                && profile.self_id != profile.owner_id
                && profile.api_id > 0,
            text("cli-telegram-account-profile-invalid")
        );
        let library = PathBuf::from(&profile.native_library);
        let state = PathBuf::from(&profile.state_directory);
        ensure!(
            library.is_absolute() && state.is_absolute(),
            text("cli-telegram-account-profile-invalid")
        );
        let route = format!("telegram_account.{alias}");
        let mut owner = None;
        for (agent_alias, agent) in config.agents.iter().filter(|(_, agent)| agent.enabled) {
            for channel in &agent.channels {
                if channel.as_str() == "telegram_account"
                    || channel.as_str().starts_with("telegram_account.")
                    || channel.as_str().starts_with("telegram_account:")
                {
                    ensure!(
                        channel.as_str() == route && owner.is_none(),
                        text("cli-telegram-account-owner-invalid")
                    );
                    owner = Some(agent_alias.clone());
                }
            }
        }
        let agent = owner.ok_or_else(|| anyhow!(text("cli-telegram-account-owner-invalid")))?;
        // This explicit foreground path is limited to the selected account.
        // Do not accidentally start unrelated channels or skip SOP maintenance.
        ensure!(
            !config.sop.runtime_enabled()
                && !config.channels_by_alias().iter().any(|channel| {
                    channel.enabled && channel.channel_type.replace('-', "_") != "telegram_account"
                })
                && !config
                    .channels
                    .telegram_account
                    .iter()
                    .any(|(other, profile)| { other != alias && profile.enabled }),
            text("cli-telegram-account-foreground-conflict")
        );
        Ok(Self {
            alias: alias.into(),
            agent,
            enrollment: AccountEnrollment {
                account_generation: profile.account_generation,
                self_id: profile.self_id,
                owner_id: profile.owner_id,
                owner_chat_id: profile.owner_chat_id,
            },
            library,
            state,
            api_id: profile.api_id,
            draft_streaming: profile.draft_streaming_enabled()?,
            voice_notes: profile.voice_notes,
            photos: profile.photos,
            voice_channel: profile.voice_channel.clone(),
        })
    }
}

fn private_directory(path: &Path, create: bool) -> Result<PathBuf> {
    if create && !path.exists() {
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700).create(path)?;
    }
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && metadata.permissions().mode() & 0o077 == 0,
        text("cli-telegram-account-private-directory")
    );
    Ok(path.canonicalize()?)
}

struct RawMode(bool);
impl Drop for RawMode {
    fn drop(&mut self) {
        if self.0 {
            let _ = terminal::disable_raw_mode();
        }
    }
}
fn local_action(cancel: &CancellationToken) -> Result<Option<char>> {
    let was_enabled = terminal::is_raw_mode_enabled()?;
    if !was_enabled {
        terminal::enable_raw_mode()?;
    }
    let _restore = RawMode(!was_enabled);
    while !cancel.is_cancelled() {
        if !event::poll(Duration::from_millis(50))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match key.code {
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(None);
                }
                KeyCode::Esc => return Ok(None),
                KeyCode::Char(value) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(Some(value.to_ascii_lowercase()));
                }
                _ => {}
            }
        }
    }
    Ok(None)
}

fn login_value(prompt: LoginPrompt, cancel: &CancellationToken) -> Result<()> {
    let description = match prompt.kind() {
        LoginPromptKind::PhoneNumber => text("cli-telegram-account-phone"),
        LoginPromptKind::Code => text("cli-telegram-account-code"),
        LoginPromptKind::Password => text("cli-telegram-account-password"),
    };
    let value = SecretInput::new()
        .with_prompt(description)
        .interact_cancellable(cancel)?;
    prompt.respond(Zeroizing::new(value))
}

fn local_controller(
    control: NativeHostControl,
    mut prompts: mpsc::Receiver<LoginPrompt>,
    enrollment: AccountEnrollment,
    runtime: Handle,
    cancel: CancellationToken,
    remember_after_verify: Option<RememberedCredentials>,
) -> Result<()> {
    eprintln!("{}", text("cli-telegram-account-waiting"));
    while !cancel.is_cancelled() {
        if let Ok(prompt) = prompts.try_recv() {
            login_value(prompt, &cancel)?;
        } else if runtime.block_on(control.identity_available()) {
            break;
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if !cancel.is_cancelled()
        && let Some(credentials) = remember_after_verify
    {
        runtime.block_on(credentials.save_verified(&control))?;
        eprintln!("{}", text("cli-telegram-account-credentials-saved"));
    }
    while !cancel.is_cancelled() {
        eprintln!("{}", text("cli-telegram-account-menu"));
        match local_action(&cancel)? {
            Some('g') => {
                let ticket = runtime.block_on(control.prepare_chat_consent())?;
                eprintln!(
                    "{}",
                    get_required_cli_string_with_args(
                        "cli-telegram-account-confirm",
                        &[
                            ("self", &enrollment.self_id.to_string()),
                            ("owner", &enrollment.owner_id.to_string()),
                            ("chat", &enrollment.owner_chat_id.to_string()),
                        ],
                    ),
                );
                if local_action(&cancel)? == Some('y') {
                    runtime.block_on(control.grant_chat_consent(ticket))?;
                    eprintln!("{}", text("cli-telegram-account-granted"));
                } else {
                    runtime.block_on(control.revoke_chat_consent())?;
                }
            }
            Some('r') => {
                runtime.block_on(control.revoke_chat_consent())?;
                eprintln!("{}", text("cli-telegram-account-revoked"));
            }
            Some('q') | None => break,
            _ => {}
        }
    }
    control.stop();
    Ok(())
}

pub(super) async fn run(
    config: &Config,
    alias: &str,
    login: bool,
    trust_native_library: bool,
    remember_credentials: bool,
) -> Result<()> {
    ensure!(trust_native_library, text("cli-telegram-account-trust"));
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        text("cli-secret-needs-tty")
    );
    let activation = Activation::from_config(config, alias)?;
    let state = private_directory(&activation.state, login)?;
    let database = private_directory(&state.join("tdlib"), login)?;
    let scope = if remember_credentials {
        Some(ForegroundCredentialScope::new(
            &config.config_path,
            &activation.alias,
            &activation.agent,
            activation.enrollment,
            activation.api_id,
            &activation.library,
            &state,
            activation.voice_channel.as_deref(),
        )?)
    } else {
        None
    };
    let remembered = scope
        .as_ref()
        .map(ForegroundCredentialScope::load)
        .transpose()?
        .flatten();
    let (parameters, remember_after_verify) = if let Some(credentials) = remembered {
        eprintln!("{}", text("cli-telegram-account-credentials-reused"));
        (credentials.parameters()?, None)
    } else {
        // Only an absent record reaches these masked prompts. Mismatched,
        // corrupted, or unavailable protected storage fails closed above.
        let api_hash = Zeroizing::new(
            SecretInput::new()
                .with_prompt(text("cli-telegram-account-api-hash"))
                .interact()?,
        );
        let key = Zeroizing::new(
            SecretInput::new()
                .with_prompt(text("cli-telegram-account-db-key"))
                .interact()?,
        );
        let database_key = Zeroizing::new(key.as_bytes().to_vec());
        drop(key);
        if let Some(scope) = scope {
            let credentials = scope.prepare(api_hash, database_key)?;
            (credentials.parameters()?, Some(credentials))
        } else {
            (
                ExistingSessionParameters::new(
                    activation.library,
                    database,
                    activation.api_id,
                    api_hash,
                    database_key,
                )?,
                None,
            )
        }
    };
    let host = NativeAccountHost::open_with_options(
        activation.alias,
        activation.agent,
        activation.enrollment,
        state.join("receipts.sqlite"),
        zeroclaw_channels::telegram_account::AccountChannelOptions {
            draft_streaming: activation.draft_streaming,
            voice_notes: activation.voice_notes,
            photos: activation.photos,
        },
    )
    .await?;
    let control = host.control();
    let cancel = CancellationToken::new();
    let (prompts, input) = mpsc::channel(1);
    let runtime = Handle::current();
    let mut controller = tokio::task::spawn_blocking({
        let control = control.clone();
        let cancel = cancel.clone();
        move || {
            local_controller(
                control,
                input,
                activation.enrollment,
                runtime,
                cancel,
                remember_after_verify,
            )
        }
    });
    let native = async move {
        // SAFETY: the foreground operator explicitly confirmed the native
        // library and its dependencies are trusted; this command owns the
        // process's only TDLib client and does not launch other native owners.
        unsafe {
            if login {
                host.run_login_session(config.clone(), parameters, prompts, None)
                    .await
            } else {
                host.run_existing_session(config.clone(), parameters, None)
                    .await
            }
        }
    };
    tokio::pin!(native);
    let (native_result, local_result) = tokio::select! {
        result = &mut native => {
            cancel.cancel();
            (result, controller.await?)
        }
        result = &mut controller => {
            control.stop();
            cancel.cancel();
            (native.await, result?)
        }
        _ = tokio::signal::ctrl_c() => {
            control.stop();
            cancel.cancel();
            (native.await, controller.await?)
        }
    };
    let result = native_result?;
    local_result?;
    ensure!(
        result != ShutdownStatus::Unknown,
        text("cli-telegram-account-shutdown-unknown")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroclaw_config::schema::{AliasedAgentConfig, StreamMode, TelegramAccountConfig};

    #[test]
    fn foreground_profile_requires_one_exact_enabled_owner_and_no_other_channel() {
        let mut config = Config::default();
        config.channels.telegram_account.insert(
            "local".into(),
            TelegramAccountConfig {
                enabled: true,
                stream_mode: StreamMode::Off,
                voice_notes: false,
                photos: false,
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: "/trusted/libtdjson.so".into(),
                state_directory: "/private/account".into(),
                voice_channel: None,
                web_vault: None,
            },
        );
        let owner = AliasedAgentConfig {
            channels: vec!["telegram_account.local".into()],
            ..Default::default()
        };
        assert!(Activation::from_config(&config, "local").is_err());
        config.agents.insert("owner".into(), owner.clone());
        assert_eq!(
            Activation::from_config(&config, "local").unwrap().agent,
            "owner"
        );
        assert!(
            !Activation::from_config(&config, "local")
                .unwrap()
                .draft_streaming
        );
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .stream_mode = StreamMode::Partial;
        assert!(
            Activation::from_config(&config, "local")
                .unwrap()
                .draft_streaming
        );
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .stream_mode = StreamMode::MultiMessage;
        assert!(Activation::from_config(&config, "local").is_err());
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .stream_mode = StreamMode::Off;
        config.agents.insert("other".into(), owner);
        assert!(Activation::from_config(&config, "local").is_err());
        config.agents.remove("other");
        config.channels.telegram_account.insert(
            "unexpected".into(),
            TelegramAccountConfig {
                enabled: true,
                ..Default::default()
            },
        );
        assert!(Activation::from_config(&config, "local").is_err());
        config.channels.telegram_account.remove("unexpected");
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .enabled = false;
        assert!(Activation::from_config(&config, "local").is_err());
    }
}
