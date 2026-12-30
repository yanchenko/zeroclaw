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
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};
use zeroclaw_config::schema::TelegramAccountConfig;
use zeroclaw_telegram_account_native::{BeginEnrollment, LoginMethod, WebAccountController};
use zeroize::Zeroizing;

type HttpResult<T> = Result<T, StatusCode>;

fn direct_local_origin(
    peer: SocketAddr,
    headers: &HeaderMap,
    method: &Method,
    https: bool,
) -> bool {
    if !peer.ip().is_loopback()
        || [
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-proto",
            "x-real-ip",
        ]
        .iter()
        .any(|name| headers.contains_key(*name))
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
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::GET).await?;
    Ok(no_store(Json(
        controller.status(&guard.current_config(), &id).await,
    )))
}
#[derive(Deserialize)]
struct Preview {
    alias: String,
    agent: String,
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
    let result = controller
        .preview(&guard.current_config(), &form.alias, &form.agent)
        .map_err(unavailable)?;
    Ok(no_store(Json(result)))
}
#[derive(Deserialize)]
struct Begin {
    alias: String,
    agent: String,
    owner_username: String,
    api_id: i32,
    api_hash: String,
    existing_database_key: Option<String>,
    trusted_library_digest: String,
    #[serde(default)]
    login_method: LoginMethod,
}
async fn begin(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    form: Result<Json<Begin>, axum::extract::rejection::JsonRejection>,
) -> HttpResult<Response> {
    let Json(form) = form.map_err(|_| StatusCode::BAD_REQUEST)?;
    // Zeroize every write-only form secret even when authorization fails.
    let secret = Zeroizing::new(form.api_hash);
    let existing_key = form.existing_database_key.map(Zeroizing::new);
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .begin(
            &guard.current_config(),
            BeginEnrollment {
                alias: form.alias,
                agent: form.agent,
                operator: id,
                owner_username: form.owner_username,
                api_id: form.api_id,
                api_hash: secret,
                existing_database_key: existing_key,
                trusted_library_digest: form.trusted_library_digest,
                login_method: form.login_method,
            },
        )
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
#[derive(Deserialize)]
struct Answer {
    setup_id: String,
    prompt_id: String,
    value: String,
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
    let value = Zeroizing::new(form.value);
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .answer(&id, &form.setup_id, &form.prompt_id, value)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
#[derive(Deserialize)]
struct Confirmation {
    setup_id: String,
    allow_chat: bool,
    #[serde(default)]
    voice_profile: Option<String>,
}
/// Update enrollment metadata without granting any capability not already
/// selected on an imported profile. A new profile uses default-off options.
fn confirmed_profile(
    scope: &zeroclaw_telegram_account_native::EnrollmentScope,
    previous: Option<&TelegramAccountConfig>,
) -> TelegramAccountConfig {
    TelegramAccountConfig {
        enabled: true,
        account_generation: scope.account_generation,
        self_id: scope.self_id,
        owner_id: scope.owner_id,
        owner_chat_id: scope.owner_chat_id,
        api_id: scope.api_id,
        native_library: scope.native_library.to_string_lossy().into_owned(),
        state_directory: scope.state_directory.to_string_lossy().into_owned(),
        voice_channel: scope.voice_channel.clone(),
        web_vault: Some("encrypted_file".into()),
        ..previous.cloned().unwrap_or_default()
    }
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
    let scope = match controller
        .confirm(
            &before,
            &id,
            &form.setup_id,
            form.allow_chat,
            form.voice_profile.as_deref(),
        )
        .await
    {
        Ok(value) => value,
        Err(_) => return no_store(StatusCode::CONFLICT),
    };
    let mut config = before.clone();
    let profile_path = format!("channels.telegram_account.{}", scope.alias);
    let route_path = format!("agents.{}.channels", scope.agent);
    let key = format!("telegram_account.{}", scope.alias);
    config.channels.telegram_account.insert(
        scope.alias.clone(),
        confirmed_profile(&scope, before.channels.telegram_account.get(&scope.alias)),
    );
    let Some(agent) = config.agents.get_mut(&scope.agent) else {
        controller.confirmation_failed(&id, &form.setup_id).await;
        return no_store(StatusCode::CONFLICT);
    };
    if !agent.channels.iter().any(|r| r.as_str() == key) {
        agent.channels.push(key.into());
        config.mark_dirty(&route_path);
    }
    config.mark_dirty(&profile_path);
    if config.validate().is_err() {
        controller.confirmation_failed(&id, &form.setup_id).await;
        return no_store(StatusCode::BAD_REQUEST);
    }
    let authorization = match authorize_config_write(
        &principal,
        ConfigWriteSet::by_effect(
            &before,
            &config,
            [profile_path.as_str(), route_path.as_str()],
        ),
        &guard,
    ) {
        Ok(authorization) => authorization,
        Err(denied) => {
            controller.confirmation_failed(&id, &form.setup_id).await;
            return no_store(denied.into_response());
        }
    };
    // Existing retained config publication drains the old channel generation
    // and schedules reload. The process-lifetime controller retains the
    // exact native candidate through that reload.
    match crate::api_config::persist_and_swap(&state, authorization, config, guard).await {
        Ok(_) => no_store(StatusCode::NO_CONTENT),
        Err(response) => {
            let published = state
                .config
                .read()
                .channels
                .telegram_account
                .get(&scope.alias)
                .is_some_and(|profile| {
                    profile.web_vault.is_some()
                        && profile.account_generation == scope.account_generation
                });
            if !published {
                controller.confirmation_failed(&id, &form.setup_id).await;
            }
            no_store(response)
        }
    }
}
#[derive(Deserialize)]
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
struct Consent {
    allow_chat: bool,
}
async fn consent(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<Consent>,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .set_chat(&id, form.allow_chat)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}

async fn voice_review(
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
    Ok(no_store(Json(serde_json::json!({"offer_id": offer_id}))))
}
#[derive(Deserialize)]
struct VoiceDecision {
    offer_id: String,
    accept: bool,
}
async fn voice_decision(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<VoiceDecision>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .decide_incoming(&guard.current_config(), &id, &form.offer_id, form.accept)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
#[derive(Deserialize)]
struct VoiceEnable {
    voice_profile: String,
}
async fn voice_enable(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
    Json(form): Json<VoiceEnable>,
) -> HttpResult<Response> {
    let (id, guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller
        .enable_voice_after_restart(&guard.current_config(), &id, &form.voice_profile)
        .await
        .map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
async fn voice_revoke(
    State(state): State<AppState>,
    Extension(controller): Extension<WebAccountController>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    principal: RequestPrincipal,
) -> HttpResult<Response> {
    let (id, _guard) = operator(&state, &principal, peer, &headers, &Method::POST).await?;
    controller.revoke_voice(&id).await.map_err(unavailable)?;
    Ok(no_store(StatusCode::NO_CONTENT))
}
pub(crate) fn router(controller: WebAccountController, auth: ConfigRouteAuth) -> Router<AppState> {
    Router::new()
        .route("/api/telegram-account/onboarding/status", get(status))
        .route("/api/telegram-account/onboarding/preview", post(preview))
        .route("/api/telegram-account/onboarding/begin", post(begin))
        .route("/api/telegram-account/onboarding/answer", post(answer))
        .route("/api/telegram-account/onboarding/confirm", post(confirm))
        .route("/api/telegram-account/onboarding/cancel", post(cancel))
        .route("/api/telegram-account/onboarding/consent", post(consent))
        .route(
            "/api/telegram-account/onboarding/voice-review",
            post(voice_review),
        )
        .route(
            "/api/telegram-account/onboarding/voice-decision",
            post(voice_decision),
        )
        .route(
            "/api/telegram-account/onboarding/voice-revoke",
            post(voice_revoke),
        )
        .route(
            "/api/telegram-account/onboarding/voice-enable",
            post(voice_enable),
        )
        .layer(DefaultBodyLimit::max(16384))
        .layer(Extension(controller))
        .route_layer(axum::middleware::from_fn_with_state(
            auth,
            crate::principal_gate::config_route_auth,
        ))
        .route_layer(axum::middleware::from_fn(
            crate::relay_ingress::no_pairing_through_a_relay,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telegram_onboarding_import_preserves_only_existing_media_options() {
        use zeroclaw_config::schema::StreamMode;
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
            voice_channel: Some("speech_to_speech.call".into()),
        };
        let fresh = confirmed_profile(&scope, None);
        assert!(!fresh.draft_streaming_enabled().unwrap());
        assert!(
            !fresh.voice_notes
                && !fresh.audio_files
                && !fresh.photos
                && !fresh.documents
                && !fresh.outbound_documents
                && !fresh.outbound_voice_notes
        );
        let previous = TelegramAccountConfig {
            stream_mode: StreamMode::Partial,
            voice_notes: true,
            audio_files: true,
            photos: true,
            documents: true,
            outbound_documents: true,
            outbound_voice_notes: true,
            owner_id: 999,
            ..Default::default()
        };
        let imported = confirmed_profile(&scope, Some(&previous));
        assert!(imported.draft_streaming_enabled().unwrap());
        assert!(
            imported.voice_notes
                && imported.audio_files
                && imported.photos
                && imported.documents
                && imported.outbound_documents
                && imported.outbound_voice_notes
        );
        assert_eq!(imported.owner_id, scope.owner_id);
        assert_eq!(imported.account_generation, scope.account_generation);
        assert_eq!(imported.voice_channel, scope.voice_channel);
        assert_eq!(imported.web_vault.as_deref(), Some("encrypted_file"));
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
    async fn actual_onboarding_router_requires_paired_local_operator_and_own_origin() {
        use crate::principal_gate::GatewayInboundAuth;
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use tower::ServiceExt;
        use zeroclaw_config::{pairing::PairingGuard, schema::Config};

        fn router_for(paired: bool) -> Router {
            let mut config = Config::default();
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
                Body::from(
                    r#"{"setup_id":"invalid-fixture","offer_id":"invalid-fixture","accept":true,"voice_profile":"openai-codex:fixture"}"#,
                )
            } else {
                Body::empty()
            };
            let mut request = builder.body(body).unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            router.clone().oneshot(request).await.unwrap()
        }
        let paired = router_for(true);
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
                &router_for(false),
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
        for route in [
            "voice-review",
            "voice-decision",
            "voice-revoke",
            "voice-enable",
        ] {
            assert_eq!(
                send(
                    &paired,
                    "127.0.0.1:1234",
                    "POST",
                    route,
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
                    "192.0.2.7:1234",
                    "POST",
                    route,
                    true,
                    Some("http://localhost:42617")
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
                    route,
                    true,
                    Some("http://localhost:9999")
                )
                .await
                .status(),
                StatusCode::FORBIDDEN
            );
            // Valid local paired operator reaches the actual controller, which has no active verified account.
            assert_eq!(
                send(
                    &paired,
                    "127.0.0.1:1234",
                    "POST",
                    route,
                    true,
                    Some("http://localhost:42617")
                )
                .await
                .status(),
                StatusCode::CONFLICT
            );
        }
    }
}
