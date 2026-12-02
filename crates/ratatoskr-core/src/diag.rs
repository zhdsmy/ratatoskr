//! Diagnostics: `doctor` checks the router side, `nat_check` classifies the
//! NAT (RFC 5780 style, as far as public servers allow).

use std::net::SocketAddrV4;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;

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
            format!("{} {}（共 {} 处）", i.path, i.code, issues.len()),
        ),
    });
    let wan = router::wan_interface(runner, &cfg.general.wan_interface);
    out.push(if wan.is_empty() {
        check("wan", "error", "未找到 WAN 接口")
    } else if Path::new("/sys/class/net").join(&wan).exists() {
        check("wan", "ok", wan.clone())
    } else {
        check("wan", "warn", format!("{wan} 当前不存在"))
    });
    out.push(if router::ntp_ready(runner) {
        check("clock", "ok", "已同步")
    } else {
        check("clock", "warn", "尚未同步，HTTPS 动作会等待")
    });
    let missing: Vec<&str> = TOOLS.iter().copied().filter(|t| !on_path(t)).collect();
    out.push(if missing.is_empty() {
        check("tools", "ok", TOOLS.join(" "))
    } else {
        check("tools", "warn", format!("缺少 {}", missing.join(" ")))
    });
    out.push(match fw::forward_accepts_dnat(runner) {
        Some(true) => check("forward", "ok", "FORWARD 放行 DNAT 连接"),
        Some(false) => check("forward", "error", "FORWARD 没有放行 DNAT 连接，转发会被丢弃"),
        None => check("forward", "warn", "无法读取 FORWARD 链"),
    });
    out.push(dnat_check(runner, &cfg, &State::load(&paths.state()), &wan));
    rule_checks(runner, paths, &cfg, daemon_running, &mut out);
    out
}

fn rule_checks(runner: &dyn Runner, paths: &Paths, cfg: &Config, daemon_running: bool, out: &mut Vec<Check>) {
    let overlaps = vts_overlaps(cfg, &router::nvram(runner, "vts_rulelist"));
    let vts_on = router::nvram(runner, "vts_enable_x") == "1";
    out.push(match overlaps.first() {
        None => check("vts", "ok", "与固件端口转发无重叠"),
        Some(o) if vts_on => check(
            "vts",
            "error",
            format!("规则 {} 的端口与固件端口转发「{}」重叠", o.rule, o.entry),
        ),
        Some(o) => check(
            "vts",
            "warn",
            format!("规则 {} 与已停用的固件端口转发「{}」重叠", o.rule, o.entry),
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
                    format!("{} {} 无法绑定：{e}", r.proto.as_str(), r.local_port),
                ));
            }
        }
    }
    let wants_ssh = cfg
        .rules
        .iter()
        .flat_map(|r| &r.actions)
        .any(|a| a.kind.type_name() == "ssh");
    if wants_ssh && !paths.ssh_key().exists() {
        out.push(check("ssh", "error", "有 SSH 动作但还没有密钥"));
    }
}

fn dnat_check(runner: &dyn Runner, cfg: &Config, st: &State, wan: &str) -> Check {
    let plan = daemon::plan(cfg, st, wan);
    match fw::read_live(runner) {
        Err(e) => check("dnat", "warn", e),
        Ok(live) if plan.forwards.is_empty() => {
            if live.chain_exists {
                check("dnat", "warn", "没有需要的转发，但链仍存在")
            } else {
                check("dnat", "ok", "没有转发")
            }
        }
        Ok(live) if fw::matches(&plan, &live) => {
            let pos = live
                .first_jump_at
                .map_or(String::new(), |p| format!("，PREROUTING 第 {p} 条"));
            check("dnat", "ok", format!("{} 条转发{pos}", plan.forwards.len()))
        }
        Ok(_) => check("dnat", "error", "链与配置不一致，执行 fw-apply 修复"),
    }
}

