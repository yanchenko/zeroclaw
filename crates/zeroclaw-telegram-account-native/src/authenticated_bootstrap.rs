//! Dedicated native-thread bootstrap for one local TDLib database.
//! Existing-session mode never requests login; explicit local login uses typed prompts.
use super::{
    identity::updates::authorization_kind,
    native_owner::{ShutdownStatus, close_exact_native},
};
use anyhow::{Result, ensure};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};
use tdlib_native::{
    Bytes,
    api::{
        functions::{
            CheckAuthenticationCode, CheckAuthenticationPassword, GetOption,
            RequestQrCodeAuthentication, SetAuthenticationPhoneNumber, SetTdlibParameters,
        },
        types::{Ok as TdOk, OptionValue},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent},
};
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Only QR modules leave the native owner, never the login URL itself.
#[cfg(feature = "web-onboarding")]
pub type QrMatrix = Vec<String>;
#[cfg(feature = "web-onboarding")]
pub(super) struct QrDisplay(tokio::sync::watch::Sender<Option<QrMatrix>>);
#[cfg(feature = "web-onboarding")]
impl QrDisplay {
    pub(super) fn subscription() -> (Self, tokio::sync::watch::Receiver<Option<QrMatrix>>) {
        let (tx, rx) = tokio::sync::watch::channel(None);
        (Self(tx), rx)
    }
    fn clear(&self) {
        self.0.send_replace(None);
    }
    fn show(&self, link: &str) -> Result<()> {
        let token = link
            .strip_prefix("tg://login?token=")
            .ok_or_else(|| anyhow::Error::msg("invalid native QR login link"))?;
        ensure!(
            !token.trim_end_matches('=').is_empty()
                && token.len() <= 1024
                && token
                    .trim_end_matches('=')
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && token.len() - token.trim_end_matches('=').len() <= 2,
            "invalid native QR login token"
        );
        let qr = qrcode::QrCode::new(link.as_bytes())
            .map_err(|_| anyhow::Error::msg("native QR login encoding failed"))?;
        let width = qr.width();
        let rows = qr
            .to_colors()
            .chunks_exact(width)
            .map(|row| {
                row.iter()
                    .map(|color| {
                        if *color == qrcode::Color::Dark {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect::<String>()
            })
            .collect();
        self.0.send_replace(Some(rows));
        Ok(())
    }
}
#[cfg(feature = "web-onboarding")]
impl Drop for QrDisplay {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(feature = "web-onboarding")]
pub(super) fn digest_library(path: &std::path::Path) -> Result<[u8; 32]> {
    ensure!(path.is_absolute(), "Telegram native library path invalid");
    let canonical = path.canonicalize()?;
    ensure!(
        canonical == path && canonical.is_file(),
        "Telegram native library path changed"
    );
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let file = std::fs::File::open(canonical)?;
    let maximum = 512 * 1024 * 1024;
    ensure!(
        file.metadata()?.len() <= maximum,
        "Telegram native library exceeds bound"
    );
    let mut file = file.take(maximum + 1);
    let mut total = 0u64;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 32768];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= maximum, "Telegram native library exceeds bound");
        digest.update(&buffer[..n]);
    }
    Ok(digest.finalize().into())
}

/// Move-only local input request; never a network/agent tool or a secret log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginPromptKind {
    PhoneNumber,
    Code,
    Password,
}
pub struct LoginPrompt {
    kind: LoginPromptKind,
    answer: SyncSender<Zeroizing<String>>,
}
impl LoginPrompt {
    pub fn kind(&self) -> LoginPromptKind {
        self.kind
    }
    /// Success only means the local one-shot queue accepted this value.
    /// The native owner still checks cancellation/deadline and auth state
    /// before any request; a late value cannot authorize a native send.
    pub fn respond(self, value: Zeroizing<String>) -> Result<()> {
        self.answer
            .try_send(value)
            .map_err(|_| anyhow::Error::msg("native login prompt no longer active"))
    }
}
#[cfg(all(test, feature = "web-onboarding"))]
pub(super) fn test_login_prompt(
    kind: LoginPromptKind,
) -> (LoginPrompt, Receiver<Zeroizing<String>>) {
    let (answer, receiver) = mpsc::sync_channel(1);
    (LoginPrompt { kind, answer }, receiver)
}

