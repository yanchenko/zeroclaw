//! Explicit local foreground activation; never auto-loaded by the daemon.
use crate::{cli_input::SecretInput, config::Config};
use anyhow::{Result, ensure};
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
    voice_alias: Option<String>,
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
            .filter(|profile| profile.enabled)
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
        let voice_alias = profile
            .voice_channel
            .as_deref()
            .map(|route| {
                route
                    .strip_prefix("speech_to_speech.")
                    .filter(|alias| {
                        !alias.is_empty()
                            && alias.len() <= 64
                            && alias
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        anyhow::Error::msg(text("cli-telegram-account-voice-profile-invalid"))
                    })
            })
            .transpose()?;
        if let Some(voice_alias) = &voice_alias {
            ensure!(
                config
                    .channels
                    .speech_to_speech
                    .get(voice_alias)
                    .is_some_and(|voice| voice.enabled),
                text("cli-telegram-account-voice-profile-invalid")
            );
        }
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
        let agent =
            owner.ok_or_else(|| anyhow::Error::msg(text("cli-telegram-account-owner-invalid")))?;
        if let Some(alias) = &voice_alias {
            let key = format!("speech_to_speech.{alias}");
            let key = key.as_str();
            let mut owners = config
                .agents
                .iter()
                .filter(|(_, cfg)| cfg.enabled)
                .flat_map(move |(name, cfg)| {
                    cfg.channels
                        .iter()
                        .filter(move |channel| channel.as_str() == key)
                        .map(move |_| name)
                });
            ensure!(
                owners.next() == Some(&agent) && owners.next().is_none(),
                text("cli-telegram-account-owner-invalid")
            );
        }
        // This explicit foreground path is limited to the selected account.
        // Do not accidentally start unrelated channels or skip SOP maintenance.
        ensure!(
            !config.sop.runtime_enabled()
                && !config.channels_by_alias().iter().any(|channel| {
                    let kind = channel.channel_type.replace('-', "_");
                    channel.enabled
                        && kind != "telegram_account"
                        && !(kind == "speech_to_speech"
                            && voice_alias.as_deref() == Some(channel.alias.as_str()))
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
            voice_alias,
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
            // The lower six Unix permission bits are group and other.
            && metadata.permissions().mode().trailing_zeros() >= 6,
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
    local_action_with_tick(cancel, || Ok(()))
}

fn local_action_with_tick(
    cancel: &CancellationToken,
    mut tick: impl FnMut() -> Result<()>,
) -> Result<Option<char>> {
    let was_enabled = terminal::is_raw_mode_enabled()?;
    if !was_enabled {
        terminal::enable_raw_mode()?;
    }
    let _restore = RawMode(!was_enabled);
    while !cancel.is_cancelled() {
        if !event::poll(Duration::from_millis(50))? {
            if !cancel.is_cancelled() {
                tick()?;
            }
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
    voice_enabled: bool,
    debug_auto_accept_once: bool,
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
        eprintln!("Telegram credentials saved in ZeroClaw's encrypted secret store.");
    }
    let mut auto_pending = debug_auto_accept_once && !cancel.is_cancelled();
    if auto_pending {
        // Same verified-session tickets as manual consent; never re-grant.
        let chat = runtime.block_on(control.prepare_chat_consent())?;
        runtime.block_on(control.grant_chat_consent(chat))?;
        let voice = runtime.block_on(control.prepare_voice_consent())?;
        runtime.block_on(control.grant_voice_consent(voice))?;
        eprintln!("Local debug: session consent granted; waiting for one verified incoming call.");
    }
    while !cancel.is_cancelled() {
        eprintln!("{}", text("cli-telegram-account-menu"));
        if voice_enabled {
            eprintln!("{}", text("cli-telegram-account-voice-menu"));
        }
        match local_action_with_tick(&cancel, || {
            if auto_pending
                && let Some(offer) = runtime.block_on(control.incoming_call())?
            {
                // Consume before accepting; stale/revoked offers never retry.
                auto_pending = false;
                runtime.block_on(control.accept_incoming_call(offer))?;
                eprintln!("Local debug: one verified incoming call accepted.");
            }
            Ok(())
        })? {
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
                auto_pending = false;
                runtime.block_on(control.revoke_chat_consent())?;
                eprintln!("{}", text("cli-telegram-account-revoked"));
            }
            Some('v') if voice_enabled => {
                let ticket = runtime.block_on(control.prepare_voice_consent())?;
                eprintln!("{}", text("cli-telegram-account-voice-confirm"));
                if local_action(&cancel)? == Some('y') {
                    runtime.block_on(control.grant_voice_consent(ticket))?;
                    eprintln!("{}", text("cli-telegram-account-voice-granted"));
                } else {
                    runtime.block_on(control.revoke_voice_consent())?;
                }
            }
            Some('x') if voice_enabled => {
                auto_pending = false;
                runtime.block_on(control.revoke_voice_consent())?;
                eprintln!("{}", text("cli-telegram-account-voice-revoked"));
            }
            Some(action @ ('a' | 'd')) if voice_enabled => {
                auto_pending = false;
                // A fresh offer is one exact local call ID; model output
                // cannot perform or approve this operation.
                if let Some(offer) = runtime.block_on(control.incoming_call())? {
                    if action == 'd' {
                        runtime.block_on(control.decline_incoming_call(offer))?;
                        continue;
                    }
                    eprintln!(
                        "{}",
                        get_required_cli_string_with_args(
                            "cli-telegram-account-accept-call",
                            &[
                                ("call", &offer.call_id().to_string()),
                                ("owner", &enrollment.owner_id.to_string()),
                            ],
                        ),
                    );
                    if local_action(&cancel)? == Some('y') {
                        runtime.block_on(control.accept_incoming_call(offer))?;
                    } else {
                        runtime.block_on(control.decline_incoming_call(offer))?;
                    }
                } else {
                    eprintln!("{}", text("cli-telegram-account-no-call"));
                }
            }
            Some('o') if voice_enabled && !debug_auto_accept_once => {
                let Ok(offer) = runtime.block_on(control.prepare_outgoing_call()) else {
                    eprintln!("{}", text("cli-telegram-account-outgoing-not-ready"));
                    continue;
                };
                eprintln!(
                    "{}",
                    get_required_cli_string_with_args(
                        "cli-telegram-account-outgoing-call",
                        &[("owner", &enrollment.owner_id.to_string())],
                    ),
                );
                if local_action(&cancel)? == Some('y') {
                    if runtime
                        .block_on(control.approve_outgoing_call(offer))
                        .is_err()
                    {
                        eprintln!("{}", text("cli-telegram-account-outgoing-not-ready"));
                    }
                } else {
                    let _ = runtime.block_on(control.decline_outgoing_call(offer));
                }
            }
            Some('q') | None => break,
            _ => {}
        }
    }
    control.stop();
    Ok(())
}

/// Explicitly distinguish reuse of an authenticated database from first login.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoginMode {
    Existing,
    Interactive,
}

pub(super) async fn run(
    config: &Config,
    alias: &str,
    mode: LoginMode,
    trust_native_library: bool,
    allow_voice_provider: bool,
    confirm_grok_subscription_entitlement: bool,
    gpt_subscription_profile: Option<String>,
    debug_auto_accept_once: bool,
    remember_credentials: bool,
) -> Result<()> {
    let login = mode == LoginMode::Interactive;
    ensure!(trust_native_library, text("cli-telegram-account-trust"));
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        text("cli-secret-needs-tty")
    );
    let activation = Activation::from_config(config, alias)?;
    let voice_enabled = activation.voice_alias.is_some();
    ensure!(
        voice_enabled == allow_voice_provider,
        text("cli-telegram-account-voice-authorization")
    );
    #[cfg(not(feature = "channel-telegram-account-calls"))]
    ensure!(!voice_enabled, text("cli-telegram-account-voice-feature"));
    // Fail closed before requesting local Telegram secrets. A flag is an
    // operator attestation of independently verified inclusion, not a
    // substitute for provider billing/entitlement evidence.
    let grok_selected = activation
        .voice_alias
        .as_deref()
        .and_then(|alias| config.channels.speech_to_speech.get(alias))
        .is_some_and(|profile| profile.backend == zeroclaw_config::schema::SpeechBackend::GrokLive);
    ensure!(
        grok_selected == confirm_grok_subscription_entitlement,
        text("cli-telegram-account-grok-entitlement")
    );
    let gpt_selected = activation
        .voice_alias
        .as_deref()
        .and_then(|alias| config.channels.speech_to_speech.get(alias))
        .is_some_and(|voice| voice.backend == zeroclaw_config::schema::SpeechBackend::GptLive);
    ensure!(
        gpt_selected == gpt_subscription_profile.is_some(),
        text("cli-telegram-account-gpt-profile")
    );
    ensure!(
        !debug_auto_accept_once || (!login && gpt_selected && allow_voice_provider),
        "local debug auto-accept requires an existing GPT subscription session"
    );
    // These flags already express local per-invocation permission. Suppress
    // the duplicate prompts only after a successful exact remembered-scope
    // lookup; a missing record still follows the original confirmations.
    let defer_debug_confirm = debug_auto_accept_once && remember_credentials;
    let confirm_gpt = || -> Result<()> {
        eprintln!("{}", text("cli-telegram-account-gpt-confirm"));
        ensure!(
            local_action(&CancellationToken::new())? == Some('y'),
            text("cli-telegram-account-gpt-profile")
        );
        Ok(())
    };
    #[cfg(not(feature = "channel-telegram-account-gpt-subscription"))]
    ensure!(!gpt_selected, text("cli-telegram-account-voice-feature"));
    #[cfg(feature = "channel-telegram-account-gpt-subscription")]
    if let Some(profile) = gpt_subscription_profile.as_deref() {
        ensure!(
            zeroclaw_providers::auth::gpt_subscription_voice::valid_profile_name(profile)
                && activation
                    .voice_alias
                    .as_deref()
                    .and_then(|alias| config.channels.speech_to_speech.get(alias))
                    .is_some_and(|voice| voice.external_gpt_subscription_profile()),
            text("cli-telegram-account-gpt-profile")
        );
        if !defer_debug_confirm {
            confirm_gpt()?;
        }
    }
    if grok_selected {
        let eligible = activation
            .voice_alias
            .as_deref()
            .and_then(|alias| config.channels.speech_to_speech.get(alias))
            .and_then(|profile| profile.eligible_grok_live_profile())
            .is_some();
        ensure!(eligible, text("cli-telegram-account-grok-entitlement"));
        eprintln!("{}", text("cli-telegram-account-grok-confirm"));
        ensure!(
            local_action(&CancellationToken::new())? == Some('y'),
            text("cli-telegram-account-grok-entitlement")
        );
    }
    let library = activation.library.canonicalize()?;
    let confirm_native = || -> Result<()> {
        eprintln!(
            "{}",
            get_required_cli_string_with_args(
                "cli-telegram-account-trust-path",
                &[("path", &library.to_string_lossy())],
            )
        );
        ensure!(
            local_action(&CancellationToken::new())? == Some('y'),
            text("cli-telegram-account-trust")
        );
        Ok(())
    };
    if !defer_debug_confirm {
        confirm_native()?;
    }
    let state = private_directory(&activation.state, login)?;
    let database = private_directory(&state.join("tdlib"), login)?;
    let scope = if remember_credentials {
        let voice_channel = activation
            .voice_alias
            .as_deref()
            .map(|alias| format!("speech_to_speech.{alias}"));
        Some(ForegroundCredentialScope::new(
            &config.config_path,
            &activation.alias,
            &activation.agent,
            activation.enrollment,
            activation.api_id,
            &library,
            &state,
            voice_channel.as_deref(),
        )?)
    } else {
        None
    };
    let remembered = scope.as_ref().map(ForegroundCredentialScope::load).transpose()?.flatten();
    if defer_debug_confirm && remembered.is_none() {
        confirm_gpt()?;
        confirm_native()?;
    }
    let (parameters, remember_after_verify) = if let Some(credentials) = remembered {
        eprintln!("Using remembered Telegram credentials.");
        (credentials.parameters()?, None)
    } else {
        // Only an absent record reaches these masked prompts. A corrupted,
        // mismatched or unavailable secret store is an error above.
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
                    library, database, activation.api_id, api_hash, database_key,
                )?,
                None,
            )
        }
    };
    let host = NativeAccountHost::open(
        activation.alias,
        activation.agent,
        activation.enrollment,
        state.join("receipts.sqlite"),
    )
    .await?;
    #[cfg(feature = "channel-telegram-account-calls")]
    let (host, voice_factory) = {
        let mut host = host;
        let voice = activation
            .voice_alias
            .as_deref()
            .map(|alias| {
                #[cfg(feature = "channel-telegram-account-gpt-subscription")]
                if let Some(profile) = gpt_subscription_profile.clone() {
                    let exchange = zeroclaw_providers::auth::gpt_subscription_voice::GptSubscriptionExchange::new(
                        zeroclaw_providers::auth::AuthService::from_config(config), profile)?;
                    return host.register_gpt_subscription_voice(config, alias, allow_voice_provider,
                        move |offer, instructions, voice| exchange.exchange(offer, instructions, voice));
                }
                host.register_voice(
                    config,
                    alias,
                    allow_voice_provider,
                    confirm_grok_subscription_entitlement,
                )
            })
            .transpose()?;
        (host, voice)
    };
    #[cfg(not(feature = "channel-telegram-account-calls"))]
    let voice_factory = None;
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
                voice_enabled,
                debug_auto_accept_once,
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
                Box::pin(host.run_login_session(config.clone(), parameters, prompts, voice_factory))
                    .await
            } else {
                Box::pin(host.run_existing_session(config.clone(), parameters, voice_factory)).await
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
    use zeroclaw_config::schema::{AliasedAgentConfig, TelegramAccountConfig};

    #[test]
    fn foreground_profile_requires_one_exact_enabled_owner_and_no_other_channel() {
        let mut config = Config::default();
        config.channels.telegram_account.insert(
            "local".into(),
            TelegramAccountConfig {
                enabled: true,
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
                api_id: 1,
                native_library: "/trusted/libtdjson.so".into(),
                state_directory: "/private/account".into(),
                voice_channel: None,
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
        // An explicit voice route must be enabled and owned by the same
        // enabled agent, not merely an arbitrary prepared broker alias.
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .voice_channel = Some("speech_to_speech.call".into());
        assert!(Activation::from_config(&config, "local").is_err());
        config.channels.speech_to_speech.insert(
            "call".into(),
            zeroclaw_config::schema::SpeechToSpeechConfig {
                enabled: true,
                ..Default::default()
            },
        );
        assert!(Activation::from_config(&config, "local").is_err());
        config
            .agents
            .get_mut("owner")
            .unwrap()
            .channels
            .push("speech_to_speech.call".into());
        assert_eq!(
            Activation::from_config(&config, "local")
                .unwrap()
                .voice_alias
                .as_deref(),
            Some("call")
        );
        config
            .channels
            .telegram_account
            .get_mut("local")
            .unwrap()
            .enabled = false;
        assert!(Activation::from_config(&config, "local").is_err());
    }
}
