//! Existing-session bootstrap. No phone, password, QR or credential storage.
use super::{
    identity::updates::authorization_kind,
    native_owner::{ShutdownStatus, close_exact_native},
};
use anyhow::{Result, ensure};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tdlib_native::{
    Bytes,
    api::{
        functions::{GetOption, SetTdlibParameters},
        types::{Ok as TdOk, OptionValue},
    },
    native::{ClientId, Error, Native, Pending, ProjectedEvent},
};
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);

/// Explicit trusted existing TDLib database and app credentials. These values
/// are supplied by the local controller, never by an agent or remote message.
pub struct ExistingSessionParameters {
    library: PathBuf,
    database: PathBuf,
    api_id: i32,
    api_hash: Zeroizing<String>,
    database_key: Zeroizing<Vec<u8>>,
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
        })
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

/// Move-only bootstrap evidence. Ready alone is not identity or consent.
pub(super) struct AuthenticatedNative {
    native: Native,
    client: ClientId,
}
impl AuthenticatedNative {
    pub(super) fn into_parts(self) -> (Native, ClientId) {
        (self.native, self.client)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    StartupProbeAnswered,
    WaitParameters,
    Acknowledged,
    Ready,
    Closed,
    UnsupportedAuth,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Wait,
    SendParameters,
    Authenticated,
    Reject,
}
/// Both startup observations and both parameters observations may be
/// received in either order. No duplicate request or unsupported login.
#[derive(Default)]
struct BootstrapState {
    probe_answered: bool,
    wait_parameters: bool,
    parameters_issued: bool,
    parameters_ack: bool,
    ready: bool,
}
impl BootstrapState {
    fn advance(&mut self, event: Event) -> Step {
        if event == Event::Other {
            return Step::Wait;
        }
        if !self.parameters_issued {
            match event {
                Event::StartupProbeAnswered if !self.probe_answered => self.probe_answered = true,
                Event::WaitParameters if !self.wait_parameters => self.wait_parameters = true,
                _ => return Step::Reject,
            }
            if self.probe_answered && self.wait_parameters {
                self.parameters_issued = true;
                return Step::SendParameters;
            }
        } else {
            match event {
                Event::Acknowledged if !self.parameters_ack => self.parameters_ack = true,
                Event::Ready if !self.ready => self.ready = true,
                _ => return Step::Reject,
            }
            if self.parameters_ack && self.ready {
                return Step::Authenticated;
            }
        }
        Step::Wait
    }
}

fn bootstrap_event(
    event: ProjectedEvent<'_>,
    client: ClientId,
    probe: &mut Option<Pending<OptionValue>>,
    pending: &mut Option<Pending<TdOk>>,
) -> std::result::Result<Event, Error> {
    Ok(match event {
        ProjectedEvent::Update {
            client: actual,
            update,
        } if actual == client && update.kind() == "updateAuthorizationState" => {
            match authorization_kind(&update)?.as_str() {
                "authorizationStateWaitTdlibParameters" => Event::WaitParameters,
                "authorizationStateReady" => Event::Ready,
                "authorizationStateClosed" => Event::Closed,
                _ => Event::UnsupportedAuth,
            }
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

/// # Safety
/// Caller owns native library trust and exclusive TDLib database/process use.
/// This must execute on a dedicated non-Tokio owner thread.
pub(super) unsafe fn authenticate_local(
    parameters: ExistingSessionParameters,
    cancel: &CancellationToken,
) -> Result<AuthenticatedNative> {
    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
    ensure!(
        tokio::runtime::Handle::try_current().is_err(),
        "native bootstrap requires dedicated owner thread"
    );
    // SAFETY: caller explicitly selected and trusted this native library.
    let mut native = unsafe { Native::load(&parameters.library) }?;
    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
    let client = native.create_client()?;
    let mut probe: Option<Pending<OptionValue>> = None;
    let mut pending: Option<Pending<TdOk>> = None;
    let mut state = BootstrapState::default();
    let result = (|| -> Result<()> {
        let deadline = Instant::now()
            .checked_add(BOOTSTRAP_TIMEOUT)
            .ok_or_else(|| anyhow::Error::msg("native bootstrap deadline overflow"))?;
        ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
        // TDLib emits updates only after the first async request. Wake it
        // with a typed read-only version query; wait for its exact reply
        // as well as the initial same-client parameters update.
        probe = Some(native.send(
            client,
            &GetOption {
                name: "version".into(),
            },
        )?);
        while Instant::now() < deadline {
            ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
            let Some(event) = native.receive_projected(50, |event| {
                bootstrap_event(event, client, &mut probe, &mut pending)
            })?
            else {
                continue;
            };
            ensure!(
                !cancel.is_cancelled() && Instant::now() < deadline,
                "native bootstrap expired or cancelled"
            );
            match state.advance(event) {
                Step::Wait => {}
                Step::SendParameters => {
                    ensure!(!cancel.is_cancelled(), "native bootstrap cancelled");
                    pending = Some(parameters.send_parameters(&mut native, client)?);
                }
                Step::Authenticated => return Ok(()),
                Step::Reject => anyhow::bail!(
                    "native existing session authorization unsupported or out of order"
                ),
            }
        }
        anyhow::bail!("native bootstrap timed out")
    })();
    // Clear app credentials/database key before potentially blocking Close.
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

    #[test]
    fn existing_session_startup_requires_wakeup_and_parameters_ack_and_ready() {
        for startup in [
            [Event::StartupProbeAnswered, Event::WaitParameters],
            [Event::WaitParameters, Event::StartupProbeAnswered],
        ] {
            for ready in [
                [Event::Acknowledged, Event::Ready],
                [Event::Ready, Event::Acknowledged],
            ] {
                let mut state = BootstrapState::default();
                assert_eq!(state.advance(startup[0]), Step::Wait);
                assert_eq!(state.advance(startup[1]), Step::SendParameters);
                assert_eq!(state.advance(ready[0]), Step::Wait);
                assert_eq!(state.advance(ready[1]), Step::Authenticated);
            }
        }
    }

    #[test]
    fn existing_session_never_replays_or_treats_required_login_as_ready() {
        let mut state = BootstrapState::default();
        assert_eq!(state.advance(Event::Ready), Step::Reject);
        let mut state = BootstrapState::default();
        assert_eq!(state.advance(Event::StartupProbeAnswered), Step::Wait);
        assert_eq!(state.advance(Event::StartupProbeAnswered), Step::Reject);
        for event in [Event::UnsupportedAuth, Event::Closed, Event::WaitParameters] {
            let mut state = BootstrapState::default();
            state.advance(Event::StartupProbeAnswered);
            state.advance(Event::WaitParameters);
            assert_eq!(state.advance(event), Step::Reject);
        }
    }

    #[cfg(unix)]
    #[test]
    fn existing_session_inputs_require_private_existing_absolute_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("library");
        let db = dir.path().join("db");
        std::fs::write(&lib, b"not loaded").unwrap();
        std::fs::create_dir(&db).unwrap();
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o700)).unwrap();
        let params = |library, database| {
            ExistingSessionParameters::new(
                library,
                database,
                1,
                Zeroizing::new("a".repeat(32)),
                Zeroizing::new(vec![1]),
            )
        };
        assert!(params(lib.clone(), db.clone()).is_ok());
        assert!(params(PathBuf::from("relative"), db.clone()).is_err());
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(params(lib, db).is_err());
    }
}
