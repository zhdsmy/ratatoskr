//! Diagnostics: `doctor` checks the router side, `nat_check` classifies the
//! NAT (RFC 5780 style, as far as public servers allow).

use std::net::{SocketAddrV4, UdpSocket};
use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use ratatoskr_stun::probe::ProbeError;
use ratatoskr_stun::{Bind, ChangeRequest, net, probe};
use ratatoskr_sys::Runner;

use crate::config::{self, Config, Proto};
use crate::paths::Paths;
use crate::state::State;
use crate::{daemon, fw, router};

const TOOLS: &[&str] = &["iptables", "iptables-restore", "conntrack", "dbclient", "dropbearkey"];

/// One check. `level` is `ok`, `warn` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: String,
    pub level: &'static str,
    pub detail: String,
}

fn check(name: &str, level: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name: name.into(),
        level,
        detail: detail.into(),
    }
}

fn on_path(tool: &str) -> bool {
    ratatoskr_sys::cmd::PATH
        .split(':')
        .any(|d| Path::new(d).join(tool).exists())
}

/// A port overlap between a rule and the firmware's port forwarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    pub rule: String,
    pub entry: String,
}

/// Parses `vts_rulelist` (`<name>ports>ip>lport>proto>src` entries) and
/// returns the rules whose router port it also forwards.
#[must_use]
pub fn vts_overlaps(cfg: &Config, rulelist: &str) -> Vec<Overlap> {
    let mut out = Vec::new();
    for entry in rulelist.split('<').filter(|e| !e.is_empty()) {
        let f: Vec<&str> = entry.split('>').collect();
        let (Some(ports), Some(proto)) = (f.get(1), f.get(4)) else {
            continue;
        };
        let hits = |port: u16| {
            ports.split(',').any(|p| match p.split_once(':') {
                Some((a, b)) => {
                    a.trim().parse().is_ok_and(|a: u16| a <= port) && b.trim().parse().is_ok_and(|b: u16| port <= b)
                }
                None => p.trim().parse() == Ok(port),
            })
        };
        for r in cfg.rules.iter().filter(|r| r.enabled) {
            let proto_hit = match proto.to_ascii_uppercase().as_str() {
                "TCP" => r.proto == Proto::Tcp,
                "UDP" => r.proto == Proto::Udp,
                _ => true,
            };
            if proto_hit && hits(r.local_port) {
                out.push(Overlap {
                    rule: r.id.clone(),
                    entry: f.first().copied().unwrap_or_default().to_owned(),
                });
            }
        }
    }
    out
}

/// Router-side checks. `daemon_running` tells whether the rule ports are
/// held by our own sessions (then the bind test is skipped).
#[must_use]
pub fn doctor(runner: &dyn Runner, paths: &Paths, daemon_running: bool) -> Vec<Check> {
    let mut out = Vec::new();
    out.push(if daemon_running {
        check("daemon", "ok", "运行中")
    } else {
        check("daemon", "warn", "未运行")
    });
    let cfg = match Config::load(&paths.config()) {
        Ok(c) => c,
        Err(e) => {
            out.push(check("config", "error", e));
            return out;
        }
    };
    let issues = config::validate(&cfg);
    out.push(match issues.first() {
        None => check("config", "ok", format!("{} 条规则", cfg.rules.len())),
        Some(i) => check(
            "config",
            "error",
            format!("有 {} 处不对，第一处是 {} {}", issues.len(), i.path, i.code),
        ),
    });
    let wan = router::wan_interface(runner, &cfg.general.wan_interface);
    out.push(match &wan {
        Err(e) => check("wan", "error", format!("读不出外网接口，到「设置」里填写：{e}")),
        Ok(w) if w.is_empty() => check("wan", "error", "没有找到外网接口，到「设置」里填写"),
        Ok(w) if Path::new("/sys/class/net").join(w).exists() => check("wan", "ok", w.clone()),
        Ok(w) => check("wan", "warn", format!("{w} 现在不存在，检查路由器有没有连上外网")),
    });
    let wan = wan.unwrap_or_default();
    out.push(if router::ntp_ready(runner) {
        check("clock", "ok", "已同步")
    } else {
        check("clock", "warn", "还没有同步，有些步骤要等它同步")
    });
    let missing: Vec<&str> = TOOLS.iter().copied().filter(|t| !on_path(t)).collect();
    out.push(if missing.is_empty() {
        check("tools", "ok", TOOLS.join(" "))
    } else {
        check("tools", "warn", format!("缺少 {}", missing.join(" ")))
    });
    let fc = fw::forward_accepts_dnat(runner);
    out.push(match fc.accepts {
        Some(true) => check("forward", "ok", "防火墙已放行转发"),
        Some(false) => check("forward", "error", "防火墙没有放行转发，从外网连不到你的设备"),
        None => check(
            "forward",
            "warn",
            format!("没法确认防火墙有没有放行转发：{}", fc.detail),
        ),
    });
    let st = State::load(&paths.state()).unwrap_or_else(|e| {
        out.push(check("state", "error", e));
        State::default()
    });
    out.push(dnat_check(runner, paths, &cfg, &st, &wan));
    rule_checks(runner, paths, &cfg, daemon_running, &mut out);
    out
}

