//! Binding probes over UDP and TCP, failover across a server list, and the
//! agreement check: a mapping counts only when enough servers report it.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use crate::codec::{self, BindingResponse, ChangeRequest, DecodeError, TransactionId};
use crate::net::{self, Bind};

/// Default STUN port when a server entry has none.
pub const DEFAULT_PORT: u16 = 3478;
/// First retransmission of a UDP request (RFC 8489 RTO), doubled each time.
const UDP_RTO: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// Why one probe to one server failed.
#[derive(Debug)]
pub enum ProbeError {
    Resolve(io::Error),
    Io(io::Error),
    Timeout,
    Decode(DecodeError),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resolve(e) => write!(f, "resolve: {e}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Timeout => f.write_str("timed out"),
            Self::Decode(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ProbeError {}

impl From<io::Error> for ProbeError {
    fn from(e: io::Error) -> Self {
        if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
            Self::Timeout
        } else {
            Self::Io(e)
        }
    }
}

/// A random transaction ID from the kernel.
///
/// # Errors
/// `/dev/urandom` cannot be read.
pub fn transaction_id() -> io::Result<TransactionId> {
    let mut id = [0u8; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut id)?;
    Ok(id)
}

/// One Binding over an existing UDP socket. Retransmits with a doubling RTO
/// until `timeout`. Responses are matched by transaction ID only, so a
/// CHANGE-REQUEST answer from the alternate address counts.
///
/// # Errors
/// I/O, timeout, or an error response.
pub fn udp_binding(
    sock: &UdpSocket,
    server: SocketAddrV4,
    change: ChangeRequest,
    timeout: Duration,
) -> Result<BindingResponse, ProbeError> {
    let id = transaction_id()?;
    let request = codec::binding_request(&id, change);
    let deadline = Instant::now() + timeout;
    let mut rto = UDP_RTO.min(timeout);
    let mut buf = [0u8; codec::MAX_MESSAGE];
    loop {
        sock.send_to(&request, server)?;
        let resend_at = (Instant::now() + rto).min(deadline);
        loop {
            let now = Instant::now();
            if now >= resend_at {
                break;
            }
            sock.set_read_timeout(Some(resend_at - now))?;
            let len = match sock.recv_from(&mut buf) {
                Ok((len, _from)) => len,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
                // ICMP unreachable from an earlier send shows up here on Linux.
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => continue,
                Err(e) => return Err(e.into()),
            };
            match codec::decode_response(&buf[..len], &id) {
                Ok(resp) => return Ok(resp),
                Err(DecodeError::Unrelated | DecodeError::NotStun | DecodeError::Short) => {}
                Err(e) => return Err(ProbeError::Decode(e)),
            }
        }
        if Instant::now() >= deadline {
            return Err(ProbeError::Timeout);
        }
        rto = rto.saturating_mul(2);
    }
}

/// One Binding over a new TCP connection from the session port.
///
/// # Errors
/// Connect, I/O, timeout, or a bad response.
pub fn tcp_binding(bind: &Bind, server: SocketAddrV4, timeout: Duration) -> Result<BindingResponse, ProbeError> {
    let deadline = Instant::now() + timeout;
    let mut stream = net::tcp_connect(bind, server, timeout)?;
    let id = transaction_id()?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(&codec::binding_request(&id, ChangeRequest::default()))?;
    let mut buf = vec![0u8; codec::HEADER_LEN];
    read_full(&mut stream, &mut buf, deadline)?;
    let total = codec::message_len(&buf).map_err(ProbeError::Decode)?;
    buf.resize(total, 0);
    read_full(&mut stream, &mut buf[codec::HEADER_LEN..], deadline)?;
    codec::decode_response(&buf, &id).map_err(ProbeError::Decode)
}

fn remaining(deadline: Instant) -> Result<Duration, ProbeError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(ProbeError::Timeout)
    } else {
        Ok(left)
    }
}

