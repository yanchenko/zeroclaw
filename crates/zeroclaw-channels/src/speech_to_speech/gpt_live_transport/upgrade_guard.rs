//! Offline bounded HTTP-upgrade guard. No connection, credentials or live
//! provider data. The WebSocket dependency must independently verify the
//! actual nonce-derived Sec-WebSocket-Accept; this guard validates format.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const MAX_HEADER: usize = 16 * 1024;
const READ_CHUNK: usize = 4096;

fn trim_ows(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    let end = bytes
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t'))
        .map_or(0, |i| i + 1);
    &bytes[..end]
}

fn valid_connection(value: &[u8]) -> bool {
    let mut upgrade = false;
    for token in value.split(|&b| b == b',').map(trim_ows) {
        // RFC HTTP token syntax. Disallow empty or ambiguous malformed tokens.
        if token.is_empty()
            || !token
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
        {
            return false;
        }
        upgrade |= token.eq_ignore_ascii_case(b"upgrade");
    }
    upgrade
}

fn validate_header(raw: &[u8]) -> bool {
    // httparse supports some relaxed HTTP line endings; this handshake does not.
    if !raw.starts_with(b"HTTP/1.1 ")
        || raw
            .windows(2)
            .any(|w| (w[0] == b'\r' && w[1] != b'\n') || (w[1] == b'\n' && w[0] != b'\r'))
        || !raw.ends_with(b"\r\n\r\n")
        || raw
            .windows(3)
            .any(|w| w[0] == b'\r' && w[1] == b'\n' && matches!(w[2], b' ' | b'\t'))
    {
        return false;
    }
    let mut headers = [httparse::EMPTY_HEADER; 25];
    let mut response = httparse::Response::new(&mut headers);
    if !matches!(response.parse(raw), Ok(httparse::Status::Complete(n)) if n == raw.len())
        || response.version != Some(1)
        || response.code != Some(101)
    {
        return false;
    }
    let mut upgrade = false;
    let mut connection = false;
    let mut accept = false;
    for header in response.headers.iter() {
        let name = header.name;
        let value = trim_ows(header.value);
        if name.eq_ignore_ascii_case("upgrade") {
            if upgrade || !value.eq_ignore_ascii_case(b"websocket") {
                return false;
            }
            upgrade = true;
        } else if name.eq_ignore_ascii_case("connection") {
            if connection || !valid_connection(value) {
                return false;
            }
            connection = true;
        } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
            if accept || value.len() != 28 || header.value != value {
                return false;
            }
            let Ok(decoded) = STANDARD.decode(value) else {
                return false;
            };
            if decoded.len() != 20 || STANDARD.encode(&decoded).as_bytes() != value {
                return false;
            }
            // Canonical shape only. The dependency validates the actual
            // SHA-1 challenge; accepting this format conveys no identity.
            accept = true;
        } else if [
            "sec-websocket-extensions",
            "sec-websocket-protocol",
            "content-length",
            "transfer-encoding",
        ]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
        {
            return false;
        }
    }
    upgrade && connection && accept
}