fn rule_checks(runner: &dyn Runner, paths: &Paths, cfg: &Config, daemon_running: bool, out: &mut Vec<Check>) {
    let vts = router::nvram(runner, "vts_rulelist").and_then(|list| {
        let on = router::nvram(runner, "vts_enable_x")? == "1";
        Ok((vts_overlaps(cfg, &list).into_iter().next(), on))
    });
    out.push(match vts {
        Err(e) => check("vts", "warn", format!("读不出路由器自带的端口转发：{e}")),
        Ok((None, _)) => check("vts", "ok", "和路由器自带的端口转发没有冲突"),
        Ok((Some(o), true)) => check(
            "vts",
            "error",
            format!(
                "规则 {} 的端口和路由器自带的端口转发「{}」重复，换一个路由器端口",
                o.rule, o.entry
            ),
        ),
        Ok((Some(o), false)) => check(
            "vts",
            "warn",
            format!(
                "规则 {} 的端口和已关闭的端口转发「{}」重复，重新打开它就会冲突",
                o.rule, o.entry
            ),
        ),
    });
    if !daemon_running {
        for r in cfg.rules.iter().filter(|r| r.enabled) {
            let bind = Bind {
                port: r.local_port,
                device: None,
            };
            if let Err(e) = net::check_port(&bind, r.proto == Proto::Tcp) {
                out.push(check(
                    "port",
                    "error",
                    format!("{} 端口 {} 用不了：{e}", r.proto.as_str(), r.local_port),
                ));
            }
        }
    }
    let wants_ssh = cfg
        .rules
        .iter()
        .flat_map(|r| &r.steps)
        .any(|a| a.kind.type_name() == "ssh");
    if wants_ssh && !paths.ssh_key().exists() {
        out.push(check(
            "ssh",
            "error",
            "规则里有 SSH 步骤，但还没有密钥，到「设置」里生成或导入",
        ));
    }
}

fn dnat_check(runner: &dyn Runner, paths: &Paths, cfg: &Config, st: &State, wan: &str) -> Check {
    // A confirmation counts only for the record of the file as it is.
    let sha = ratatoskr_sys::fsx::read_optional(&paths.config())
        .ok()
        .flatten()
        .map(|d| crate::config::sha256_hex(&d))
        .unwrap_or_default();
    let gens = crate::config::Gens::next(
        &crate::config::Gens::local("doctor", &Config::default()),
        None,
        cfg,
        paths,
        &sha,
    );
    let plan = daemon::plan(cfg, st, wan, &gens);
    match fw::read_live(runner) {
        Err(e) => check("dnat", "warn", e),
        Ok(live) if plan.forwards.is_empty() => {
            if live.chain_exists {
                check("dnat", "warn", "现在不需要转发，但旧的转发规则还在")
            } else {
                check("dnat", "ok", "没有转发")
            }
        }
        Ok(live) => {
            let v = fw::verify(&plan, &live);
            let pos = live
                .first_jump_at
                .map_or(String::new(), |p| format!("，排在 PREROUTING 表的第 {p} 条"));
            if !v.problems.is_empty() {
                check(
                    "dnat",
                    "error",
                    format!("{}。到「概览」的「运行详情」里点「重新应用」", v.problems.join("；")),
                )
            } else if !v.shadowed.is_empty() {
                check(
                    "dnat",
                    "error",
                    format!("{}。转发不会生效，需要调整那条规则", v.shadowed.join("；")),
                )
            } else if v.warnings.is_empty() {
                check("dnat", "ok", format!("{} 条转发{pos}", plan.forwards.len()))
            } else {
                check("dnat", "warn", format!("有别的规则排在前面，{}", v.warnings.join("；")))
            }
        }
    }
}

