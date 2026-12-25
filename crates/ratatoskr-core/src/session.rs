//! One STUN session per rule: find the mapping, keep it alive, and notice
//! when it changes.
//!
//! TCP keeps one HTTP connection open from the rule's port (the NAT keeps
//! the mapping while a connection uses it) and probes from the same port.
//! UDP keeps one socket and sends a Binding every keepalive interval; a
//! different answer triggers a full round. Both run a full round every probe
//! interval to catch silent changes.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use ratatoskr_stun::{Bind, Budget, ChangeRequest, Round, TcpProber, UdpProber, net, probe};

use crate::config::{KEEPALIVE_PORT as HTTP_PORT, Proto, Rule};

const MAX_RETRY: Duration = Duration::from_secs(600);
const UDP_MISSES: u32 = 3;
/// A probe round takes at most this many probe timeouts.
const ROUND_PROBES: u32 = 6;
/// Largest keepalive response head.
const HEAD_LIMIT: usize = 16 * 1024;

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
    /// A full probe round, within `budget`: its deadline is the next
    /// keepalive, its halt check a stop request.
    ///
    /// # Errors
    /// No mapping was accepted; the reason in Chinese.
    fn round(&mut self, budget: &Budget<'_>) -> Result<Mapped, String>;
    /// One keepalive, within `budget`: however many hosts fail to answer,
    /// it ends by the deadline or at a stop request.
    fn keepalive(&mut self, budget: &Budget<'_>) -> Ka;
}

/// The deadline of a round: the next keepalive, but at least `floor` probe
/// timeouts and at most [`ROUND_PROBES`] of them from now.
fn round_deadline(until: Instant, timeout: Duration, floor: u32) -> Instant {
    let now = Instant::now();
    until
        .max(now + timeout.saturating_mul(floor))
        .min(now + timeout.saturating_mul(ROUND_PROBES))
}

/// The probe timeouts a probe round always gets, however soon the next
/// keepalive is due: one for each answer it needs and one more, so a server
/// that never answers cannot end the round before the next ones are asked.
fn probe_floor(need: usize) -> u32 {
    u32::try_from(need.saturating_add(1)).map_or(ROUND_PROBES, |n| n.min(ROUND_PROBES))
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

/// The control channel as seen from inside a round.
struct Watch<'a> {
    ctl: &'a Receiver<Ctl>,
    stop: Cell<bool>,
}

impl Watch<'_> {
    /// Takes every queued control: further probe requests fold into the
    /// coming or running round; a stop (or a dropped sender) ends the session.
    fn stopped(&self) -> bool {
        loop {
            match self.ctl.try_recv() {
                Ok(Ctl::Probe) => {}
                Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                    self.stop.set(true);
                    return true;
                }
                Err(TryRecvError::Empty) => return self.stop.get(),
            }
        }
    }
}