fn read_full(stream: &mut std::net::TcpStream, buf: &mut [u8], deadline: Instant) -> Result<(), ProbeError> {
    let mut filled = 0;
    while filled < buf.len() {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(ProbeError::Io(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// One server's answer in a probe round.
#[derive(Debug)]
pub struct Attempt {
    pub server: String,
    pub result: Result<SocketAddrV4, ProbeError>,
}

/// The result of a probe round over a server list.
#[derive(Debug)]
pub struct Round {
    /// The mapping reported by at least `need` servers.
    pub mapped: Option<SocketAddrV4>,
    /// Servers that reported `mapped`.
    pub agreeing: Vec<String>,
    pub attempts: Vec<Attempt>,
}

impl Round {
    /// Different servers reported different mappings: the NAT maps per
    /// destination, so the mapping is useless for inbound traffic.
    #[must_use]
    pub fn inconsistent(&self) -> bool {
        let mut seen: Option<SocketAddrV4> = None;
        for addr in self.attempts.iter().filter_map(|a| a.result.as_ref().ok()) {
            match seen {
                Some(prev) if prev != *addr => return true,
                _ => seen = Some(*addr),
            }
        }
        false
    }
}

/// Where a probe round sends its requests.
pub trait Prober {
    /// One Binding to `server`.
    ///
    /// # Errors
    /// Any failure of that one probe.
    fn binding(&mut self, server: SocketAddrV4) -> Result<SocketAddrV4, ProbeError>;
}

/// TCP probes from the session port.
pub struct TcpProber<'a> {
    pub bind: &'a Bind,
    pub timeout: Duration,
}

impl Prober for TcpProber<'_> {
    fn binding(&mut self, server: SocketAddrV4) -> Result<SocketAddrV4, ProbeError> {
        tcp_binding(self.bind, server, self.timeout).map(|r| r.mapped)
    }
}

/// UDP probes over the session socket.
pub struct UdpProber<'a> {
    pub sock: &'a UdpSocket,
    pub timeout: Duration,
}

impl Prober for UdpProber<'_> {
    fn binding(&mut self, server: SocketAddrV4) -> Result<SocketAddrV4, ProbeError> {
        udp_binding(self.sock, server, ChangeRequest::default(), self.timeout).map(|r| r.mapped)
    }
}

/// Asks servers in order until `need` of them agree on one mapping, at most
/// `need + 2` answers, so one bad server cannot block agreement but a NAT
/// that maps per destination stops the round early. Each endpoint is asked
/// once: a server listed twice, or two names for one address, is one vote.
pub fn round(prober: &mut dyn Prober, servers: &[String], need: usize) -> Round {
    let need = need.max(1);
    let mut attempts: Vec<Attempt> = Vec::new();
    let mut asked: Vec<SocketAddrV4> = Vec::new();
    let mut answers = 0;
    for server in servers {
        let result = match net::resolve(server, DEFAULT_PORT) {
            Ok(addr) if asked.contains(&addr) => continue,
            Ok(addr) => {
                asked.push(addr);
                prober.binding(addr)
            }
            Err(e) => Err(ProbeError::Resolve(e)),
        };
        if result.is_ok() {
            answers += 1;
        }
        attempts.push(Attempt {
            server: server.clone(),
            result,
        });
        if let Some(mapped) = agreed(&attempts, need) {
            let agreeing = attempts
                .iter()
                .filter(|a| a.result.as_ref().is_ok_and(|m| *m == mapped))
                .map(|a| a.server.clone())
                .collect();
            return Round {
                mapped: Some(mapped),
                agreeing,
                attempts,
            };
        }
        if answers >= need + 2 {
            break;
        }
    }
    Round {
        mapped: None,
        agreeing: Vec::new(),
        attempts,
    }
}

