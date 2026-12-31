//! Official GPT Live API WebRTC creation, explicitly paid and separate from
//! managed Codex subscription access. No environment credential fallback.
use anyhow::{Result, ensure};
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use zeroclaw_config::providers::GptLiveSpeechProviderConfig;

const ENDPOINT: &str = "https://api.openai.com/v1/live/sessions";
const MAX_SDP: usize = 64 * 1024;
const MAX_RESPONSE: u64 = 128 * 1024;
const LIMIT: Duration = Duration::from_secs(15);

pub fn direct_api_available() -> bool {
    let proxy = zeroclaw_config::schema::runtime_proxy_config();
    !(proxy.enabled && proxy.has_any_proxy_url())
        && zeroclaw_config::schema::environment_proxy_for_url(ENDPOINT).is_none()
}

pub fn key_binding(key: &str) -> Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    ensure!(
        !key.is_empty() && key.len() <= 4096 && key.bytes().all(|byte| byte.is_ascii_graphic()),
        "Invalid GPT Live API key"
    );
    let mut digest = Sha256::new();
    digest.update(b"zeroclaw:gpt-live-api-key/v1\0");
    digest.update(key.as_bytes());
    Ok(digest.finalize().into())
}

/// The one exact official session identity and SDP answer, never credentials.
pub struct ApiSessionAnswer {
    pub session_id: String,
    pub sdp: String,
}

pub struct GptApiExchange {
    key: String,
}
impl GptApiExchange {
    /// The protected caller has verified the currently selected key binding.
    pub fn new(key: String, expected: [u8; 32]) -> Result<Self> {
        ensure!(
            key_binding(&key)? == expected,
            "Selected GPT Live API key changed"
        );
        Ok(Self { key })
    }

    pub async fn exchange(
        self,
        offer: String,
        instructions: String,
        model: String,
        voice: Option<String>,
    ) -> Result<ApiSessionAnswer> {
        ensure!(
            direct_api_available(),
            "GPT Live API does not support the required proxy"
        );
        let body = request(&offer, &instructions, &model, voice.as_deref())?;
        exchange_at(
            client()?,
            Url::parse(ENDPOINT)
                .map_err(|_| anyhow::Error::msg("Invalid GPT Live API endpoint"))?,
            &self.key,
            body,
        )
        .await
    }
}

fn client() -> Result<Client> {
    crate::bounded::client(
        Client::builder()
            .timeout(LIMIT)
            .connect_timeout(Duration::from_secs(10))
            .no_proxy(),
        None,
    )
    .map_err(|_| anyhow::Error::msg("GPT Live API transport unavailable"))
}
fn valid_sdp(s: &str) -> bool {
    s.len() <= MAX_SDP && (s.starts_with("v=0\r\n") || s.starts_with("v=0\n")) && !s.contains('\0')
}
fn request(offer: &str, instructions: &str, model: &str, voice: Option<&str>) -> Result<Value> {
    ensure!(
        GptLiveSpeechProviderConfig::API_MODELS.contains(&model)
            && valid_sdp(offer)
            && !instructions.trim().is_empty()
            && instructions.len() <= 16384
            && !instructions.contains('\0'),
        "Invalid GPT Live API setup"
    );
    let mut session = json!({"model": model, "instructions": instructions, "delegation": {"type":"client"}, "store": false});
    if let Some(voice) = voice {
        ensure!(
            GptLiveSpeechProviderConfig::API_VOICES.contains(&voice),
            "Unsupported GPT Live API voice"
        );
        session["audio"] = json!({"output":{"voice":voice}});
    }
    Ok(json!({"session":session,"transport":{"type":"webrtc","sdp":offer}}))
}

#[derive(Deserialize)]
struct Created {
    session: Session,
    transport: Transport,
}
#[derive(Deserialize)]
struct Session {
    id: String,
}
#[derive(Deserialize)]
struct Transport {
    #[serde(rename = "type")]
    kind: String,
    sdp: String,
}