/// Runs until `Ctl::Stop` or the sender is dropped.
pub fn run(t: &mut dyn Transport, timing: Timing, ctl: &Receiver<Ctl>, report: &mut dyn FnMut(Report)) {
    let watch = Watch {
        ctl,
        stop: Cell::new(false),
    };
    let start = Instant::now();
    let (mut ka_due, mut probe_due) = (start, start);
    let (mut probe_failures, mut ka_failures) = (0u32, 0u32);
    loop {
        if Instant::now() >= ka_due {
            let halt = || watch.stopped();
            let ka = t.keepalive(&Budget {
                deadline: Instant::now() + timing.keepalive,
                halt: &halt,
            });
            if watch.stopped() {
                return;
            }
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
        if watch.stopped() {
            return;
        }
        if Instant::now() >= probe_due {
            let halt = || watch.stopped();
            let result = t.round(&Budget {
                deadline: ka_due,
                halt: &halt,
            });
            if watch.stopped() {
                return;
            }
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
            // Requests queued behind this one fold into the same round.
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
    if r.cut {
        let why = failures(&r);
        return Err(if why.is_empty() {
            "这一轮没能在时限内查出公网地址，稍后重试".into()
        } else {
            format!("这一轮没能在时限内查出公网地址（{}），稍后重试", why.join("；"))
        });
    }
    if r.inconsistent() {
        return Err(
            "各台 STUN 服务器看到的公网地址不一样：网络对每个目标用不同的端口（对称型 NAT），外网连不进来".into(),
        );
    }
    if (1..need).contains(&r.endpoints) {
        return Err(format!(
            "STUN 服务器只有 {} 个不同的地址，核对公网地址至少要 {need} 个（同一地址只算一次）",
            r.endpoints
        ));
    }
    let answered = r.attempts.iter().filter(|a| a.result.is_ok()).count();
    if answered > 0 {
        return Err(format!(
            "只有 {answered} 台 STUN 服务器应答，至少要 {need} 台的结果一致"
        ));
    }
    let why = failures(&r);
    if why.is_empty() {
        Err("没有可以查询公网地址的 STUN 服务器".into())
    } else {
        Err(format!("查询公网地址的 STUN 服务器都没有应答（{}）", why.join("；")))
    }
}

/// Why the first servers of a round gave no mapping, one entry per server.
fn failures(r: &Round) -> Vec<String> {
    r.attempts
        .iter()
        .take(3)
        .filter_map(|a| a.result.as_ref().err().map(|e| format!("{}：{e}", a.server)))
        .collect()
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

    /// Resolves, connects and sends the first `HEAD`, all by one
    /// `deadline`: each step gets what the steps before it left.
    fn connect(&self, host: &str, deadline: Instant) -> Result<TcpStream, String> {
        let fail = |e: &dyn std::fmt::Display| format!("{host}：{e}");
        let addr = resolve_by(host, deadline).map_err(|e| fail(&e))?;
        let left = time_left(deadline).map_err(|e| fail(&e))?;
        let mut stream = net::tcp_connect(&self.bind, addr, left).map_err(|e| fail(&e))?;
        ping(&mut stream, host, deadline).map_err(|e| fail(&e))?;
        Ok(stream)
    }
}

/// What is left until `deadline`; an error once it has passed.
fn time_left(deadline: Instant) -> io::Result<Duration> {
    let d = deadline.saturating_duration_since(Instant::now());
    if d.is_zero() {
        Err(io::Error::new(io::ErrorKind::TimedOut, "请求超时"))
    } else {
        Ok(d)
    }
}

/// A keepalive host's address by `deadline`. An IPv4 address needs no
/// resolver; a name is resolved on a thread of its own, so a resolver that
/// hangs is left behind at the deadline (its thread ends with the
/// resolver's own timeout).
fn resolve_by(host: &str, deadline: Instant) -> io::Result<SocketAddrV4> {
    let (name, port) = net::split_host_port(host, HTTP_PORT)?;
    if let Ok(ip) = name.parse::<std::net::Ipv4Addr>() {
        return Ok(SocketAddrV4::new(ip, port));
    }
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    let owned = host.to_owned();
    resolve_bounded(
        &ACTIVE,
        deadline,
        move || net::resolve(&owned, HTTP_PORT),
        |task| {
            std::thread::Builder::new()
                .name("ka-resolve".into())
                .spawn(task)
                .map(drop)
        },
    )
}

const RESOLVER_LIMIT: usize = 4;

fn resolve_bounded(
    active: &'static AtomicUsize,
    deadline: Instant,
    resolve: impl FnOnce() -> io::Result<SocketAddrV4> + Send + 'static,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
) -> io::Result<SocketAddrV4> {
    struct Permit(&'static AtomicUsize);
    impl Drop for Permit {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }
    time_left(deadline)?;
    active
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < RESOLVER_LIMIT).then_some(n + 1)
        })
        .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "域名解析繁忙"))?;
    let permit = Permit(active);
    let (tx, rx) = std::sync::mpsc::channel();
    spawn(Box::new(move || {
        let _permit = permit;
        if Instant::now() < deadline {
            let _ = tx.send(resolve());
        }
    }))
    .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "没能开始域名解析"))?;
    let answer = rx
        .recv_timeout(time_left(deadline)?)
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "域名解析超时"))?;
    time_left(deadline)?;
    answer
}

