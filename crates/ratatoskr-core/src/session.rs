//! One STUN session per rule: find the mapping, keep it alive, and notice
//! when it changes.
//!
//! TCP keeps one HTTP connection open from the rule's port (the NAT keeps
//! the mapping while a connection uses it) and probes from the same port.
//! UDP keeps one socket and sends a Binding every keepalive interval; a
//! different answer triggers a full round. Both run a full round every probe
//! interval to catch silent changes.

use std::io::{Read, Write};
use std::net::{SocketAddrV4, TcpStream, UdpSocket};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use ratatoskr_stun::{Bind, ChangeRequest, Round, TcpProber, UdpProber, net, probe};

use crate::config::{Proto, Rule};

const MAX_RETRY: Duration = Duration::from_secs(600);
const UDP_MISSES: u32 = 3;
const HTTP_PORT: u16 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub keepalive: Duration,
    pub probe: Duration,
    pub retry: Duration,
}

impl Timing {
    #[must_use]
    pub fn of(rule: &Rule) -> Self {
        let s = |v: u32| Duration::from_secs(u64::from(v.max(1)));
        Self {
            keepalive: s(rule.keepalive_interval),
            probe: s(rule.probe_interval),
            retry: s(rule.retry_interval),
        }
    }

    fn backoff(&self, failures: u32) -> Duration {
        self.retry
            .saturating_mul(1 << failures.saturating_sub(1).min(10))
            .min(MAX_RETRY)
    }
}

/// An accepted mapping and the servers that reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    pub addr: SocketAddrV4,
    pub servers: Vec<String>,
}

/// What a keepalive found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ka {
    Alive,
    /// The mapping may have changed (connection rebuilt, different answer).
    Reprobe(String),
    Down(String),
}

pub trait Transport {
    /// A full probe round.
    ///
    /// # Errors
    /// No mapping was accepted; the reason in Chinese.
    fn round(&mut self) -> Result<Mapped, String>;
    fn keepalive(&mut self) -> Ka;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctl {
    Probe,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    Mapped(Mapped),
    ProbeFailed(String),
    Keepalive(Result<(), String>),
    /// The keepalive succeeded but suggests the mapping may have changed.
    Reprobe(String),
}

/// Runs until `Ctl::Stop` or the sender is dropped.
pub fn run(t: &mut dyn Transport, timing: Timing, ctl: &Receiver<Ctl>, report: &mut dyn FnMut(Report)) {
    let start = Instant::now();
    let (mut ka_due, mut probe_due) = (start, start);
    let (mut probe_failures, mut ka_failures) = (0u32, 0u32);
    loop {
        if Instant::now() >= ka_due {
            let ka = t.keepalive();
            let now = Instant::now();
            if let Ka::Down(e) = ka {
                ka_failures += 1;
                ka_due = now + timing.backoff(ka_failures).min(timing.keepalive.max(timing.retry));
                report(Report::Keepalive(Err(e)));
            } else {
                ka_failures = 0;
                ka_due = now + timing.keepalive;
                if let Ka::Reprobe(why) = ka {
                    probe_due = probe_due.min(now);
                    report(Report::Reprobe(why));
                } else {
                    report(Report::Keepalive(Ok(())));
                }
            }
        }
        if Instant::now() >= probe_due {
            let result = t.round();
            let now = Instant::now();
            match result {
                Ok(m) => {
                    probe_failures = 0;
                    probe_due = now + timing.probe;
                    report(Report::Mapped(m));
                }
                Err(e) => {
                    probe_failures += 1;
                    probe_due = now + timing.backoff(probe_failures);
                    report(Report::ProbeFailed(e));
                }
            }
        }
        let wait = ka_due.min(probe_due).saturating_duration_since(Instant::now());
        match ctl.recv_timeout(wait) {
            Ok(Ctl::Probe) => probe_due = Instant::now(),
            Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Servers that must agree: two when validation is on and two exist.
#[must_use]
pub fn need(validate: bool, servers: usize) -> usize {
    if validate && servers >= 2 { 2 } else { 1 }
}

fn accept(r: Round, need: usize) -> Result<Mapped, String> {
    if let Some(addr) = r.mapped {
        return Ok(Mapped {
            addr,
            servers: r.agreeing,
        });
    }
    if r.inconsistent() {
        return Err("各 STUN 服务器返回的映射不同：NAT 按目标分配端口，无法用于入站".into());
    }
    let answered = r.attempts.iter().filter(|a| a.result.is_ok()).count();
    if answered > 0 {
        return Err(format!("只有 {answered} 台服务器应答，需要 {need} 台一致"));
    }
    let why: Vec<String> = r
        .attempts
        .iter()
        .take(3)
        .filter_map(|a| a.result.as_ref().err().map(|e| format!("{}：{e}", a.server)))
        .collect();
    if why.is_empty() {
        Err("没有可用的 STUN 服务器".into())
    } else {
        Err(format!("STUN 无应答（{}）", why.join("；")))
    }
}

pub struct TcpTransport {
    pub bind: Bind,
    pub servers: Vec<String>,
    pub hosts: Vec<String>,
    pub need: usize,
    pub timeout: Duration,
    conn: Option<(TcpStream, String)>,
    next_host: usize,
}

impl TcpTransport {
    #[must_use]
    pub fn new(bind: Bind, servers: Vec<String>, hosts: Vec<String>, need: usize, timeout: Duration) -> Self {
        Self {
            bind,
            servers,
            hosts,
            need,
            timeout,
            conn: None,
            next_host: 0,
        }
    }

    fn connect(&self, host: &str) -> Result<TcpStream, String> {
        let addr = net::resolve(host, HTTP_PORT).map_err(|e| format!("{host}：{e}"))?;
        let mut stream = net::tcp_connect(&self.bind, addr, self.timeout).map_err(|e| format!("{host}：{e}"))?;
        ping(&mut stream, host, self.timeout).map_err(|e| format!("{host}：{e}"))?;
        Ok(stream)
    }
}

/// One `HEAD /` on a kept-alive connection; reads the response headers.
fn ping(stream: &mut TcpStream, host: &str, timeout: Duration) -> std::io::Result<()> {
    let name = net::split_host_port(host, HTTP_PORT).map_or(host, |(h, _)| h);
    let req = format!("HEAD / HTTP/1.1\r\nHost: {name}\r\nUser-Agent: ratatoskr\r\nConnection: keep-alive\r\n\r\n");
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(req.as_bytes())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "连接已关闭"));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 16 * 1024 {
            break;
        }
    }
    Ok(())
}

impl Transport for TcpTransport {
    fn round(&mut self) -> Result<Mapped, String> {
        let mut prober = TcpProber {
            bind: &self.bind,
            timeout: self.timeout,
        };
        accept(probe::round(&mut prober, &self.servers, self.need), self.need)
    }