/// What `nat_check` found.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NatReport {
    pub proto: &'static str,
    /// The local port every probe left from.
    pub local_port: u16,
    /// `server` → mapping or error.
    pub answers: Vec<(String, String)>,
    /// `independent`, `dependent`, `unknown`.
    pub mapping: &'static str,
    /// UDP only: `independent`, `address`, `address_port`, `unsupported`
    /// (the server ignores CHANGE-REQUEST or answers from the wrong
    /// address), `unknown` (no server to ask, or a local error).
    pub filtering: &'static str,
    /// Why filtering is `unsupported` or `unknown`; empty otherwise.
    pub filtering_detail: String,
    /// `1`–`4` (full cone … symmetric), `0` unknown.
    pub nat_type: u8,
    pub mapped: Option<SocketAddrV4>,
    pub summary: String,
}

/// The local side of a check: one UDP socket, or one held TCP port.
enum Local {
    Udp(UdpSocket),
    Tcp(Bind, #[allow(dead_code)] net::PortHold),
}

fn open_local(proto: Proto, bind: Bind) -> Result<(Local, u16), String> {
    if proto == Proto::Udp {
        let s = net::udp(&bind).map_err(|e| format!("UDP 端口 {} 用不了：{e}", bind.port))?;
        let port = s.local_addr().map_or(bind.port, |a| a.port());
        return Ok((Local::Udp(s), port));
    }
    // Port 0: take one concrete port and keep it for every server, so the
    // answers compare mappings of the same local endpoint.
    let hold = net::hold_tcp_port(&bind).map_err(|e| format!("TCP 端口 {} 用不了：{e}", bind.port))?;
    let port = hold.port;
    let bind = Bind {
        port,
        device: bind.device,
    };
    Ok((Local::Tcp(bind, hold), port))
}

/// Classifies the NAT from `port` (0: any free port).
#[must_use]
pub fn nat_check(proto: Proto, device: Option<String>, port: u16, servers: &[String], timeout: Duration) -> NatReport {
    let mut rep = NatReport {
        proto: proto.as_str(),
        local_port: port,
        mapping: "unknown",
        filtering: "unknown",
        ..NatReport::default()
    };
    let (local, port) = match open_local(proto, Bind { port, device }) {
        Ok(l) => l,
        Err(e) => {
            rep.summary = e;
            return rep;
        }
    };
    rep.local_port = port;
    let (mapped, other) = ask_servers(&local, servers, timeout, &mut rep);
    rep.mapped = mapped.first().copied();
    if mapped.len() >= 2 {
        rep.mapping = if mapped.iter().all(|m| *m == mapped[0]) {
            "independent"
        } else {
            "dependent"
        };
    }
    if let Local::Udp(s) = &local {
        if let Some((server, alt)) = other {
            (rep.filtering, rep.filtering_detail) = filtering(s, server, alt, timeout);
        } else if !mapped.is_empty() {
            rep.filtering = "unsupported";
            "没有服务器支持这项检测（没有返回备用地址 OTHER-ADDRESS）".clone_into(&mut rep.filtering_detail);
        }
    }
    rep.nat_type = match (rep.mapping, rep.filtering) {
        ("dependent", _) => 4,
        ("independent", "independent") => 1,
        ("independent", "address") => 2,
        ("independent", "address_port") => 3,
        _ => 0,
    };
    rep.summary = summary(&rep, mapped.len());
    rep
}

/// Asks up to three distinct endpoints for the mapping. Returns the
/// mappings and the first server that named an alternate address.
fn ask_servers(
    local: &Local,
    servers: &[String],
    timeout: Duration,
    rep: &mut NatReport,
) -> (Vec<SocketAddrV4>, Option<(SocketAddrV4, SocketAddrV4)>) {
    let mut mapped = Vec::new();
    let mut other = None;
    let mut asked: Vec<SocketAddrV4> = Vec::new();
    for server in servers.iter().take(6) {
        let addr = match net::resolve(server, probe::DEFAULT_PORT) {
            Ok(a) if asked.contains(&a) => continue,
            Ok(a) => a,
            Err(e) => {
                rep.answers.push((server.clone(), e.to_string()));
                continue;
            }
        };
        asked.push(addr);
        let r = match local {
            Local::Udp(s) => probe::udp_binding(s, addr, ChangeRequest::default(), timeout),
            Local::Tcp(bind, _) => probe::tcp_binding(bind, addr, timeout),
        };
        match r {
            Ok(resp) => {
                rep.answers.push((server.clone(), resp.mapped.to_string()));
                mapped.push(resp.mapped);
                if other.is_none() {
                    other = resp.other.map(|alt| (addr, alt));
                }
            }
            Err(e) => rep.answers.push((server.clone(), e.to_string())),
        }
        if mapped.len() >= 3 {
            break;
        }
    }
    (mapped, other)
}

/// What one CHANGE-REQUEST test showed.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// An answer from exactly the requested address.
    Yes,
    /// No answer before the timeout.
    No,
    /// The server cannot do the test: wrong source, or an error response.
    Unsupported(String),
    /// A local socket error.
    Local(String),
}

