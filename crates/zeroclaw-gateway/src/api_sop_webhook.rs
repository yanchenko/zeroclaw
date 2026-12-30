//! Authenticated HTTP fan-in for SOP webhook triggers.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;

use super::{
    AppState, WebhookJsonResponse, authorize_webhook_request, check_webhook_idempotency,
    require_sop_dispatch_credentials,
};
use zeroclaw_runtime::sop::dispatch::{DispatchResult, dispatch_untrusted_fan_in};
use zeroclaw_runtime::sop::{SopEvent, SopRunAction, SopTriggerSource};

pub(super) enum SopWebhookOutcome {
    NoMatch,
    Handled(WebhookJsonResponse),
}

fn unavailable() -> WebhookJsonResponse {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": "sop_dispatch_unavailable" })),
    )
}

/// Check the current engine on demand. The gateway does not retain a second
/// trigger index, so reloads are visible here without refreshing cached state.
pub(super) fn has_matching_webhook_sop(
    state: &AppState,
    path: &str,
) -> Result<bool, WebhookJsonResponse> {
    let (Some(engine), Some(_audit)) = (&state.sop_engine, &state.sop_audit) else {
        if state.sop_engine.is_none() && state.sop_audit.is_none() {
            return Ok(false);
        }
        return Err(unavailable());
    };

    let event = SopEvent {
        source: SopTriggerSource::Webhook,
        topic: Some(path.to_string()),
        payload: None,
        timestamp: zeroclaw_runtime::sop::engine::now_iso8601(),
    };
    engine
        .lock()
        .map(|engine| !engine.match_trigger(&event).is_empty())
        .map_err(|_| unavailable())
}