/// One `HEAD /` on a kept-alive connection; writes it and reads the
/// response head by `deadline`, and sends nothing once it has passed. The
/// connection only counts as kept when the head is complete, starts with
/// an HTTP status line and does not close.
fn ping(stream: &mut TcpStream, host: &str, deadline: Instant) -> io::Result<()> {
    let left = || time_left(deadline);
    let name = net::split_host_port(host, HTTP_PORT).map_or(host, |(h, _)| h);
    let req = format!("HEAD / HTTP/1.1\r\nHost: {name}\r\nUser-Agent: ratatoskr\r\nConnection: keep-alive\r\n\r\n");
    stream.set_write_timeout(Some(left()?))?;
    stream.write_all(req.as_bytes())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > HEAD_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "响应头过长"));
        }
        stream.set_read_timeout(Some(left()?))?;
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接已关闭"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    check_head(&buf)
}

/// The status line is HTTP and the server keeps the connection.
fn check_head(head: &[u8]) -> io::Result<()> {
    let bad = |why: &str| Err(io::Error::new(io::ErrorKind::InvalidData, why.to_owned()));
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut parts = status.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let code = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") || code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return bad("不是 HTTP 响应");
    }
    let closes = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("connection") && v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close"))
        })
    });
    if closes || (version == "HTTP/1.0" && !text.to_ascii_lowercase().contains("keep-alive")) {
        return bad("服务器不保持连接");
    }
    Ok(())
}

impl Transport for TcpTransport {
    fn round(&mut self, budget: &Budget<'_>) -> Result<Mapped, String> {
        let mut prober = TcpProber {
            bind: &self.bind,
            timeout: self.timeout,
        };
        let budget = Budget {
            deadline: round_deadline(budget.deadline, self.timeout, probe_floor(self.need)),
            halt: budget.halt,
        };
        accept(probe::round(&mut prober, &self.servers, self.need, &budget), self.need)
    }

