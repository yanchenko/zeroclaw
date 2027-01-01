//! Actual Grok WebSocket handshake over verified in-memory TLS 1.3.
//! Uses synthetic certificates, credentials and frames on in-memory pipes.
use super::{GrokApiAccess, GrokFault, GrokSession, HOST, bearer};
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
use zeroclaw_config::providers::GrokLiveSpeechProviderConfig;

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
        let session = GrokSession::connect_with(
            GrokApiAccess {
                key: TOKEN,
                model: GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
                voice: "ara",
                authorize: || async { Ok(()) },
            },
            1,
            "synthetic broker",
            CancellationToken::new(),
            deadline,
            async { Ok(client) },
        )
        .await
        .unwrap();
        let (mut handle, task) = session.start();
        handle.send_pcm(MIC, deadline).await.unwrap();
        let expected: Vec<_> = OUTPUT
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| i16::from_le_bytes(*p))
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
        assert_eq!(request.uri().query(), Some("model=grok-voice-latest"));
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
        assert_eq!(update["session"]["voice"], "ara");
        let mut session = update["session"].clone();
        session["id"] = json!("s");
        session.as_object_mut().unwrap().remove("resumption");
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

    let (client, server) = local_tls(HOST, true).await;
    let mut server = server.unwrap();
    let rejected = GrokSession::connect_with(
        GrokApiAccess {
            key: TOKEN,
            model: GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
            voice: "ara",
            authorize: || async { anyhow::bail!("fixture grant withdrawn") },
        },
        1,
        "synthetic broker",
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(4),
        async { Ok(client.unwrap()) },
    )
    .await;
    assert!(matches!(rejected, Err(GrokFault::Closed)));
    let read = tokio::time::timeout(Duration::from_secs(1), server.read_u8()).await;
    assert!(!matches!(read, Ok(Ok(_))), "revoked key reached the wire");

    // A trusted TLS peer can still refuse the WebSocket upgrade. Raw
    // response headers must not enter the surfaced error or either logger.
    let (client, server) = local_tls(HOST, true).await;
    let mut server = server.unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let (rejected, ()) = tokio::join!(
        GrokSession::handshake(
            client.unwrap(),
            bearer(TOKEN).unwrap(),
            GrokLiveSpeechProviderConfig::DEFAULT_MODEL,
            GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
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
#[expect(
    clippy::disallowed_macros,
    reason = "the isolated fixture must verify both raw TRACE capture sinks"
)]
fn grok_api_guarded_tls_and_trace_sentinel() {
    if std::env::var_os(CHILD).is_none() {
        let test = format!(
            "{}::grok_api_guarded_tls_and_trace_sentinel",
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
