//! A small HTTP/1.0 client for one-shot form POSTs to a LAN host, with our
//! own certificate check. ureq cannot pin a public key or verify a name
//! other than the address it connects to; DSM needs both (a self-signed
//! certificate, or a public one for a domain while we connect by IP).
//!
//! HTTP/1.0 keeps the server from chunking the reply; each request is its
//! own connection.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, StreamOwned};

const REPLY_LIMIT: usize = 256 * 1024;

/// How to trust the server's certificate.
#[derive(Debug, Clone, Default)]
pub struct Trust {
    /// Verify for this DNS name with the bundled roots; empty: the host.
    pub name: String,
    /// Accept only this SPKI SHA-256 (lowercase hex); overrides `name`.
    pub pin: String,
}

/// Where to send a request. `trust` is `None` for HTTP.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub trust: Option<Trust>,
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// DNS, connect, timeout or I/O: `refused`, `timeout`, `dns` or `error`.
    Net(&'static str, String),
    /// The certificate is not trusted; carries the server's SPKI SHA-256.
    Untrusted(String),
    /// A pin is set and the server's key differs.
    PinMismatch(String),
    /// Some other TLS failure.
    Tls(String),
    /// The reply is not HTTP, or its framing is broken: conflicting
    /// lengths, chunked, more or less body than announced, too large.
    BadReply,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Net(_, m) => write!(f, "{m}"),
            Self::Untrusted(_) => f.write_str("证书不受信任"),
            Self::PinMismatch(_) => f.write_str("服务器公钥与已确认的指纹不一致"),
            Self::Tls(m) => write!(f, "TLS：{m}"),
            Self::BadReply => f.write_str("回复不是 HTTP"),
        }
    }
}

/// Status and body of a reply.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: String,
}

/// POSTs a form to `http(s)://host:port/path`. `timeout` bounds the whole
/// request: resolving, connecting to each address in turn, and the reply.
///
/// # Errors
/// See [`Error`].
pub fn post_form(to: &Target, path: &str, form: &str, timeout: Duration) -> Result<Reply, Error> {
    let deadline = Instant::now() + timeout;
    let (host, port) = (to.host.as_str(), to.port);
    let tcp = connect(host, port, deadline)?;
    let request = format!(
        "POST {path} HTTP/1.0\r\nHost: {host}:{port}\r\nUser-Agent: ratatoskr/{}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
        crate::VERSION,
        form.len()
    );
    let got = match &to.trust {
        None => exchange(tcp, request.as_bytes(), deadline).map_err(net)?,
        Some(t) => {
            let seen = Arc::new(Mutex::new(None));
            let (config, name) = tls_config(host, t, &seen)?;
            let conn = ClientConnection::new(config, name).map_err(|e| Error::Tls(e.to_string()))?;
            let stream = StreamOwned::new(conn, tcp);
            exchange(stream, request.as_bytes(), deadline).map_err(|e| tls_error(&e, t, &seen))?
        }
    };
    parse(&got)
}

fn left(deadline: Instant) -> Result<Duration, Error> {
    let d = deadline.saturating_duration_since(Instant::now());
    if d.is_zero() {
        Err(Error::Net("timeout", "超时".into()))
    } else {
        Ok(d)
    }
}

/// Connects to the first address that answers, all within `deadline`.
fn connect(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, Error> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Net("dns", format!("解析 {host}：{e}")))?
        .collect();
    let mut last = Error::Net("dns", format!("解析 {host}：没有地址"));
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, left(deadline)?) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => last = net(e),
        }
    }
    Err(last)
}

fn net(e: io::Error) -> Error {
    use io::ErrorKind as K;
    let code = match e.kind() {
        K::ConnectionRefused => "refused",
        K::TimedOut | K::WouldBlock => "timeout",
        _ => "error",
    };
    Error::Net(code, e.to_string())
}

/// A stream over a TCP socket whose timeouts we set per read.
trait OverTcp: Read + Write {
    fn tcp(&self) -> &TcpStream;
}

impl OverTcp for TcpStream {
    fn tcp(&self) -> &TcpStream {
        self
    }
}

impl OverTcp for StreamOwned<ClientConnection, TcpStream> {
    fn tcp(&self) -> &TcpStream {
        &self.sock
    }
}

/// What came back, and whether the stream ended cleanly (TCP FIN, or TLS
/// `close_notify`) rather than by a TLS connection cut without one.
#[derive(Debug, Default)]
struct Got {
    raw: Vec<u8>,
    clean_end: bool,
}

