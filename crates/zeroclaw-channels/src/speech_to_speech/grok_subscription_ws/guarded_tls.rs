//! Actual Grok WebSocket handshake over verified in-memory TLS 1.3.
//! Uses synthetic certificates, credentials and frames on in-memory pipes.
use super::{GrokFault, GrokSession, HOST, bearer};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{PrivatePkcs8KeyDer, ServerName},
    version,
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use tokio::time::Instant;
use tokio_rustls::{
    TlsAcceptor, TlsConnector, client::TlsStream as ClientTls, server::TlsStream as ServerTls,
};
use tokio_util::sync::CancellationToken;
use tokio_websockets::{Message, ServerBuilder};

const TOKEN: &str = "synthetic-grok-tls-grant-f7b4";
const SYNTHETIC_AUTH: &str = "Bearer synthetic-grok-tls-grant-f7b4";
const MIC: [i16; 320] = [0x3742; 320];
const OUTPUT: &str = "synthetic-grok-tls-output-ab32xy";
const REJECTED: &str = "synthetic-grok-rejected-header-f7b4";
const CHILD: &str = "ZEROCLAW_GROK_TLS_TRACE_CHILD";
const COMPLETE: &str = "isolated TLS TRACE proof completed";

async fn local_tls(
    san: &str,
    trust: bool,
) -> (
    io::Result<ClientTls<DuplexStream>>,
    io::Result<ServerTls<DuplexStream>>,
) {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec![san.into()]).unwrap();
    let mut roots = RootCertStore::empty();
    if trust {
        roots.add(cert.der().clone()).unwrap();
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
    let (client_pipe, server_pipe) = duplex(32 * 1024);
    let connector = TlsConnector::from(Arc::new(client));
    let acceptor = TlsAcceptor::from(Arc::new(server));
    tokio::join!(
        connector.connect(ServerName::try_from(HOST).unwrap(), client_pipe),
        acceptor.accept(server_pipe),
    )
}

