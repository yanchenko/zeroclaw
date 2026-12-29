//! Local-only proof of the same guarded handshake over verified TLS 1.3.
//! Uses synthetic certificates, credentials and frames on in-memory pipes.
use super::guarded_handshake::{HandshakeFault, SYNTHETIC_AUTH, handshake, header};
use futures_util::{SinkExt, StreamExt};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{PrivatePkcs8KeyDer, ServerName},
    version,
};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use tokio_rustls::{
    TlsAcceptor, TlsConnector, client::TlsStream as ClientTls, server::TlsStream as ServerTls,
};
use tokio_websockets::{Message, ServerBuilder};

const HOST: &str = "api.openai.com";
const MIC: &str = "synthetic-g6b-tls-mic-e575";
const OUTPUT: &str = "synthetic-g6b-tls-output-ab32";
const REJECTED: &str = "synthetic-g6b-rejected-header-f7b4";
const CHILD: &str = "ZEROCLAW_G6B_TLS_TRACE_CHILD";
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
    let client_task = async {
        let mut socket = handshake(client).await.unwrap();
        socket
            .send_text(MIC, super::guarded_handshake::deadline())
            .await
            .unwrap();
        assert_eq!(
            socket
                .recv_text(super::guarded_handshake::deadline())
                .await
                .unwrap(),
            OUTPUT.as_bytes()
        );
    };
    let server_task = async {
        let (request, mut socket) = ServerBuilder::new().accept(server).await.unwrap();
        assert_eq!(request.uri().path(), "/v1/live/sessions");
        assert_eq!(request.headers().get("host").unwrap(), HOST);
        assert_eq!(
            request.headers().get("authorization").unwrap(),
            SYNTHETIC_AUTH
        );
        assert_eq!(socket.next().await.unwrap().unwrap().as_text(), Some(MIC));
        socket.send(Message::text(OUTPUT)).await.unwrap();
    };
    tokio::join!(client_task, server_task);

    // A trusted TLS peer can still refuse the WebSocket upgrade. Raw
    // response headers must not enter the surfaced error or either logger.
    let (client, server) = local_tls(HOST, true).await;
    let mut server = server.unwrap();
    let (rejected, ()) = tokio::join!(handshake(client.unwrap()), async {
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
    },);
    assert!(matches!(rejected, Err(HandshakeFault::Rejected)));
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
fn gpt_live_guarded_tls_and_trace_sentinel() {
    if std::env::var_os(CHILD).is_none() {
        let test = format!(
            "{}::gpt_live_guarded_tls_and_trace_sentinel",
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
            "synthetic-g6b-fixture",
            MIC,
            OUTPUT,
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
