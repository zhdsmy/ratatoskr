//! A small HTTP/1.0 client for one-shot form POSTs to a LAN host, with our
//! own certificate check. ureq cannot pin a public key or verify a name
//! other than the address it connects to; DSM needs both (a self-signed
//! certificate, or a public one for a domain while we connect by IP).
//!
//! HTTP/1.0 keeps the server from chunking the reply; each request is its
//! own connection.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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
    /// The reply is not HTTP.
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

/// POSTs a form to `http(s)://host:port/path`.
///
/// # Errors
/// See [`Error`].
pub fn post_form(to: &Target, path: &str, form: &str, timeout: Duration) -> Result<Reply, Error> {
    let (host, port) = (to.host.as_str(), to.port);
    let tcp = connect(host, port, timeout)?;
    let request = format!(
        "POST {path} HTTP/1.0\r\nHost: {host}:{port}\r\nUser-Agent: ratatoskr/{}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
        crate::VERSION,
        form.len()
    );
    let raw = match &to.trust {
        None => exchange(tcp, request.as_bytes()).map_err(net)?,
        Some(t) => {
            let seen = Arc::new(Mutex::new(None));
            let (config, name) = tls_config(host, t, &seen)?;
            let conn = ClientConnection::new(config, name).map_err(|e| Error::Tls(e.to_string()))?;
            let stream = StreamOwned::new(conn, tcp);
            exchange(stream, request.as_bytes()).map_err(|e| tls_error(&e, t, &seen))?
        }
    };
    parse(&raw)
}

fn connect(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, Error> {
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Net("dns", format!("解析 {host}：{e}")))?
        .next()
        .ok_or_else(|| Error::Net("dns", format!("解析 {host}：没有地址")))?;
    let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(net)?;
    tcp.set_read_timeout(Some(timeout)).map_err(net)?;
    tcp.set_write_timeout(Some(timeout)).map_err(net)?;
    Ok(tcp)
}

fn net(e: std::io::Error) -> Error {
    use std::io::ErrorKind as K;
    let code = match e.kind() {
        K::ConnectionRefused => "refused",
        K::TimedOut | K::WouldBlock => "timeout",
        _ => "error",
    };
    Error::Net(code, e.to_string())
}

fn exchange(mut stream: impl Read + Write, request: &[u8]) -> std::io::Result<Vec<u8>> {
    stream.write_all(request)?;
    stream.flush()?;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > REPLY_LIMIT {
                    break;
                }
            }
            // Servers often close without TLS close_notify.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !out.is_empty() => break,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

fn parse(raw: &[u8]) -> Result<Reply, Error> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(Error::BadReply)?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| Error::BadReply)?;
    let status = head
        .lines()
        .next()
        .filter(|l| l.starts_with("HTTP/"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or(Error::BadReply)?;
    Ok(Reply {
        status,
        body: String::from_utf8_lossy(&raw[split + 4..]).into_owned(),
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

    #[test]
    fn parses_http_reply() {
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\n\r\n{\"a\":1}").unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "{\"a\":1}"));
        assert_eq!(parse(b"garbage").unwrap_err(), Error::BadReply);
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