pub(super) async fn dispatch_webhook_sop(
    state: &AppState,
    path: &str,
    payload: Option<&str>,
) -> SopWebhookOutcome {
    let (Some(engine), Some(audit)) = (&state.sop_engine, &state.sop_audit) else {
        return SopWebhookOutcome::Handled(unavailable());
    };

    let results = dispatch_untrusted_fan_in(
        engine,
        audit,
        SopTriggerSource::Webhook,
        Some(path),
        payload,
        None,
    )
    .await;
    if results.is_empty() {
        return SopWebhookOutcome::Handled(unavailable());
    }
    if results
        .iter()
        .all(|result| matches!(result, DispatchResult::NoMatch))
    {
        return SopWebhookOutcome::NoMatch;
    }

    // An agent step has no loop to run it on this path, so drive it headlessly,
    // like an approved gate or an editor-started run. Deterministic steps are
    // already executed by dispatch; parked runs are driven when approved. The
    // driver is admitted into the daemon generation like every other surface,
    // so a reload drains it; only a standalone gateway with no generation
    // detaches it.
    for result in &results {
        if let DispatchResult::Started { action, .. } = result
            && matches!(action.as_ref(), SopRunAction::ExecuteStep { .. })
        {
            let config = state.config.read().clone();
            match state.sop_driver_handles.as_ref() {
                Some(handles) => {
                    zeroclaw_runtime::sop::spawn_and_register_sop_driver(
                        handles,
                        config,
                        std::sync::Arc::clone(engine),
                        Some(std::sync::Arc::clone(audit)),
                        action.as_ref().clone(),
                    );
                }
                None => drop(zeroclaw_runtime::sop::spawn_headless_run_driver(
                    config,
                    std::sync::Arc::clone(engine),
                    Some(std::sync::Arc::clone(audit)),
                    action.as_ref().clone(),
                )),
            }
        }
    }

    let blocked_only = results.iter().all(|result| {
        matches!(
            result,
            DispatchResult::BlockedUnsafe { .. } | DispatchResult::NoMatch
        )
    });
    let results = results
        .into_iter()
        .filter_map(|result| match result {
            DispatchResult::Started {
                run_id, sop_name, ..
            } => Some(serde_json::json!({
                "status": "started",
                "sop": sop_name,
                "run_id": run_id,
            })),
            DispatchResult::Skipped { sop_name, reason } => Some(serde_json::json!({
                "status": "skipped",
                "sop": sop_name,
                "reason": reason,
            })),
            DispatchResult::Deferred { sop_name, reason } => Some(serde_json::json!({
                "status": "deferred",
                "sop": sop_name,
                "reason": reason,
            })),
            DispatchResult::Coalesced {
                sop_name,
                existing_run_id,
            } => Some(serde_json::json!({
                "status": "coalesced",
                "sop": sop_name,
                "run_id": existing_run_id,
            })),
            DispatchResult::BlockedUnsafe { sop_name, reason } => Some(serde_json::json!({
                "status": "blocked_unsafe",
                "sop": sop_name,
                "reason": reason,
            })),
            DispatchResult::NoMatch => None,
        })
        .collect::<Vec<_>>();
    let status = if blocked_only {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    SopWebhookOutcome::Handled((
        status,
        Json(serde_json::json!({
            "status": if blocked_only { "blocked" } else { "accepted" },
            "source": "webhook",
            "path": path,
            "results": results,
        })),
    ))
}

fn queued_receipt_response(
    path: &str,
    receipt: zeroclaw_runtime::sop::store::WebhookReceipt,
) -> WebhookJsonResponse {
    (
        StatusCode::ACCEPTED,
        Json(
            serde_json::json!({"status":"queued","source":"webhook","path":path,"results":[{"status":"queued","sop":receipt.sop_name,"run_id":receipt.run_id}]}),
        ),
    )
}

/// Managed, durable SOP-only HTTP admission. The runtime owns the receipt and
/// queue rather than the gateway's separate best-effort idempotency cache.
fn dispatch_queued_webhook(
    state: &AppState,
    path: &str,
    payload: Option<&str>,
    headers: &HeaderMap,
    auth: super::WebhookAuthVerdict,
) -> WebhookJsonResponse {
    use zeroclaw_runtime::sop::queue::{
        WebhookAcceptance, configured_webhook_authority, webhook_authority_hash,
    };
    let (Some(engine), Some(audit), Some(drivers)) = (
        &state.sop_engine,
        &state.sop_audit,
        &state.sop_driver_handles,
    ) else {
        return unavailable();
    };
    if !auth.secret_verified || auth.pairing_verified {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"durable_queue_requires_shared_secret_only"})),
        );
    }
    let Some(secret) = headers
        .get("X-Webhook-Secret")
        .and_then(|v| v.to_str().ok())
    else {
        return unavailable();
    };
    let Some(key) = headers
        .get("X-Idempotency-Key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"durable_queue_requires_idempotency_key"})),
        );
    };
    let binding = webhook_authority_hash(secret);
    let result = match engine.lock() {
        Ok(mut e) => e.enqueue_webhook(path, payload, key, &binding),
        Err(_) => return unavailable(),
    };
    match result {
        Ok(WebhookAcceptance::Accepted(receipt)) => {
            // A committed receipt remains valid even if dispatch waits for the tick.
            let config = state.config.read().clone();
            let current = configured_webhook_authority(&config);
            let actions = match engine.lock() {
                Ok(mut e) => e.drain_queued_webhooks(current.as_deref()),
                Err(_) => Err(anyhow::anyhow!("SOP engine unavailable")),
            };
            match actions {
                Ok(actions) => {
                    for action in actions {
                        if matches!(
                            action,
                            SopRunAction::ExecuteStep { .. }
                                | SopRunAction::DeterministicStep { .. }
                        ) {
                            zeroclaw_runtime::sop::spawn_and_register_sop_driver(
                                drivers,
                                config.clone(),
                                std::sync::Arc::clone(engine),
                                Some(std::sync::Arc::clone(audit)),
                                action,
                            );
                        }
                    }
                }
                Err(_) => zeroclaw_runtime::health::mark_component_error(
                    "sop_dispatch",
                    "durably accepted webhook awaiting queue reconciliation",
                ),
            }
            queued_receipt_response(path, receipt)
        }
        Ok(WebhookAcceptance::Full) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"sop_queue_full"})),
        ),
        Ok(WebhookAcceptance::Conflict) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":"idempotency_key_conflict"})),
        ),
        Ok(WebhookAcceptance::InvalidInput) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"invalid_queue_input"})),
        ),
        Ok(WebhookAcceptance::Unsupported) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"sop_queue_policy_unsupported"})),
        ),
        Ok(WebhookAcceptance::NoMatch) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error":"no_matching_sop"})),
        ),
        Ok(WebhookAcceptance::BlockedUnsafe) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"blocked_unsafe"})),
        ),
        Err(_) => unavailable(),
    }
}

