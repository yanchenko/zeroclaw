//! Documented project-API handshake descriptor and offline WebSocket proof.
//! No production socket constructor, environment credential lookup, or
//! subscription auth. The pinned WebSocket dependency can log raw headers,
//! frames and errors at TRACE/DEBUG: no auth-bearing connection or real
//! provider payload may use it until an audited nonlogging transport exists.
//! https://developers.openai.com/api/reference/resources/live/primary-websocket
use reqwest::header::HeaderValue;
use zeroclaw_config::schema::{GptLiveCapability, SpeechToSpeechConfig};

const MAX_WIRE: usize = 256 * 1024;

#[cfg(all(test, target_pointer_width = "64"))]
mod guarded_handshake;
#[cfg(all(test, target_pointer_width = "64"))]
mod guarded_tls;
#[cfg(test)]
mod upgrade_guard;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportUnavailable {
    Config(GptLiveCapability),
    InvalidProjectKey,
}

/// An explicit, eligible project API handshake. Secret is marked sensitive
/// and not included in this type's debug output. No OAuth/refresh or hidden
/// endpoint; actual authorization/entitlement and costs remain unverified.
/// It intentionally has no production connect method until dependency
/// handshake/frame logging is audited.
///
/// ```compile_fail
/// use zeroclaw_channels::speech_to_speech::gpt_live_transport::ProjectApiHandshake;
/// fn unavailable(handshake: ProjectApiHandshake) {
///     let _ = handshake.connect(tokio::time::Instant::now());
/// }
/// ```
pub struct ProjectApiHandshake {
    authorization: HeaderValue,
}
impl ProjectApiHandshake {
    pub fn from_config(config: &SpeechToSpeechConfig) -> Result<Self, TransportUnavailable> {
        use TransportUnavailable as E;
        let eligibility = config.gpt_live_capability();
        if eligibility != GptLiveCapability::EligibleProjectApi {
            return Err(E::Config(eligibility));
        }
        let key = config.api_key.as_deref().ok_or(E::InvalidProjectKey)?;
        // Do not normalize, allow substitutions, or accept header injection.
        if key.is_empty() || key.len() > 4096 || key.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
            return Err(E::InvalidProjectKey);
        }
        let mut authorization = HeaderValue::from_bytes(format!("Bearer {key}").as_bytes())
            .map_err(|_| E::InvalidProjectKey)?;
        authorization.set_sensitive(true);
        Ok(Self { authorization })
    }

    /// Fixed public endpoint, no provider-selection or redirect fallback.
    pub fn endpoint(&self) -> &'static str {
        "wss://api.openai.com/v1/live/sessions"
    }

    /// The sensitive header belongs only to the fixed endpoint. It does not
    /// prove key validity or project entitlement.
    pub fn authorization(&self) -> &HeaderValue {
        &self.authorization
    }

    /// Apply these bounds before accepting network frames or assembling
    /// fragmented messages. Equal to G1 contract's total JSON cap.
    pub fn max_message_bytes(&self) -> usize {
        MAX_WIRE
    }

    // Synthetic request construction only. Never submit this request.
    #[cfg(test)]
    fn request(
        &self,
    ) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, TransportUnavailable>
    {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = self
            .endpoint()
            .into_client_request()
            .map_err(|_| TransportUnavailable::InvalidProjectKey)?;
        request
            .headers_mut()
            .insert(reqwest::header::AUTHORIZATION, self.authorization.clone());
        Ok(request)
    }
}

