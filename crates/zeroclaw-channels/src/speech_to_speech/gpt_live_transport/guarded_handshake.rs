//! Regression-only actual pinned WebSocket handshake on injected duplex
//! streams. No TLS, external connection, provider credentials or route.
use super::{MAX_WIRE, upgrade_guard::BoundedUpgradeIo};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    time::{Duration, timeout},
};
use tokio_websockets::{ClientBuilder, Limits, Message, ServerBuilder, WebSocketStream};

const FIXED_URI: &str = "wss://api.openai.com/v1/live/sessions";
pub(super) const SYNTHETIC_AUTH: &str = "Bearer synthetic-g6b-fixture";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum HandshakeFault {
    Rejected,
    TimedOut,
}

// The bounded upgrade guard validates the response before the pinned
// dependency independently checks the actual nonce-derived accept digest.
pub(super) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
) -> Result<WebSocketStream<BoundedUpgradeIo<S>>, HandshakeFault> {
    let mut auth = HeaderValue::from_static(SYNTHETIC_AUTH);
    auth.set_sensitive(true);
    let builder = ClientBuilder::new()
        .uri(FIXED_URI)
        .map_err(|_| HandshakeFault::Rejected)?
        .add_header(AUTHORIZATION, auth)
        .map_err(|_| HandshakeFault::Rejected)?
        .limits(Limits::default().max_payload_len(Some(MAX_WIRE)));
    let (socket, _) = timeout(
        Duration::from_secs(2),
        builder.connect_on(BoundedUpgradeIo::new(io)),
    )
    .await
    .map_err(|_| HandshakeFault::TimedOut)?
    .map_err(|_| HandshakeFault::Rejected)?;
    Ok(socket)
}

// Bounded read helper for the trusted synthetic relay only. The actual
// client must apply its own stricter guard before dependency decoding.
pub(super) async fn header(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let mut data = Vec::new();
    while data.len() < 4096 {
        data.push(stream.read_u8().await.unwrap());
        if data.ends_with(b"\r\n\r\n") {
            return data;
        }
    }
    panic!("fixture header exceeded bound");
}

#[tokio::test]
async fn gpt_live_guarded_handshake_actual_nonce_success_and_frames() {
    timeout(Duration::from_secs(5), async {
        let (client, server) = io::duplex(4096);
        let service = tokio::spawn(async move {
            let (req, mut stream) = ServerBuilder::new().accept(server).await.unwrap();
            assert_eq!(req.uri().path(), "/v1/live/sessions");
            assert!(req.uri().query().is_none());
            assert_eq!(req.headers().get("host").unwrap(), "api.openai.com");
            assert_eq!(req.headers().get("authorization").unwrap(), SYNTHETIC_AUTH);
            let nonce = req.headers().get("sec-websocket-key").unwrap();
            assert!(nonce.as_bytes().len() == 24);
            assert_eq!(
                stream.next().await.unwrap().unwrap().as_text(),
                Some("fixture mic")
            );
            stream.send(Message::text("fixture result")).await.unwrap();
        });
        let mut socket = handshake(client).await.unwrap();
        socket.send(Message::text("fixture mic")).await.unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap().as_text(),
            Some("fixture result")
        );
        service.await.unwrap();
    })
    .await
    .unwrap();
}

#[derive(Clone, Copy)]
enum Mutation {
    WrongNonce,
    MissingUpgrade,
}
async fn mutated_response(
    mutation: Mutation,
) -> Result<WebSocketStream<BoundedUpgradeIo<DuplexStream>>, HandshakeFault> {
    let (client, mut relay_client) = io::duplex(4096);
    let (mut relay_server, server) = io::duplex(4096);
    let peer = tokio::spawn(async move {
        // A genuine server computes the challenge response from the actual
        // unpredictable client nonce; we only alter the selected response.
        let (_, _socket) = ServerBuilder::new().accept(server).await.unwrap();
    });
    let relay = tokio::spawn(async move {
        let request = header(&mut relay_client).await;
        relay_server.write_all(&request).await.unwrap();
        let response = header(&mut relay_server).await;
        let response = String::from_utf8(response).unwrap();
        let altered = match mutation {
            Mutation::MissingUpgrade => {
                assert!(response.contains("Upgrade: websocket\r\n"));
                response.replace("Upgrade: websocket\r\n", "")
            }
            Mutation::WrongNonce => {
                let line = response
                    .lines()
                    .find(|line| line.starts_with("Sec-WebSocket-Accept: "))
                    .unwrap();
                let old = line.strip_prefix("Sec-WebSocket-Accept: ").unwrap();
                // Always canonical 28-char/20-byte base64 but wrong nonce;
                // guard format alone must accept, actual handshake must fail.
                let replacement = if old == "AAAAAAAAAAAAAAAAAAAAAAAAAAA=" {
                    "AQAAAAAAAAAAAAAAAAAAAAAAAAA="
                } else {
                    "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
                };
                response.replace(old, replacement)
            }
        };
        relay_client.write_all(altered.as_bytes()).await.unwrap();
    });
    let result = handshake(client).await;
    relay.await.unwrap();
    peer.await.unwrap();
    result
}

#[tokio::test]
async fn gpt_live_guarded_handshake_wrong_canonical_nonce_is_rejected_by_actual_dependency() {
    assert!(matches!(
        mutated_response(Mutation::WrongNonce).await,
        Err(HandshakeFault::Rejected)
    ));
}

#[tokio::test]
async fn gpt_live_guarded_handshake_rejects_missing_upgrade_even_with_correct_nonce() {
    assert!(matches!(
        mutated_response(Mutation::MissingUpgrade).await,
        Err(HandshakeFault::Rejected)
    ));
}

#[tokio::test(start_paused = true)]
async fn gpt_live_guarded_handshake_rejects_oversize_incomplete_before_deadline() {
    let (client, mut peer) = io::duplex(32 * 1024);
    let service = tokio::spawn(async move {
        let _request = header(&mut peer).await;
        let mut data = b"HTTP/1.1 101 Switching Protocols\r\nX-fixture: ".to_vec();
        data.resize(16 * 1024, b'x');
        peer.write_all(&data).await.unwrap();
        // Keep peer open until cancellation; no EOF-based rejection.
        std::future::pending::<()>().await;
    });
    let result = timeout(Duration::from_millis(100), handshake(client)).await;
    service.abort();
    assert!(
        matches!(result, Ok(Err(HandshakeFault::Rejected))),
        "unbounded incomplete response waited for outer timeout"
    );
}
