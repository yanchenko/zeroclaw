//! Regression-only actual pinned WebSocket handshake on injected duplex
//! streams. No TLS, external connection, provider credentials or route.
use super::{MAX_WIRE, upgrade_guard::BoundedUpgradeIo};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    time::{Duration, Instant, timeout, timeout_at},
};
use tokio_websockets::{ClientBuilder, Error, Limits, Message, ServerBuilder, WebSocketStream};

const FIXED_URI: &str = "wss://api.openai.com/v1/live/sessions";
pub(super) const SYNTHETIC_AUTH: &str = "Bearer synthetic-g6b-fixture";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum HandshakeFault {
    Rejected,
    TimedOut,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WireFault {
    Closed,
    Limit,
    Protocol,
    TimedOut,
    Transport,
}

fn classify(error: Error) -> WireFault {
    match error {
        Error::AlreadyClosed => WireFault::Closed,
        Error::PayloadTooLong { .. } => WireFault::Limit,
        Error::Protocol(_) => WireFault::Protocol,
        _ => WireFault::Transport,
    }
}

/// One guarded socket owner: cancellation drops a polled operation's stream,
/// never returns a partially-read/written WebSocket to its next caller.
/// No raw provider errors, and no write claims provider or playback ACK.
pub(super) struct GuardedWire<S> {
    socket: Option<WebSocketStream<BoundedUpgradeIo<S>>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> GuardedWire<S> {
    pub(super) async fn send_text(
        &mut self,
        text: &str,
        deadline: Instant,
    ) -> Result<(), WireFault> {
        let mut socket = self.socket.take().ok_or(WireFault::Closed)?;
        if text.is_empty() || text.len() > MAX_WIRE {
            return Err(WireFault::Limit);
        }
        if Instant::now() >= deadline {
            return Err(WireFault::TimedOut);
        }
        timeout_at(deadline, socket.send(Message::text(text.to_owned())))
            .await
            .map_err(|_| WireFault::TimedOut)?
            .map_err(classify)?;
        if Instant::now() >= deadline {
            return Err(WireFault::TimedOut);
        }
        self.socket = Some(socket);
        Ok(())
    }

    pub(super) async fn recv_text(&mut self, deadline: Instant) -> Result<Vec<u8>, WireFault> {
        let mut socket = self.socket.take().ok_or(WireFault::Closed)?;
        let text = timeout_at(deadline, async {
            loop {
                if Instant::now() >= deadline {
                    return Err(WireFault::TimedOut);
                }
                let msg = socket
                    .next()
                    .await
                    .ok_or(WireFault::Closed)?
                    .map_err(classify)?;
                if msg.is_close() {
                    return Err(WireFault::Closed);
                }
                if msg.is_ping() {
                    // The library queues the echo Pong on read.
                    socket.flush().await.map_err(classify)?;
                } else if !msg.is_pong() {
                    let text = msg.as_text().ok_or(WireFault::Protocol)?;
                    if text.is_empty() || text.len() > MAX_WIRE {
                        return Err(WireFault::Limit);
                    }
                    return Ok(text.as_bytes().to_vec());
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

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(2)
}

// The bounded upgrade guard validates the response before the pinned
// dependency independently checks the actual nonce-derived accept digest.
pub(super) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
) -> Result<GuardedWire<S>, HandshakeFault> {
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
    Ok(GuardedWire {
        socket: Some(socket),
    })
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
        socket.send_text("fixture mic", deadline()).await.unwrap();
        assert_eq!(
            socket.recv_text(deadline()).await.unwrap(),
            b"fixture result"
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
async fn mutated_response(mutation: Mutation) -> Result<GuardedWire<DuplexStream>, HandshakeFault> {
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

async fn wire_pair(capacity: usize) -> (GuardedWire<DuplexStream>, WebSocketStream<DuplexStream>) {
    let (a, b) = io::duplex(capacity);
    let builder = ServerBuilder::new();
    let (client, server) = tokio::join!(handshake(a), builder.accept(b));
    (client.unwrap(), server.unwrap().1)
}

#[tokio::test]
async fn gpt_live_guarded_wire_binary_ping_and_close_are_terminal_or_control() {
    let (mut client, mut server) = wire_pair(8192).await;
    server.send(Message::binary(vec![1, 2, 3])).await.unwrap();
    assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Protocol));
    assert!(client.is_closed());
    assert_eq!(
        client.send_text("{}", deadline()).await,
        Err(WireFault::Closed)
    );

    let (mut client, mut server) = wire_pair(8192).await;
    server.send(Message::ping(vec![9])).await.unwrap();
    server.send(Message::text("{}")).await.unwrap();
    assert_eq!(client.recv_text(deadline()).await.unwrap(), b"{}");
    let pong = timeout(Duration::from_secs(2), server.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(pong.is_pong());
    assert_eq!(pong.as_payload().as_ref(), &[9]);
    server.send(Message::close(None, "")).await.unwrap();
    assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Closed));
    assert!(client.is_closed());
}

#[tokio::test]
async fn gpt_live_guarded_wire_rejects_oversized_header_and_fragment_aggregate() {
    let (mut client, server) = wire_pair(8192).await;
    let mut raw = server.into_inner();
    let mut header = vec![0x81, 127];
    header.extend_from_slice(&((MAX_WIRE as u64) + 1).to_be_bytes());
    raw.write_all(&header).await.unwrap();
    // No payload or EOF: rejection must be from the length, not a timeout.
    assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Limit));
    assert!(client.is_closed());

    let (mut client, server) = wire_pair(MAX_WIRE * 2).await;
    let mut raw = server.into_inner();
    let part = MAX_WIRE / 2 + 1;
    for opcode in [0x01u8, 0x80] {
        let mut frame = vec![opcode, 127];
        frame.extend_from_slice(&(part as u64).to_be_bytes());
        frame.resize(frame.len() + part, b'x');
        raw.write_all(&frame).await.unwrap();
    }
    assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Limit));
    assert!(client.is_closed());
}

#[tokio::test(start_paused = true)]
async fn gpt_live_guarded_wire_cancelled_receive_and_partial_write_drop_socket() {
    let (mut client, _server) = wire_pair(1024).await;
    assert!(
        timeout(Duration::from_millis(50), client.recv_text(deadline()))
            .await
            .is_err()
    );
    assert!(client.is_closed());
    assert_eq!(client.recv_text(deadline()).await, Err(WireFault::Closed));

    let payload = "x".repeat(4096);
    let (mut client, _server) = wire_pair(1024).await;
    assert_eq!(
        client.send_text(&payload, deadline()).await,
        Err(WireFault::TimedOut)
    );
    assert!(client.is_closed());
    let (mut client, _server) = wire_pair(1024).await;
    assert!(
        timeout(
            Duration::from_millis(50),
            client.send_text(&payload, deadline())
        )
        .await
        .is_err()
    );
    assert!(client.is_closed());
}