#[cfg(test)]
mod socket_tests {
    use super::MAX_WIRE;
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        io::{AsyncRead, AsyncWrite},
        time::{Instant, timeout_at},
    };
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Error, Message, protocol::WebSocketConfig},
    };
    /// Sanitized terminal result; never propagate raw provider errors, headers,
    /// or response bodies. A failed/cancelled write has no delivery guarantee.
    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    enum WireFault {
        Closed,
        Limit,
        Protocol,
        TimedOut,
        Transport,
    }
    fn classify(error: Error) -> WireFault {
        match error {
            Error::Capacity(_) => WireFault::Limit,
            Error::Protocol(_) | Error::Utf8(_) => WireFault::Protocol,
            Error::ConnectionClosed | Error::AlreadyClosed => WireFault::Closed,
            _ => WireFault::Transport,
        }
    }

    /// Exclusive stream owner. Each operation takes the stream out before its
    /// first await and restores it only on success. Dropping a polled read/write
    /// future therefore drops the entire socket, never reusing a partial sink.
    /// This is a byte transport; G1 owns JSON, event and ACK semantics.
    struct LiveSocket<S> {
        socket: Option<WebSocketStream<S>>,
    }
    impl<S: AsyncRead + AsyncWrite + Unpin> LiveSocket<S> {
        fn new(socket: WebSocketStream<S>) -> Self {
            Self {
                socket: Some(socket),
            }
        }
        fn config() -> WebSocketConfig {
            WebSocketConfig::default()
                .max_message_size(Some(MAX_WIRE))
                .max_frame_size(Some(MAX_WIRE))
                .max_write_buffer_size(MAX_WIRE * 2)
        }

        /// Write a single bounded text frame. Socket write/flush is not a
        /// provider acknowledgement and must never imply spoken delivery.
        async fn send_text(&mut self, raw: &str, deadline: Instant) -> Result<(), WireFault> {
            let mut socket = self.socket.take().ok_or(WireFault::Closed)?;
            if raw.is_empty() || raw.len() > MAX_WIRE {
                return Err(WireFault::Limit);
            }
            if Instant::now() >= deadline {
                return Err(WireFault::TimedOut);
            }
            timeout_at(deadline, socket.send(Message::Text(raw.into())))
                .await
                .map_err(|_| WireFault::TimedOut)?
                .map_err(classify)?;
            if Instant::now() >= deadline {
                return Err(WireFault::TimedOut);
            }
            self.socket = Some(socket);
            Ok(())
        }

        /// Receive bounded text from the wire. Ping responses are flushed within
        /// the same absolute deadline, and close/EOF/invalid frame is terminal.
        /// session.closed JSON, not RFC6455 closure, confirms finalization.
        async fn recv_text(&mut self, deadline: Instant) -> Result<Vec<u8>, WireFault> {
            let mut socket = self.socket.take().ok_or(WireFault::Closed)?;
            if Instant::now() >= deadline {
                return Err(WireFault::TimedOut);
            }
            let text = timeout_at(deadline, async {
                loop {
                    if Instant::now() >= deadline {
                        return Err(WireFault::TimedOut);
                    }
                    match socket
                        .next()
                        .await
                        .ok_or(WireFault::Closed)?
                        .map_err(classify)?
                    {
                        Message::Text(text) => {
                            if text.is_empty() || text.len() > MAX_WIRE {
                                return Err(WireFault::Limit);
                            }
                            return Ok(text.as_bytes().to_vec());
                        }
                        Message::Ping(_) => socket.flush().await.map_err(classify)?,
                        Message::Pong(_) => {}
                        Message::Close(_) => return Err(WireFault::Closed),
                        _ => return Err(WireFault::Protocol),
                    }
                }
            })
            .await
            .map_err(|_| WireFault::TimedOut)??;
            if Instant::now() >= deadline {
                return Err(WireFault::TimedOut);
            }
            self.socket = Some(socket);
            Ok(text)
        }
        fn is_closed(&self) -> bool {
            self.socket.is_none()
        }
    }

    use tokio::io::{self, AsyncWriteExt, DuplexStream};
    use tokio::time::{Duration, timeout};
    use tokio_tungstenite::tungstenite::protocol::Role;

    async fn pair(capacity: usize) -> (LiveSocket<DuplexStream>, WebSocketStream<DuplexStream>) {
        let (a, b) = io::duplex(capacity);
        let client = WebSocketStream::from_raw_socket(
            a,
            Role::Client,
            Some(LiveSocket::<DuplexStream>::config()),
        )
        .await;
        let server = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        (LiveSocket::new(client), server)
    }
    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[tokio::test]
    async fn gpt_live_actual_socket_roundtrip() {
        let (mut client, mut server) = pair(8192).await;
        let start = r#"{"type":"session.start"}"#;
        client.send_text(start, deadline()).await.unwrap();
        assert_eq!(
            server.next().await.unwrap().unwrap(),
            Message::Text(start.into())
        );
        let ack = r#"{"type":"session.started"}"#;
        server.send(Message::Text(ack.into())).await.unwrap();
        assert_eq!(client.recv_text(deadline()).await.unwrap(), ack.as_bytes());
        assert!(!client.is_closed());
    }

    #[tokio::test]
    async fn gpt_live_actual_socket_rejects_binary_and_is_terminal() {
        let (mut client, mut server) = pair(8192).await;
        server
            .send(Message::Binary(vec![1, 2, 3].into()))
            .await
            .unwrap();
        assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Protocol));
        assert!(client.is_closed());
        assert_eq!(
            client.send_text("{}", deadline()).await,
            Err(WireFault::Closed)
        );
    }

    #[tokio::test]
    async fn gpt_live_actual_socket_oversize_header_rejected_before_payload() {
        let (a, mut b) = io::duplex(128);
        let socket = WebSocketStream::from_raw_socket(
            a,
            Role::Client,
            Some(LiveSocket::<DuplexStream>::config()),
        )
        .await;
        let mut client = LiveSocket::new(socket);
        // An RFC6455 unmasked server text frame header declares >256KiB,
        // and no payload is sent. Rejection must occur without waiting for it.
        let length = 256_u64 * 1024 + 1;
        let mut header = vec![0x81, 127];
        header.extend_from_slice(&length.to_be_bytes());
        b.write_all(&header).await.unwrap();
        assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Limit));
        assert!(client.is_closed());
    }

    #[tokio::test]
    async fn gpt_live_actual_socket_fragment_limit_and_ping() {
        let (a, mut b) = io::duplex(MAX_WIRE * 2);
        let socket = WebSocketStream::from_raw_socket(
            a,
            Role::Client,
            Some(LiveSocket::<DuplexStream>::config()),
        )
        .await;
        let mut client = LiveSocket::new(socket);
        let part = MAX_WIRE / 2 + 1;
        for opcode in [0x01u8, 0x80] {
            let mut frame = vec![opcode, 127];
            frame.extend_from_slice(&(part as u64).to_be_bytes());
            frame.extend_from_slice(&vec![b'x'; part]);
            b.write_all(&frame).await.unwrap();
        }
        assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Limit));
        assert!(client.is_closed());

        let (mut client, mut server) = pair(8192).await;
        server.send(Message::Ping(vec![9].into())).await.unwrap();
        server.send(Message::Text("{}".into())).await.unwrap();
        assert_eq!(client.recv_text(deadline()).await.unwrap(), b"{}");
        assert_eq!(
            server.next().await.unwrap().unwrap(),
            Message::Pong(vec![9].into())
        );
        server.send(Message::Close(None)).await.unwrap();
        assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Closed));
        assert!(client.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn gpt_live_actual_socket_receive_cancellation_is_terminal() {
        let (mut client, _server) = pair(64).await;
        assert!(
            timeout(Duration::from_millis(50), client.recv_text(deadline()))
                .await
                .is_err()
        );
        assert!(client.is_closed());
        assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Closed));
    }

    #[tokio::test(start_paused = true)]
    async fn gpt_live_actual_socket_write_timeout_and_cancel_drop_stream() {
        let (mut client, _server) = pair(64).await;
        let payload = "x".repeat(4096);
        assert_eq!(
            client.send_text(&payload, deadline()).await,
            Err(WireFault::TimedOut)
        );
        assert!(client.is_closed());
        let (mut client, _server) = pair(64).await;
        assert!(
            timeout(
                Duration::from_millis(50),
                client.send_text(&payload, deadline())
            )
            .await
            .is_err()
        );
        assert!(
            client.is_closed(),
            "cancelled partial write must drop the socket"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::AUTHORIZATION;
    use zeroclaw_config::schema::{GptLiveAuth, SpeechBackend};

    fn config() -> SpeechToSpeechConfig {
        SpeechToSpeechConfig {
            enabled: true,
            backend: SpeechBackend::GptLive,
            gpt_live_auth: GptLiveAuth::ProjectApi,
            gpt_live_allow_paid_project_api: true,
            api_key: Some("synthetic-fixture".into()),
            model: "gpt-live-1.2".into(),
            ..Default::default()
        }
    }

    #[test]
    fn gpt_live_project_handshake_exact_documented_capability_only() {
        let mut cfg = config();
        let handshake = ProjectApiHandshake::from_config(&cfg).unwrap();
        assert_eq!(
            handshake.endpoint(),
            "wss://api.openai.com/v1/live/sessions"
        );
        assert!(handshake.authorization().is_sensitive());
        assert_eq!(handshake.authorization(), "Bearer synthetic-fixture");
        assert_eq!(handshake.max_message_bytes(), 256 * 1024);
        // Build the actual client request without opening a connection.
        let request = handshake.request().unwrap();
        assert_eq!(request.uri().to_string(), handshake.endpoint());
        assert_eq!(
            request.headers().get(AUTHORIZATION).unwrap(),
            "Bearer synthetic-fixture"
        );
        assert!(request.headers().get(AUTHORIZATION).unwrap().is_sensitive());
        cfg.gpt_live_auth = GptLiveAuth::ChatGptPlan;
        assert!(matches!(
            ProjectApiHandshake::from_config(&cfg),
            Err(TransportUnavailable::Config(
                GptLiveCapability::UnsupportedSubscription
            ))
        ));
        cfg.gpt_live_auth = GptLiveAuth::ProjectApi;
        cfg.gpt_live_allow_paid_project_api = false;
        assert!(matches!(
            ProjectApiHandshake::from_config(&cfg),
            Err(TransportUnavailable::Config(
                GptLiveCapability::BillingNotAuthorized
            ))
        ));
        cfg.gpt_live_allow_paid_project_api = true;
        for key in ["a\r\nb", "token with spaces", " key"] {
            cfg.api_key = Some(key.into());
            assert!(matches!(
                ProjectApiHandshake::from_config(&cfg),
                Err(TransportUnavailable::InvalidProjectKey)
            ));
        }
    }
}
