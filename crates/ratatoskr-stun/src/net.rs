//! Sockets on a fixed local port, shared between the probe, the keepalive
//! connection and the router's DNAT. `SO_REUSEADDR` and `SO_REUSEPORT` let
//! several TCP connections leave from the same port; `SO_BINDTODEVICE`
//! keeps them on the WAN even when a proxy redirects the router's traffic.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

/// Where the session's sockets bind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bind {
    pub port: u16,
    /// WAN interface (`SO_BINDTODEVICE`, Linux only); `None` lets routing pick.
    pub device: Option<String>,
}

fn socket(bind: &Bind, kind: Type, protocol: Protocol) -> io::Result<Socket> {
    let sock = Socket::new(Domain::IPV4, kind, Some(protocol))?;
    sock.set_reuse_address(true)?;
    sock.set_reuse_port(true)?;
    bind_device(&sock, bind.device.as_deref())?;
    sock.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, bind.port)).into())?;
    Ok(sock)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind_device(sock: &Socket, device: Option<&str>) -> io::Result<()> {
    match device {
        Some(name) => sock.bind_device(Some(name.as_bytes())),
        None => Ok(()),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn bind_device(_sock: &Socket, device: Option<&str>) -> io::Result<()> {
    match device {
        Some(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "SO_BINDTODEVICE needs Linux",
        )),
        None => Ok(()),
    }
}

/// A UDP socket on the session port.
///
/// # Errors
/// Socket creation, options or bind failed (for example the port is taken
/// by a socket without `SO_REUSEPORT`).
pub fn udp(bind: &Bind) -> io::Result<UdpSocket> {
    Ok(socket(bind, Type::DGRAM, Protocol::UDP)?.into())
}

/// A TCP connection from the session port. It closes with RST
/// (`SO_LINGER` 0): a TIME_WAIT on the same four-tuple would block the next
/// connection to that server from this port.
///
/// # Errors
/// Socket setup, bind or connect failed or timed out.
pub fn tcp_connect(bind: &Bind, remote: SocketAddrV4, timeout: Duration) -> io::Result<TcpStream> {
    let sock = socket(bind, Type::STREAM, Protocol::TCP)?;
    sock.set_linger(Some(Duration::ZERO))?;
    sock.connect_timeout(&SocketAddr::V4(remote).into(), timeout)?;
    sock.set_tcp_nodelay(true)?;
    Ok(sock.into())
}

/// Checks that a port can be bound for this protocol, then releases it.
///
/// # Errors
/// The bind failed: the port is in use without `SO_REUSEPORT`.
pub fn check_port(bind: &Bind, tcp: bool) -> io::Result<()> {
    if tcp {
        let sock = socket(bind, Type::STREAM, Protocol::TCP)?;
        drop(sock);
    } else {
        drop(udp(bind)?);
    }
    Ok(())
}

/// Checks that nobody else uses `port`: a bind on all addresses without
/// `SO_REUSEPORT`, released at once. TCP sets `SO_REUSEADDR`, so closed
/// connections waiting out `TIME_WAIT` do not count, while a listener or a
/// socket bound without it does. Only meaningful while none of our own
/// live sockets sit on the port.
///
/// # Errors
/// The port is taken (`AddrInUse`) or the socket failed.
pub fn check_port_free(port: u16, tcp: bool) -> io::Result<()> {
    let (kind, protocol) = if tcp {
        (Type::STREAM, Protocol::TCP)
    } else {
        (Type::DGRAM, Protocol::UDP)
    };
    let sock = Socket::new(Domain::IPV4, kind, Some(protocol))?;
    if tcp {
        sock.set_reuse_address(true)?;
    }
    sock.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into())?;
    drop(sock);
    Ok(())
}

/// A TCP port held for a series of connections from one local port: a
/// bound, unconnected socket keeps the kernel from handing the port out.
#[derive(Debug)]
pub struct PortHold {
    _sock: Socket,
    pub port: u16,
}

/// Binds `bind` (port 0: a free one) and holds it.
///
/// # Errors
/// Socket setup or bind failed.
pub fn hold_tcp_port(bind: &Bind) -> io::Result<PortHold> {
    let sock = socket(bind, Type::STREAM, Protocol::TCP)?;
    let port = sock
        .local_addr()?
        .as_socket()
        .map(|a| a.port())
        .ok_or_else(|| io::Error::other("no local port"))?;
    Ok(PortHold { _sock: sock, port })
}

/// `host[:port]` to an IPv4 address; `default_port` when no port is given.
///
/// # Errors
/// Bad syntax, resolution failure or no IPv4 address.
pub fn resolve(server: &str, default_port: u16) -> io::Result<SocketAddrV4> {
    let (host, port) = split_host_port(server, default_port)?;
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(SocketAddrV4::new(ip, port));
    }
    (host, port)
        .to_socket_addrs()?
        .find_map(|addr| match addr {
            SocketAddr::V4(v4) => Some(v4),
            SocketAddr::V6(_) => None,
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no IPv4 address"))
}

/// Splits `host[:port]`: the port is decimal digits only (leading zeros
/// count for nothing) of 1-65535. IPv6 addresses, bracketed or not, are
/// refused: sessions are IPv4 only.
///
/// # Errors
/// Empty host, a host with `:`, `[` or `]`, or a bad port.
pub fn split_host_port(server: &str, default_port: u16) -> io::Result<(&str, u16)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "expected host[:port]");
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            (host, port.parse::<u16>().map_err(|_| bad())?)
        }
        None => (server, default_port),
    };
    if host.is_empty() || port == 0 || host.contains([':', '[', ']']) {
        return Err(bad());
    }
    Ok((host, port))
}