fn agreed(attempts: &[Attempt], need: usize) -> Option<SocketAddrV4> {
    let ok: Vec<SocketAddrV4> = attempts
        .iter()
        .filter_map(|a| a.result.as_ref().ok().copied())
        .collect();
    ok.iter()
        .copied()
        .find(|m| ok.iter().filter(|x| *x == m).count() >= need)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;

    struct Fake(HashMap<SocketAddrV4, Option<SocketAddrV4>>, Vec<SocketAddrV4>);

    impl Prober for Fake {
        fn binding(&mut self, server: SocketAddrV4) -> Result<SocketAddrV4, ProbeError> {
            self.1.push(server);
            self.0.get(&server).copied().flatten().ok_or(ProbeError::Timeout)
        }
    }

    fn sa(last: u8, port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, last), port)
    }

    fn list(n: u8) -> Vec<String> {
        (1..=n).map(|i| format!("192.0.2.{i}:3478")).collect()
    }

    #[test]
    fn agreement_skips_dead_servers() {
        let mapped = sa(200, 40000);
        let fake = HashMap::from([
            (sa(1, 3478), None),
            (sa(2, 3478), Some(mapped)),
            (sa(3, 3478), Some(mapped)),
        ]);
        let mut p = Fake(fake, Vec::new());
        let r = round(&mut p, &list(4), 2);
        assert_eq!(r.mapped, Some(mapped));
        assert_eq!(r.agreeing, vec!["192.0.2.2:3478", "192.0.2.3:3478"]);
        assert_eq!(p.1.len(), 3, "stops once two agree");
        assert!(!r.inconsistent());
    }

    #[test]
    fn symmetric_nat_stops_early() {
        let fake = HashMap::from([
            (sa(1, 3478), Some(sa(200, 1))),
            (sa(2, 3478), Some(sa(200, 2))),
            (sa(3, 3478), Some(sa(200, 3))),
            (sa(4, 3478), Some(sa(200, 4))),
        ]);
        let mut p = Fake(fake, Vec::new());
        let r = round(&mut p, &list(6), 2);
        assert_eq!(r.mapped, None);
        assert!(r.inconsistent());
        assert_eq!(p.1.len(), 4);
    }

    #[test]
    fn one_endpoint_is_one_vote() {
        let mapped = sa(200, 40000);
        let fake = HashMap::from([(sa(2, 3478), Some(mapped)), (sa(3, 3478), Some(mapped))]);
        let mut p = Fake(fake, Vec::new());
        // Listed twice, and once more without the default port.
        let same: Vec<String> = ["192.0.2.2:3478", "192.0.2.2:3478", "192.0.2.2"]
            .map(String::from)
            .to_vec();
        let r = round(&mut p, &same, 2);
        assert_eq!(r.mapped, None, "one server cannot agree with itself");
        assert_eq!(p.1, [sa(2, 3478)], "asked once");
        let mut two = same;
        two.push("192.0.2.3".into());
        let r = round(&mut p, &two, 2);
        assert_eq!(r.mapped, Some(mapped));
        assert_eq!(r.agreeing, ["192.0.2.2:3478", "192.0.2.3"]);
    }

    #[test]
    fn single_server_mode() {
        let fake = HashMap::from([(sa(1, 3478), Some(sa(200, 7)))]);
        let r = round(&mut Fake(fake, Vec::new()), &list(3), 1);
        assert_eq!(r.mapped, Some(sa(200, 7)));
    }

    #[test]
    fn udp_against_local_server() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = match server.local_addr().unwrap() {
            std::net::SocketAddr::V4(v4) => v4,
            std::net::SocketAddr::V6(_) => unreachable!(),
        };
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            // Drop the first request to exercise the retransmission.
            let _ = server.recv_from(&mut buf).unwrap();
            let (len, from) = server.recv_from(&mut buf).unwrap();
            assert_eq!(len, 20);
            let from = match from {
                std::net::SocketAddr::V4(v4) => v4,
                std::net::SocketAddr::V6(_) => unreachable!(),
            };
            let mut resp = vec![0x01, 0x01, 0, 12];
            resp.extend_from_slice(&buf[4..20]);
            resp.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
            resp.extend_from_slice(&(from.port() ^ 0x2112).to_be_bytes());
            resp.extend_from_slice(&(u32::from(*from.ip()) ^ codec::MAGIC_COOKIE).to_be_bytes());
            server.send_to(&resp, from).unwrap();
        });
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let resp = udp_binding(&sock, server_addr, ChangeRequest::default(), Duration::from_secs(3)).unwrap();
        handle.join().unwrap();
        assert_eq!(std::net::SocketAddr::V4(resp.mapped), sock.local_addr().unwrap());
    }

    #[test]
    fn tcp_against_local_server_with_split_frames() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server_addr = match listener.local_addr().unwrap() {
            std::net::SocketAddr::V4(v4) => v4,
            std::net::SocketAddr::V6(_) => unreachable!(),
        };
        let handle = std::thread::spawn(move || {
            let (mut s, from) = listener.accept().unwrap();
            let from = match from {
                std::net::SocketAddr::V4(v4) => v4,
                std::net::SocketAddr::V6(_) => unreachable!(),
            };
            let mut req = [0u8; 20];
            s.read_exact(&mut req).unwrap();
            let mut resp = vec![0x01, 0x01, 0, 12];
            resp.extend_from_slice(&req[4..20]);
            resp.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
            resp.extend_from_slice(&(from.port() ^ 0x2112).to_be_bytes());
            resp.extend_from_slice(&(u32::from(*from.ip()) ^ codec::MAGIC_COOKIE).to_be_bytes());
            // Header and attribute in separate segments.
            s.write_all(&resp[..10]).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(50));
            s.write_all(&resp[10..]).unwrap();
            from
        });
        let bind = Bind::default();
        let mut prober = TcpProber {
            bind: &bind,
            timeout: Duration::from_secs(3),
        };
        let mapped = prober.binding(server_addr).unwrap();
        let from = handle.join().unwrap();
        assert_eq!(mapped, from);
    }
}