/// Sends a CHANGE-REQUEST and checks where the answer came from: the
/// alternate port, and with `ip` the alternate address too.
fn ask_change(s: &UdpSocket, server: SocketAddrV4, alt: SocketAddrV4, ip: bool, timeout: Duration) -> Answer {
    let expect = if ip {
        alt
    } else {
        SocketAddrV4::new(*server.ip(), alt.port())
    };
    match probe::udp_exchange(s, server, ChangeRequest { ip, port: true }, timeout) {
        Ok(r) if r.from == expect => Answer::Yes,
        Ok(r) => Answer::Unsupported(format!("应答来自 {}，应该来自 {expect}", r.from)),
        Err(ProbeError::Timeout) => Answer::No,
        Err(ProbeError::Decode(e)) => Answer::Unsupported(e.to_string()),
        Err(e) => Answer::Local(e.to_string()),
    }
}

fn filtering(s: &UdpSocket, server: SocketAddrV4, alt: SocketAddrV4, timeout: Duration) -> (&'static str, String) {
    let verdict = |a: Answer, yes: &'static str| match a {
        Answer::Yes => Some((yes, String::new())),
        Answer::No => None,
        Answer::Unsupported(e) => Some(("unsupported", e)),
        Answer::Local(e) => Some(("unknown", e)),
    };
    if let Some(v) = verdict(ask_change(s, server, alt, true, timeout), "independent") {
        return v;
    }
    verdict(ask_change(s, server, alt, false, timeout), "address").unwrap_or(("address_port", String::new()))
}