pub(in crate::speech_to_speech) struct BoundedUpgradeIo<T> {
    inner: Option<T>,
    // Maximum 16 KiB retained until a complete validated response. The same
    // buffer preserves bytes read past the delimiter, bounded by that budget.
    buffered: Vec<u8>,
    validated: bool,
    delivered: usize,
}
impl<T> BoundedUpgradeIo<T> {
    pub(in crate::speech_to_speech) fn new(inner: T) -> Self {
        Self {
            inner: Some(inner),
            buffered: Vec::with_capacity(MAX_HEADER),
            validated: false,
            delivered: 0,
        }
    }
    fn closed() -> io::Error {
        io::Error::new(io::ErrorKind::BrokenPipe, "upgrade stream closed")
    }
    fn fail(&mut self, kind: io::ErrorKind) -> io::Error {
        self.inner = None;
        self.buffered.clear();
        self.delivered = 0;
        // Do not format untrusted dependency errors or response bytes.
        io::Error::new(kind, "upgrade transport rejected")
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for BoundedUpgradeIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.inner.is_none() {
            return Poll::Ready(Err(Self::closed()));
        }
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        while !this.validated {
            let remaining = MAX_HEADER - this.buffered.len();
            if remaining == 0 {
                return Poll::Ready(Err(this.fail(io::ErrorKind::InvalidData)));
            }
            let mut scratch = [0u8; READ_CHUNK];
            let mut incoming = ReadBuf::new(&mut scratch[..remaining.min(READ_CHUNK)]);
            match Pin::new(this.inner.as_mut().unwrap()).poll_read(cx, &mut incoming) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(this.fail(e.kind()))),
                Poll::Ready(Ok(())) if incoming.filled().is_empty() => {
                    return Poll::Ready(Err(this.fail(io::ErrorKind::UnexpectedEof)));
                }
                Poll::Ready(Ok(())) => {}
            }
            let prior = this.buffered.len();
            this.buffered.extend_from_slice(incoming.filled());
            let scan = prior.saturating_sub(3);
            if let Some(i) = this.buffered[scan..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            {
                let end = scan + i + 4;
                if !validate_header(&this.buffered[..end]) {
                    return Poll::Ready(Err(this.fail(io::ErrorKind::InvalidData)));
                }
                this.validated = true;
            }
        }
        if this.delivered < this.buffered.len() {
            let n = (this.buffered.len() - this.delivered).min(out.remaining());
            out.put_slice(&this.buffered[this.delivered..this.delivered + n]);
            this.delivered += n;
            if this.delivered == this.buffered.len() {
                this.buffered = Vec::new();
                this.delivered = 0;
            }
            return Poll::Ready(Ok(()));
        }
        match Pin::new(this.inner.as_mut().unwrap()).poll_read(cx, out) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(this.fail(e.kind()))),
            result => result,
        }
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for BoundedUpgradeIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(Err(Self::closed()));
        };
        match Pin::new(inner).poll_write(cx, bytes) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(this.fail(e.kind()))),
            other => other,
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(Err(Self::closed()));
        };
        match Pin::new(inner).poll_flush(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(this.fail(e.kind()))),
            other => other,
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(Err(Self::closed()));
        };
        match Pin::new(inner).poll_shutdown(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(this.fail(e.kind()))),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{self, AsyncReadExt, AsyncWriteExt},
        time::{Duration, timeout},
    };

    const GOOD: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";

    #[tokio::test(start_paused = true)]
    async fn gpt_live_upgrade_buffers_incomplete_header_and_preserves_read_ahead() {
        let (a, mut peer) = io::duplex(4096);
        let mut guarded = BoundedUpgradeIo::new(a);
        let split = GOOD.len() - 2;
        peer.write_all(&GOOD[..split]).await.unwrap();
        let mut scratch = [0; 128];
        assert!(
            timeout(Duration::from_millis(25), guarded.read(&mut scratch))
                .await
                .is_err(),
            "partial upgrade bytes escaped validation"
        );
        let raw_frame = [0x81, 2, b'{', b'}'];
        let mut rest = GOOD[split..].to_vec();
        rest.extend_from_slice(&raw_frame);
        peer.write_all(&rest).await.unwrap();
        let expected = [GOOD, raw_frame.as_slice()].concat();
        let mut actual = vec![0; expected.len()];
        timeout(Duration::from_secs(1), guarded.read_exact(&mut actual))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(actual, expected, "guard reordered or dropped read-ahead");
        peer.write_all(b"later").await.unwrap();
        let mut later = [0; 5];
        guarded.read_exact(&mut later).await.unwrap();
        assert_eq!(&later, b"later");
    }

    #[tokio::test]
    async fn gpt_live_upgrade_exact_header_budget_and_request_passthrough() {
        let (a, mut peer) = io::duplex(MAX_HEADER * 2);
        let mut guarded = BoundedUpgradeIo::new(a);
        // Synthetic client handshake write passes through before response.
        guarded.write_all(b"request-fixture").await.unwrap();
        guarded.flush().await.unwrap();
        let mut request = [0; 15];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"request-fixture");

        let mut header = GOOD[..GOOD.len() - 2].to_vec();
        header.extend_from_slice(b"X-fixture: ");
        header.resize(MAX_HEADER - 4, b'x');
        header.extend_from_slice(b"\r\n\r\n");
        assert_eq!(header.len(), MAX_HEADER);
        let raw_frame = [0x81, 2, b'{', b'}'];
        peer.write_all(&header).await.unwrap();
        peer.write_all(&raw_frame).await.unwrap();
        let mut actual = vec![0; MAX_HEADER + raw_frame.len()];
        timeout(Duration::from_secs(1), guarded.read_exact(&mut actual))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&actual[..MAX_HEADER], header);
        assert_eq!(&actual[MAX_HEADER..], raw_frame);
        assert!(guarded.buffered.capacity() == 0);
    }

    #[tokio::test(start_paused = true)]
    async fn gpt_live_upgrade_oversize_incomplete_is_terminal_without_waiting_for_eof() {
        let (a, mut peer) = io::duplex(MAX_HEADER * 2);
        let mut guarded = BoundedUpgradeIo::new(a);
        // An incomplete header reaches the cap while the peer remains open.
        let mut huge = b"HTTP/1.1 101 Switching Protocols\r\nX-fill: ".to_vec();
        huge.resize(MAX_HEADER, b'x');
        peer.write_all(&huge).await.unwrap();
        let mut scratch = [0; 64];
        let error = timeout(Duration::from_secs(1), guarded.read(&mut scratch))
            .await
            .expect("guard waited despite exhausted byte budget")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(guarded.read(&mut scratch).await.is_err());
        assert!(guarded.write_all(b"forbidden").await.is_err());
        assert!(guarded.flush().await.is_err());
        assert_eq!(
            timeout(Duration::from_secs(1), peer.read(&mut scratch))
                .await
                .unwrap()
                .unwrap(),
            0,
            "rejected stream was not dropped"
        );
    }

    #[tokio::test]
    async fn gpt_live_upgrade_rejects_malformed_critical_headers_and_no_invalid_bytes_escape() {
        for bad in [
            String::from_utf8_lossy(GOOD).replace("HTTP/1.1", "HTTP/1.0"),
            String::from_utf8_lossy(GOOD).replace("101 Switching Protocols", "302 Found"),
            String::from_utf8_lossy(GOOD).replace("WebSocket\r\n", "other\r\n"),
            String::from_utf8_lossy(GOOD).replace("keep-alive, Upgrade", "notupgrade"),
            String::from_utf8_lossy(GOOD).replace("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", "x"),
            String::from_utf8_lossy(GOOD).replace("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", &"A".repeat(96)),
            String::from_utf8_lossy(GOOD).replace("Upgrade: WebSocket\r\n", ""),
            String::from_utf8_lossy(GOOD).replace(
                "Connection: keep-alive, Upgrade\r\n",
                "Connection: Upgrade\r\nconnection: Upgrade\r\n",
            ),
            String::from_utf8_lossy(GOOD).replace(
                "Upgrade: WebSocket\r\n",
                "Upgrade: websocket\r\nupgrade: websocket\r\n",
            ),
            String::from_utf8_lossy(GOOD).replace(
                "\r\n\r\n",
                "\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
            ),
            String::from_utf8_lossy(GOOD).replace(
                "\r\n\r\n",
                "\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n",
            ),
            String::from_utf8_lossy(GOOD).replace(
                "\r\n\r\n",
                "\r\nSec-WebSocket-Protocol: unsupported\r\n\r\n",
            ),
            String::from_utf8_lossy(GOOD).replace("\r\n\r\n", "\r\nContent-Length: 0\r\n\r\n"),
            String::from_utf8_lossy(GOOD)
                .replace("\r\n\r\n", "\r\nTransfer-Encoding: chunked\r\n\r\n"),
            String::from_utf8_lossy(GOOD).replace("keep-alive, Upgrade", "keep-alive,\r\n Upgrade"),
        ] {
            let (a, mut peer) = io::duplex(4096);
            let mut guarded = BoundedUpgradeIo::new(a);
            peer.write_all(bad.as_bytes()).await.unwrap();
            let mut scratch = [0; 128];
            let error = timeout(Duration::from_secs(1), guarded.read(&mut scratch))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(guarded.read(&mut scratch).await.is_err());
            assert!(guarded.write_all(b"forbidden").await.is_err());
        }
    }

    #[tokio::test]
    async fn gpt_live_upgrade_truncated_eof_cannot_deliver_partial_response() {
        let (a, mut peer) = io::duplex(4096);
        let mut guarded = BoundedUpgradeIo::new(a);
        peer.write_all(&GOOD[..GOOD.len() - 2]).await.unwrap();
        peer.shutdown().await.unwrap();
        let mut scratch = [0; 128];
        let error = timeout(Duration::from_secs(1), guarded.read(&mut scratch))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(guarded.read(&mut scratch).await.is_err());
        assert!(guarded.write_all(b"forbidden").await.is_err());
    }
}
