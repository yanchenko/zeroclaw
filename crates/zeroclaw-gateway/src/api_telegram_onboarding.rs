#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmed_profile_projects_exact_non_secret_scope() {
        let scope = zeroclaw_telegram_account_native::EnrollmentScope {
            alias: "local".into(), agent: "owner".into(), operator: "fixture".into(),
            account_generation: 2, self_id: 11, owner_id: 42, owner_chat_id: 42,
            api_id: 1, native_library: "/trusted/tdlib.so".into(), native_digest: [0; 32],
            state_directory: "/private/account".into(), voice_provider: None,
        };
        let profile = confirmed_profile(&scope);
        assert!(profile.enabled);
        assert_eq!(profile.owner_id, scope.owner_id);
        assert_eq!(profile.account_generation, scope.account_generation);
        assert_eq!(profile.voice_provider, scope.voice_provider);
        assert_eq!(profile.web_vault.as_deref(), Some(zeroclaw_config::schema::TELEGRAM_ACCOUNT_WEB_VAULT_FORMAT));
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
                if suffix == "confirm" {
                    Body::from(r#"{"setup_id":"invalid-fixture","allow_chat":true,"voice_profile":"stale"}"#)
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
        let response = send(&paired, "127.0.0.1:1234", "GET", "status", false, None).await;
        assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
        // A previous prototype's voice request is not an authorization to enroll.
        let response = send(&paired, "127.0.0.1:1234", "POST", "confirm", true, Some("http://localhost:42617")).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");

        let response = send(&paired, "127.0.0.1:1234", "POST", "voice-enable", true, Some("http://localhost:42617")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
