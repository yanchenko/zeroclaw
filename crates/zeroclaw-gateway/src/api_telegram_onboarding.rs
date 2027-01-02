//! Local-only, authenticated web enrollment. The gateway owns config
//! publication, not native sessions or agent transport authority.
use crate::{
    AppState, ConfigWriteGuard,
    principal_gate::{
        ConfigRouteAuth, ConfigWriteSet, RequestPrincipal, authorize_config_write,
        request_principal_id, require_config_operator,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Deserializer};
use std::net::{IpAddr, SocketAddr};
use zeroclaw_config::schema::{Config, TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT, TelegramAccountConfig};
use zeroclaw_runtime::agent::voice_summary::{VOICE_SUMMARY_TIMEOUT, summarize};
use zeroclaw_telegram_account_native::{
    AccountOwnerRequired, AuthenticateEnrollment, ConfigureCredentials, LoginMethod,
    MissingNativeLibrary, NativeInstallationTrustRequired, PendingSetupIncompatible,
    WebAccountController,
};
use zeroize::Zeroizing;

type HttpResult<T> = Result<T, StatusCode>;

fn secret<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(deserializer).map(Zeroizing::new)
}

fn direct_local_origin(
    peer: SocketAddr,
    headers: &HeaderMap,
    method: &Method,
    https: bool,
) -> bool {
    if !peer.ip().is_loopback()
        || headers.contains_key("forwarded")
        || headers.contains_key("x-real-ip")
        || headers
            .keys()
            .any(|name| name.as_str().starts_with("x-forwarded-"))
    {
        return false;
    }
    if headers.get_all(header::HOST).iter().count() != 1
        || headers.get_all(header::ORIGIN).iter().count() > 1
        || headers.get_all("sec-fetch-site").iter().count() > 1
    {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let host_name = authority.host().trim_matches(['[', ']']);
    if !host_name.eq_ignore_ascii_case("localhost")
        && !host_name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    {
        return false;
    }
    let strict = *method != Method::GET;
    let expected = crate::dashboard_session::origin_of(https, host);
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some(origin) if origin.eq_ignore_ascii_case(&expected) => {}
        None if !strict && !headers.contains_key(header::ORIGIN) => {}
        _ => return false,
    }
    match headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        None if !headers.contains_key("sec-fetch-site") => true,
        Some("same-origin") => true,
        Some("none") if !strict => true,
        _ => false,
    }
}

async fn operator(
    state: &AppState,
    principal: &RequestPrincipal,
    peer: SocketAddr,
    headers: &HeaderMap,
    method: &Method,
) -> HttpResult<(String, ConfigWriteGuard)> {
    let https = state.config.read().gateway.tls.is_some();
    if !state.pairing.require_pairing() || !direct_local_origin(peer, headers, method, https) {
        return Err(StatusCode::FORBIDDEN);
    }
    let guard = state
        .begin_config_commit()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    require_config_operator(principal, &guard).map_err(|_| StatusCode::FORBIDDEN)?;
    let id = request_principal_id(principal)
        .ok_or(StatusCode::FORBIDDEN)?
        .to_owned();
    Ok((id, guard))
}