    fn keepalive(&mut self) -> Ka {
        if let Some((stream, host)) = &mut self.conn {
            if ping(stream, host, self.timeout).is_ok() {
                return Ka::Alive;
            }
            self.conn = None;
        }
        let mut last = "没有保活主机".to_owned();
        for i in 0..self.hosts.len() {
            let idx = (self.next_host + i) % self.hosts.len();
            let host = self.hosts[idx].clone();
            match self.connect(&host) {
                Ok(stream) => {
                    self.next_host = idx;
                    self.conn = Some((stream, host.clone()));
                    return Ka::Reprobe(format!("保活连接已建立（{host}）"));
                }
                Err(e) => last = e,
            }
        }
        Ka::Down(last)
    }
}

pub struct UdpTransport {
    pub bind: Bind,
    pub servers: Vec<String>,
    pub need: usize,
    pub timeout: Duration,
    sock: Option<UdpSocket>,
    current: Option<SocketAddrV4>,
    next: usize,
    misses: u32,
}

impl UdpTransport {
    #[must_use]
    pub fn new(bind: Bind, servers: Vec<String>, need: usize, timeout: Duration) -> Self {
        Self {
            bind,
            servers,
            need,
            timeout,
            sock: None,
            current: None,
            next: 0,
            misses: 0,
        }
    }

    /// The socket, created on first use and after an I/O error (the WAN
    /// interface may have been recreated).
    fn sock(&mut self) -> Result<&UdpSocket, String> {
        if self.sock.is_none() {
            self.sock = Some(net::udp(&self.bind).map_err(|e| format!("绑定 UDP {}：{e}", self.bind.port))?);
        }
        self.sock.as_ref().ok_or_else(String::new)
    }
}

impl Transport for UdpTransport {
    fn round(&mut self) -> Result<Mapped, String> {
        let timeout = self.timeout;
        let (servers, need) = (self.servers.clone(), self.need);
        let sock = self.sock()?;
        let mut prober = UdpProber { sock, timeout };
        let round = probe::round(&mut prober, &servers, need);
        if round
            .attempts
            .iter()
            .any(|a| matches!(a.result, Err(probe::ProbeError::Io(_))))
        {
            self.sock = None;
        }
        let m = accept(round, need)?;
        self.current = Some(m.addr);
        Ok(m)
    }