async fn verify_transport() {
    // Without trusted issuer or the exact host SAN, neither side can get
    // as far as a WebSocket upgrade (the credential is created only later).
    for (san, trust) in [(HOST, false), ("wrong.invalid", true)] {
        let (client, server) = local_tls(san, trust).await;
        assert!(
            client.is_err(),
            "TLS accepted an untrusted or wrong-host cert"
        );
        assert!(server.is_err(), "peer reached TLS completion after refusal");
    }

    let (client, server) = local_tls(HOST, true).await;
    let client = client.unwrap();
    let server = server.unwrap();
    assert_eq!(
        client.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    assert_eq!(
        server.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    let (consumed, observed) = tokio::sync::oneshot::channel();
    let client_task = async {
        let session = GrokSession::handshake(
            client,
            bearer(TOKEN).unwrap(),
            1,
            "synthetic broker",
            CancellationToken::new(),
            deadline,
        )
        .await
        .unwrap();
        let (mut handle, task) = session.start();
        handle.send_pcm(MIC, deadline).await.unwrap();
        let expected: Vec<_> = OUTPUT
            .as_bytes()
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert!(
            matches!(handle.event().await, Some(super::GrokEvent::Audio(samples)) if samples == expected)
        );
        handle.close();
        assert_eq!(task.await.unwrap(), Ok(()));
        consumed.send(()).unwrap();
    };
    let server_task = async {
        let (request, mut socket) = ServerBuilder::new().accept(server).await.unwrap();
        assert_eq!(request.uri().path(), "/v1/realtime");
        assert_eq!(request.uri().query(), Some("model=grok-voice-3.0"));
        assert_eq!(request.headers().get("host").unwrap(), HOST);
        assert_eq!(
            request.headers().get("authorization").unwrap(),
            SYNTHETIC_AUTH
        );
        let nonce = request.headers().get("sec-websocket-key").unwrap();
        assert_eq!(nonce.as_bytes().len(), 24);
        let send = |value: Value| Message::text(value.to_string());
        socket
            .send(send(
                json!({"type":"session.created","event_id":"s","session":{"id":"s"}}),
            ))
            .await
            .unwrap();
        socket
            .send(send(
                json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}),
            ))
            .await
            .unwrap();
        let update: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        let mut session = update["session"].clone();
        session["id"] = json!("s");
        socket
            .send(send(
                json!({"type":"session.updated","event_id":"ready","session":session}),
            ))
            .await
            .unwrap();
        let mic: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(mic["type"], "input_audio_buffer.append");
        assert_eq!(
            mic["audio"],
            json!(STANDARD.encode(MIC.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()))
        );
        socket
            .send(send(
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
            ))
            .await
            .unwrap();
        socket.send(send(json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":STANDARD.encode(OUTPUT.as_bytes())}))).await.unwrap();
        // Keep the transport alive until the real consumer receives the
        // frame. A peer hangup deliberately invalidates queued output.
        observed.await.unwrap();
    };
    tokio::join!(client_task, server_task);

    // A trusted TLS peer can still refuse the WebSocket upgrade. Raw
    // response headers must not enter the surfaced error or either logger.
    let (client, server) = local_tls(HOST, true).await;
    let mut server = server.unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let (rejected, ()) = tokio::join!(
        GrokSession::handshake(
            client.unwrap(),
            bearer(TOKEN).unwrap(),
            1,
            "synthetic broker",
            CancellationToken::new(),
            deadline
        ),
        async {
            let request = header(&mut server).await;
            assert!(
                request
                    .windows(SYNTHETIC_AUTH.len())
                    .any(|part| part == SYNTHETIC_AUTH.as_bytes())
            );
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nX-Synthetic: {REJECTED}\r\nContent-Length: 0\r\n\r\n"
            );
            server.write_all(response.as_bytes()).await.unwrap();
            server.flush().await.unwrap();
        }
    );
    assert!(matches!(rejected, Err(GrokFault::Transport)));
}

// Trusted in-memory relay only, bounded to one upgrade header.
async fn header(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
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
async fn grok_guarded_handshake_rejects_wrong_nonce_and_missing_upgrade() {
    for wrong_nonce in [true, false] {
        let (client, mut relay_client) = duplex(4096);
        let (mut relay_server, server) = duplex(4096);
        let deadline = Instant::now() + Duration::from_secs(3);
        let client = GrokSession::handshake(
            client,
            bearer(TOKEN).unwrap(),
            1,
            "synthetic broker",
            CancellationToken::new(),
            deadline,
        );
        let peer = async {
            let (_, _socket) = ServerBuilder::new().accept(server).await.unwrap();
        };
        let relay = async {
            let request = header(&mut relay_client).await;
            relay_server.write_all(&request).await.unwrap();
            let response = String::from_utf8(header(&mut relay_server).await).unwrap();
            let altered = if wrong_nonce {
                let old = response
                    .lines()
                    .find_map(|line| line.strip_prefix("Sec-WebSocket-Accept: "))
                    .unwrap();
                let replacement = if old == "AAAAAAAAAAAAAAAAAAAAAAAAAAA=" {
                    "AQAAAAAAAAAAAAAAAAAAAAAAAAA="
                } else {
                    "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
                };
                response.replace(old, replacement)
            } else {
                assert!(response.contains("Upgrade: websocket\r\n"));
                response.replace("Upgrade: websocket\r\n", "")
            };
            relay_client.write_all(altered.as_bytes()).await.unwrap();
        };
        let (outcome, (), ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(client, peer, relay)
        })
        .await
        .unwrap();
        assert!(matches!(outcome, Err(GrokFault::Transport)));
    }
}

#[tokio::test(start_paused = true)]
async fn grok_guarded_handshake_rejects_incomplete_oversize_before_deadline() {
    let (client, mut peer) = duplex(32 * 1024);
    let client = GrokSession::handshake(
        client,
        bearer(TOKEN).unwrap(),
        1,
        "synthetic broker",
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(3),
    );
    let service = async {
        let _request = header(&mut peer).await;
        let mut data = b"HTTP/1.1 101 Switching Protocols\r\nX-fixture: ".to_vec();
        data.resize(16 * 1024, b'x');
        peer.write_all(&data).await.unwrap();
        std::future::pending::<()>().await;
    };
    tokio::pin!(service);
    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_millis(100), client) => result,
        _ = &mut service => unreachable!(),
    };
    assert!(matches!(result, Ok(Err(GrokFault::Transport))));
}