/// What `nat_check` found.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NatReport {
    pub proto: &'static str,
    pub local_port: u16,
    /// `server` → mapping or error.
    pub answers: Vec<(String, String)>,
    /// `independent`, `dependent`, `unknown`.
    pub mapping: &'static str,
    /// UDP only: `independent`, `address`, `address_port`, `unknown`.
    pub filtering: &'static str,
    /// `1`–`4` (full cone … symmetric), `0` unknown.
    pub nat_type: u8,
    pub mapped: Option<SocketAddrV4>,
    pub summary: String,
}

/// Classifies the NAT from `port` (0: any free port).
#[must_use]
pub fn nat_check(proto: Proto, device: Option<String>, port: u16, servers: &[String], timeout: Duration) -> NatReport {
    let bind = Bind { port, device };
    let mut rep = NatReport {
        proto: proto.as_str(),
        local_port: port,
        mapping: "unknown",
        filtering: "unknown",
        ..NatReport::default()
    };
    let mut mapped = Vec::new();
    let mut other: Option<(SocketAddrV4, SocketAddrV4)> = None;
    let sock = if proto == Proto::Udp {
        match net::udp(&bind) {
            Ok(s) => Some(s),
            Err(e) => {
                rep.summary = format!("无法绑定 UDP {port}：{e}");
                return rep;
            }
        }
    } else {
        None
    };
    if let Some(s) = &sock {
        rep.local_port = s.local_addr().map_or(port, |a| a.port());
    }
    for server in servers.iter().take(6) {
        let result = net::resolve(server, probe::DEFAULT_PORT)
            .map_err(|e| e.to_string())
            .and_then(|addr| {
                let r = match &sock {
                    Some(s) => probe::udp_binding(s, addr, ChangeRequest::default(), timeout),
                    None => probe::tcp_binding(&bind, addr, timeout),
                };
                r.map(|resp| (addr, resp)).map_err(|e| e.to_string())
            });
        match result {
            Ok((addr, resp)) => {
                rep.answers.push((server.clone(), resp.mapped.to_string()));
                mapped.push(resp.mapped);
                if other.is_none() {
                    other = resp.other.map(|_| (addr, resp.mapped));
                }
            }
            Err(e) => rep.answers.push((server.clone(), e)),
        }
        if mapped.len() >= 3 {
            break;
        }
    }
    rep.mapped = mapped.first().copied();
    if mapped.len() >= 2 {
        rep.mapping = if mapped.iter().all(|m| *m == mapped[0]) {
            "independent"
        } else {
            "dependent"
        };
    }
    if let (Some(s), Some((server, _))) = (&sock, other) {
        let ask = |ip, port| probe::udp_binding(s, server, ChangeRequest { ip, port }, timeout).is_ok();
        rep.filtering = if ask(true, true) {
            "independent"
        } else if ask(false, true) {
            "address"
        } else {
            "address_port"
        };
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

fn summary(rep: &NatReport, answered: usize) -> String {
    let mapping = match rep.mapping {
        "independent" => "端点无关映射（可用于穿透）",
        "dependent" => "依赖目标的映射（对称型，无法穿透）",
        _ if answered < 2 => "应答的服务器不足两台，无法判断映射行为",
        _ => "映射行为未知",
    };
    let filtering = match (rep.proto, rep.filtering) {
        ("tcp", _) => "TCP 不检测过滤行为",
        (_, "independent") => "端点无关过滤",
        (_, "address") => "地址相关过滤",
        (_, "address_port") => "地址和端口相关过滤",
        _ => "服务器不支持 CHANGE-REQUEST，过滤行为未知",
    };
    let kind = match rep.nat_type {
        1 => "NAT1 全锥形",
        2 => "NAT2 受限锥形",
        3 => "NAT3 端口受限锥形",
        4 => "NAT4 对称型",
        _ => "类型未定",
    };
    format!("{kind}：{mapping}；{filtering}")
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "NAT3 端口受限锥形：端点无关映射（可用于穿透）；地址和端口相关过滤"
        );
    }
}