fn no_store(response: impl IntoResponse) -> Response {
    let mut response = response.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
async fn no_store_response(response: Response) -> Response {
    no_store(response)
}
fn unavailable(_: anyhow::Error) -> StatusCode {
    StatusCode::CONFLICT
}

async fn status(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::GET).await?;
    Ok(no_store(Json(controller.status(&state.config, &id).await)))
}
fn owner_required() -> Response {
    no_store((
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "code": "telegram_account_owner_required",
            "message": "Telegram account agent binding required"
        })),
    ))
}
fn native_preflight_error(error: anyhow::Error) -> HttpResult<Response> {
    if error.is::<AccountOwnerRequired>() {
        return Ok(owner_required());
    }
    if error.is::<MissingNativeLibrary>() {
        return Ok(no_store((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "code": "telegram_native_library_missing", "message": "TDLib library missing"
            })),
        )));
    }
    if error.is::<NativeInstallationTrustRequired>() {
        return Ok(no_store((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "code": "telegram_native_trust_required", "message": "TDLib installation is not independently trusted"
            })),
        )));
    }
    if error.is::<PendingSetupIncompatible>() {
        return Ok(no_store((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "code": "telegram_pending_incompatible", "message": "Telegram existing pending setup cannot be resumed"
            })),
        )));
    }
    Err(unavailable(error))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    alias: String,
}
async fn preview(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Preview>,
) -> HttpResult<Response> {
    let (_id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if let Err(error) = controller.verify_web_installation(&guard.current_config(), &form.alias) {
        return native_preflight_error(error);
    }
    match controller.preview(&guard.current_config(), &form.alias) {
        Ok(result) => Ok(no_store(Json(result))),
        Err(error) if error.is::<AccountOwnerRequired>() => Ok(owner_required()),
        Err(error) if error.is::<MissingNativeLibrary>() => Ok(no_store((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "code": "telegram_native_library_missing",
                "message": "TDLib library missing"
            })),
        ))),
        Err(error) => Err(unavailable(error)),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeStatusQuery {
    alias: String,
}
async fn native_status(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<NativeStatusQuery>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    let revision = guard.published_revision();
    let config = guard.current_config();
    let alias = form.alias;
    let checked_operator = id.clone();
    // Hashing the library and inspecting the loader is blocking I/O. Do not
    // occupy the gateway executor or serialize other config writes while this
    // read-only diagnostic runs.
    drop(guard);
    let diagnostic = tokio::task::spawn_blocking(move || {
        controller.native_library_status(&config, &alias, &checked_operator)
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    // Same origin and current operator grant must still hold before returning
    // any path/digest, and a changed config must not yield a stale diagnostic.
    let (current_id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if current_id != id || guard.published_revision() != revision {
        return Err(StatusCode::CONFLICT);
    }
    diagnostic
        .map(|status| no_store(Json(status)))
        .map_err(unavailable)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialStatusQuery {
    alias: String,
}
async fn credential_status(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<CredentialStatusQuery>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if let Err(error) = controller.verify_web_installation(&guard.current_config(), &form.alias) {
        return native_preflight_error(error);
    }
    match controller.credential_status(&guard.current_config(), &form.alias, &id) {
        Ok(status) => Ok(no_store(Json(status))),
        Err(error) => native_preflight_error(error),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    alias: String,
    api_id: i32,
    #[serde(deserialize_with = "secret")]
    api_hash: Zeroizing<String>,
    trusted_library_digest: String,
}
async fn configure_credentials(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    form: Result<Json<Credentials>, axum::extract::rejection::JsonRejection>,
) -> HttpResult<Response> {
    let Json(form) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if let Err(error) = controller.verify_web_installation(&guard.current_config(), &form.alias) {
        return native_preflight_error(error);
    }
    match controller
        .configure_credentials(
            &state.config,
            ConfigureCredentials {
                alias: form.alias,
                operator: id,
                api_id: form.api_id,
                api_hash: form.api_hash,
                trusted_library_digest: form.trusted_library_digest,
            },
        )
        .await
    {
        Ok(()) => Ok(no_store(StatusCode::NO_CONTENT)),
        Err(error) => native_preflight_error(error),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authenticate {
    alias: String,
    trusted_library_digest: String,
    #[serde(default)]
    login_method: LoginMethod,
}
async fn authenticate(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Authenticate>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if let Err(error) = controller.verify_web_installation(&guard.current_config(), &form.alias) {
        return native_preflight_error(error);
    }
    match controller
        .begin_authentication(
            &state.config,
            AuthenticateEnrollment {
                alias: form.alias,
                operator: id,
                trusted_library_digest: form.trusted_library_digest,
                login_method: form.login_method,
            },
        )
        .await
    {
        Ok(()) => Ok(no_store(StatusCode::NO_CONTENT)),
        Err(error) => native_preflight_error(error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    setup_id: String,
    owner_identity: String,
}
async fn select_access(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Access>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    match controller
        .select_access(&state.config, &id, &form.setup_id, &form.owner_identity)
        .await
    {
        Ok(()) => Ok(no_store(StatusCode::NO_CONTENT)),
        Err(error) if error.is::<AccountOwnerRequired>() => Ok(owner_required()),
        Err(error) => Err(unavailable(error)),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    setup_id: String,
    prompt_id: String,
    #[serde(deserialize_with = "secret")]
    value: Zeroizing<String>,
}
async fn answer(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    form: Result<Json<Answer>, axum::extract::rejection::JsonRejection>,
) -> HttpResult<Response> {
    let Json(form) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .answer(
            &guard.current_config(),
            &id,
            &form.setup_id,
            &form.prompt_id,
            form.value,
        )
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    setup_id: String,
    allow_chat: bool,
    #[serde(default)]
    proactive_text_allowed: bool,
}
/// Project the validated non-secret enrollment scope. Preserve operator
/// tool restrictions from the exact existing profile; consent and credentials
/// never enter config.
fn confirmed_profile(
    scope: &zeroclaw_telegram_account_native::EnrollmentScope,
    existing: Option<&TelegramAccountConfig>,
) -> TelegramAccountConfig {
    TelegramAccountConfig {
        enabled: existing.is_some_and(|profile| profile.enabled),
        account_generation: scope.account_generation,
        self_id: scope.self_id,
        api_id: scope.api_id,
        native_library: scope.native_library.to_string_lossy().into_owned(),
        state_directory: scope.state_directory.to_string_lossy().into_owned(),
        voice_provider: existing.and_then(|profile| profile.voice_provider.clone()),
        excluded_tools: existing.map_or_else(Vec::new, |profile| profile.excluded_tools.clone()),
        stream_mode: existing.map_or_else(Default::default, |profile| profile.stream_mode),
        trusted_dm_users: existing
            .map_or_else(Vec::new, |profile| profile.trusted_dm_users.clone()),
        trusted_groups: existing.map_or_else(Vec::new, |profile| profile.trusted_groups.clone()),
        web_vault: Some(TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT.into()),
    }
}

/// Prepare one publication of the verified enrollment and its existing
/// instance-scoped peer policy. The caller authorizes all dirty paths before
/// allowing the native controller to write any durable consent.
fn confirmed_config(
    before: &Config,
    scope: &zeroclaw_telegram_account_native::EnrollmentScope,
) -> anyhow::Result<(Config, ConfigWriteSet)> {
    let mut config = before.clone();
    let profile_path = format!("channels.telegram_account.{}", scope.alias);
    anyhow::ensure!(
        before.telegram_account_owner(&scope.alias)? == scope.agent,
        "Telegram account agent binding changed"
    );
    let profile = confirmed_profile(scope, before.channels.telegram_account.get(&scope.alias));
    config
        .channels
        .telegram_account
        .insert(scope.alias.clone(), profile);
    config.mark_dirty(&profile_path);
    let group = zeroclaw_channels::orchestrator::bind_verified_telegram_account_peer(
        &mut config,
        &scope.alias,
        scope.owner_id,
    )?;
    let mut writes = ConfigWriteSet::by_effect(before, &config, [profile_path.as_str()]);
    if let Some(group) = group {
        let (path, verb) =
            crate::api_config::channel_bind_write(&group, !before.peer_groups.contains_key(&group));
        config.mark_dirty(&path);
        // Authorize the whole group only if the shared writer created it.
        // Existing groups need only the same external_peers update as Bind.
        writes = ConfigWriteSet::by_effect(before, &config, [profile_path.as_str(), path.as_str()]);
        if let Some(verb) = verb {
            writes = writes.with(path, verb);
        }
    }
    config.validate()?;
    Ok((config, writes))
}

async fn confirm(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Confirmation>,
) -> Response {
    let (id, guard) = match operator(&state, &principal, peer, &headers, &Method::POST).await {
        Ok(value) => value,
        Err(status) => return no_store(status),
    };
    let before = guard.current_config();
    // Do not overwrite a peer policy externally changed after the setup
    // snapshot. The regular bind path also refreshes persisted policy under
    // the shared writer; here an already-verified candidate is bound to its
    // reviewed setup snapshot, so require a fresh setup after policy drift.
    match zeroclaw_config::schema::persisted_peer_groups(&before.config_path).await {
        Ok(Some(persisted)) => {
            if !matches!((serde_json::to_value(&persisted), serde_json::to_value(&before.peer_groups)), (Ok(left), Ok(right)) if left == right)
            {
                return no_store(StatusCode::CONFLICT);
            }
        }
        Ok(None) => {}
        Err(_) => return no_store(StatusCode::CONFLICT),
    }
    let mut prepared = None;
    let mut denial = None;
    match controller
        .confirm_with_proactive(
            &before,
            &id,
            &form.setup_id,
            form.allow_chat,
            form.proactive_text_allowed,
            |scope| {
                let (config, writes) = confirmed_config(&before, scope)?;
                let authorization = match authorize_config_write(&principal, writes, &guard) {
                    Ok(authorization) => authorization,
                    Err(denied) => {
                        denial = Some(denied.into_response());
                        anyhow::bail!("Telegram account configuration write denied");
                    }
                };
                prepared = Some((config, authorization));
                Ok(())
            },
        )
        .await
    {
        Ok(_) => {}
        Err(_) => return no_store(denial.unwrap_or_else(|| StatusCode::CONFLICT.into_response())),
    };
    let Some((config, authorization)) = prepared else {
        controller.confirmation_failed(&id, &form.setup_id).await;
        return no_store(StatusCode::CONFLICT);
    };
    // Existing retained config publication drains the old channel generation
    // and schedules reload. The process-lifetime controller retains the
    // exact native candidate through that reload.
    match crate::api_config::persist_and_swap_enrollment(&state, authorization, config, guard).await
    {
        Ok(_) => no_store(StatusCode::NO_CONTENT),
        Err(response) => {
            // An unchanged public profile cannot prove that this confirmation
            // was published. Retire the staged grant/candidate on failure.
            controller.confirmation_failed(&id, &form.setup_id).await;
            no_store(response)
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    setup_id: String,
}
async fn cancel(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Cancel>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .cancel(&id, &form.setup_id)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    allow_chat: bool,
    #[serde(default)]
    proactive_text_allowed: bool,
}
async fn consent(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Consent>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .set_chat_with_proactive(
            &guard.current_config(),
            &id,
            form.allow_chat,
            form.proactive_text_allowed,
        )
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceProviderSelection {
    alias: String,
    provider: Option<zeroclaw_config::providers::SpeechToSpeechProviderRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceProviderSave {
    alias: String,
    provider: Option<zeroclaw_config::providers::SpeechToSpeechProviderRef>,
    confirmation: String,
}

async fn preview_voice_provider(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<VoiceProviderSelection>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    let preview = controller
        .preview_voice_provider_change(&state.config, &id, &form.alias, form.provider.as_ref())
        .await
        .map_err(unavailable)?;
    Ok(no_store(Json(preview)))
}

async fn save_voice_provider(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<VoiceProviderSave>,
) -> Response {
    let (id, guard) = match operator(&state, &principal, peer, &headers, &Method::POST).await {
        Ok(value) => value,
        Err(status) => return no_store(status),
    };
    if form.alias.is_empty()
        || form.alias.len() > 64
        || !form
            .alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return no_store(StatusCode::CONFLICT);
    }
    let before = guard.current_config();
    let mut config = before.clone();
    let Some(profile) = config.channels.telegram_account.get_mut(&form.alias) else {
        return no_store(StatusCode::CONFLICT);
    };
    let changed = profile.voice_provider != form.provider;
    profile.voice_provider = form.provider.clone();
    let path = format!("channels.telegram_account.{}.voice_provider", form.alias);
    config.mark_dirty(&path);
    if config.validate().is_err() {
        return no_store(StatusCode::CONFLICT);
    }
    let writes = ConfigWriteSet::by_effect(&before, &config, [path.as_str()]);
    let authorization = match authorize_config_write(&principal, writes, &guard) {
        Ok(value) => value,
        Err(denied) => return no_store(denied.into_response()),
    };
    // A paired request has already been admitted. Own native retirement,
    // config publication and the final exact marker together; dropping an
    // HTTP response must not cancel an in-flight native revocation.
    let task =
        zeroclaw_runtime::live_config_authority::spawn_agent_lifecycle_job(Box::pin(async move {
            #[cfg(test)]
            crate::api_config::test_pre_save_pause_gate::pause(&config.config_path).await;
            let prepared = match controller
                .begin_voice_provider_change(
                    &state.config,
                    &id,
                    &form.alias,
                    form.provider.as_ref(),
                    &form.confirmation,
                )
                .await
            {
                Ok(value) => value,
                Err(_) => return no_store(StatusCode::CONFLICT),
            };
            if changed {
                let _retained =
                    match crate::api_config::persist_and_swap(&state, authorization, config, guard)
                        .await
                    {
                        Ok(value) => value,
                        Err(response) => return no_store(response),
                    };
                if controller
                    .finish_voice_provider_change(&state.config, prepared)
                    .await
                    .is_err()
                {
                    return no_store(StatusCode::CONFLICT);
                }
            } else {
                if controller
                    .finish_voice_provider_change(&state.config, prepared)
                    .await
                    .is_err()
                {
                    return no_store(StatusCode::CONFLICT);
                }
                drop(guard);
            }
            no_store(StatusCode::NO_CONTENT)
        }));
    task.await
        .unwrap_or_else(|_| no_store(StatusCode::INTERNAL_SERVER_ERROR))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceConsent {
    allow_voice: bool,
    #[serde(default)]
    provider: Option<zeroclaw_config::providers::SpeechToSpeechProviderRef>,
    #[serde(default)]
    voice_confirmation: Option<String>,
    #[serde(default)]
    confirm_provider: bool,
}
async fn voice_consent(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<VoiceConsent>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .set_voice_for_provider(
            &state.config,
            &id,
            form.allow_voice,
            form.provider.as_ref(),
            form.voice_confirmation.as_deref(),
            form.confirm_provider,
        )
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryConsent {
    allow_summary: bool,
    account_generation: String,
    confirmation: Option<String>,
}

async fn summary_consent(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<SummaryConsent>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .set_summary_consent(
            &state.config,
            &id,
            &form.account_generation,
            form.allow_summary,
            form.confirmation.as_deref(),
        )
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptConsent {
    allow_transcript: bool,
}
async fn transcript_consent(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<TranscriptConsent>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .set_voice_transcript(&guard.current_config(), &id, form.allow_transcript)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

async fn transcript(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::GET).await?;
    let mut result = controller
        .voice_transcript(&guard.current_config(), &id)
        .await
        .map_err(unavailable)?;
    set_summary_revision(&mut result, guard.published_revision());
    Ok(no_store(Json(result)))
}

fn summary_revision(revision: zeroclaw_config::live::ConfigRevision) -> String {
    format!("v1:{}:{}", revision.epoch(), revision.sequence())
}

fn set_summary_revision(
    result: &mut serde_json::Value,
    revision: zeroclaw_config::live::ConfigRevision,
) {
    if let Some(route) = result
        .get_mut("summary_route")
        .and_then(serde_json::Value::as_object_mut)
    {
        route.insert(
            "revision".into(),
            serde_json::Value::String(summary_revision(revision)),
        );
    }
}

async fn await_voice_summary<F, T>(
    live: &zeroclaw_config::live::LiveConfigHandle,
    revision: zeroclaw_config::live::ConfigRevision,
    cancellation: &tokio_util::sync::CancellationToken,
    deadline: tokio::time::Instant,
    principal: &RequestPrincipal,
    call: F,
) -> HttpResult<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(StatusCode::CONFLICT),
        _ = live.changed_since(revision) => Err(StatusCode::CONFLICT),
        _ = crate::principal_gate::request_session_ended(principal) => Err(StatusCode::FORBIDDEN),
        _ = tokio::time::sleep_until(deadline) => Err(StatusCode::CONFLICT),
        response = call => response.map_err(unavailable),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptSummary {
    call_id: String,
    provider_ref: String,
    model: String,
    revision: String,
}

async fn transcript_summary(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<TranscriptSummary>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    let revision = guard.published_revision();
    if form.revision != summary_revision(revision) {
        return Err(StatusCode::CONFLICT);
    }
    let config = guard.current_config();
    let prepared = controller
        .prepare_voice_summary(&config, &id, form.call_id, form.provider_ref, form.model)
        .await
        .map_err(unavailable)?;
    let source = prepared.transcript().map_err(unavailable)?;
    // No config writer or controller mutex may be held during generation.
    drop(guard);
    let deadline = tokio::time::Instant::from_std(prepared.deadline)
        .min(tokio::time::Instant::now() + VOICE_SUMMARY_TIMEOUT);
    let text = await_voice_summary(
        &state.config,
        revision,
        &prepared.cancellation,
        deadline,
        &principal,
        summarize(
            &config,
            &prepared.agent_alias,
            state.cost_tracker.clone(),
            &prepared.provider_ref,
            &prepared.model,
            &source,
            None,
        ),
    )
    .await?;
    let (current_id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    if current_id != id
        || guard.published_revision() != revision
        || prepared.cancellation.is_cancelled()
    {
        return Err(StatusCode::CONFLICT);
    }
    let mut result = controller
        .complete_voice_summary(&guard.current_config(), &id, prepared, text)
        .await
        .map_err(unavailable)?;
    set_summary_revision(&mut result, revision);
    Ok(no_store(Json(result)))
}

async fn incoming_review(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    let offer_id = controller
        .review_incoming(&guard.current_config(), &id)
        .await
        .map_err(unavailable)?;
    Ok(no_store(Json(serde_json::json!({"offer_id":offer_id}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IncomingDecision {
    offer_id: String,
    accept: bool,
}
async fn incoming_decision(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<IncomingDecision>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .decide_incoming(&guard.current_config(), &id, &form.offer_id, form.accept)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

pub(crate) fn router(controller: WebAccountController, auth: ConfigRouteAuth) -> Router<AppState> {
    Router::new()
        .route("/api/telegram-account/onboarding/status", get(status))
        .route("/api/telegram-account/onboarding/preview", post(preview))
        .route(
            "/api/telegram-account/onboarding/credentials",
            post(configure_credentials),
        )
        .route(
            "/api/telegram-account/onboarding/native/status",
            post(native_status),
        )
        .route(
            "/api/telegram-account/onboarding/credentials/status",
            post(credential_status),
        )
        .route(
            "/api/telegram-account/onboarding/authenticate",
            post(authenticate),
        )
        .route(
            "/api/telegram-account/onboarding/access",
            post(select_access),
        )
        .route("/api/telegram-account/onboarding/answer", post(answer))
        .route("/api/telegram-account/onboarding/confirm", post(confirm))
        .route("/api/telegram-account/onboarding/cancel", post(cancel))
        .route("/api/telegram-account/onboarding/consent", post(consent))
        .route(
            "/api/telegram-account/onboarding/voice-provider/preview",
            post(preview_voice_provider),
        )
        .route(
            "/api/telegram-account/onboarding/voice-provider/save",
            post(save_voice_provider),
        )
        .route(
            "/api/telegram-account/onboarding/voice-consent",
            post(voice_consent),
        )
        .route(
            "/api/telegram-account/onboarding/transcript",
            get(transcript),
        )
        .route(
            "/api/telegram-account/onboarding/summary-consent",
            post(summary_consent),
        )
        .route(
            "/api/telegram-account/onboarding/transcript-consent",
            post(transcript_consent),
        )
        .route(
            "/api/telegram-account/onboarding/transcript-summary",
            post(transcript_summary),
        )
        .route(
            "/api/telegram-account/onboarding/incoming-review",
            post(incoming_review),
        )
        .route(
            "/api/telegram-account/onboarding/incoming-decision",
            post(incoming_decision),
        )
        .layer(DefaultBodyLimit::max(16384))
        .layer(Extension(controller))
        .route_layer(axum::middleware::from_fn_with_state(
            auth,
            crate::principal_gate::config_route_auth,
        ))
        .route_layer(axum::middleware::from_fn(
            crate::relay_ingress::no_enrollment_through_a_relay,
        ))
        .layer(axum::middleware::map_response(no_store_response))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn voice_summary_sends_only_scrubbed_observed_text_to_exact_model() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        use zeroclaw_config::schema::{
            Config, ModelProviderConfig, OpenAIModelProviderConfig, WireApi,
        };
        let server = MockServer::start().await;
        let attachment = MockServer::start().await;
        let workspace = tempfile::TempDir::new().unwrap();
        let mut config = Config::default();
        config.cost.enabled = false;
        config.data_dir = workspace.path().to_path_buf();
        config.providers.models.openai.insert(
            "summary".into(),
            OpenAIModelProviderConfig {
                base: ModelProviderConfig {
                    model: Some("fixture-model".into()),
                    uri: Some(server.uri()),
                    api_key: Some("fixture-key".into()),
                    wire_api: Some(WireApi::ChatCompletions),
                    ..Default::default()
                },
            },
        );
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id":"fixture","object":"chat.completion","created":0,"model":"fixture-model",
            "choices":[{"index":0,"message":{"role":"assistant","content":"<think>hidden</think>Visible summary"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}
        }))).expect(1).mount(&server).await;
        let source = serde_json::json!({
            "turns":[
                {"role":"caller","text":format!("caller [IMAGE:/private/unreadable] [AUDIO:{}/secret] token=secretvalue123", attachment.uri()),"finalized":true},
                {"role":"assistant","text":"partial answer","finalized":false}
            ], "gap":true, "interrupted":false, "missing_caller":false, "missing_assistant":false
        });
        let response = summarize(
            &config,
            "owner",
            None,
            "openai.summary",
            "fixture-model",
            &source,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response, "Visible summary");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["model"], "fixture-model");
        let text = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            text.contains("caller") && text.contains("partial answer") && text.contains("partial")
        );
        assert!(
            !text.contains("/private/unreadable")
                && !text.contains("secretvalue123")
                && !text.contains(&attachment.uri())
        );
        assert!(attachment.received_requests().await.unwrap().is_empty());
        assert!(
            body.get("tools")
                .is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty))
        );
        // Publication or direct snapshot retirement drops the one actual
        // provider future promptly, not after its delayed response.
        for change_config in [true, false] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(10)),
                )
                .expect(1)
                .mount(&server)
                .await;
            let live = zeroclaw_config::live::LiveConfig::new(config.clone());
            let handle = live.handle();
            let revision = handle.revision();
            let cancel = tokio_util::sync::CancellationToken::new();
            let call = summarize(
                &config,
                "owner",
                None,
                "openai.summary",
                "fixture-model",
                &source,
                None,
            );
            let result = tokio::time::timeout(std::time::Duration::from_secs(4), async {
                tokio::join!(
                    await_voice_summary(
                        &handle,
                        revision,
                        &cancel,
                        tokio::time::Instant::now() + VOICE_SUMMARY_TIMEOUT,
                        &None,
                        call
                    ),
                    async {
                        while server.received_requests().await.unwrap().is_empty() {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        }
                        if change_config {
                            live.publish(live.next_revision().unwrap(), config.clone())
                                .unwrap();
                        } else {
                            cancel.cancel();
                        }
                    }
                )
                .0
            })
            .await
            .unwrap();
            assert_eq!(result.unwrap_err(), StatusCode::CONFLICT);
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn confirmed_profile_projects_exact_non_secret_scope() {
        let scope = zeroclaw_telegram_account_native::EnrollmentScope {
            alias: "local".into(),
            agent: "owner".into(),
            operator: "fixture".into(),
            account_generation: 2,
            self_id: 11,
            owner_id: 42,
            owner_chat_id: 42,
            api_id: 1,
            native_library: "/trusted/tdlib.so".into(),
            native_digest: [0; 32],
            state_directory: "/private/account".into(),
        };
        let confirmation: Confirmation =
            serde_json::from_str(r#"{"setup_id":"fixture","allow_chat":false}"#).unwrap();
        assert!(!confirmation.allow_chat);
        assert!(!confirmation.proactive_text_allowed);
        let legacy: Consent = serde_json::from_str(r#"{"allow_chat":true}"#).unwrap();
        assert!(!legacy.proactive_text_allowed);
        let explicit: Consent =
            serde_json::from_str(r#"{"allow_chat":true,"proactive_text_allowed":true}"#).unwrap();
        assert!(explicit.proactive_text_allowed);
        assert!(
            serde_json::from_str::<Confirmation>(
                r#"{"setup_id":"fixture","allow_chat":false,"capabilities":{"photos":true}}"#
            )
            .is_err()
        );
        let existing = TelegramAccountConfig {
            stream_mode: zeroclaw_config::schema::StreamMode::Partial,
            excluded_tools: vec!["shell".into(), "http_request".into()],
            trusted_dm_users: vec!["43".into()],
            trusted_groups: vec!["-100123:42".into()],
            ..Default::default()
        };
        let profile = confirmed_profile(&scope, Some(&existing));
        assert_eq!(profile.excluded_tools, existing.excluded_tools);
        assert_eq!(profile.trusted_dm_users, existing.trusted_dm_users);
        assert_eq!(profile.trusted_groups, existing.trusted_groups);
        assert_eq!(profile.stream_mode, existing.stream_mode);
        assert_eq!(
            confirmed_profile(&scope, None).stream_mode,
            zeroclaw_config::schema::StreamMode::Off
        );
        assert!(confirmed_profile(&scope, None).excluded_tools.is_empty());
        assert!(
            !profile.enabled,
            "owner verification does not enable the channel"
        );
        assert_eq!(profile.account_generation, scope.account_generation);
        assert_eq!(profile.voice_provider, existing.voice_provider);
        assert_eq!(
            profile.web_vault.as_deref(),
            Some(zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT)
        );
        let tmp = tempfile::tempdir().unwrap();
        let mut before = Config {
            config_path: tmp.path().join("config.toml"),
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        before
            .risk_profiles
            .insert("default".into(), Default::default());
        before
            .providers
            .models
            .anthropic
            .insert("default".into(), Default::default());
        before.agents.insert(
            "owner".into(),
            zeroclaw_config::schema::AliasedAgentConfig {
                model_provider: "anthropic.default".into(),
                risk_profile: "default".into(),
                ..Default::default()
            },
        );
        before
            .channels
            .telegram_account
            .insert("local".into(), existing);
        assert!(confirmed_config(&before, &scope).is_err());
        assert!(
            crate::api_sections::build_agent_options(&before)
                .channels
                .contains(&"telegram_account.local".into())
        );
        before.force_save().await.unwrap();
        let route_state = crate::api::tests::test_state(before.clone());
        let response = crate::api_config::handle_patch(
            State(route_state.clone()),
            None,
            HeaderMap::new(),
            Json(serde_json::json!([{
                "op": "replace",
                "path": "/agents/owner/channels",
                "value": ["telegram_account.local"]
            }])),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        before = route_state.config.read().clone();
        let (bound, _) = confirmed_config(&before, &scope).unwrap();
        assert!(!bound.channels.telegram_account["local"].enabled);
        assert_eq!(
            bound.agents["owner"].channels,
            before.agents["owner"].channels
        );
        assert_eq!(
            bound.telegram_account_bound_peer("local").unwrap(),
            Some(42)
        );
        assert!(
            bound.agents["owner"]
                .channels
                .iter()
                .any(|route| route.as_str() == "telegram_account.local")
        );
        assert_eq!(
            bound.channels.telegram_account["local"].excluded_tools,
            vec!["shell", "http_request"]
        );
        let mut wrong = bound.clone();
        wrong
            .peer_groups
            .get_mut("telegram_account_local")
            .unwrap()
            .external_peers = vec!["43".into()];
        assert!(confirmed_config(&wrong, &scope).is_err());
        let mut denied = bound.clone();
        denied
            .peer_groups
            .get_mut("telegram_account_local")
            .unwrap()
            .ignore = vec!["42".into()];
        assert!(confirmed_config(&denied, &scope).is_err());
        let mut wildcard = before.clone();
        wildcard.peer_groups.insert(
            "global".into(),
            zeroclaw_config::multi_agent::PeerGroupConfig {
                channel: "telegram_account".into(),
                external_peers: vec!["*".into()],
                ..Default::default()
            },
        );
        assert!(confirmed_config(&wildcard, &scope).is_err());

        // Repair an already enrolled account. Its public config is unchanged,
        // but the protected candidate still needs to be claimed by a new generation.
        let mut bound = bound;
        bound.force_save().await.unwrap();
        bound.clear_dirty();
        let (repaired, writes) = confirmed_config(&bound, &scope).unwrap();
        assert_eq!(
            serde_json::to_value(&bound).unwrap(),
            serde_json::to_value(&repaired).unwrap()
        );
        let mut state = crate::api::tests::test_state(bound.clone());
        let guard = state.begin_config_commit().await.unwrap();
        let authorization = authorize_config_write(&None, writes, &guard).unwrap();
        assert!(
            crate::api_config::persist_and_swap_enrollment(&state, authorization, repaired, guard)
                .await
                .is_err()
        );
        let (repaired, writes) = confirmed_config(&bound, &scope).unwrap();
        let clears = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = clears.clone();
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let (reload_tx, mut reload_rx) = tokio::sync::watch::channel(false);
        state.reload_tx = Some(
            zeroclaw_runtime::daemon::GatewayReloadControls::with_channel_generation(
                shutdown_tx,
                reload_tx,
                std::sync::Arc::new(move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
            ),
        );
        let guard = state.begin_config_commit().await.unwrap();
        let authorization = authorize_config_write(&None, writes, &guard).unwrap();
        let _guard =
            crate::api_config::persist_and_swap_enrollment(&state, authorization, repaired, guard)
                .await
                .unwrap();
        assert_eq!(clears.load(std::sync::atomic::Ordering::SeqCst), 1);
        tokio::time::timeout(std::time::Duration::from_secs(1), reload_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(*reload_rx.borrow());
    }

    #[test]
    fn telegram_onboarding_rejects_relay_remote_and_cross_origin_posts() {
        let peer: SocketAddr = "127.0.0.1:7777".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost:42617".parse().unwrap());
        headers.insert(header::ORIGIN, "http://localhost:42617".parse().unwrap());
        assert!(direct_local_origin(peer, &headers, &Method::POST, false));
        headers.insert(header::ORIGIN, "http://localhost:9999".parse().unwrap());
        assert!(!direct_local_origin(peer, &headers, &Method::POST, false));
        headers.insert(header::ORIGIN, "http://localhost:42617".parse().unwrap());
        headers.insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        assert!(!direct_local_origin(peer, &headers, &Method::POST, false));
        headers.remove("x-forwarded-for");
        assert!(!direct_local_origin(
            "192.0.2.7:7777".parse().unwrap(),
            &headers,
            &Method::POST,
            false
        ));
        headers.remove(header::ORIGIN);
        assert!(!direct_local_origin(peer, &headers, &Method::POST, false));
    }
    #[tokio::test]
    async fn admitted_provider_save_retains_config_writer_after_http_request_drops() {
        use crate::principal_gate::GatewayInboundAuth;
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use tower::ServiceExt;
        use zeroclaw_config::{
            pairing::PairingGuard,
            providers::{GeminiLiveSpeechProviderConfig, SpeechToSpeechProviderRef},
        };
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.config_path = dir.path().join("config.toml");
        config.data_dir = dir.path().to_path_buf();
        config.gateway.require_pairing = true;
        config.gateway.paired_tokens = vec!["zc_fixture".into()];
        config
            .channels
            .telegram_account
            .insert("private".into(), TelegramAccountConfig::default());
        config
            .providers
            .speech_to_speech
            .gemini_live
            .insert("fixture".into(), GeminiLiveSpeechProviderConfig::default());
        config.force_save().await.unwrap();
        let path = config.config_path.clone();
        let state = AppState {
            pairing: Arc::new(PairingGuard::from_gateway_config(&config.gateway)),
            ..crate::api::tests::test_state(config.clone())
        };
        let inbound =
            Arc::new(GatewayInboundAuth::from_config(&config, Arc::clone(&state.pairing)).unwrap());
        let router = router(
            WebAccountController::default(),
            ConfigRouteAuth::new(&inbound, &state.config),
        )
        .with_state(state.clone());
        let build = |suffix: &str, body: serde_json::Value| {
            let mut request = Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/telegram-account/onboarding/voice-provider/{suffix}"
                ))
                .header(header::HOST, "localhost:42617")
                .header(header::ORIGIN, "http://localhost:42617")
                .header(header::AUTHORIZATION, "Bearer zc_fixture")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
            request
        };
        let provider = SpeechToSpeechProviderRef::new("gemini_live.fixture");
        let preview = router
            .clone()
            .oneshot(build(
                "preview",
                serde_json::json!({"alias":"private","provider":provider}),
            ))
            .await
            .unwrap();
        assert_eq!(preview.status(), StatusCode::OK);
        let bytes = preview.into_body().collect().await.unwrap().to_bytes();
        let proposed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let gate = crate::api_config::test_pre_save_pause_gate::arm(path.clone());
        let request = tokio::spawn(router.oneshot(build("save", serde_json::json!({"alias":"private","provider":provider,"confirmation":proposed["confirmation"]}))));
        tokio::time::timeout(std::time::Duration::from_secs(2), gate.wait_paused())
            .await
            .unwrap();
        request.abort();
        let _ = request.await;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(30),
                state.begin_config_commit()
            )
            .await
            .is_err(),
            "admitted native retirement and config publication must remain owned after caller abort"
        );
        gate.release();
        let guard = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.begin_config_commit(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            guard.current_config().channels.telegram_account["private"]
                .voice_provider
                .as_ref(),
            Some(&provider)
        );
        assert!(!guard.current_config().channels.telegram_account["private"].enabled);
    }

    #[tokio::test]
    async fn actual_onboarding_router_requires_paired_local_operator_and_own_origin() {
        use crate::principal_gate::GatewayInboundAuth;
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use tower::ServiceExt;
        use zeroclaw_config::{pairing::PairingGuard, schema::Config};

        fn router_for(paired: bool, root: &std::path::Path) -> Router {
            let mut config = Config::default();
            config.config_path = root.join("config.toml");
            config.data_dir = root.to_path_buf();
            // Fresh disabled channel exists before the operator has any agent.
            config.channels.telegram_account.insert(
                "private".into(),
                TelegramAccountConfig {
                    native_library: root
                        .join("missing-tdlib-fixture")
                        .to_string_lossy()
                        .into_owned(),
                    state_directory: root.join("enrollment").to_string_lossy().into_owned(),
                    ..Default::default()
                },
            );
            config.gateway.require_pairing = paired;
            config.gateway.paired_tokens = vec!["zc_fixture".into()];
            let state = AppState {
                pairing: Arc::new(PairingGuard::from_gateway_config(&config.gateway)),
                ..crate::api::tests::test_state(config.clone())
            };
            let inbound = Arc::new(
                GatewayInboundAuth::from_config(&config, Arc::clone(&state.pairing)).unwrap(),
            );
            router(
                WebAccountController::default(),
                ConfigRouteAuth::new(&inbound, &state.config),
            )
            .with_state(state)
        }
        async fn send(
            router: &Router,
            peer: &str,
            method: &str,
            suffix: &str,
            bearer: bool,
            origin: Option<&str>,
        ) -> Response {
            let mut builder = Request::builder()
                .method(method)
                .uri(format!("/api/telegram-account/onboarding/{suffix}"))
                .header(header::HOST, "localhost:42617");
            if bearer {
                builder = builder.header(header::AUTHORIZATION, "Bearer zc_fixture");
            }
            if let Some(origin) = origin {
                builder = builder.header(header::ORIGIN, origin);
            }
            let body = if method == "POST" {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                if matches!(suffix, "preview" | "credentials/status" | "native/status") {
                    Body::from(r#"{"alias":"private"}"#)
                } else if suffix == "credentials" {
                    Body::from(
                        r#"{"alias":"private","api_id":1,"api_hash":"0123456789abcdef0123456789abcdef","trusted_library_digest":"fixture"}"#,
                    )
                } else if suffix == "authenticate" {
                    Body::from(
                        r#"{"alias":"private","trusted_library_digest":"fixture","login_method":"qr"}"#,
                    )
                } else if suffix == "confirm" {
                    Body::from(
                        r#"{"setup_id":"invalid-fixture","allow_chat":true,"voice_profile":"stale"}"#,
                    )
                } else if suffix == "voice-provider/preview" {
                    Body::from(r#"{"alias":"private","provider":null}"#)
                } else if suffix == "voice-provider/save" {
                    Body::from(r#"{"alias":"private","provider":null,"confirmation":"invalid"}"#)
                } else if suffix == "voice-consent" {
                    Body::from(r#"{"allow_voice":true}"#)
                } else if suffix == "transcript-summary" {
                    Body::from(
                        r#"{"call_id":"fixture","provider_ref":"openai.summary","model":"fixture","revision":"fixture"}"#,
                    )
                } else if suffix == "summary-consent" {
                    Body::from(
                        r#"{"allow_summary":true,"account_generation":"1","confirmation":"fixture"}"#,
                    )
                } else if suffix == "transcript-consent" {
                    Body::from(r#"{"allow_transcript":true}"#)
                } else if suffix == "incoming-decision" {
                    Body::from(r#"{"offer_id":"fixture","accept":true}"#)
                } else {
                    Body::from(r#"{"setup_id":"invalid-fixture"}"#)
                }
            } else {
                Body::empty()
            };
            let mut request = builder.body(body).unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            router.clone().oneshot(request).await.unwrap()
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paired = router_for(true, &root);
        let response = send(&paired, "127.0.0.1:1234", "GET", "status", true, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["phase"],
            "idle"
        );
        assert_eq!(
            send(&paired, "127.0.0.1:1234", "GET", "status", false, None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(
                &router_for(false, &root),
                "127.0.0.1:1234",
                "GET",
                "status",
                true,
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&paired, "192.0.2.7:1234", "GET", "status", true, None)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "cancel",
                true,
                Some("http://localhost:9999")
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "cancel",
                true,
                Some("http://localhost:42617")
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
        let response = send(&paired, "127.0.0.1:1234", "GET", "status", false, None).await;
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "preview",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"code":"telegram_native_library_missing","message":"TDLib library missing"})
        );
        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "voice-provider/preview",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let proposed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(proposed["provider"], serde_json::Value::Null);
        assert_eq!(proposed["retain_voice"], false);
        assert_eq!(proposed["available"], false);
        assert!(
            proposed["confirmation"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "voice-provider/save",
                true,
                Some("http://localhost:9999")
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "voice-provider/save",
                true,
                Some("http://localhost:42617")
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
        // No agent required for the actual preparation/authentication routes;
        // all still fail closed at the real native installation boundary.
        for suffix in ["credentials/status", "credentials", "authenticate"] {
            let response = send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                suffix,
                true,
                Some("http://localhost:42617"),
            )
            .await;
            assert_eq!(response.status(), StatusCode::CONFLICT, "{suffix}");
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["code"],
                "telegram_native_library_missing",
                "{suffix}"
            );
        }
        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "native/status",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let diagnostic: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(diagnostic["tdlib"]["status"], "missing");
        assert!(diagnostic["tdlib"].get("sha256").is_none());
        assert_eq!(
            diagnostic["tdlib"]["path"].as_str(),
            root.join("missing-tdlib-fixture").to_str()
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "native/status",
                false,
                Some("http://localhost:42617")
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                "native/status",
                true,
                Some("http://localhost:9999")
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        std::fs::write(root.join("missing-tdlib-fixture"), b"fixture library bytes").unwrap();
        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "native/status",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let diagnostic: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(diagnostic["tdlib"]["status"], "untrusted");
        assert!(diagnostic["tdlib"].get("sha256").is_none());

        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "preview",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"],
            "telegram_native_trust_required"
        );
        assert!(!root.join("enrollment").exists());

        // A local reverse proxy is not direct enrollment transport.
        let mut request = Request::builder()
            .uri("/api/telegram-account/onboarding/status")
            .header(header::HOST, "localhost:42617")
            .header(header::AUTHORIZATION, "Bearer zc_fixture")
            .header("x-forwarded-for", "127.0.0.1")
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
        let response = paired.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        // Actual body extractor enforces the route limit, including secrets.
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/telegram-account/onboarding/cancel")
            .header(header::HOST, "localhost:42617")
            .header(header::ORIGIN, "http://localhost:42617")
            .header(header::AUTHORIZATION, "Bearer zc_fixture")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(
                "{{\"setup_id\":\"{}\"}}",
                "a".repeat(16384)
            )))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
        let response = paired.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        // A previous prototype's voice request is not an authorization to enroll.
        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "confirm",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "voice-enable",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = send(
            &paired,
            "127.0.0.1:1234",
            "POST",
            "voice-consent",
            true,
            Some("http://localhost:42617"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        for (peer, paired_token, expected) in [
            ("127.0.0.1:1234", true, StatusCode::CONFLICT),
            ("127.0.0.1:1234", false, StatusCode::UNAUTHORIZED),
            ("192.0.2.7:1234", true, StatusCode::FORBIDDEN),
        ] {
            let response = send(&paired, peer, "GET", "transcript", paired_token, None).await;
            assert_eq!(response.status(), expected);
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
        }
        for suffix in [
            "incoming-review",
            "incoming-decision",
            "summary-consent",
            "transcript-consent",
            "transcript-summary",
        ] {
            let refused = send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                suffix,
                true,
                Some("http://untrusted.invalid"),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            let no_offer = send(
                &paired,
                "127.0.0.1:1234",
                "POST",
                suffix,
                true,
                Some("http://localhost:42617"),
            )
            .await;
            assert_eq!(no_offer.status(), StatusCode::CONFLICT);
            assert_eq!(
                no_offer.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
        }
    }
}