fn summary(rep: &NatReport, answered: usize) -> String {
    let mapping = match rep.mapping {
        "independent" => "公网端口对所有目标都一样，可以穿透",
        "dependent" => "公网端口随目标变化，不能穿透",
        _ if answered < 2 => "应答的服务器不到两台，没法判断能不能穿透",
        _ => "没法判断能不能穿透",
    };
    let filtering = match (rep.proto, rep.filtering) {
        ("tcp", _) => "TCP 不检测过滤方式",
        (_, "independent") => "不过滤外来的连接",
        (_, "address") => "按地址过滤外来的连接",
        (_, "address_port") => "按地址和端口过滤外来的连接",
        (_, "unknown") if !rep.filtering_detail.is_empty() => "路由器自己的网络出错，过滤方式未知",
        _ => "服务器不支持检测过滤方式",
    };
    let kind = match rep.nat_type {
        1 => "NAT1 全锥形",
        2 => "NAT2 受限锥形",
        3 => "NAT3 端口受限锥形",
        4 => "NAT4 对称型",
        _ => "NAT 类型未定",
    };
    format!("{mapping}。{kind}，{filtering}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_names_an_unreadable_nvram() {
        let root = std::env::temp_dir().join(format!("ratatoskr-doctor-nvram-{}", std::process::id()));
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        Config::default().save(&paths.config()).unwrap();
        let r = crate::router::fake::FakeRunner::default();
        r.nvram_down.store(true, std::sync::atomic::Ordering::SeqCst);
        let checks = doctor(&r, &paths, true);
        let _ = std::fs::remove_dir_all(&root);
        let of = |name: &str| checks.iter().find(|c| c.name == name).unwrap();
        assert_eq!(of("wan").level, "error");
        assert!(of("wan").detail.starts_with("读不出外网接口"), "{}", of("wan").detail);
        assert_eq!(of("vts").level, "warn");
        assert!(of("vts").detail.contains("os error 12"), "{}", of("vts").detail);
    }

    #[test]
    fn vts_overlap_parsing() {
        let mut cfg = crate::config::tests::sample();
        cfg.rules[0].local_port = 41000;
        cfg.rules[0].proto = Proto::Tcp;
        let id = cfg.rules[0].id.clone();
        let list = "<web>8080>192.168.77.2>80>TCP><nas>40990:41010>192.168.77.8>>BOTH><dns>41000>192.168.77.3>53>UDP>";
        let hits = vts_overlaps(&cfg, list);
        assert_eq!(
            hits,
            [Overlap {
                rule: id,
                entry: "nas".into()
            }]
        );
        assert!(vts_overlaps(&cfg, "").is_empty());
    }

    #[test]
    fn nat_types() {
        let rep = NatReport {
            proto: "udp",
            mapping: "independent",
            filtering: "address_port",
            nat_type: 3,
            ..NatReport::default()
        };
        assert_eq!(
            summary(&rep, 3),
            "公网端口对所有目标都一样，可以穿透。NAT3 端口受限锥形，按地址和端口过滤外来的连接"
        );
    }

    fn v4(a: std::net::SocketAddr) -> SocketAddrV4 {
        match a {
            std::net::SocketAddr::V4(v4) => v4,
            std::net::SocketAddr::V6(_) => unreachable!(),
        }
    }

    /// A Binding success for `req`, mapping `from`, naming `alt`.
    fn stun_answer(req: &[u8], from: SocketAddrV4, alt: Option<SocketAddrV4>) -> Vec<u8> {
        let mut attrs = vec![0, 0x20, 0, 8, 0, 1];
        attrs.extend_from_slice(&(from.port() ^ 0x2112).to_be_bytes());
        attrs.extend_from_slice(&(u32::from(*from.ip()) ^ 0x2112_A442).to_be_bytes());
        if let Some(alt) = alt {
            attrs.extend_from_slice(&[0x80, 0x2C, 0, 8, 0, 1]);
            attrs.extend_from_slice(&alt.port().to_be_bytes());
            attrs.extend_from_slice(&alt.ip().octets());
        }
        let mut resp = vec![0x01, 0x01, 0, u8::try_from(attrs.len()).unwrap()];
        resp.extend_from_slice(&req[4..20]);
        resp.extend_from_slice(&attrs);
        resp
    }

    fn tcp_stun_server() -> (String, std::thread::JoinHandle<u16>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let handle = std::thread::spawn(move || {
            let (mut s, from) = listener.accept().unwrap();
            let mut req = [0u8; 20];
            s.read_exact(&mut req).unwrap();
            s.write_all(&stun_answer(&req, v4(from), None)).unwrap();
            from.port()
        });
        (addr, handle)
    }

    #[test]
    fn tcp_check_from_any_port_keeps_one_port() {
        let (a, ha) = tcp_stun_server();
        let (b, hb) = tcp_stun_server();
        let rep = nat_check(Proto::Tcp, None, 0, &[a, b], Duration::from_secs(2));
        let ports = [ha.join().unwrap(), hb.join().unwrap()];
        assert_ne!(rep.local_port, 0);
        assert_eq!(
            ports,
            [rep.local_port, rep.local_port],
            "both servers saw the same source port"
        );
        assert_eq!(rep.mapping, "independent");
        assert_eq!(rep.filtering, "unknown");
    }

    /// A UDP server with an alternate port. `honest` answers CHANGE-REQUEST
    /// from the alternate socket; otherwise from the primary one.
    fn udp_stun_server(honest: bool) -> String {
        let primary = UdpSocket::bind("127.0.0.1:0").unwrap();
        let alt_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let alt = v4(alt_sock.local_addr().unwrap());
        let addr = primary.local_addr().unwrap().to_string();
        primary.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((len, from)) = primary.recv_from(&mut buf) {
                let from = v4(from);
                let change = len >= 28 && buf[27] & 0x06 != 0;
                let resp = stun_answer(&buf[..len], from, Some(alt));
                let sock = if change && honest { &alt_sock } else { &primary };
                let _ = sock.send_to(&resp, from);
            }
        });
        addr
    }

    #[test]
    fn udp_filtering_checks_where_answers_come_from() {
        let t = Duration::from_millis(300);
        let honest = nat_check(Proto::Udp, None, 0, &[udp_stun_server(true)], t);
        assert_eq!(honest.filtering, "independent");
        let liar = nat_check(Proto::Udp, None, 0, &[udp_stun_server(false)], t);
        assert_eq!(
            liar.filtering, "unsupported",
            "an answer from the primary address proves nothing"
        );
        assert!(liar.filtering_detail.contains("应该来自"), "{}", liar.filtering_detail);
        assert_eq!(liar.nat_type, 0);
    }

    #[test]
    fn one_endpoint_listed_twice_is_asked_once() {
        let server = udp_stun_server(true);
        let rep = nat_check(
            Proto::Udp,
            None,
            0,
            &[server.clone(), server],
            Duration::from_millis(300),
        );
        assert_eq!(rep.answers.len(), 1);
        assert_eq!(rep.mapping, "unknown", "one endpoint cannot show the mapping behaviour");
    }
}