async fn ready_pair(
    capacity: usize,
) -> (
    GrokSession<DuplexStream>,
    tokio_websockets::WebSocketStream<DuplexStream>,
) {
    let (client, server) = duplex(capacity);
    let client = GrokSession::handshake(
        client,
        bearer(TOKEN).unwrap(),
        1,
        "synthetic broker",
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(3),
    );
    let server = async {
        let (_, mut ws) = ServerBuilder::new().accept(server).await.unwrap();
        let send = |value: Value| Message::text(value.to_string());
        ws.send(send(
            json!({"type":"session.created","event_id":"s","session":{"id":"s"}}),
        ))
        .await
        .unwrap();
        ws.send(send(
            json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}),
        ))
        .await
        .unwrap();
        let update: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        let mut session = update["session"].clone();
        session["id"] = json!("s");
        ws.send(send(
            json!({"type":"session.updated","event_id":"ready","session":session}),
        ))
        .await
        .unwrap();
        ws
    };
    let (client, server) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(client, server)
    })
    .await
    .unwrap();
    (client.unwrap(), server)
}

#[tokio::test]
async fn grok_guarded_transport_binary_ping_close_and_frame_bounds() {
    let (client, mut server) = ready_pair(8192).await;
    let (mut handle, task) = client.start();
    server.send(Message::binary(vec![1, 2, 3])).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        Err(GrokFault::Protocol)
    );
    assert!(handle.event().await.is_none());

    let (client, mut server) = ready_pair(8192).await;
    let (mut handle, task) = client.start();
    server.send(Message::ping(vec![9])).await.unwrap();
    let pong = tokio::time::timeout(Duration::from_secs(2), server.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(pong.is_pong());
    assert_eq!(&pong.as_payload()[..], &[9u8]);
    server.send(Message::close(None, "")).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        Err(GrokFault::Closed)
    );
    assert!(handle.event().await.is_none());

    let (client, server) = ready_pair(8192).await;
    let (mut handle, task) = client.start();
    let mut raw = server.into_inner();
    let mut header = vec![0x81, 127];
    header.extend_from_slice(&((super::MAX_WIRE as u64) + 1).to_be_bytes());
    raw.write_all(&header).await.unwrap();
    // Keep the peer open with no frame body; an outer timeout must not
    // be the reason for rejecting the oversized length.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        Err(GrokFault::Transport)
    );
    assert!(handle.event().await.is_none());

    let (client, server) = ready_pair(super::MAX_WIRE * 2).await;
    let (mut handle, task) = client.start();
    let mut raw = server.into_inner();
    let part = super::MAX_WIRE / 2 + 1;
    for opcode in [0x01u8, 0x80] {
        let mut frame = vec![opcode, 127];
        frame.extend_from_slice(&(part as u64).to_be_bytes());
        frame.resize(frame.len() + part, b'x');
        raw.write_all(&frame).await.unwrap();
    }
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        Err(GrokFault::Transport)
    );
    assert!(handle.event().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn grok_guarded_transport_idle_close_and_partial_result_never_replays() {
    let (client, _server) = ready_pair(1024).await;
    let (mut handle, task) = client.start();
    handle.close();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap(),
        Ok(())
    );
    assert!(handle.event().await.is_none());

    for cancel_during_write in [false, true] {
        let (client, mut server) = ready_pair(1024).await;
        let (mut handle, task) = client.start();
        let send = |value: Value| Message::text(value.to_string());
        server
            .send(send(
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
            ))
            .await
            .unwrap();
        server.send(send(json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"hello\"}"}))).await.unwrap();
        assert!(
            matches!(handle.event().await, Some(super::GrokEvent::Consult {call_id, ..}) if call_id=="call")
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        let cancellation = CancellationToken::new();
        let mut raw = server.into_inner();
        let mut partial = Vec::new();
        let result = if cancel_during_write {
            let reply = handle.complete(
                "call".into(),
                "x".repeat(4096),
                deadline,
                Some(cancellation.clone()),
            );
            let (reply, first) = tokio::join!(reply, async {
                let first = raw.read_u8().await.unwrap();
                cancellation.cancel();
                first
            });
            partial.push(first);
            reply
        } else {
            // No reader: this actual function result exceeds pipe capacity.
            handle
                .complete("call".into(), "x".repeat(4096), deadline, None)
                .await
        };
        assert!(matches!(
            result,
            Err(GrokFault::Timeout | GrokFault::Closed)
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Err(GrokFault::Timeout | GrokFault::Closed)
        ));
        assert!(handle.event().await.is_none());
        tokio::time::timeout(Duration::from_secs(2), raw.read_to_end(&mut partial))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !partial.is_empty() && partial.len() <= 1025,
            "expected one truncated result frame, not a replay"
        );
        assert_eq!(partial[0], 0x81); // single text frame starts
        assert!(
            handle
                .complete(
                    "call".into(),
                    "cannot replay".into(),
                    Instant::now() + Duration::from_secs(2),
                    None
                )
                .await
                .is_err()
        );
    }
}