fn exchange(mut stream: impl OverTcp, request: &[u8], deadline: Instant) -> io::Result<Got> {
    let timeout = |s: &dyn OverTcp| -> io::Result<()> {
        let d = left(deadline).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "超时"))?;
        s.tcp().set_read_timeout(Some(d))?;
        s.tcp().set_write_timeout(Some(d))
    };
    timeout(&stream)?;
    stream.write_all(request)?;
    stream.flush()?;
    let mut got = Got::default();
    let mut buf = [0u8; 8192];
    loop {
        timeout(&stream)?;
        match stream.read(&mut buf) {
            Ok(0) => {
                got.clean_end = true;
                break;
            }
            Ok(n) => {
                got.raw.extend_from_slice(&buf[..n]);
                if got.raw.len() > REPLY_LIMIT {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "回复过大"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Servers often close without TLS close_notify: `parse` then
            // accepts the reply only when a length proves it complete.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !got.raw.is_empty() => break,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

fn parse(got: &Got) -> Result<Reply, Error> {
    let raw = &got.raw;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(Error::BadReply)?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| Error::BadReply)?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .filter(|l| l.starts_with("HTTP/"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or(Error::BadReply)?;
    let mut length: Option<usize> = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Error::BadReply)?;
        let name = name.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Error::BadReply);
        }
        if name.eq_ignore_ascii_case("content-length") {
            let n: usize = value.trim().parse().map_err(|_| Error::BadReply)?;
            if length.is_some_and(|l| l != n) {
                return Err(Error::BadReply);
            }
            length = Some(n);
        }
    }
    let body = &raw[split + 4..];
    match length {
        Some(n) if body.len() != n => return Err(Error::BadReply),
        // Without a length only a clean end shows the body is whole.
        None if !got.clean_end => return Err(Error::BadReply),
        _ => {}
    }
    Ok(Reply {
        status,
        body: String::from_utf8_lossy(body).into_owned(),
    })
}

fn tls_config(
    host: &str,
    t: &Trust,
    seen: &Arc<Mutex<Option<String>>>,
) -> Result<(Arc<ClientConfig>, ServerName<'static>), Error> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let name_text = if t.name.is_empty() { host } else { &t.name };
    let name =
        ServerName::try_from(name_text.to_owned()).map_err(|_| Error::Tls(format!("无效的证书域名 {name_text}")))?;
    let webpki = if t.pin.is_empty() {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Some(
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .build()
                .map_err(|e| Error::Tls(e.to_string()))?,
        )
    } else {
        None
    };
    let verifier = Verifier {
        pin: t.pin.clone(),
        webpki,
        seen: Arc::clone(seen),
        provider: Arc::clone(&provider),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok((Arc::new(config), name))
}

fn tls_error(e: &std::io::Error, t: &Trust, seen: &Arc<Mutex<Option<String>>>) -> Error {
    let spki = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
    match spki {
        // The handshake reached our verifier and it said no.
        Some(spki) if e.to_string().contains(UNTRUSTED) => {
            if t.pin.is_empty() {
                Error::Untrusted(spki)
            } else {
                Error::PinMismatch(spki)
            }
        }
        _ => net(std::io::Error::new(e.kind(), e.to_string())),
    }
}

const UNTRUSTED: &str = "ratatoskr: untrusted";

#[derive(Debug)]
struct Verifier {
    pin: String,
    webpki: Option<Arc<WebPkiServerVerifier>>,
    seen: Arc<Mutex<Option<String>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let spki = spki_sha256(end_entity).ok_or_else(|| rustls::Error::General(UNTRUSTED.into()))?;
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(spki.clone());
        if !self.pin.is_empty() {
            return if self.pin == spki {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General(UNTRUSTED.into()))
            };
        }
        match &self.webpki {
            Some(w) => w
                .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
                .map_err(|_| rustls::Error::General(UNTRUSTED.into())),
            None => Err(rustls::Error::General(UNTRUSTED.into())),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// One DER header: tag, header length, content length.
fn der(buf: &[u8]) -> Option<(u8, usize, usize)> {
    let tag = *buf.first()?;
    let first = *buf.get(1)?;
    if first < 0x80 {
        return Some((tag, 2, usize::from(first)));
    }
    let n = usize::from(first & 0x7f);
    if n == 0 || n > 4 {
        return None;
    }
    let mut len = 0usize;
    for i in 0..n {
        len = (len << 8) | usize::from(*buf.get(2 + i)?);
    }
    Some((tag, 2 + n, len))
}

/// The DER `SubjectPublicKeyInfo` of an X.509 certificate.
fn spki_der(cert: &[u8]) -> Option<&[u8]> {
    let (tag, h, l) = der(cert)?;
    let body = cert.get(h..h + l).filter(|_| tag == 0x30)?;
    let (tag, h, l) = der(body)?;
    let mut tbs = body.get(h..h + l).filter(|_| tag == 0x30)?;
    // serial, signature, issuer, validity, subject, then the key.
    let mut field = 0;
    loop {
        let (tag, h, l) = der(tbs)?;
        let whole = tbs.get(..h + l)?;
        tbs = &tbs[h + l..];
        if tag == 0xa0 {
            continue;
        }
        field += 1;
        if field == 6 {
            return (tag == 0x30).then_some(whole);
        }
    }
}

/// SHA-256 of the certificate's public key, lowercase hex.
#[must_use]
pub fn spki_sha256(cert: &[u8]) -> Option<String> {
    let digest = ring::digest::digest(&ring::digest::SHA256, spki_der(cert)?);
    Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_lengths() {
        assert_eq!(der(&[0x30, 0x03]), Some((0x30, 2, 3)));
        assert_eq!(der(&[0x30, 0x82, 0x01, 0x00]), Some((0x30, 4, 256)));
        assert_eq!(der(&[0x30, 0x80]), None);
    }

    fn got(raw: &[u8], clean_end: bool) -> Got {
        Got {
            raw: raw.to_vec(),
            clean_end,
        }
    }

    #[test]
    fn parses_http_reply() {
        let r = parse(&got(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\n\r\n{\"a\":1}", true)).unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "{\"a\":1}"));
        assert_eq!(parse(&got(b"garbage", true)).unwrap_err(), Error::BadReply);
        let r = parse(&got(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", false)).unwrap();
        assert_eq!(r.body, "ok", "a length proves the body whole without close_notify");
    }

    #[test]
    fn broken_framing_is_rejected() {
        let bad: [(&[u8], bool); 6] = [
            (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nok", true),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nok", true),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nok",
                true,
            ),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n",
                true,
            ),
            (b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\nok", true),
            // No length and the TLS connection was cut: maybe truncated.
            (b"HTTP/1.1 200 OK\r\n\r\n{\"a\":", false),
        ];
        for (raw, clean) in bad {
            assert_eq!(
                parse(&got(raw, clean)).unwrap_err(),
                Error::BadReply,
                "{}",
                String::from_utf8_lossy(raw)
            );
        }
        let same = got(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\ncontent-length: 2\r\n\r\nok",
            true,
        );
        assert!(parse(&same).is_ok(), "a repeated equal length is fine");
    }

    #[test]
    fn a_reply_over_the_limit_is_an_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            let _ = s.write_all(&vec![b'x'; REPLY_LIMIT + 10]);
        });
        let to = Target {
            host: "127.0.0.1".into(),
            port,
            trust: None,
        };
        let e = post_form(&to, "/", "", Duration::from_secs(2)).unwrap_err();
        assert!(matches!(e, Error::Net(_, _)), "{e:?}");
    }

    #[test]
    fn a_slow_server_cannot_stretch_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            for _ in 0..40 {
                if s.write_all(b"X").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let to = Target {
            host: "127.0.0.1".into(),
            port,
            trust: None,
        };
        let start = Instant::now();
        let e = post_form(&to, "/", "", Duration::from_millis(400)).unwrap_err();
        assert!(matches!(e, Error::Net("timeout", _)), "{e:?}");
        assert!(start.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn every_resolved_address_is_tried() {
        // `localhost` may resolve to ::1 first; the listener is on IPv4.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
        });
        let tcp = connect("localhost", port, Instant::now() + Duration::from_secs(2));
        assert!(tcp.is_ok(), "{tcp:?}");
    }

    #[test]
    fn spki_of_a_minimal_certificate() {
        // cert { tbs { [0]{v3}, serial, alg, issuer, validity, subject, spki }, alg, sig }
        let spki = [0x30, 0x03, 0x02, 0x01, 0x07];
        let mut tbs = vec![0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01];
        for _ in 0..4 {
            tbs.extend_from_slice(&[0x30, 0x00]);
        }
        tbs.extend_from_slice(&spki);
        let mut tbs_seq = vec![0x30, u8::try_from(tbs.len()).unwrap()];
        tbs_seq.extend_from_slice(&tbs);
        let mut cert = vec![0x30, u8::try_from(tbs_seq.len()).unwrap()];
        cert.extend_from_slice(&tbs_seq);
        assert_eq!(spki_der(&cert), Some(&spki[..]));
        assert_eq!(spki_sha256(&cert).map(|h| h.len()), Some(64));
    }

    #[test]
    fn refused_connection_is_net_error() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let to = Target {
            host: "127.0.0.1".into(),
            port,
            trust: None,
        };
        let e = post_form(&to, "/", "", Duration::from_secs(2)).unwrap_err();
        assert!(matches!(e, Error::Net("refused", _)), "{e:?}");
    }
}
