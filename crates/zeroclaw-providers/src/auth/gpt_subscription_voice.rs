#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };
    #[tokio::test]
    async fn gpt_subscription_account_binding_allows_refresh_but_denies_replacement_before_request()
    {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let temp = tempfile::tempdir().unwrap();
        let auth = AuthService::new(temp.path(), true);
        let tokens = |account: &str, seconds: i64| {
            let expiry = Utc::now() + chrono::Duration::seconds(seconds);
            let claim = URL_SAFE_NO_PAD.encode(
                serde_json::to_vec(&json!({"chatgpt_account_id":account,"exp":expiry.timestamp()}))
                    .unwrap(),
            );
            super::super::profiles::TokenSet {
                access_token: format!("fixture.{claim}.fixture"),
                refresh_token: None,
                id_token: None,
                expires_at: Some(expiry),
                token_type: Some("Bearer".into()),
                scope: None,
                dpop_private_key_pkcs8: None,
                oauth_client_id: None,
                oauth_client_secret: None,
            }
        };
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", 120),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        let profile = "openai-codex:fixture";
        let binding = GptSubscriptionExchange::account_binding(&auth, profile)
            .await
            .unwrap();
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", -60),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        let expired =
            GptSubscriptionExchange::new_for_account(auth.clone(), profile.into(), binding)
                .unwrap();
        assert_eq!(
            expired
                .verified_exchange_access()
                .await
                .unwrap_err()
                .to_string(),
            "GPT subscription account identity or expiry unverified"
        );
        auth.store_openai_tokens(
            "fixture",
            tokens("account-a", 180),
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        auth.store_openai_tokens(
            "fixture",
            tokens("account-b", 180),
            Some("account-b".into()),
            false,
        )
        .await
        .unwrap();
        assert_ne!(
            GptSubscriptionExchange::account_binding(&auth, profile)
                .await
                .unwrap(),
            binding
        );
        auth.store_openai_tokens(
            "mismatch",
            tokens("account-a", 120),
            Some("account-b".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:mismatch")
                .await
                .is_err()
        );
        let mut incompatible = tokens("account-a", 120);
        incompatible.scope = Some("resource.invoke".into());
        auth.store_openai_tokens(
            "incompatible",
            incompatible,
            Some("account-a".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:incompatible")
                .await
                .is_err()
        );

        let exchange =
            GptSubscriptionExchange::new_for_account(auth, profile.into(), binding).unwrap();
        assert_eq!(
            exchange
                .verified_exchange_access()
                .await
                .unwrap_err()
                .to_string(),
            "Selected GPT subscription account changed"
        );
    }

    #[test]
    fn gpt_subscription_wire_uses_the_configured_voice_catalog() {
        assert!(valid_profile_name("openai-codex:owner"));
        assert!(!valid_profile_name("openai-siwc:owner"));
        use zeroclaw_config::providers::GptLiveSpeechProviderConfig;
        for voice in GptLiveSpeechProviderConfig::SUBSCRIPTION_VOICES {
            let body = session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                Some(voice),
            )
            .unwrap();
            assert_eq!(body["session"]["audio"]["output"]["voice"], *voice);
        }
        assert!(session("v=0\r\n", "fixture", "gpt-live-1.2", None).is_err());
        let default = session(
            "v=0\r\n",
            "fixture",
            GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
            None,
        )
        .unwrap();
        assert!(default["session"].get("audio").is_none());
        for voice in ["", "marin", "unknown"] {
            assert!(
                session(
                    "v=0\r\n",
                    "fixture",
                    GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                    Some(voice)
                )
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn gpt_subscription_exact_local_profile_reaches_only_loopback_exchange() {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let dir = tempfile::tempdir().unwrap();
        let auth = AuthService::new(dir.path(), true);
        let expiry = Utc::now() + chrono::Duration::seconds(180);
        let claim = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "chatgpt_account_id": "fixture-account", "exp": expiry.timestamp()
            }))
            .unwrap(),
        );
        let fake = format!("fixture.{claim}.fixture");
        auth.store_openai_tokens(
            "owner",
            super::super::profiles::TokenSet {
                access_token: fake.clone(),
                refresh_token: None,
                id_token: None,
                expires_at: Some(expiry),
                token_type: Some("Bearer".into()),
                scope: None,
                dpop_private_key_pkcs8: None,
                oauth_client_id: None,
                oauth_client_secret: None,
            },
            Some("fixture-account".into()),
            false,
        )
        .await
        .unwrap();
        assert!(
            GptSubscriptionExchange::account_binding(&auth, "openai-codex:missing")
                .await
                .is_err()
        );
        let binding = GptSubscriptionExchange::account_binding(&auth, "openai-codex:owner")
            .await
            .unwrap();
        let exchange =
            GptSubscriptionExchange::new_for_account(auth, "openai-codex:owner".into(), binding)
                .unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/call"))
            .and(header("authorization", format!("Bearer {fake}").as_str()))
            .and(header("originator", "zeroclaw"))
            .and(header("ChatGPT-Account-ID", "fixture-account"))
            .respond_with(
                ResponseTemplate::new(201)
                    .insert_header("Location", "/calls/rtc_fixture")
                    .set_body_string("v=0\r\na=fixture\r\n"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let (account, tokens) = exchange.verified_exchange_access().await.unwrap();
        let answer = exchange_at(
            client().unwrap(),
            Url::parse(&format!("{}/call", server.uri())).unwrap(),
            &tokens.access_token,
            &account,
            session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                Some("sol"),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(answer, "v=0\r\na=fixture\r\n");
        server.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_identifies_zeroclaw_and_refuses_without_retry() {
        let server = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        let body = session(
            "v=0\r\n",
            "fixture",
            GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
            Some("juniper"),
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/call"))
            .and(header("originator", "zeroclaw"))
            .and(header("authorization", "Bearer fixture"))
            .and(header("ChatGPT-Account-ID", "fixture-account"))
            .respond_with(
                ResponseTemplate::new(403).set_body_string("synthetic sensitive response"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let error = exchange_at(
            client().unwrap(),
            endpoint,
            "fixture",
            "fixture-account",
            body,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "GPT subscription call refused (HTTP 403)"
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_refuses_redirect_without_following() {
        let server = MockServer::start().await;
        let target = MockServer::start().await;
        let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
        Mock::given(method("POST"))
            .and(path("/call"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{}/redirected", target.uri())),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/redirected"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&target)
            .await;
        let error = exchange_at(
            client().unwrap(),
            endpoint,
            "fixture",
            "fixture-account",
            session(
                "v=0\r\n",
                "fixture",
                GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "GPT subscription call refused (HTTP 302)"
        );
        server.verify().await;
        target.verify().await;
    }

    #[tokio::test]
    async fn gpt_subscription_exchange_rejects_oversize_or_invalid_call_identity() {
        for (location, body, expected) in [
            (
                Some("/v1/live/rtc_fixture"),
                "v=0\r\n".to_owned() + &"x".repeat(MAX_SDP),
                "GPT subscription response failed or exceeded limit",
            ),
            (
                None,
                "v=0\r\n".to_owned(),
                "GPT subscription call identity missing",
            ),
            (
                Some("/v1/live/not_a_call"),
                "v=0\r\n".to_owned(),
                "GPT subscription call identity missing",
            ),
        ] {
            let server = MockServer::start().await;
            let endpoint = Url::parse(&format!("{}/call", server.uri())).unwrap();
            let mut response = ResponseTemplate::new(200).set_body_string(body);
            if let Some(location) = location {
                response = response.insert_header("Location", location);
            }
            Mock::given(method("POST"))
                .and(path("/call"))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            let error = exchange_at(
                client().unwrap(),
                endpoint,
                "fixture",
                "fixture-account",
                session(
                    "v=0\r\n",
                    "fixture",
                    GptLiveSpeechProviderConfig::SUBSCRIPTION_MODEL,
                    None,
                )
                .unwrap(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), expected);
            server.verify().await;
        }
    }
}