    fn keepalive(&mut self, budget: &Budget<'_>) -> Ka {
        // One deadline for the whole round, taken first: the kept
        // connection's ping, then every host's resolution, connect and
        // HEAD share it, each host at most one timeout of it. However many
        // hosts hang, the round ends by it.
        let deadline = round_deadline(budget.deadline, self.timeout, 1);
        let mut last = "没有填写保活（keepalive）主机".to_owned();
        if let Some((stream, host)) = &mut self.conn {
            match ping(stream, host, deadline.min(Instant::now() + self.timeout)) {
                Ok(()) => return Ka::Alive,
                Err(e) => last = format!("{host}：{e}"),
            }
            self.conn = None;
        }
        for i in 0..self.hosts.len() {
            if (budget.halt)() {
                return Ka::Down("会话正在停止".into());
            }
            let now = Instant::now();
            if now >= deadline {
                return Ka::Down(format!("{last}（这一轮已经超时）"));
            }
            let idx = (self.next_host + i) % self.hosts.len();
            let host = self.hosts[idx].clone();
            match self.connect(&host, deadline.min(now + self.timeout)) {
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
            self.sock = Some(net::udp(&self.bind).map_err(|e| format!("UDP 端口 {} 用不了：{e}", self.bind.port))?);
        }
        self.sock.as_ref().ok_or_else(String::new)
    }
}

impl Transport for UdpTransport {
    fn round(&mut self, budget: &Budget<'_>) -> Result<Mapped, String> {
        let timeout = self.timeout;
        let (servers, need) = (self.servers.clone(), self.need);
        let sock = self.sock()?;
        let mut prober = UdpProber { sock, timeout };
        let budget = Budget {
            deadline: round_deadline(budget.deadline, timeout, probe_floor(need)),
            halt: budget.halt,
        };
        let round = probe::round(&mut prober, &servers, need, &budget);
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

    fn keepalive(&mut self, _: &Budget<'_>) -> Ka {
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
                // Down from the third miss on, until an answer comes back.
                self.misses = self.misses.saturating_add(1);
                if self.misses >= UDP_MISSES {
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
    #[test]
    fn resolver_failure_and_late_threads_are_bounded() {
        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        let deadline = || Instant::now() + Duration::from_millis(35);
        let fail = || panic!("synchronous DNS");
        let unavailable = resolve_bounded(&ACTIVE, deadline(), fail, |_| Err(io::Error::other("spawn")));
        assert_eq!(unavailable.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(ACTIVE.load(Ordering::Relaxed), 0);
        let mut threads = vec![];
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..RESOLVER_LIMIT {
            let (release, wait) = std::sync::mpsc::channel();
            let tx = tx.clone();
            let start = Instant::now();
            let result = resolve_bounded(
                &ACTIVE,
                deadline(),
                move || {
                    tx.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                    Ok("127.0.0.1:1".parse().unwrap())
                },
                |task| {
                    threads.push((release, std::thread::spawn(task)));
                    Ok(())
                },
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_secs(1));
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
        }
        assert_eq!(
            resolve_bounded(&ACTIVE, deadline(), fail, |_| panic!("over cap"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        for (release, thread) in threads {
            release.send(()).unwrap();
            thread.join().unwrap();
        }
        assert_eq!(ACTIVE.load(Ordering::Relaxed), 0);
    }

    use std::sync::mpsc;

    use super::*;

    struct Fake {
        rounds: Vec<Result<Mapped, String>>,
        kas: Vec<Ka>,
        calls: Vec<&'static str>,
    }

    impl Transport for Fake {
        fn round(&mut self, _: &Budget<'_>) -> Result<Mapped, String> {
            self.calls.push("round");
            if self.rounds.is_empty() {
                Err("none".into())
            } else {
                self.rounds.remove(0)
            }
        }
        fn keepalive(&mut self, _: &Budget<'_>) -> Ka {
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
        let b = Budget {
            deadline: Instant::now() + Duration::from_secs(10),
            halt: &|| false,
        };
        assert!(matches!(t.keepalive(&b), Ka::Reprobe(_)));
        assert_eq!(t.keepalive(&b), Ka::Alive);
        server.join().unwrap();
        // The server has closed: the next keepalive reconnects and fails.
        assert!(matches!(t.keepalive(&b), Ka::Down(_)));
    }

    #[test]
    fn hosts_that_never_answer_cannot_hold_the_keepalive() {
        // Every host accepts and never replies.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let hosts = vec![host; 20];
        let mut t = TcpTransport::new(Bind::default(), vec![], hosts, 1, Duration::from_millis(200));
        let b = Budget {
            deadline: Instant::now(),
            halt: &|| false,
        };
        let start = Instant::now();
        assert!(matches!(t.keepalive(&b), Ka::Down(_)));
        // One round is at most ROUND_PROBES timeouts, not 20.
        assert!(start.elapsed() < Duration::from_millis(200 * u64::from(ROUND_PROBES) + 500));
        let stop = Budget {
            deadline: Instant::now() + Duration::from_secs(60),
            halt: &|| true,
        };
        let start = Instant::now();
        assert!(matches!(t.keepalive(&stop), Ka::Down(_)));
        assert!(start.elapsed() < Duration::from_millis(100), "a stop ends it at once");
        drop(listener);
    }

    /// A server that answers the first `HEAD` on each connection it takes
    /// while `answer` holds, then stays silent; it counts the connections.
    fn counted(answer: usize) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&count);
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { return };
                let n = seen.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut buf = [0u8; 1024];
                    if n < answer && s.read(&mut buf).is_ok_and(|n| n > 0) {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    }
                    std::thread::sleep(Duration::from_secs(5));
                });
            }
        });
        (host, count)
    }

    #[test]
    fn a_spent_deadline_sends_no_head() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let mut stream = TcpStream::connect(&host).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let err = ping(&mut stream, &host, Instant::now()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        peer.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let mut buf = [0u8; 64];
        assert!(peer.read(&mut buf).is_err(), "no HEAD went out");
        // Nor does a host get resolved, connected or asked.
        let (host, count) = counted(1);
        let t = TcpTransport::new(Bind::default(), vec![], vec![host.clone()], 1, Duration::from_secs(2));
        assert!(t.connect(&host, Instant::now()).is_err());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// The kept connection's ping and the reconnect share the round's
    /// deadline: a silent kept connection leaves no time for another.
    #[test]
    fn the_kept_connection_and_the_reconnect_share_one_deadline() {
        let (host, count) = counted(1);
        let timeout = Duration::from_millis(300);
        let mut t = TcpTransport::new(Bind::default(), vec![], vec![host], 1, timeout);
        assert!(matches!(t.keepalive(&Budget::until(Instant::now())), Ka::Reprobe(_)));
        let start = Instant::now();
        let ka = t.keepalive(&Budget::until(Instant::now()));
        let took = start.elapsed();
        assert!(matches!(ka, Ka::Down(ref e) if e.contains("这一轮已经超时")), "{ka:?}");
        assert!(took < timeout + Duration::from_millis(150), "{took:?}");
        assert_eq!(
            count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no second connection"
        );
    }

    /// Hosts that take their connection and never answer: the switch to
    /// the next host stops at the round's deadline, and the last host gets
    /// only what is left of it.
    #[test]
    fn the_host_switch_stops_at_the_deadline() {
        let (host, count) = counted(0);
        let timeout = Duration::from_millis(200);
        let mut t = TcpTransport::new(Bind::default(), vec![], vec![host; 10], 1, timeout);
        let start = Instant::now();
        let ka = t.keepalive(&Budget::until(start + Duration::from_millis(500)));
        let took = start.elapsed();
        assert!(matches!(ka, Ka::Down(_)), "{ka:?}");
        assert!(took >= Duration::from_millis(480), "{took:?}");
        assert!(took < Duration::from_millis(620), "{took:?}");
        assert_eq!(
            count.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "hosts at 0, 200 and 400 ms"
        );
    }

    #[test]
    fn keepalive_heads_must_be_http_and_kept() {
        assert!(check_head(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").is_ok());
        assert!(check_head(b"HTTP/1.1 404 Not Found\r\n\r\n").is_ok());
        assert!(check_head(b"SSH-2.0-OpenSSH\r\n\r\n").is_err());
        assert!(check_head(b"HTTP/1.1 2x0 OK\r\n\r\n").is_err());
        assert!(check_head(b"HTTP/1.1 200 OK\r\nConnection: Close\r\n\r\n").is_err());
        assert!(check_head(b"HTTP/1.1 200 OK\r\nconnection: keep-alive, close\r\n\r\n").is_err());
        assert!(check_head(b"HTTP/1.0 200 OK\r\n\r\n").is_err());
        assert!(check_head(b"HTTP/1.0 200 OK\r\nConnection: keep-alive\r\n\r\n").is_ok());
    }

    fn one_reply(reply: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(reply);
            std::thread::sleep(Duration::from_millis(500));
        });
        host
    }

    #[test]
    fn a_closing_or_oversized_keepalive_reply_is_down() {
        for reply in [
            &b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"[..],
            &b"garbage\r\n\r\n"[..],
            &[b'x'; 20 * 1024][..],
        ] {
            let host = one_reply(reply);
            let mut t = TcpTransport::new(Bind::default(), vec![], vec![host], 1, Duration::from_secs(2));
            assert!(matches!(
                t.keepalive(&Budget::until(Instant::now() + Duration::from_secs(60))),
                Ka::Down(_)
            ));
        }
    }

    #[test]
    fn a_trickling_server_cannot_stretch_the_keepalive() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            for _ in 0..30 {
                if s.write_all(b"X-Slow: 1\r\n").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let start = Instant::now();
        let mut t = TcpTransport::new(Bind::default(), vec![], vec![host], 1, Duration::from_millis(500));
        assert!(matches!(
            t.keepalive(&Budget::until(Instant::now() + Duration::from_secs(60))),
            Ka::Down(_)
        ));
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }

    /// A STUN server on localhost that answers while `on` is set.
    fn udp_server(on: std::sync::Arc<std::sync::atomic::AtomicBool>) -> String {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((len, from)) = server.recv_from(&mut buf) {
                let std::net::SocketAddr::V4(from) = from else { continue };
                if len < 20 || !on.load(std::sync::atomic::Ordering::SeqCst) {
                    continue;
                }
                let mut resp = vec![0x01, 0x01, 0, 12];
                resp.extend_from_slice(&buf[4..20]);
                resp.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
                resp.extend_from_slice(&(from.port() ^ 0x2112).to_be_bytes());
                resp.extend_from_slice(&(u32::from(*from.ip()) ^ 0x2112_A442).to_be_bytes());
                let _ = server.send_to(&resp, from);
            }
        });
        addr
    }

