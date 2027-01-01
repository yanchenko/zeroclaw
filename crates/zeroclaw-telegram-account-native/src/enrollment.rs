//! Metadata-only owner discovery before any channel actor or consent exists.
//! One dedicated native thread owns the setup client from login through
//! enrollment and activation; Native itself never crosses that thread.
use super::{
    ExistingSessionParameters, LoginPrompt, ShutdownStatus,
    authenticated_bootstrap::{AuthenticatedNative, authenticate_local_with_prompts},
    identity::{
        ChatMeta, UserMeta,
        updates::{IdentityEvent, authorization_kind, classify},
    },
    native_owner::close_exact_native,
};
use anyhow::{Result, ensure};
use serde::de::DeserializeOwned;
use std::{
    sync::mpsc as sync_mpsc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tdlib_native::{
    Request,
    api::{
        functions::{CreatePrivateChat, GetChat, GetMe, GetUser, LoadChats, SearchPublicChat},
        types::ChatList,
    },
    native::{ClientId, Error, Native, ProjectedEvent},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zeroclaw_channels::telegram_account::AccountEnrollment;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) enum PeerIdentity {
    Numeric(u64),
    Username(String),
}
impl PeerIdentity {
    pub(super) fn parse(raw: &str) -> Result<Self> {
        let value = zeroclaw_channels::orchestrator::normalize_telegram_identity(raw);
        ensure!(
            !value.is_empty()
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid Telegram peer identity"
        );
        if value.bytes().all(|b| b.is_ascii_digit()) {
            let id = value.parse::<u64>()?;
            super::id(id)?;
            Ok(Self::Numeric(id))
        } else {
            Ok(Self::Username(value))
        }
    }
}

#[derive(Debug)]
pub(super) struct PeerVerificationFailed;
impl std::fmt::Display for PeerVerificationFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Telegram peer verification failed")
    }
}
impl std::error::Error for PeerVerificationFailed {}

/// Move-only native-thread handoff. Discovery is not a consent grant.
/// Dropping an unclaimed candidate cancels its exact owner.
pub struct DiscoveredEnrollment {
    enrollment: AccountEnrollment,
    command: Option<sync_mpsc::SyncSender<Activation>>,
    cancel: CancellationToken,
    result: Option<oneshot::Receiver<Result<ShutdownStatus>>>,
    thread: Option<JoinHandle<()>>,
}
type Activation = Box<dyn FnOnce(AuthenticatedNative) -> Result<ShutdownStatus> + Send>;
pub(super) struct EnrolledWorker {
    pub result: oneshot::Receiver<Result<ShutdownStatus>>,
    pub thread: JoinHandle<()>,
    pub cancel: CancellationToken,
}
impl DiscoveredEnrollment {
    pub fn enrollment(&self) -> AccountEnrollment {
        self.enrollment
    }
    pub fn is_current(&self) -> bool {
        self.command.is_some() && !self.cancel.is_cancelled()
    }
    pub(super) fn activate(
        mut self,
        expected: AccountEnrollment,
        activation: Activation,
    ) -> Result<EnrolledWorker> {
        ensure!(
            expected == self.enrollment && !self.cancel.is_cancelled(),
            "Telegram enrollment candidate stale"
        );
        let command = self
            .command
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram enrollment already consumed"))?;
        command
            .try_send(activation)
            .map_err(|_| anyhow::Error::msg("Telegram enrollment owner unavailable"))?;
        Ok(EnrolledWorker {
            result: self
                .result
                .take()
                .ok_or_else(|| anyhow::Error::msg("Telegram worker result absent"))?,
            thread: self
                .thread
                .take()
                .ok_or_else(|| anyhow::Error::msg("Telegram worker absent"))?,
            cancel: self.cancel.clone(),
        })
    }
}
impl Drop for DiscoveredEnrollment {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.cancel.cancel();
        }
    }
}