/// The endpoint a `host[:port]` entry names, for telling duplicates apart:
/// the host trimmed, in lower case and without a final dot, and the port as
/// a number, `default_port` when none is given. `stun.example.com`,
/// `STUN.example.com.:3478` and `stun.example.com:03478` are one endpoint
/// with a default of 3478. `None` when the entry does not parse.
#[must_use]
pub fn endpoint(server: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = split_host_port(server.trim(), default_port).ok()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port() {
        assert_eq!(
            split_host_port("stun.example.org", 3478).unwrap(),
            ("stun.example.org", 3478)
        );
        assert_eq!(
            split_host_port("stun.example.org:19302", 3478).unwrap(),
            ("stun.example.org", 19302)
        );
        assert!(split_host_port(":3478", 3478).is_err());
        assert!(split_host_port("a:0", 3478).is_err());
        assert!(split_host_port("a:b:1", 3478).is_err());
        assert!(split_host_port("a:x", 3478).is_err());
        assert!(split_host_port("a:+3478", 3478).is_err());
        assert!(split_host_port("a:", 3478).is_err());
        assert!(split_host_port("[2001:db8::1]:3478", 3478).is_err());
        assert!(split_host_port("[2001:db8::1]", 3478).is_err());
        assert!(split_host_port("[a]:3478", 3478).is_err());
        assert_eq!(split_host_port("a:03478", 1).unwrap(), ("a", 3478));
        assert_eq!(resolve("127.0.0.1:9", 1).unwrap(), "127.0.0.1:9".parse().unwrap());
    }

    #[test]
    fn one_endpoint_has_one_key() {
        let stun = |s: &str| endpoint(s, 3478);
        let key = Some(("stun.example.com".to_owned(), 3478));
        for s in [
            "stun.example.com",
            "stun.example.com:3478",
            "stun.example.com:03478",
            "STUN.Example.com",
            " stun.example.com.:3478 ",
        ] {
            assert_eq!(stun(s), key, "{s}");
        }
        assert_eq!(
            stun("stun.example.com:19302"),
            Some(("stun.example.com".to_owned(), 19302))
        );
        assert_eq!(stun("[2001:db8::1]:3478"), None);
        assert_eq!(stun("."), None);
        // Keepalive hosts default to port 80.
        let http = |s: &str| endpoint(s, 80);
        assert_eq!(http("example.com"), http("example.com:80"));
        assert_eq!(http("example.com"), http("example.com:0080"));
        assert_ne!(http("example.com"), http("example.com:3478"));
    }

    #[test]
    fn a_taken_port_is_not_free() {
        let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        assert!(check_port_free(port, true).is_err());
        let udp = UdpSocket::bind("0.0.0.0:0").unwrap();
        let uport = udp.local_addr().unwrap().port();
        assert!(check_port_free(uport, false).is_err());
        drop((taken, udp));
        assert!(check_port_free(port, true).is_ok());
    }

    #[test]
    fn a_closed_connection_does_not_take_the_port() {
        let port = hold_tcp_port(&Bind::default()).unwrap().port;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(remote) = server.local_addr().unwrap() else {
            unreachable!()
        };
        let bind = Bind { port, device: None };
        let conn = tcp_connect(&bind, remote, Duration::from_secs(2)).unwrap();
        let (peer, _) = server.accept().unwrap();
        // We close first: our side waits out TIME_WAIT on the port.
        drop(conn);
        std::thread::sleep(Duration::from_millis(50));
        drop(peer);
        assert!(check_port_free(port, true).is_ok());
    }

    #[test]
    fn a_held_port_serves_several_connections() {
        let hold = hold_tcp_port(&Bind::default()).unwrap();
        assert_ne!(hold.port, 0);
        let mut ports = Vec::new();
        for _ in 0..2 {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let remote = match server.local_addr().unwrap() {
                SocketAddr::V4(v4) => v4,
                SocketAddr::V6(_) => unreachable!(),
            };
            let bind = Bind {
                port: hold.port,
                device: None,
            };
            let conn = tcp_connect(&bind, remote, Duration::from_secs(2)).unwrap();
            let (_, peer) = server.accept().unwrap();
            ports.push(peer.port());
            drop(conn);
        }
        assert_eq!(
            ports,
            [hold.port, hold.port],
            "both connections leave from the held port"
        );
    }

    #[test]
    fn two_tcp_sockets_share_a_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let remote = match listener.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            SocketAddr::V6(_) => unreachable!(),
        };
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let bind = Bind { port, device: None };
        let a = tcp_connect(&bind, remote, Duration::from_secs(2)).unwrap();
        let (_peer_a, _) = listener.accept().unwrap();
        let b = tcp_connect(&bind, remote, Duration::from_secs(2));
        // Same four-tuple is refused; a different remote on the same port works.
        assert!(b.is_err());
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other_addr = match other.local_addr().unwrap() {
            SocketAddr::V4(v4) => v4,
            SocketAddr::V6(_) => unreachable!(),
        };
        let c = tcp_connect(&bind, other_addr, Duration::from_secs(2)).unwrap();
        assert_eq!(a.local_addr().unwrap().port(), c.local_addr().unwrap().port());
    }
}