struct PendingInput {
    kind: LoginPromptKind,
    receiver: Receiver<Zeroizing<String>>,
}
impl PendingInput {
    fn request(
        prompts: &tokio::sync::mpsc::Sender<LoginPrompt>,
        kind: LoginPromptKind,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Self> {
        ensure!(
            !cancel.is_cancelled() && Instant::now() < deadline,
            "native login expired or cancelled"
        );
        let (answer, receiver) = mpsc::sync_channel(1);
        prompts
            .try_send(LoginPrompt { kind, answer })
            .map_err(|_| anyhow::Error::msg("native login local input unavailable"))?;
        Ok(Self { kind, receiver })
    }
    /// The native owner invokes this only after an idle receive, so a queued
    /// auth change is handled before a newly entered credential can be sent.
    fn on_idle(
        &self,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Option<Zeroizing<String>>> {
        ensure!(
            !cancel.is_cancelled() && Instant::now() < deadline,
            "native login expired or cancelled"
        );
        match self.receiver.try_recv() {
            Ok(value) => Ok(Some(value)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                anyhow::bail!("native login local input cancelled");
            }
        }
    }
}
fn send_login_input(
    native: &mut Native,
    client: ClientId,
    kind: LoginPromptKind,
    value: Zeroizing<String>,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Pending<TdOk>> {
    ensure!(
        !cancel.is_cancelled() && Instant::now() < deadline,
        "native login expired or cancelled"
    );
    ensure!(
        !value.is_empty() && value.len() <= 1024,
        "native login local input invalid"
    );
    match kind {
        LoginPromptKind::PhoneNumber => {
            ensure!(
                value.starts_with('+')
                    && (2..=16).contains(&value.len())
                    && value[1..].bytes().all(|b| b.is_ascii_digit()),
                "native login phone number invalid"
            );
            let mut request = SetAuthenticationPhoneNumber {
                phone_number: value.to_string(),
                settings: None,
            };
            let result = native.send(client, &request);
            request.phone_number.zeroize();
            Ok(result?)
        }
        LoginPromptKind::Code => {
            ensure!(value.len() <= 64, "native login code invalid");
            let mut request = CheckAuthenticationCode {
                code: value.to_string(),
            };
            let result = native.send(client, &request);
            request.code.zeroize();
            Ok(result?)
        }
        LoginPromptKind::Password => {
            let mut request = CheckAuthenticationPassword {
                password: value.to_string(),
            };
            let result = native.send(client, &request);
            request.password.zeroize();
            Ok(result?)
        }
    }
}

/// Explicit trusted operator inputs. Secret values are not debug/serialized.
/// The caller reads app credentials and database key from local secret input,
/// not shell arguments, agent tools or a remotely supplied config.
pub struct ExistingSessionParameters {
    library: PathBuf,
    database: PathBuf,
    api_id: i32,
    api_hash: Zeroizing<String>,
    database_key: Zeroizing<Vec<u8>>,
    #[cfg(feature = "web-onboarding")]
    library_digest: Option<[u8; 32]>,
    #[cfg(feature = "web-onboarding")]
    installed_trust: bool,
    #[cfg(feature = "web-onboarding")]
    qr: Option<QrDisplay>,
}
impl ExistingSessionParameters {
    pub fn new(
        library: PathBuf,
        database: PathBuf,
        api_id: i32,
        api_hash: Zeroizing<String>,
        database_key: Zeroizing<Vec<u8>>,
    ) -> Result<Self> {
        ensure!(
            library.is_absolute() && database.is_absolute(),
            "native session paths must be absolute"
        );
        let library = library.canonicalize()?;
        let database_meta = std::fs::symlink_metadata(&database)?;
        ensure!(
            library.is_file() && database_meta.is_dir() && !database_meta.file_type().is_symlink(),
            "native session requires an existing private database directory"
        );
        check_private_database(&database_meta)?;
        let database = database.canonicalize()?;
        ensure!(
            database.to_str().is_some(),
            "native session path must be UTF-8"
        );
        ensure!(
            api_id > 0 && api_hash.len() == 32 && api_hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "native session app credentials invalid"
        );
        ensure!(
            !database_key.is_empty() && database_key.len() <= 256,
            "native session database key invalid"
        );
        Ok(Self {
            library,
            database,
            api_id,
            api_hash,
            database_key,
            #[cfg(feature = "web-onboarding")]
            library_digest: None,
            #[cfg(feature = "web-onboarding")]
            installed_trust: false,
            #[cfg(feature = "web-onboarding")]
            qr: None,
        })
    }

    #[cfg(feature = "web-onboarding")]
    pub fn with_library_digest(mut self, digest: [u8; 32]) -> Self {
        self.library_digest = Some(digest);
        self
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn require_installed_trust(mut self) -> Self {
        self.installed_trust = true;
        self
    }

    #[cfg(feature = "web-onboarding")]
    pub(super) fn with_qr(mut self, display: QrDisplay) -> Self {
        self.qr = Some(display);
        self
    }
    /// Create the one latest-only QR display for a trusted local onboarding
    /// controller. Only the matrix is returned, never the login token URL.
    #[cfg(feature = "web-onboarding")]
    pub fn with_qr_display(self) -> (Self, tokio::sync::watch::Receiver<Option<QrMatrix>>) {
        let (display, reader) = QrDisplay::subscription();
        (self.with_qr(display), reader)
    }

    #[cfg(feature = "web-onboarding")]
    fn verify_library_digest(&self) -> Result<()> {
        if self.installed_trust {
            let verified = super::native_trust::verify_installed_trust(&self.library)?;
            ensure!(
                self.library_digest == Some(verified),
                "Telegram native library trust changed before load"
            );
        } else if let Some(expected) = self.library_digest {
            ensure!(
                digest_library(&self.library)? == expected,
                "Telegram native library trust changed before load"
            );
        }
        Ok(())
    }

    fn send_parameters(&self, native: &mut Native, client: ClientId) -> Result<Pending<TdOk>> {
        let directory = self
            .database
            .to_str()
            .ok_or_else(|| anyhow::Error::msg("native session path must be UTF-8"))?
            .to_owned();
        let mut request = SetTdlibParameters {
            use_test_dc: false,
            database_directory: directory.clone(),
            files_directory: directory,
            database_encryption_key: Bytes(self.database_key.to_vec()),
            use_file_database: true,
            use_chat_info_database: true,
            use_message_database: false,
            use_secret_chats: false,
            api_id: self.api_id,
            api_hash: self.api_hash.to_string(),
            system_language_code: "en".into(),
            device_model: "ZeroClaw".into(),
            system_version: std::env::consts::OS.into(),
            application_version: env!("CARGO_PKG_VERSION").into(),
        };
        let result = native.send(client, &request);
        request.api_hash.zeroize();
        request.database_encryption_key.0.zeroize();
        Ok(result?)
    }
}

#[cfg(unix)]
fn check_private_database(meta: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "native session database directory must be private"
    );
    Ok(())
}
#[cfg(not(unix))]
fn check_private_database(_: &std::fs::Metadata) -> Result<()> {
    anyhow::bail!("native session private directory protection not supported on this platform")
}

/// Move-only receipt produced only after the exact native client supplied both
/// the successful parameters reply and Ready. It is not identity or consent.
pub(super) struct AuthenticatedNative {
    native: Native,
    client: ClientId,
}
impl AuthenticatedNative {
    #[cfg(feature = "web-onboarding")]
    pub(super) fn parts_mut(&mut self) -> (&mut Native, ClientId) {
        (&mut self.native, self.client)
    }

    pub(super) fn into_parts(self) -> (Native, ClientId) {
        (self.native, self.client)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthPhase {
    Parameters,
    Phone,
    Qr,
    Code,
    Password,
    Ready,
    Unsupported,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    StartupProbeAnswered,
    Authorization(AuthPhase),
    Acknowledged,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Wait,
    SendParameters,
    Prompt(LoginPromptKind),
    RequestQr,
    ShowQr,
    Authenticated,
    Reject,
}
struct BootstrapState {
    login: bool,
    qr: bool,
    probe_pending: bool,
    initial_parameters_seen: bool,
    requested: Option<AuthPhase>,
    pending: bool,
    deferred: Option<AuthPhase>,
}
impl BootstrapState {
    fn new(login: bool) -> Self {
        Self {
            login,
            qr: false,
            probe_pending: true,
            initial_parameters_seen: false,
            requested: None,
            pending: false,
            deferred: None,
        }
    }
    fn permitted(&self, next: AuthPhase) -> bool {
        match (self.requested, next) {
            (None, AuthPhase::Parameters)
            | (Some(AuthPhase::Parameters), AuthPhase::Ready)
            | (Some(AuthPhase::Phone), AuthPhase::Ready)
            | (Some(AuthPhase::Qr), AuthPhase::Ready)
            | (Some(AuthPhase::Code), AuthPhase::Ready)
            | (Some(AuthPhase::Password), AuthPhase::Ready) => true,
            (Some(AuthPhase::Parameters), AuthPhase::Phone)
            | (Some(AuthPhase::Code), AuthPhase::Password) => self.login,
            (Some(AuthPhase::Phone), AuthPhase::Code) => self.login && !self.qr,
            (Some(AuthPhase::Phone), AuthPhase::Qr | AuthPhase::Password)
            | (Some(AuthPhase::Qr), AuthPhase::Qr | AuthPhase::Password) => self.login && self.qr,
            _ => false,
        }
    }
    fn issue(&mut self, phase: AuthPhase) -> Step {
        if !self.permitted(phase) {
            return Step::Reject;
        }
        if phase == AuthPhase::Ready {
            return Step::Authenticated;
        }
        self.requested = Some(phase);
        self.pending = phase != AuthPhase::Qr;
        match phase {
            AuthPhase::Parameters => Step::SendParameters,
            AuthPhase::Phone if self.qr => Step::RequestQr,
            AuthPhase::Phone => Step::Prompt(LoginPromptKind::PhoneNumber),
            AuthPhase::Qr => Step::ShowQr,
            AuthPhase::Code => Step::Prompt(LoginPromptKind::Code),
            AuthPhase::Password => Step::Prompt(LoginPromptKind::Password),
            AuthPhase::Ready | AuthPhase::Unsupported => Step::Reject,
        }
    }
    fn advance(&mut self, event: Event) -> Step {
        // TDLib starts emitting updates only after the first asynchronous
        // request. A harmless version query and the first initial auth
        // update are independent observations and may arrive in either order.
        // Parameters and credentials remain ineligible until both settle.
        if self.probe_pending || !self.initial_parameters_seen {
            match event {
                Event::StartupProbeAnswered if self.probe_pending => self.probe_pending = false,
                Event::Authorization(AuthPhase::Parameters) if !self.initial_parameters_seen => {
                    self.initial_parameters_seen = true;
                }
                Event::Other => return Step::Wait,
                _ => return Step::Reject,
            }
            return if !self.probe_pending && self.initial_parameters_seen {
                self.issue(AuthPhase::Parameters)
            } else {
                Step::Wait
            };
        }
        match event {
            Event::Authorization(phase) if self.permitted(phase) => {
                if self.pending {
                    if let Some(previous) = self.deferred.replace(phase)
                        && !(self.qr
                            && previous == AuthPhase::Qr
                            && matches!(
                                phase,
                                AuthPhase::Qr | AuthPhase::Ready | AuthPhase::Password
                            ))
                    {
                        return Step::Reject;
                    }
                    Step::Wait
                } else {
                    self.issue(phase)
                }
            }
            Event::Acknowledged if self.pending => {
                self.pending = false;
                self.deferred
                    .take()
                    .map_or(Step::Wait, |phase| self.issue(phase))
            }
            Event::Other => Step::Wait,
            _ => Step::Reject,
        }
    }
}

fn auth_event(kind: &str) -> Event {
    Event::Authorization(match kind {
        "authorizationStateWaitTdlibParameters" => AuthPhase::Parameters,
        "authorizationStateWaitPhoneNumber" => AuthPhase::Phone,
        "authorizationStateWaitOtherDeviceConfirmation" => AuthPhase::Qr,
        "authorizationStateWaitCode" => AuthPhase::Code,
        "authorizationStateWaitPassword" => AuthPhase::Password,
        "authorizationStateReady" => AuthPhase::Ready,
        // Email, registration, premium purchase, closing and other states
        // are not automated or guessed.
        _ => AuthPhase::Unsupported,
    })
}

/// Official td_json_client.h at the pinned TDLib commit: a newly created
/// instance sends no updates until its first request. A read-only version
/// query is allowed before authorization and does not duplicate an auth update.
fn start_client(native: &mut Native, client: ClientId) -> Result<Pending<OptionValue>> {
    Ok(native.send(
        client,
        &GetOption {
            name: "version".into(),
        },
    )?)
}

fn bootstrap_event(
    event: ProjectedEvent<'_>,
    client: ClientId,
    probe: &mut Option<Pending<OptionValue>>,
    pending: &mut Option<Pending<TdOk>>,
    qr_allowed: bool,
    qr_link: &mut Option<Zeroizing<String>>,
) -> std::result::Result<Event, Error> {
    Ok(match event {
        ProjectedEvent::Update {
            client: actual,
            update,
        } if actual == client && update.kind() == "updateAuthorizationState" => {
            let kind = authorization_kind(&update)?;
            if qr_allowed && kind == "authorizationStateWaitOtherDeviceConfirmation" {
                #[derive(serde::Deserialize)]
                struct Link {
                    link: String,
                }
                #[derive(serde::Deserialize)]
                struct QrUpdate {
                    authorization_state: Link,
                }
                *qr_link = Some(Zeroizing::new(
                    update.project::<QrUpdate>()?.authorization_state.link,
                ));
            } else {
                *qr_link = None;
            }
            auth_event(&kind)
        }
        ProjectedEvent::Reply(reply) if probe.as_ref().is_some_and(|key| reply.matches(key)) => {
            let key = probe.take().ok_or(Error::UnexpectedResponse)?;
            if reply.kind() != "optionValueString" {
                return Err(Error::InvalidResponse);
            }
            match reply.decode(&key)? {
                OptionValue::OptionValueString { value } if !value.is_empty() => {
                    Event::StartupProbeAnswered
                }
                _ => return Err(Error::InvalidResponse),
            }
        }
        ProjectedEvent::Reply(reply) if pending.as_ref().is_some_and(|key| reply.matches(key)) => {
            let key = pending.take().ok_or(Error::UnexpectedResponse)?;
            if reply.kind() != "ok" {
                return Err(Error::InvalidResponse);
            }
            match reply.decode(&key)? {
                TdOk::Ok => Event::Acknowledged,
            }
        }
        _ => Event::Other,
    })
}

/// Existing-session bootstrap never requests credentials or login.
///
/// # Safety
/// Caller owns native library trust and exclusive TDLib database/process use.
/// This must execute on a dedicated non-Tokio owner thread.
pub(super) unsafe fn authenticate_local(
    parameters: ExistingSessionParameters,
    cancel: &CancellationToken,
) -> Result<AuthenticatedNative> {
    // SAFETY: preserve the exact existing-session caller contract.
    unsafe { authenticate_local_with_prompts(parameters, cancel, None) }
}

/// # Safety
/// The caller explicitly trusts the code at the supplied absolute library path
/// (including its native dependencies) and is the sole TDLib user in this
/// process. Must execute on its dedicated non-Tokio owner thread.
pub(super) unsafe fn authenticate_local_with_prompts(
    parameters: ExistingSessionParameters,
    cancel: &CancellationToken,
    prompts: Option<tokio::sync::mpsc::Sender<LoginPrompt>>,
) -> Result<AuthenticatedNative> {
    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
    ensure!(
        tokio::runtime::Handle::try_current().is_err(),
        "native bootstrap requires dedicated owner thread"
    );
    #[cfg(feature = "web-onboarding")]
    parameters.verify_library_digest()?;
    // SAFETY: the trusted operator / host owns the library choice and process.
    let mut native = unsafe { Native::load(&parameters.library) }?;
    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
    let client = native.create_client()?;
    let mut probe: Option<Pending<OptionValue>> = None;
    let mut pending: Option<Pending<TdOk>> = None;
    let mut input: Option<PendingInput> = None;
    let mut state = BootstrapState::new(prompts.is_some());
    #[cfg(feature = "web-onboarding")]
    {
        state.qr = prompts.is_some() && parameters.qr.is_some();
    }
    let mut qr_link = None;

    let result = (|| -> Result<()> {
        let deadline = Instant::now()
            .checked_add(if prompts.is_some() {
                LOGIN_TIMEOUT
            } else {
                BOOTSTRAP_TIMEOUT
            })
            .ok_or_else(|| anyhow::Error::msg("native bootstrap deadline overflow"))?;
        ensure!(
            !cancel.is_cancelled() && Instant::now() < deadline,
            "native bootstrap expired or cancelled"
        );
        probe = Some(start_client(&mut native, client)?);
        while Instant::now() < deadline {
            ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
            let event = native.receive_projected(50, |event| {
                bootstrap_event(
                    event,
                    client,
                    &mut probe,
                    &mut pending,
                    state.qr && matches!(state.requested, Some(AuthPhase::Phone | AuthPhase::Qr)),
                    &mut qr_link,
                )
            })?;
            let Some(event) = event else {
                if let Some(request) = input.as_ref()
                    && let Some(value) = request.on_idle(cancel, deadline)?
                {
                    pending = Some(send_login_input(
                        &mut native,
                        client,
                        request.kind,
                        value,
                        cancel,
                        deadline,
                    )?);
                    input = None;
                }
                continue;
            };
            ensure!(
                !cancel.is_cancelled() && Instant::now() < deadline,
                "native bootstrap expired or cancelled"
            );
            ensure!(
                input.is_none() || !matches!(event, Event::Authorization(_)),
                "native authorization changed while awaiting local input"
            );
            #[cfg(feature = "web-onboarding")]
            if matches!(event, Event::Authorization(phase) if phase != AuthPhase::Qr)
                && let Some(display) = &parameters.qr
            {
                display.clear();
            }
            match state.advance(event) {
                Step::Wait => {}
                Step::RequestQr => {
                    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
                    pending = Some(native.send(
                        client,
                        &RequestQrCodeAuthentication {
                            other_user_ids: Vec::new(),
                        },
                    )?);
                }
                Step::ShowQr => {
                    #[cfg(feature = "web-onboarding")]
                    {
                        let display = parameters
                            .qr
                            .as_ref()
                            .ok_or_else(|| anyhow::Error::msg("native QR display unavailable"))?;
                        let link = qr_link.take().ok_or_else(|| {
                            anyhow::Error::msg("native QR login link unavailable")
                        })?;
                        display.show(&link)?;
                    }
                    #[cfg(not(feature = "web-onboarding"))]
                    anyhow::bail!("native QR display unavailable");
                }
                Step::SendParameters => {
                    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
                    pending = Some(parameters.send_parameters(&mut native, client)?);
                }
                Step::Prompt(kind) => {
                    let sender = prompts.as_ref().ok_or_else(|| {
                        anyhow::Error::msg("native database is not an authenticated session")
                    })?;
                    ensure!(
                        input.is_none() && pending.is_none(),
                        "native login already pending"
                    );
                    input = Some(PendingInput::request(sender, kind, cancel, deadline)?);
                }
                Step::Authenticated => return Ok(()),
                Step::Reject => {
                    anyhow::bail!("native authorization state unsupported or out of order")
                }
            }
        }
        anyhow::bail!("native bootstrap timed out")
    })();
    // Clear the live sign-in credential before potentially blocking native
    // cleanup, including malformed rotations, timeout or receive failure.
    #[cfg(feature = "web-onboarding")]
    if let Some(display) = &parameters.qr {
        display.clear();
    }
    drop(input);
    // Zeroize operator parameters before potentially blocking native Close.
    drop(parameters);
    if let Some(key) = probe.take() {
        native.retire(key);
    }
    if let Some(key) = pending.take() {
        native.retire(key);
    }
    if let Err(error) = result.and_then(|()| {
        ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
        Ok(())
    }) {
        if native.client_count() != 0
            && close_exact_native(&mut native, client) == ShutdownStatus::Unknown
        {
            return Err(error.context("native bootstrap failed; close unverified"));
        }
        return Err(error);
    }
    ensure!(
        native.client_count() == 1,
        "native bootstrap requires one client"
    );
    Ok(AuthenticatedNative { native, client })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn existing_session_inputs_require_private_existing_absolute_paths() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("not-loaded-library");
        std::fs::write(&library, b"fixture only").unwrap();
        let database = temp.path().join("database");
        std::fs::create_dir(&database).unwrap();
        let parameters = |library: PathBuf, database: PathBuf| {
            ExistingSessionParameters::new(
                library,
                database,
                1,
                Zeroizing::new("0123456789abcdef0123456789abcdef".to_owned()),
                Zeroizing::new(vec![1; 32]),
            )
        };
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(parameters(library.clone(), database.clone()).is_err());
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(parameters(PathBuf::from("relative"), database.clone()).is_err());
        assert!(parameters(library.clone(), database.clone()).is_ok());
        let link = temp.path().join("database-link");
        std::os::unix::fs::symlink(&database, &link).unwrap();
        assert!(parameters(library, link).is_err());
    }

    fn parameter_request_started(login: bool) -> BootstrapState {
        let mut state = BootstrapState::new(login);
        assert_eq!(state.advance(Event::StartupProbeAnswered), Step::Wait);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Parameters)),
            Step::SendParameters
        );
        state
    }

    #[test]
    fn bootstrap_wakeup_requires_exact_probe_and_initial_update_in_either_order() {
        for order in [
            [
                Event::StartupProbeAnswered,
                Event::Authorization(AuthPhase::Parameters),
            ],
            [
                Event::Authorization(AuthPhase::Parameters),
                Event::StartupProbeAnswered,
            ],
        ] {
            let mut state = BootstrapState::new(true);
            assert_eq!(state.advance(Event::Other), Step::Wait);
            assert_eq!(state.advance(order[0]), Step::Wait);
            assert_eq!(state.advance(Event::Other), Step::Wait);
            assert_eq!(state.advance(order[1]), Step::SendParameters);
            assert_eq!(state.advance(order[0]), Step::Reject);
        }
        let mut state = BootstrapState::new(false);
        assert_eq!(state.advance(Event::StartupProbeAnswered), Step::Wait);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Ready)),
            Step::Reject
        );
        let mut state = BootstrapState::new(false);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Parameters)),
            Step::Wait
        );
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Parameters)),
            Step::Reject
        );
    }

    #[test]
    fn existing_session_requires_parameters_ack_and_ready_in_either_order() {
        for order in [
            [Event::Acknowledged, Event::Authorization(AuthPhase::Ready)],
            [Event::Authorization(AuthPhase::Ready), Event::Acknowledged],
        ] {
            let mut state = parameter_request_started(false);
            assert_eq!(state.advance(Event::Other), Step::Wait);
            assert_eq!(state.advance(order[0]), Step::Wait);
            assert_eq!(state.advance(order[1]), Step::Authenticated);
        }
    }

    #[test]
    fn existing_session_never_retries_or_treats_required_login_as_ready() {
        for phase in [
            AuthPhase::Phone,
            AuthPhase::Unsupported,
            AuthPhase::Parameters,
        ] {
            let mut state = parameter_request_started(false);
            assert_eq!(state.advance(Event::Authorization(phase)), Step::Reject);
        }
        assert_eq!(
            BootstrapState::new(false).advance(Event::Authorization(AuthPhase::Ready)),
            Step::Reject
        );
        assert_eq!(
            BootstrapState::new(false).advance(Event::Acknowledged),
            Step::Reject
        );
    }

    #[test]
    fn deliberate_login_never_prompts_early_or_replays_and_waits_for_exact_ack() {
        let mut state = parameter_request_started(true);
        assert_eq!(
            state.advance(auth_event("authorizationStateWaitPhoneNumber")),
            Step::Wait
        );
        assert_eq!(
            state.advance(Event::Acknowledged),
            Step::Prompt(LoginPromptKind::PhoneNumber)
        );
        assert_eq!(state.advance(Event::Acknowledged), Step::Wait);
        assert_eq!(
            state.advance(auth_event("authorizationStateWaitCode")),
            Step::Prompt(LoginPromptKind::Code)
        );
        assert_eq!(
            state.advance(auth_event("authorizationStateWaitPassword")),
            Step::Wait
        );
        assert_eq!(
            state.advance(Event::Acknowledged),
            Step::Prompt(LoginPromptKind::Password)
        );
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Ready)),
            Step::Wait
        );
        assert_eq!(state.advance(Event::Acknowledged), Step::Authenticated);

        let mut state = parameter_request_started(true);
        assert_eq!(
            state.advance(auth_event("authorizationStateWaitEmailAddress")),
            Step::Reject
        );
        let mut state = parameter_request_started(true);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Phone)),
            Step::Wait
        );
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Phone)),
            Step::Reject
        );
    }

    #[test]
    fn qr_login_exact_ack_rotates_and_requests_password_only_when_required() {
        for qr_first in [true, false] {
            let mut state = parameter_request_started(true);
            state.qr = true;
            assert_eq!(
                state.advance(Event::Authorization(AuthPhase::Phone)),
                Step::Wait
            );
            assert_eq!(state.advance(Event::Acknowledged), Step::RequestQr);
            if qr_first {
                assert_eq!(
                    state.advance(Event::Authorization(AuthPhase::Qr)),
                    Step::Wait
                );
                assert_eq!(
                    state.advance(Event::Authorization(AuthPhase::Qr)),
                    Step::Wait
                );
                assert_eq!(state.advance(Event::Acknowledged), Step::ShowQr);
            } else {
                assert_eq!(state.advance(Event::Acknowledged), Step::Wait);
                assert_eq!(
                    state.advance(Event::Authorization(AuthPhase::Qr)),
                    Step::ShowQr
                );
            }
            assert_eq!(
                state.advance(Event::Authorization(AuthPhase::Qr)),
                Step::ShowQr
            );
            assert_eq!(
                state.advance(Event::Authorization(AuthPhase::Password)),
                Step::Prompt(LoginPromptKind::Password)
            );
            assert_eq!(
                state.advance(Event::Authorization(AuthPhase::Ready)),
                Step::Wait
            );
            assert_eq!(state.advance(Event::Acknowledged), Step::Authenticated);
        }
        let mut state = parameter_request_started(true);
        state.qr = true;
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Phone)),
            Step::Wait
        );
        assert_eq!(state.advance(Event::Acknowledged), Step::RequestQr);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Qr)),
            Step::Wait
        );
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Ready)),
            Step::Wait
        );
        assert_eq!(state.advance(Event::Acknowledged), Step::Authenticated);
        let mut state = parameter_request_started(true);
        assert_eq!(
            state.advance(Event::Authorization(AuthPhase::Qr)),
            Step::Reject
        );
    }

    #[cfg(feature = "web-onboarding")]
    #[test]
    fn qr_display_latest_only_and_clears_without_exposing_raw_link() {
        let (display, reader) = QrDisplay::subscription();
        assert!(reader.borrow().is_none());
        assert!(display.show("https://example.invalid/qr").is_err());
        assert!(display.show("tg://login?token===").is_err());
        display.show("tg://login?token=ZmFrZS1maXJzdA").unwrap();
        let first = reader.borrow().clone().unwrap();
        assert!(
            first.iter().all(
                |row| row.len() == first.len() && row.bytes().all(|b| matches!(b, b'0' | b'1'))
            )
        );
        assert!(!serde_json::to_string(&first).unwrap().contains("tg://"));
        display.show("tg://login?token=ZmFrZS1zZWNvbmQ").unwrap();
        assert_ne!(reader.borrow().as_ref(), Some(&first));
        drop(display);
        assert!(reader.borrow().is_none());
    }

    #[test]
    fn local_login_input_is_one_shot_and_cancelled_answers_cannot_escape() {
        let (prompts, mut ui) = tokio::sync::mpsc::channel(1);
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        let waiting =
            PendingInput::request(&prompts, LoginPromptKind::Code, &cancel, deadline).unwrap();
        let request = ui.try_recv().unwrap();
        assert_eq!(request.kind(), LoginPromptKind::Code);
        assert!(waiting.on_idle(&cancel, deadline).unwrap().is_none());
        cancel.cancel();
        assert!(waiting.on_idle(&cancel, deadline).is_err());
        drop(waiting);
        assert!(request.respond(Zeroizing::new("12345".into())).is_err());

        let cancel = CancellationToken::new();
        let waiting =
            PendingInput::request(&prompts, LoginPromptKind::Code, &cancel, deadline).unwrap();
        ui.try_recv()
            .unwrap()
            .respond(Zeroizing::new("12345".into()))
            .unwrap();
        assert!(waiting.on_idle(&cancel, deadline).unwrap().is_some());
    }

    #[cfg(all(feature = "web-onboarding", unix))]
    #[test]
    fn immutable_library_digest_rejects_changed_bytes_before_load() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("fixture-library");
        let database = dir.path().join("database");
        std::fs::write(&library, b"verified fixture bytes").unwrap();
        std::fs::create_dir(&database).unwrap();
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o700)).unwrap();
        let library = library.canonicalize().unwrap();
        let expected = digest_library(&library).unwrap();
        let parameters = ExistingSessionParameters::new(
            library.clone(),
            database,
            1,
            Zeroizing::new("a".repeat(32)),
            Zeroizing::new(vec![1]),
        )
        .unwrap()
        .with_library_digest(expected);
        parameters.verify_library_digest().unwrap();
        std::fs::write(library, b"changed fixture bytes").unwrap();
        assert!(parameters.verify_library_digest().is_err());
    }

    #[cfg(not(unix))]
    #[test]
    fn unsupported_private_directory_protection_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_private_database(&std::fs::metadata(dir.path()).unwrap()).is_err());
    }
}