    fn keepalive(&mut self) -> Ka {
        if self.servers.is_empty() {
            return Ka::Down("没有 STUN 服务器".into());
        }
        let server = self.servers[self.next % self.servers.len()].clone();
        self.next = self.next.wrapping_add(1);
        let timeout = self.timeout;
        let result = net::resolve(&server, probe::DEFAULT_PORT)
            .map_err(|e| e.to_string())
            .and_then(|addr| {
                let sock = self.sock()?;
                probe::udp_binding(sock, addr, ChangeRequest::default(), timeout).map_err(|e| {
                    if matches!(e, probe::ProbeError::Io(_)) {
                        self.sock = None;
                    }
                    e.to_string()
                })
            });
        match result {
            Ok(resp) => {
                self.misses = 0;
                match self.current {
                    Some(cur) if cur != resp.mapped => {
                        Ka::Reprobe(format!("{server} 返回了不同的映射 {}", resp.mapped))
                    }
                    _ => Ka::Alive,
                }
            }
            Err(e) => {
                self.misses += 1;
                if self.misses >= UDP_MISSES {
                    self.misses = 0;
                    Ka::Down(format!("{server}：{e}"))
                } else {
                    Ka::Alive
                }
            }
        }
    }
}

/// The transport for a rule.
#[must_use]
pub fn transport(
    rule: &Rule,
    device: Option<String>,
    servers: Vec<String>,
    hosts: Vec<String>,
    validate: bool,
) -> Box<dyn Transport + Send> {
    let bind = Bind {
        port: rule.local_port,
        device,
    };
    let need = need(validate, servers.len());
    let timeout = Duration::from_secs(u64::from(rule.timeout.max(1)));
    match rule.proto {
        Proto::Tcp => Box::new(TcpTransport::new(bind, servers, hosts, need, timeout)),
        Proto::Udp => Box::new(UdpTransport::new(bind, servers, need, timeout)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    struct Fake {
        rounds: Vec<Result<Mapped, String>>,
        kas: Vec<Ka>,
        calls: Vec<&'static str>,
    }

    impl Transport for Fake {
        fn round(&mut self) -> Result<Mapped, String> {
            self.calls.push("round");
            if self.rounds.is_empty() {
                Err("none".into())
            } else {
                self.rounds.remove(0)
            }
        }
        fn keepalive(&mut self) -> Ka {
            self.calls.push("ka");
            if self.kas.is_empty() {
                Ka::Alive
            } else {
                self.kas.remove(0)
            }
        }
    }

    fn mapped(port: u16) -> Mapped {
        Mapped {
            addr: SocketAddrV4::new([203, 0, 113, 5].into(), port),
            servers: vec!["a".into(), "b".into()],
        }
    }

    #[test]
    fn keepalive_first_then_probe_and_reprobe_on_request() {
        let mut fake = Fake {
            rounds: vec![Ok(mapped(40000)), Err("down".into()), Ok(mapped(40002))],
            kas: vec![Ka::Reprobe("连接已建立".into())],
            calls: vec![],
        };
        let timing = Timing {
            keepalive: Duration::from_secs(60),
            probe: Duration::from_secs(60),
            retry: Duration::from_millis(20),
        };
        let (tx, rx) = mpsc::channel();
        let mut reports = Vec::new();
        let ctl = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            tx.send(Ctl::Probe).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            tx.send(Ctl::Stop).unwrap();
        });
        run(&mut fake, timing, &rx, &mut |r| reports.push(r));
        ctl.join().unwrap();
        assert_eq!(fake.calls, ["ka", "round", "round", "round"]);
        assert_eq!(
            reports,
            [
                Report::Reprobe("连接已建立".into()),
                Report::Mapped(mapped(40000)),
                Report::ProbeFailed("down".into()),
                Report::Mapped(mapped(40002)),
            ]
        );
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let t = Timing {
            keepalive: Duration::from_secs(25),
            probe: Duration::from_secs(300),
            retry: Duration::from_secs(10),
        };
        assert_eq!(t.backoff(1), Duration::from_secs(10));
        assert_eq!(t.backoff(3), Duration::from_secs(40));
        assert_eq!(t.backoff(30), MAX_RETRY);
        assert_eq!(need(true, 1), 1);
        assert_eq!(need(true, 5), 2);
        assert_eq!(need(false, 5), 1);
    }

    #[test]
    fn tcp_keepalive_against_local_http() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            for _ in 0..2 {
                let mut req = Vec::new();
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                }
                assert!(req.starts_with(b"HEAD / HTTP/1.1\r\nHost: 127.0.0.1\r\n"));
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
            }
        });
        let mut t = TcpTransport::new(Bind::default(), vec![], vec![host], 1, Duration::from_secs(2));
        assert!(matches!(t.keepalive(), Ka::Reprobe(_)));
        assert_eq!(t.keepalive(), Ka::Alive);
        server.join().unwrap();
        // The server has closed: the next keepalive reconnects and fails.
        assert!(matches!(t.keepalive(), Ka::Down(_)));
    }
}