/// `POST /sop/{*rest}` — SOP-only webhook fan-in. A request that does not
/// match a loaded SOP returns 404 and never enters the chat/LLM path.
pub async fn handle_sop_webhook(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    Path(rest): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth_verdict = match authorize_webhook_request(&state, peer_addr, &headers) {
        Ok(verdict) => verdict,
        Err(response) => return response.into_response(),
    };
    // `/sop/*` is side-effecting and has no open chat fallback. After the
    // shared rate/auth checks above, fail closed before parsing the body or
    // consulting daemon-owned SOP state so anonymous callers cannot probe it.
    // The decision comes from the request-scoped verdict captured above, never
    // from a second read of the live config.
    if let Err(response) = require_sop_dispatch_credentials(auth_verdict) {
        return response.into_response();
    }

    let payload = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<serde_json::Value>(&body) {
            Ok(value) => Some(value.to_string()),
            Err(_) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "invalid_json" })),
                )
                    .into_response();
            }
        }
    };
    let path = format!("/sop/{rest}");
    let durable_queue = state.config.read().sop.max_queued_runs > 0;
    if durable_queue {
        return dispatch_queued_webhook(&state, &path, payload.as_deref(), &headers, auth_verdict)
            .into_response();
    }

    // Disabling admission must not turn a retried accepted delivery into a new
    // legacy dispatch. Only lookup after the same canonical gateway auth check.
    if auth_verdict.secret_verified
        && !auth_verdict.pairing_verified
        && let (Some(engine), Some(secret), Some(key)) = (
            &state.sop_engine,
            headers
                .get("X-Webhook-Secret")
                .and_then(|v| v.to_str().ok()),
            headers
                .get("X-Idempotency-Key")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
    {
        use zeroclaw_runtime::sop::queue::{WebhookAcceptance, webhook_authority_hash};
        let lookup = match engine.lock() {
            Ok(e) => e.replay_queued_webhook(
                &path,
                payload.as_deref(),
                key,
                &webhook_authority_hash(secret),
            ),
            Err(_) => return unavailable().into_response(),
        };
        match lookup {
            Ok(Some(WebhookAcceptance::Accepted(receipt))) => {
                return queued_receipt_response(&path, receipt).into_response();
            }
            Ok(Some(WebhookAcceptance::Conflict)) => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error":"idempotency_key_conflict"})),
                )
                    .into_response();
            }
            Ok(None) => {}
            _ => return unavailable().into_response(),
        }
    }

    match has_matching_webhook_sop(&state, &path) {
        Ok(true) => {}
        Ok(false) if state.sop_engine.is_none() && state.sop_audit.is_none() => {
            return unavailable().into_response();
        }
        Ok(false) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": "no_matching_sop",
                    "path": path,
                })),
            )
                .into_response();
        }
        Err(response) => return response.into_response(),
    }

    // Namespace idempotency by the specific SOP path, not just the shared
    // `/sop/*` family — otherwise the same caller key sent to two different
    // SOP paths (e.g. `/sop/deploy` then `/sop/rollback`) would wrongly
    // suppress the second one as a duplicate of the first.
    let idempotency_namespace = format!("sop:{path}");
    if let Some(response) =
        check_webhook_idempotency(&state, &headers, Some(&idempotency_namespace))
    {
        return response.into_response();
    }

    match dispatch_webhook_sop(&state, &path, payload.as_deref()).await {
        SopWebhookOutcome::Handled(response) => response.into_response(),
        SopWebhookOutcome::NoMatch => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "no_matching_sop",
                "path": path,
            })),
        )
            .into_response(),
    }
}