// Global log state is isolated from the parallel Rust test harness by a
// child running this exact test. Each logging facade is independently
// verified active at TRACE, so empty capture alone cannot pass.
struct LogCapture(Mutex<Vec<String>>);
static LOG: LogCapture = LogCapture(Mutex::new(Vec::new()));
impl log::Log for LogCapture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        self.0.lock().unwrap().push(record.args().to_string());
    }
    fn flush(&self) {}
}

struct TraceWriter(Arc<Mutex<Vec<u8>>>);
impl Write for TraceWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn grok_subscription_guarded_tls_and_trace_sentinel() {
    if std::env::var_os(CHILD).is_none() {
        let test = format!(
            "{}::grok_subscription_guarded_tls_and_trace_sentinel",
            module_path!().split_once("::").unwrap().1
        );
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture", "--test-threads=1"])
            .env_clear()
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success(), "isolated TLS TRACE proof failed");
        assert!(
            String::from_utf8_lossy(&child.stdout).contains(COMPLETE),
            "isolated test was not executed"
        );
        return;
    }

    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let trace = Arc::new(Mutex::new(Vec::new()));
    let writer = trace.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .without_time()
        .with_writer(move || TraceWriter(writer.clone()))
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    log::trace!("synthetic log capture active");
    tracing::trace!("synthetic tracing capture active");

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5), verify_transport())
                .await
                .expect("bounded local TLS proof");
        });

    let log_text = LOG.0.lock().unwrap().join("\n");
    let trace_text = String::from_utf8(trace.lock().unwrap().clone()).unwrap();
    assert!(log_text.contains("synthetic log capture active"));
    assert!(trace_text.contains("synthetic tracing capture active"));
    for capture in [&log_text, &trace_text] {
        for sentinel in [
            SYNTHETIC_AUTH,
            TOKEN,
            &STANDARD.encode(MIC.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()),
            OUTPUT,
            &STANDARD.encode(OUTPUT.as_bytes()),
            REJECTED,
        ] {
            assert!(
                !capture.contains(sentinel),
                "synthetic credential or frame reached TRACE"
            );
        }
    }
    println!("{COMPLETE}");
}