async fn exchange_at(
    client: Client,
    endpoint: Url,
    key: &str,
    body: Value,
) -> Result<ApiSessionAnswer> {
    let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| anyhow::Error::msg("Invalid GPT Live API key"))?;
    auth.set_sensitive(true);
    let response = client
        .post(endpoint)
        .header(AUTHORIZATION, auth)
        .header(
            "User-Agent",
            concat!("ZeroClaw/", env!("CARGO_PKG_VERSION")),
        )
        .json(&body)
        .send()
        .await
        .map_err(|_| anyhow::Error::msg("GPT Live API creation outcome unknown"))?;
    ensure!(
        response.status() == reqwest::StatusCode::CREATED,
        "GPT Live API session refused (HTTP {})",
        response.status().as_u16()
    );
    let body = crate::compatible::read_body_capped(response, MAX_RESPONSE)
        .await
        .map_err(|_| anyhow::Error::msg("GPT Live API creation response unavailable"))?;
    let created: Created = serde_json::from_slice(&body)
        .map_err(|_| anyhow::Error::msg("Invalid GPT Live API creation response"))?;
    ensure!(
        !created.session.id.is_empty()
            && created.session.id.len() <= 512
            && !created.session.id.chars().any(char::is_control)
            && created.transport.kind == "webrtc"
            && valid_sdp(&created.transport.sdp),
        "Invalid GPT Live API session or SDP answer"
    );
    Ok(ApiSessionAnswer {
        session_id: created.session.id,
        sdp: created.transport.sdp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path},
    };
    const SDP: &str = "v=0\r\nfixture";
    #[tokio::test]
    async fn official_gpt_api_creation_is_one_json_request_with_no_subscription_headers() {
        let server = MockServer::start().await;
        let expected = json!({"session":{"model":"gpt-live-1.2","instructions":"Fixture","delegation":{"type":"client"},"store":false,"audio":{"output":{"voice":"marin"}}},"transport":{"type":"webrtc","sdp":SDP}});
        Mock::given(method("POST"))
            .and(path("/v1/live/sessions"))
            .and(header("authorization", "Bearer test-key"))
            .and(body_json(expected))
            .respond_with(ResponseTemplate::new(201).set_body_json(
                json!({"session":{"id":"live_fixture"},"transport":{"type":"webrtc","sdp":SDP}}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let answer = exchange_at(
            client().unwrap(),
            Url::parse(&format!("{}/v1/live/sessions", server.uri())).unwrap(),
            "test-key",
            request(SDP, "Fixture", "gpt-live-1.2", Some("marin")).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(answer.session_id, "live_fixture");
        assert_eq!(answer.sdp, SDP);
        let requests = server.received_requests().await.unwrap();
        assert!(!requests[0].headers.contains_key("ChatGPT-Account-ID"));
        assert!(
            GptApiExchange::new("different-key".into(), key_binding("test-key").unwrap()).is_err()
        );
        assert!(request(SDP, "Fixture", "gpt-live-1.1-codex", None).is_err());
    }
    #[tokio::test]
    async fn official_gpt_api_refusals_and_invalid_created_answers_never_retry_or_redirect() {
        for response in [
            ResponseTemplate::new(307).insert_header("Location", "/alternate"),
            ResponseTemplate::new(429),
            ResponseTemplate::new(200),
            ResponseTemplate::new(201).set_body_json(
                json!({"session":{"id":"live_fixture"},"transport":{"type":"sip","sdp":SDP}}),
            ),
            ResponseTemplate::new(201).set_body_string("x".repeat(MAX_RESPONSE as usize + 1)),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/live/sessions"))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            assert!(
                exchange_at(
                    client().unwrap(),
                    Url::parse(&format!("{}/v1/live/sessions", server.uri())).unwrap(),
                    "test-key",
                    request(SDP, "Fixture", "gpt-live-1.2", None).unwrap()
                )
                .await
                .is_err()
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }
}