/// Controller-only fixture for the already-verified metadata receipt. Its
/// worker never constructs Native or invokes an activation closure.
#[cfg(test)]
pub(super) fn synthetic_discovered_enrollment(
    enrollment: AccountEnrollment,
) -> DiscoveredEnrollment {
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let (command, commands) = sync_mpsc::sync_channel::<Activation>(1);
    let (done, result) = oneshot::channel();
    let thread = std::thread::spawn(move || {
        while !worker_cancel.is_cancelled() {
            match commands.recv_timeout(Duration::from_millis(20)) {
                Ok(_) | Err(sync_mpsc::RecvTimeoutError::Disconnected) => break,
                Err(sync_mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        let _ = done.send(Err(anyhow::Error::msg(
            "synthetic enrollment fixture stopped",
        )));
    });
    DiscoveredEnrollment {
        enrollment,
        command: Some(command),
        cancel,
        result: Some(result),
        thread: Some(thread),
    }
}

fn metadata<R: Request, P: DeserializeOwned>(
    native: &mut Native,
    client: ClientId,
    request: R,
    expected_kind: &str,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<P> {
    ensure!(
        !cancel.is_cancelled() && Instant::now() < deadline,
        "Telegram discovery expired"
    );
    let pending = native.send(client, &request)?;
    let result = (|| {
        while !cancel.is_cancelled() && Instant::now() < deadline {
            let projected = native.receive_projected(50, |event| match event {
                ProjectedEvent::Reply(reply) if reply.matches(&pending) => {
                    if reply.kind() != expected_kind && reply.kind() != "error" {
                        return Err(Error::InvalidResponse);
                    }
                    Ok(Some(reply.project::<R::Response, P>(&pending)?))
                }
                ProjectedEvent::Update {
                    client: actual,
                    update,
                } if actual == client && update.kind() == "updateAuthorizationState" => {
                    if authorization_kind(&update)? != "authorizationStateReady" {
                        return Err(Error::InvalidResponse);
                    }
                    Ok(None)
                }
                _ => Ok(None),
            })?;
            if let Some(value) = projected.flatten() {
                ensure!(
                    !cancel.is_cancelled() && Instant::now() < deadline,
                    "Telegram discovery expired"
                );
                return Ok(value);
            }
        }
        anyhow::bail!("Telegram discovery expired")
    })();
    native.retire(pending);
    result
}

// GetUser is offline for ordinary accounts. A newly authenticated TDLib
// client may not have loaded even recent chats yet. Only a correlated 400
// from that exact lookup permits bounded chat-list hydration. Other errors
// (including auth loss, cancellation and malformed metadata) stay terminal.
fn numeric_user_with_hydration<T>(
    context: &mut T,
    mut get_user: impl FnMut(&mut T) -> Result<UserMeta>,
    mut load_chats: impl FnMut(&mut T, LoadChats) -> Result<()>,
) -> Result<UserMeta> {
    let mut missing = match get_user(context) {
        Ok(user) => return Ok(user),
        Err(error) if error.downcast_ref::<Error>() == Some(&Error::Server { code: 400 }) => error,
        Err(error) => return Err(error),
    };
    // LoadChats may return fewer chats than requested. Retry the same exact
    // GetUser after each load; never enumerate histories or infer authority
    // from other users/chats. All production calls share the discovery deadline.
    for chat_list in [None, Some(Box::new(ChatList::ChatListArchive))] {
        for _ in 0..2 {
            let exhausted = match load_chats(
                context,
                LoadChats {
                    chat_list: chat_list.clone(),
                    limit: 50,
                },
            ) {
                Ok(()) => false,
                Err(error)
                    if error.downcast_ref::<Error>() == Some(&Error::Server { code: 404 }) =>
                {
                    true
                }
                Err(error) => return Err(error),
            };
            match get_user(context) {
                Ok(user) => return Ok(user),
                Err(error)
                    if error.downcast_ref::<Error>() == Some(&Error::Server { code: 400 }) =>
                {
                    missing = error
                }
                Err(error) => return Err(error),
            }
            if exhausted {
                break;
            }
        }
    }
    Err(missing)
}

fn discover(
    native: &mut Native,
    client: ClientId,
    identity: PeerIdentity,
    generation: u64,
    cancel: &CancellationToken,
) -> Result<AccountEnrollment> {
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let current: UserMeta = metadata(native, client, GetMe {}, "user", cancel, deadline)?;
    let self_id = current.regular_id()?;
    let (candidate, known_user): (ChatMeta, Option<UserMeta>) = match &identity {
        PeerIdentity::Numeric(owner_id) => {
            ensure!(
                *owner_id != self_id,
                "Telegram private peer must be distinct"
            );
            let user = numeric_user_with_hydration(
                native,
                |native| {
                    metadata(
                        native,
                        client,
                        GetUser {
                            user_id: super::id(*owner_id)?,
                        },
                        "user",
                        cancel,
                        deadline,
                    )
                },
                |native, request| {
                    let _: serde::de::IgnoredAny =
                        metadata(native, client, request, "ok", cancel, deadline)?;
                    Ok(())
                },
            )?;
            user.check(*owner_id)?;
            // GetUser is offline for ordinary accounts. Do not force-create a
            // chat with incomplete metadata for an unknown numeric identity.
            let chat = metadata(
                native,
                client,
                CreatePrivateChat {
                    user_id: super::id(*owner_id)?,
                    force: false,
                },
                "chat",
                cancel,
                deadline,
            )?;
            (chat, Some(user))
        }
        PeerIdentity::Username(username) => {
            let chat = metadata(
                native,
                client,
                SearchPublicChat {
                    username: username.clone(),
                },
                "chat",
                cancel,
                deadline,
            )?;
            (chat, None)
        }
    };
    let enrolled = candidate.discover_private(self_id, generation)?;
    let owner: UserMeta = match known_user {
        Some(user) => user,
        None => metadata(
            native,
            client,
            GetUser {
                user_id: super::id(enrolled.owner_id)?,
            },
            "user",
            cancel,
            deadline,
        )?,
    };
    owner.check(enrolled.owner_id)?;
    if let PeerIdentity::Username(username) = &identity {
        ensure!(
            owner.has_active_username(username),
            "Telegram owner username changed during setup"
        );
    }
    let chat: ChatMeta = metadata(
        native,
        client,
        GetChat {
            chat_id: super::id(enrolled.owner_chat_id)?,
        },
        "chat",
        cancel,
        deadline,
    )?;
    chat.check(enrolled)?;
    Ok(enrolled)
}

/// Authenticated native thread with no owner/actor/consent yet. It can
/// receive exactly one peer selection; it is never a runtime registration.
pub(super) struct AuthenticatedEnrollment {
    self_id: u64,
    peer: Option<sync_mpsc::SyncSender<PeerIdentity>>,
    candidate: Option<oneshot::Receiver<AccountEnrollment>>,
    command: Option<sync_mpsc::SyncSender<Activation>>,
    cancel: CancellationToken,
    result: Option<oneshot::Receiver<Result<ShutdownStatus>>>,
    thread: Option<JoinHandle<()>>,
}

impl AuthenticatedEnrollment {
    pub(super) fn self_id(&self) -> u64 {
        self.self_id
    }
    pub(super) fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub(super) fn is_current(&self) -> bool {
        self.peer.is_some() && !self.cancel.is_cancelled()
    }

    pub(super) async fn select(mut self, identity: &str) -> Result<DiscoveredEnrollment> {
        let identity = PeerIdentity::parse(identity)?;
        ensure!(self.is_current(), "Telegram authenticated candidate stale");
        self.peer
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram peer already selected"))?
            .try_send(identity)
            .map_err(|_| anyhow::Error::msg("Telegram native owner unavailable"))?;
        match self
            .candidate
            .take()
            .ok_or_else(|| anyhow::Error::msg("Telegram discovery receipt absent"))?
            .await
        {
            Ok(enrollment) => {
                ensure!(
                    enrollment.self_id == self.self_id && !self.cancel.is_cancelled(),
                    "Telegram authenticated identity changed"
                );
                Ok(DiscoveredEnrollment {
                    enrollment,
                    command: self.command.take(),
                    cancel: self.cancel.clone(),
                    result: self.result.take(),
                    thread: self.thread.take(),
                })
            }
            Err(_) => {
                self.cancel.cancel();
                failed_candidate(
                    self.result
                        .take()
                        .ok_or_else(|| anyhow::Error::msg("Telegram worker result absent"))?,
                    self.thread
                        .take()
                        .ok_or_else(|| anyhow::Error::msg("Telegram worker absent"))?,
                )
                .await
            }
        }
    }
}
impl Drop for AuthenticatedEnrollment {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.cancel.cancel();
        }
    }
}

#[cfg(test)]
pub(super) fn synthetic_authenticated_enrollment(
    self_id: u64,
    cancel: CancellationToken,
) -> AuthenticatedEnrollment {
    let (peer, peer_rx) = sync_mpsc::sync_channel::<PeerIdentity>(1);
    let (discovered, candidate) = oneshot::channel();
    let (command, command_rx) = sync_mpsc::sync_channel::<Activation>(1);
    let (done, result) = oneshot::channel();
    let worker_cancel = cancel.clone();
    let thread = std::thread::spawn(move || {
        let _channels = (peer_rx, discovered, command_rx);
        while !worker_cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = done.send(Err(anyhow::Error::msg("synthetic authentication closed")));
    });
    AuthenticatedEnrollment {
        self_id,
        peer: Some(peer),
        candidate: Some(candidate),
        command: Some(command),
        cancel,
        result: Some(result),
        thread: Some(thread),
    }
}

async fn failed_candidate<T>(
    result: oneshot::Receiver<Result<ShutdownStatus>>,
    thread: JoinHandle<()>,
) -> Result<T> {
    let outcome = result.await;
    let joined = tokio::task::spawn_blocking(move || thread.join()).await;
    ensure!(
        matches!(joined, Ok(Ok(()))),
        "Telegram enrollment owner failed"
    );
    match outcome {
        Ok(Err(error)) => Err(error),
        _ => Err(anyhow::Error::msg("Telegram enrollment result absent")),
    }
}

/// Accept the next setup command only at an idle receive boundary. Before
/// peer verification, project authorization state only, never chat content.
fn await_setup_command<T>(
    session: &mut AuthenticatedNative,
    commands: &sync_mpsc::Receiver<T>,
    cancel: &CancellationToken,
    enrollment: Option<AccountEnrollment>,
) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(300);
    while !cancel.is_cancelled() && Instant::now() < deadline {
        let (native, client) = session.parts_mut();
        let event = native.receive_projected(50, |event| match event {
            ProjectedEvent::Update {
                client: actual,
                update,
            } if actual == client => {
                if let Some(enrolled) = enrollment {
                    match classify(&update, enrolled)? {
                        IdentityEvent::AuthLost | IdentityEvent::Closed | IdentityEvent::Revoke => {
                            Err(Error::InvalidResponse)
                        }
                        _ => Ok(()),
                    }
                } else if update.kind() == "updateAuthorizationState"
                    && authorization_kind(&update)? != "authorizationStateReady"
                {
                    Err(Error::InvalidResponse)
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        })?;
        if event.is_none() {
            match commands.try_recv() {
                Ok(value) => return Ok(value),
                Err(sync_mpsc::TryRecvError::Empty) => {}
                Err(sync_mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
    anyhow::bail!("Telegram enrollment confirmation expired or cancelled")
}

/// Run official local login, verify GetMe, and retain the same native owner
/// while the paired operator sets separate access information.
/// # Safety
/// The caller owns the verified library/dependency trust and process-wide
/// exclusive TDLib setup lease.
pub(super) async unsafe fn authenticate_local_enrollment(
    parameters: ExistingSessionParameters,
    generation: u64,
    expected_self_id: Option<u64>,
    prompts: mpsc::Sender<LoginPrompt>,
    cancellation: CancellationToken,
) -> Result<AuthenticatedEnrollment> {
    ensure!(generation != 0, "invalid Telegram enrollment generation");
    let cancel = cancellation.child_token();
    let awaiting = cancel.clone().drop_guard();
    let worker_cancel = cancel.clone();
    let (authenticated, auth_receipt) = oneshot::channel();
    let (peer, peer_rx) = sync_mpsc::sync_channel::<PeerIdentity>(1);
    let (discovered, candidate) = oneshot::channel();
    let (command, command_rx) = sync_mpsc::sync_channel::<Activation>(1);
    let (done, result) = oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("telegram-enrollment-owner".into())
        .spawn(move || {
            let outcome = (|| {
                // SAFETY: caller owns verified trust and exclusive native lease.
                let mut session = unsafe {
                    authenticate_local_with_prompts(parameters, &worker_cancel, Some(prompts))
                }?;
                let mut peer_failed = false;
                let prepared = (|| {
                    let self_id = {
                        let (native, client) = session.parts_mut();
                        let current: UserMeta = metadata(
                            native,
                            client,
                            GetMe {},
                            "user",
                            &worker_cancel,
                            Instant::now() + DISCOVERY_TIMEOUT,
                        )?;
                        current.regular_id()?
                    };
                    ensure!(
                        expected_self_id.is_none_or(|expected| expected == self_id),
                        "Telegram authenticated account changed"
                    );
                    authenticated
                        .send(self_id)
                        .map_err(|_| anyhow::Error::msg("Telegram authentication caller absent"))?;
                    let identity =
                        await_setup_command(&mut session, &peer_rx, &worker_cancel, None)?;
                    let enrolled = {
                        let (native, client) = session.parts_mut();
                        match discover(native, client, identity, generation, &worker_cancel) {
                            Ok(enrolled) => enrolled,
                            Err(error) => {
                                peer_failed = true;
                                return Err(error);
                            }
                        }
                    };
                    ensure!(
                        enrolled.self_id == self_id,
                        "Telegram authenticated account changed"
                    );
                    discovered
                        .send(enrolled)
                        .map_err(|_| anyhow::Error::msg("Telegram enrollment caller absent"))?;
                    await_setup_command(&mut session, &command_rx, &worker_cancel, Some(enrolled))
                })();
                match prepared {
                    Ok(activation) if !worker_cancel.is_cancelled() => activation(session),
                    unsuccessful => {
                        let (native, client) = session.parts_mut();
                        ensure!(
                            close_exact_native(native, client) == ShutdownStatus::Verified,
                            "Telegram enrollment Close unknown"
                        );
                        match unsuccessful {
                            Err(error) if peer_failed => Err(error.context(PeerVerificationFailed)),
                            Err(error) => Err(error),
                            Ok(_) => anyhow::bail!("Telegram enrollment cancelled or denied"),
                        }
                    }
                }
            })();
            worker_cancel.cancel();
            let _ = done.send(outcome);
        })?;
    match auth_receipt.await {
        Ok(self_id) => {
            let _ = awaiting.disarm();
            Ok(AuthenticatedEnrollment {
                self_id,
                peer: Some(peer),
                candidate: Some(candidate),
                command: Some(command),
                cancel,
                result: Some(result),
                thread: Some(thread),
            })
        }
        Err(_) => {
            cancel.cancel();
            failed_candidate(result, thread).await
        }
    }
}

/// Legacy combined login-and-access flow, using the same authenticated thread.
/// # Safety
/// The caller verifies native library/dependencies and owns the process lease.
pub async unsafe fn discover_local_enrollment(
    parameters: ExistingSessionParameters,
    identity: &str,
    generation: u64,
    prompts: mpsc::Sender<LoginPrompt>,
    cancellation: CancellationToken,
) -> Result<DiscoveredEnrollment> {
    PeerIdentity::parse(identity)?;
    // SAFETY: same exclusive, verified native owner as this function.
    unsafe { authenticate_local_enrollment(parameters, generation, None, prompts, cancellation) }
        .await?
        .select(identity)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_peer_accepts_numeric_id_and_username_not_url_or_phone() {
        assert!(
            matches!(PeerIdentity::parse(" @owner_name ").unwrap(), PeerIdentity::Username(name) if name == "owner_name")
        );
        assert!(matches!(
            PeerIdentity::parse("42").unwrap(),
            PeerIdentity::Numeric(42)
        ));
        assert!(PeerIdentity::parse("https://t.me/owner").is_err());
        assert!(PeerIdentity::parse("+4912345").is_err());
        assert!(PeerIdentity::parse("@").is_err());
        assert!(PeerIdentity::parse("0").is_err());
        assert!(PeerIdentity::parse("9007199254740992").is_err());
    }

    // TDLib official JSON includes a regular accessible numeric user.
    // The simulated first GetUser returns the correlated cache-miss error;
    // loadChats hydrates the local cache without a history request.
    fn numeric_user_fixture() -> UserMeta {
        serde_json::from_value(serde_json::json!({
            "@type": "user", "id": 42, "type": {"@type": "userTypeRegular"},
            "have_access": true, "is_support": false, "restriction_info": null,
            "paid_message_star_count": 0
        }))
        .unwrap()
    }

    #[test]
    fn numeric_owner_missing_from_local_cache_loads_chats_before_retry() {
        let mut calls = Vec::new();
        let user = numeric_user_with_hydration(
            &mut calls,
            |calls| {
                calls.push(serde_json::json!({"@type":"getUser","user_id":42}));
                if calls.len() == 1 {
                    return Err(Error::Server { code: 400 }.into());
                }
                Ok(numeric_user_fixture())
            },
            |calls, request| {
                calls.push(serde_json::to_value(request).unwrap());
                Ok(())
            },
        )
        .unwrap();
        user.check(42).unwrap();
        assert!(user.check(43).is_err());
        assert_eq!(
            calls,
            vec![
                serde_json::json!({"@type":"getUser","user_id":42}),
                serde_json::json!({"@type":"loadChats","chat_list":null,"limit":50}),
                serde_json::json!({"@type":"getUser","user_id":42}),
            ]
        );
    }

    #[test]
    fn numeric_owner_hydration_is_bounded_and_only_retries_unknown_user() {
        let mut loads = Vec::new();
        let missing = numeric_user_with_hydration(
            &mut loads,
            |_| Err(Error::Server { code: 400 }.into()),
            |loads, request| {
                loads.push(serde_json::to_value(request).unwrap());
                Ok(())
            },
        );
        assert!(matches!(missing, Err(error) if error.is::<Error>()));
        assert_eq!(loads.len(), 4);
        assert!(
            loads[..2]
                .iter()
                .all(|request| request["chat_list"].is_null())
        );
        assert!(
            loads[2..]
                .iter()
                .all(|request| request["chat_list"]["@type"] == "chatListArchive")
        );
        for error in [
            Error::InvalidResponse,
            Error::Server { code: 429 },
            Error::Closing,
        ] {
            assert!(
                numeric_user_with_hydration(
                    &mut (),
                    |_| Err(error.into()),
                    |_, _| panic!("non-cache error must not load chats"),
                )
                .is_err()
            );
        }
        let known = numeric_user_with_hydration(
            &mut (),
            |_| Ok(numeric_user_fixture()),
            |_, _| panic!("known numeric user must not load chats"),
        )
        .unwrap();
        known.check(42).unwrap();
    }

    #[test]
    fn numeric_owner_hydration_advances_from_exhausted_main_list_to_archive() {
        let mut loads = Vec::new();
        let user = numeric_user_with_hydration(
            &mut loads,
            |loads| {
                if loads.len() == 2 {
                    Ok(numeric_user_fixture())
                } else {
                    Err(Error::Server { code: 400 }.into())
                }
            },
            |loads, request| {
                let wire = serde_json::to_value(request).unwrap();
                let main = wire["chat_list"].is_null();
                loads.push(wire);
                if main {
                    Err(Error::Server { code: 404 }.into())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap();
        user.check(42).unwrap();
        assert_eq!(loads.len(), 2);
        assert_eq!(loads[1]["chat_list"]["@type"], "chatListArchive");
    }

    #[tokio::test]
    async fn authenticated_owner_waits_for_separate_exact_peer_before_activation() {
        let (peer, peer_rx) = sync_mpsc::sync_channel(1);
        let (discovered, candidate) = oneshot::channel();
        let (command, command_rx) = sync_mpsc::sync_channel::<Activation>(1);
        let (done, result) = oneshot::channel();
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker = std::thread::spawn(move || {
            assert!(matches!(peer_rx.recv().unwrap(), PeerIdentity::Numeric(42)));
            assert!(command_rx.try_recv().is_err());
            discovered
                .send(AccountEnrollment {
                    account_generation: 1,
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                })
                .ok()
                .unwrap();
            while !worker_cancel.is_cancelled() {
                match command_rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(_) | Err(sync_mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(sync_mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            let _ = done.send(Err(anyhow::Error::msg("fixture stopped")));
        });
        let auth = AuthenticatedEnrollment {
            self_id: 11,
            peer: Some(peer),
            candidate: Some(candidate),
            command: Some(command),
            cancel: cancel.clone(),
            result: Some(result),
            thread: Some(worker),
        };
        assert_eq!(auth.self_id(), 11);
        assert!(auth.is_current());
        let enrolled = auth.select("42").await.unwrap();
        assert_eq!(enrolled.enrollment().owner_id, 42);
        assert_eq!(enrolled.enrollment().self_id, 11);
        assert!(enrolled.is_current());
        drop(enrolled);
        assert!(cancel.is_cancelled());
    }

    fn fixture(
        enrollment: AccountEnrollment,
    ) -> (
        DiscoveredEnrollment,
        CancellationToken,
        sync_mpsc::Receiver<Activation>,
    ) {
        let cancel = CancellationToken::new();
        let (command, commands) = sync_mpsc::sync_channel(1);
        let (_done, result) = oneshot::channel();
        // No native client in this fixture. The worker handle is a real
        // local thread token; only handoff/drop semantics are under test.
        let thread = std::thread::spawn(|| {});
        (
            DiscoveredEnrollment {
                enrollment,
                command: Some(command),
                cancel: cancel.clone(),
                result: Some(result),
                thread: Some(thread),
            },
            cancel,
            commands,
        )
    }

    #[test]
    fn enrollment_rejects_replaced_or_cancelled_candidate_before_handoff() {
        let exact = AccountEnrollment {
            account_generation: 7,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let (candidate, cancel, commands) = fixture(exact);
        assert!(candidate.is_current());
        let replaced = AccountEnrollment {
            account_generation: 8,
            ..exact
        };
        assert!(
            candidate
                .activate(
                    replaced,
                    Box::new(|_| anyhow::bail!("fixture must not activate"))
                )
                .is_err()
        );
        assert!(cancel.is_cancelled());
        assert!(commands.try_recv().is_err());

        let (candidate, cancel, commands) = fixture(exact);
        cancel.cancel();
        assert!(!candidate.is_current());
        assert!(
            candidate
                .activate(
                    exact,
                    Box::new(|_| anyhow::bail!("fixture must not activate"))
                )
                .is_err()
        );
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn enrollment_exact_handoff_is_move_only_and_drop_revokes_unclaimed_candidate() {
        let exact = AccountEnrollment {
            account_generation: 7,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
        };
        let (candidate, cancel, commands) = fixture(exact);
        assert!(candidate.enrollment() == exact);
        drop(candidate);
        assert!(cancel.is_cancelled());
        assert!(commands.try_recv().is_err());

        let (candidate, cancel, commands) = fixture(exact);
        let worker = candidate
            .activate(
                exact,
                Box::new(|_| anyhow::bail!("fixture never owns a native client")),
            )
            .unwrap();
        assert!(!cancel.is_cancelled());
        // The command itself is move-only. No authentication result or native
        // client is fabricated; this proves only the exact local handoff.
        assert!(commands.try_recv().is_ok());
        assert!(commands.try_recv().is_err());
        worker.cancel.cancel();
        assert!(cancel.is_cancelled());
        worker.thread.join().unwrap();
    }
}