    #[test]
    fn udp_keepalive_stays_down_until_an_answer() {
        let on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = udp_server(std::sync::Arc::clone(&on));
        let bind = Bind { port: 0, device: None };
        let mut t = UdpTransport::new(bind, vec![server], 1, Duration::from_millis(150));
        let got: Vec<bool> = (0..5)
            .map(|_| {
                matches!(
                    t.keepalive(&Budget::until(Instant::now() + Duration::from_secs(60))),
                    Ka::Down(_)
                )
            })
            .collect();
        assert_eq!(got, [false, false, true, true, true], "down from the third miss on");
        on.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            t.keepalive(&Budget::until(Instant::now() + Duration::from_secs(60))),
            Ka::Alive
        );
        on.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            t.keepalive(&Budget::until(Instant::now() + Duration::from_secs(60))),
            Ka::Alive,
            "one miss after a recovery is not down yet"
        );
    }

    #[test]
    fn queued_probe_requests_fold_into_one_round() {
        let mut fake = Fake {
            rounds: vec![Ok(mapped(40000)), Ok(mapped(40000)), Ok(mapped(40000))],
            kas: vec![],
            calls: vec![],
        };
        let timing = Timing {
            keepalive: Duration::from_secs(60),
            probe: Duration::from_secs(60),
            retry: Duration::from_secs(60),
        };
        let (tx, rx) = mpsc::channel();
        for _ in 0..5 {
            tx.send(Ctl::Probe).unwrap();
        }
        let ctl = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            tx.send(Ctl::Stop).unwrap();
        });
        run(&mut fake, timing, &rx, &mut |_| {});
        ctl.join().unwrap();
        assert_eq!(fake.calls, ["ka", "round"], "five queued requests, one round");
    }

    struct Slow(Vec<&'static str>);

    impl Transport for Slow {
        fn round(&mut self, budget: &Budget<'_>) -> Result<Mapped, String> {
            for _ in 0..50 {
                if (budget.halt)() {
                    self.0.push("halted");
                    return Err("cut".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(mapped(1))
        }
        fn keepalive(&mut self, _: &Budget<'_>) -> Ka {
            Ka::Alive
        }
    }

    #[test]
    fn a_stop_ends_a_running_round_without_a_report() {
        let (tx, rx) = mpsc::channel();
        let ctl = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            tx.send(Ctl::Stop).unwrap();
        });
        let timing = Timing {
            keepalive: Duration::from_secs(60),
            probe: Duration::from_secs(60),
            retry: Duration::from_secs(60),
        };
        let mut slow = Slow(vec![]);
        let mut reports = Vec::new();
        let start = Instant::now();
        run(&mut slow, timing, &rx, &mut |r| reports.push(r));
        ctl.join().unwrap();
        assert!(start.elapsed() < Duration::from_millis(600));
        assert_eq!(slow.0, ["halted"]);
        assert_eq!(reports, [Report::Keepalive(Ok(()))], "no probe report after a stop");
    }

    /// Entries that resolve to fewer endpoints than must agree can never
    /// agree: the reason says so.
    #[test]
    fn too_few_endpoints_are_named() {
        let r = Round {
            mapped: None,
            agreeing: vec![],
            attempts: vec![],
            cut: false,
            endpoints: 1,
        };
        let e = accept(r, 2).unwrap_err();
        assert!(e.contains("只有 1 个不同的地址") && e.contains("至少要 2 个"), "{e}");
    }

    #[test]
    fn round_deadlines_are_bounded() {
        let now = Instant::now();
        let t = Duration::from_secs(2);
        let soon = round_deadline(now, t, 1);
        assert!(soon >= now + t, "at least one probe");
        assert!(soon <= Instant::now() + t);
        let room = round_deadline(now, t, 3);
        assert!(room >= now + t * 3, "at least the probes asked for");
        let far = round_deadline(now + Duration::from_secs(3600), t, 3);
        assert!(far <= Instant::now() + t * ROUND_PROBES);
    }

    /// A TCP STUN server on localhost that tells everyone `mapped`.
    fn tcp_stun_server(mapped: SocketAddrV4) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { return };
                let mut req = [0u8; 20];
                if s.read_exact(&mut req).is_err() {
                    continue;
                }
                let mut resp = vec![0x01, 0x01, 0, 12];
                resp.extend_from_slice(&req[4..20]);
                resp.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
                resp.extend_from_slice(&(mapped.port() ^ 0x2112).to_be_bytes());
                resp.extend_from_slice(&(u32::from(*mapped.ip()) ^ 0x2112_A442).to_be_bytes());
                let _ = s.write_all(&resp);
            }
        });
        addr
    }

    /// The next keepalive is due at once, as it is when the keepalive
    /// interval is no longer than the probe timeout. A round still outlasts
    /// one server that never answers and asks the next ones.
    #[test]
    fn one_silent_server_does_not_end_a_round() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let timeout = Duration::from_millis(200);
        let mapped = SocketAddrV4::new([203, 0, 113, 5].into(), 41000);
        // Takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let servers = vec![
            silent.local_addr().unwrap().to_string(),
            tcp_stun_server(mapped),
            tcp_stun_server(mapped),
        ];
        let mut tcp = TcpTransport::new(Bind::default(), servers.clone(), vec![], 2, timeout);
        let m = tcp.round(&Budget::until(Instant::now())).unwrap();
        assert_eq!((m.addr, m.servers.as_slice()), (mapped, &servers[1..]));

        let (off, on) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
        let servers = vec![udp_server(off), udp_server(Arc::clone(&on)), udp_server(on)];
        let mut udp = UdpTransport::new(Bind::default(), servers.clone(), 2, timeout);
        let m = udp.round(&Budget::until(Instant::now())).unwrap();
        assert_eq!(m.servers, servers[1..]);
    }

    /// A round that ran out of time says which servers used it up.
    #[test]
    fn a_cut_round_names_the_servers_that_did_not_answer() {
        let cut = |attempts| Round {
            mapped: None,
            agreeing: vec![],
            attempts,
            cut: true,
            endpoints: 1,
        };
        let e = accept(
            cut(vec![probe::Attempt {
                server: "stun.example.net:3478".into(),
                result: Err(probe::ProbeError::Timeout),
            }]),
            2,
        )
        .unwrap_err();
        assert_eq!(
            e,
            "这一轮没能在时限内查出公网地址（stun.example.net:3478：超时），稍后重试"
        );
        assert_eq!(
            accept(cut(vec![]), 2).unwrap_err(),
            "这一轮没能在时限内查出公网地址，稍后重试"
        );
    }
}
