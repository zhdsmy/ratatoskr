//! DNAT in the plugin's own chain. The whole chain and its PREROUTING jump
//! are replaced in one `iptables-restore --noflush` commit (a declared user
//! chain is flushed and refilled), then read back. Nothing here touches
//! the firmware's VSERVER chain or nvram. Rules carry no `-m comment`: the
//! router ships `xt_comment` but does not load it, and the chain is ours.

use std::fmt::Write as _;
use std::net::SocketAddrV4;
use std::time::Duration;

use ratatoskr_sys::{Cmd, Runner};

use crate::config::Proto;

pub const CHAIN: &str = "RATATOSKR_DNAT";
const RESTORE_TRIES: u32 = 3;

/// One forwarded port on one inbound interface.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Forward {
    pub rule: String,
    /// The rule's interface, or the WAN.
    pub iface: String,
    pub proto: Proto,
    pub port: u16,
    pub target: SocketAddrV4,
}

impl Forward {
    fn line(&self) -> String {
        let p = self.proto.as_str();
        format!(
            "-A {CHAIN} -i {} -p {p} -m {p} --dport {} -j DNAT --to-destination {}",
            self.iface, self.port, self.target
        )
    }

    fn key(&self) -> LiveForward {
        (self.iface.clone(), self.proto, self.port, self.target)
    }
}

/// A forward as read back: interface (`""` for none), protocol, port, target.
pub type LiveForward = (String, Proto, u16, SocketAddrV4);

/// The desired DNAT state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub forwards: Vec<Forward>,
}

impl Plan {
    /// Interfaces that jump to the chain: the WAN and any rule's own.
    fn interfaces(&self) -> Vec<String> {
        let mut w: Vec<String> = self.forwards.iter().map(|f| f.iface.clone()).collect();
        w.sort();
        w.dedup();
        w
    }
}

/// What `iptables -t nat -S` shows of ours.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Live {
    pub chain_exists: bool,
    /// Interfaces of plain PREROUTING jumps to our chain, in order; `""`
    /// for none.
    pub jumps: Vec<String>,
    /// Position (1-based) of the first jump in PREROUTING.
    pub first_jump_at: Option<usize>,
    pub forwards: Vec<LiveForward>,
    /// Lines in our chain that are not plain forwards.
    pub unknown: Vec<String>,
    /// Jumps to our chain with more than an interface match, as listed.
    pub odd_jumps: Vec<String>,
    /// PREROUTING rules above our first jump, as listed.
    pub before: Vec<String>,
    /// Every PREROUTING rule in order, as listed: what traffic on one
    /// interface meets before its own jump (see [`path`]).
    pub prerouting: Vec<String>,
}

/// How a live table compares to a plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Differences that need a rewrite; empty when the table is right.
    pub problems: Vec<String>,
    /// Rules above our jump that catch our traffic first: our part of the
    /// table is as planned, but a rewrite cannot make it work.
    pub shadowed: Vec<String>,
    /// Things we cannot prove harmless (an earlier rule may catch our
    /// traffic first).
    pub warnings: Vec<String>,
}

/// Errors of `iptables -S` that a second try may not see.
fn transient(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("xtables lock") || s.contains("temporarily unavailable") || s.contains("try again")
}

/// Lists one nat chain. `Ok(None)`: the chain does not exist. A lock or
/// busy error is retried; a cut listing is an error, never a short table.
fn list(runner: &dyn Runner, chain: &str) -> Result<Option<String>, String> {
    let cmd = Cmd::new("iptables", &["-t", "nat", "-S", chain]);
    for attempt in 0..3 {
        let out = runner
            .run(&cmd)
            .map_err(|e| format!("没能运行路由器的防火墙工具 iptables：{e}"))?;
        if out.truncated {
            return Err(format!("{chain} 里的规则太多，列表被截断，所以没有改动"));
        }
        if out.success() {
            return Ok(Some(out.stdout));
        }
        if out.stderr.contains("No chain/target/match") {
            return Ok(None);
        }
        if !(transient(&out.stderr) && attempt < 2) {
            return Err(format!("读不出转发规则（{chain}）：{}", out.summary()));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(format!("读不出转发规则（{chain}）"))
}

/// Reads our part of the nat table.
///
/// # Errors
/// `iptables -S` failed for another reason than a missing chain, or its
/// output was cut.
pub fn read_live(runner: &dyn Runner) -> Result<Live, String> {
    let pre = list(runner, "PREROUTING")?.ok_or("路由器里找不到转发表（PREROUTING）")?;
    let mut live = Live::default();
    for (i, line) in pre.lines().filter(|l| l.starts_with("-A PREROUTING")).enumerate() {
        live.prerouting.push(line.to_owned());
        let words: Vec<&str> = line.split_whitespace().collect();
        if !words.windows(2).any(|w| w == ["-j", CHAIN]) {
            if live.first_jump_at.is_none() {
                live.before.push(line.to_owned());
            }
            continue;
        }
        live.first_jump_at.get_or_insert(i + 1);
        match words.as_slice() {
            ["-A", "PREROUTING", "-j", _] => live.jumps.push(String::new()),
            ["-A", "PREROUTING", "-i", iface, "-j", _] => live.jumps.push((*iface).to_owned()),
            _ => live.odd_jumps.push(line.to_owned()),
        }
    }
    if let Some(chain) = list(runner, CHAIN)? {
        live.chain_exists = true;
        for line in chain.lines().filter(|l| l.starts_with("-A ")) {
            match parse_forward(line) {
                Some(f) => live.forwards.push(f),
                None => live.unknown.push(line.to_owned()),
            }
        }
    }
    Ok(live)
}

/// A forward of ours: only the options we write, plus a comment (rules
/// from 0.3.x carry one).
fn parse_forward(line: &str) -> Option<LiveForward> {
    let words = split_quoted(line);
    let mut it = words.iter().map(String::as_str);
    if it.next() != Some("-A") || it.next() != Some(CHAIN) {
        return None;
    }
    let (mut iface, mut proto, mut port, mut target, mut dnat) = (String::new(), None, None, None, false);
    while let Some(w) = it.next() {
        match w {
            "-i" => it.next()?.clone_into(&mut iface),
            "-p" => proto = Some(it.next()?),
            "-m" => match it.next()? {
                "comment" => {
                    (it.next()? == "--comment").then_some(())?;
                    it.next()?;
                }
                m if Some(m) == proto => {}
                _ => return None,
            },
            "--dport" => port = it.next()?.parse().ok(),
            "-j" => dnat = it.next()? == "DNAT",
            "--to-destination" => target = it.next()?.parse().ok(),
            _ => return None,
        }
    }
    let proto = match proto? {
        "tcp" => Proto::Tcp,
        "udp" => Proto::Udp,
        _ => return None,
    };
    dnat.then_some(())?;
    Some((iface, proto, port?, target?))
}

/// Splits an `iptables -S` line on spaces, keeping a quoted comment whole.
fn split_quoted(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// What an earlier PREROUTING rule does to traffic on `iface` (to `port`
/// over `proto`, when given): `Some(true)` provably catches all of it
/// first, `Some(false)` may catch some, `None` cannot touch it.
fn shadows(line: &str, iface: &str, to: Option<(Proto, u16)>) -> Option<bool> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let target_at = words.iter().position(|w| *w == "-j")?;
    let target = words.get(target_at + 1)?;
    let mut constrained = false;
    let mut i = 2;
    while i < target_at {
        let value = words.get(i + 1).copied();
        match (words[i], to) {
            ("-i", _) if value.is_some_and(|w| w != iface && w != "+") => return None,
            ("-i", _) => i += 2,
            ("-p", Some((proto, _))) if value == Some(proto.as_str()) => i += 2,
            ("-p", Some(_)) => return None,
            ("-m", Some((proto, _))) if value == Some(proto.as_str()) => i += 2,
            ("--dport", Some((_, port))) => match value.and_then(|v| v.parse::<u16>().ok()) {
                Some(p) if p == port => i += 2,
                Some(_) => return None,
                // A range or a negation: it may or may not match.
                None => {
                    constrained = true;
                    i += 2;
                }
            },
            _ => {
                constrained = true;
                i += 1;
            }
        }
    }
    let terminal = matches!(*target, "DNAT" | "REDIRECT" | "ACCEPT" | "DROP" | "RETURN" | "REJECT");
    Some(terminal && !constrained)
}

/// Why traffic on one interface does not reach our chain as planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathProblem {
    /// `missing` (no jump, no chain), `shadowed` (an earlier rule catches
    /// it all), `mismatch` (a duplicate jump, a jump with extra conditions,
    /// a rule in our chain we did not write).
    pub code: &'static str,
    pub message: String,
}

/// What traffic on `iface` (to `port` over `proto`, when given) meets on
/// its way to our chain: the PREROUTING rules above the first jump that
/// applies to it, the jumps themselves, and foreign rules in the chain.
/// Returns the problems and the warnings (earlier rules that may catch some
/// of it). The same check serves [`verify`] and a fixed rule's read-back.
#[must_use]
pub fn path(live: &Live, iface: &str, to: Option<(Proto, u16)>) -> (Vec<PathProblem>, Vec<String>) {
    let mut problems = Vec::new();
    let mut warnings = Vec::new();
    let mut problem = |code, message: String| problems.push(PathProblem { code, message });
    if !live.chain_exists {
        problem("missing", format!("插件的转发规则不见了（{CHAIN}）"));
    }
    if !live.unknown.is_empty() {
        problem(
            "mismatch",
            format!("插件的转发规则里有 {} 条不认识的规则（{CHAIN}）", live.unknown.len()),
        );
    }
    if !live.odd_jumps.is_empty() {
        problem("mismatch", "插件的转发入口被加了额外条件".into());
    }
    let applies = |j: &str| j.is_empty() || j == iface;
    let jumps = live.jumps.iter().filter(|j| applies(j)).count();
    if jumps > 1 {
        problem("mismatch", format!("{iface} 上的转发入口重复了"));
    }
    let first = live.prerouting.iter().position(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["-A", "PREROUTING", "-j", c] => *c == CHAIN,
            ["-A", "PREROUTING", "-i", i, "-j", c] => *c == CHAIN && applies(i),
            _ => false,
        }
    });
    let Some(first) = first else {
        problem("missing", format!("{iface} 上缺少插件的转发入口"));
        return (problems, warnings);
    };
    let what = match to {
        Some((proto, port)) => format!(" {iface} 上 {} {port} 的连接", proto.as_str()),
        None => format!(" {iface} 上的连接"),
    };
    for line in &live.prerouting[..first] {
        if line
            .split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|w| w == ["-j", CHAIN])
        {
            continue;
        }
        match shadows(line, iface, to) {
            Some(true) => problem("shadowed", format!("路由器上有别的规则先接走了{what}：{line}")),
            Some(false) => warnings.push(format!("可能先接走 {iface} 上的连接：{line}")),
            None => {}
        }
    }
    (problems, warnings)
}

/// Compares the live table to the plan: chain content, each forward on its
/// own interface, one plain jump per interface, and nothing above the jump
/// that catches the traffic first.
#[must_use]
pub fn verify(plan: &Plan, live: &Live) -> Verdict {
    let mut v = Verdict::default();
    let mut want: Vec<_> = plan.forwards.iter().map(Forward::key).collect();
    let mut have = live.forwards.clone();
    want.sort();
    have.sort();
    let mut jumps = live.jumps.clone();
    jumps.sort();
    if want != have {
        v.problems.push("转发规则与配置不一致".into());
    }
    if jumps != plan.interfaces() {
        v.problems.push("转发入口缺失或重复".into());
    }
    for f in &plan.forwards {
        let (problems, warnings) = path(live, &f.iface, Some((f.proto, f.port)));
        for p in problems {
            let list = if p.code == "shadowed" {
                &mut v.shadowed
            } else {
                &mut v.problems
            };
            if !list.contains(&p.message) {
                list.push(p.message);
            }
        }
        for w in warnings {
            if !v.warnings.contains(&w) {
                v.warnings.push(w);
            }
        }
    }
    v
}

/// Does the live table hold the plan (chain content, jumps)? See
/// [`verify`]; a rule above the jump that catches the traffic is not ours
/// to change and does not count here.
#[must_use]
pub fn matches(plan: &Plan, live: &Live) -> bool {
    verify(plan, live).problems.is_empty()
}

/// The restore input that makes the live table match the plan.
#[must_use]
pub fn restore_input(plan: &Plan, live: &Live) -> String {
    let mut out = String::from("*nat\n");
    let _ = writeln!(out, ":{CHAIN} - [0:0]");
    for f in &plan.forwards {
        out.push_str(&f.line());
        out.push('\n');
    }
    let wans = plan.interfaces();
    let mut kept: Vec<&str> = Vec::new();
    for iface in &live.jumps {
        if wans.contains(iface) && !kept.contains(&iface.as_str()) {
            kept.push(iface);
        } else {
            out.push_str(&jump("-D", iface));
        }
    }
    for line in &live.odd_jumps {
        out.push_str(&line.replacen("-A PREROUTING", "-D PREROUTING", 1));
        out.push('\n');
    }
    for iface in wans.iter().filter(|w| !kept.contains(&w.as_str())) {
        out.push_str(&jump("-I", iface).replacen("-I PREROUTING", "-I PREROUTING 1", 1));
    }
    out.push_str("COMMIT\n");
    out
}

fn jump(op: &str, iface: &str) -> String {
    if iface.is_empty() {
        format!("{op} PREROUTING -j {CHAIN}\n")
    } else {
        format!("{op} PREROUTING -i {iface} -j {CHAIN}\n")
    }
}

/// Makes the table match `plan` and reads it back. Retries: iptables 1.4.15
/// has no lock, and a firmware rebuild may run at the same time.
///
/// # Errors
/// The plan has no WAN interface, or the table still differs after the
/// last try.
pub fn apply(runner: &dyn Runner, plan: &Plan) -> Result<(), String> {
    if plan.forwards.is_empty() || plan.forwards.iter().any(|f| f.iface.is_empty()) {
        return Err("没有找到外网接口，到「设置」里填写".to_owned());
    }
    let mut last = String::new();
    for attempt in 0..RESTORE_TRIES {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        let live = read_live(runner)?;
        if matches(plan, &live) {
            return Ok(());
        }
        let input = restore_input(plan, &live);
        let cmd = Cmd::new("iptables-restore", &["--noflush"]).stdin(input.into_bytes());
        match runner.run(&cmd) {
            Ok(out) if out.success() => {
                if matches(plan, &read_live(runner)?) {
                    return Ok(());
                }
                last = "写入的转发规则和读回来的不一致".to_owned();
            }
            Ok(out) => last = format!("iptables-restore {}", out.summary()),
            Err(e) => last = format!("iptables-restore: {e}"),
        }
    }
    Err(last)
}

/// Removes the jumps and the chain, then reads back that both are gone.
///
/// # Errors
/// A read failed, or a jump or the chain is still there; the message names
/// each failed command.
pub fn clear(runner: &dyn Runner) -> Result<(), String> {
    let live = read_live(runner)?;
    let mut failed = Vec::new();
    let mut run = |args: Vec<String>| {
        let shown = format!("iptables {}", args.join(" "));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match runner.run(&Cmd::new("iptables", &refs)) {
            Ok(out) if out.success() => {}
            Ok(out) => failed.push(format!("{shown}：{}", out.summary())),
            Err(e) => failed.push(format!("{shown}：{e}")),
        }
    };
    let specs = live.jumps.iter().map(|iface| jump("-D", iface)).chain(
        live.odd_jumps
            .iter()
            .map(|l| l.replacen("-A PREROUTING", "-D PREROUTING", 1)),
    );
    for spec in specs {
        let mut args = vec!["-t".to_owned(), "nat".to_owned()];
        args.extend(spec.split_whitespace().map(str::to_owned));
        run(args);
    }
    if live.chain_exists {
        for op in ["-F", "-X"] {
            run(vec!["-t".into(), "nat".into(), op.into(), CHAIN.into()]);
        }
    }
    let after = read_live(runner)?;
    if after.chain_exists || !after.jumps.is_empty() || !after.odd_jumps.is_empty() {
        let mut why = vec!["链或跳转仍然存在".to_owned()];
        why.extend(failed);
        return Err(why.join("；"));
    }
    Ok(())
}

/// What a conntrack cleanup did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flushed {
    /// Entries deleted; 0 is a normal answer.
    Deleted(u32),
    /// `conntrack` is not installed.
    Missing,
    Failed(String),
}

/// Drops conntrack entries of inbound flows to `port` that still go to
/// `old` (the reply comes from the old target), so a new target takes
/// effect for peers that keep sending. Our own STUN flows leave from
/// `port`; their reply source is the STUN server, never a LAN target.
#[must_use]
pub fn flush_conntrack(runner: &dyn Runner, proto: Proto, port: u16, old: SocketAddrV4) -> Flushed {
    let (port, ip, oport) = (port.to_string(), old.ip().to_string(), old.port().to_string());
    let args = [
        "-D",
        "-p",
        proto.as_str(),
        "--orig-port-dst",
        &port,
        "--reply-src",
        &ip,
        "--reply-port-src",
        &oport,
    ];
    match runner.run(&Cmd::new("conntrack", &args)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Flushed::Missing,
        Err(e) => Flushed::Failed(e.to_string()),
        Ok(out) => {
            let text = format!("{}\n{}", out.stderr, out.stdout);
            let count = text.lines().find_map(|l| {
                let (n, rest) = l.split(": ").last()?.split_once(' ')?;
                rest.starts_with("flow entries have been deleted")
                    .then(|| n.parse().ok())
                    .flatten()
            });
            match count {
                Some(n) => Flushed::Deleted(n),
                None => Flushed::Failed(out.summary()),
            }
        }
    }
}

/// Whether FORWARD lets DNATed traffic through: `Some` when the listing
/// proves it either way, `None` with the reason when it cannot tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardCheck {
    pub accepts: Option<bool>,
    pub detail: String,
}

/// Is the firmware letting DNATed traffic through FORWARD?
#[must_use]
pub fn forward_accepts_dnat(runner: &dyn Runner) -> ForwardCheck {
    let unknown = |detail: String| ForwardCheck { accepts: None, detail };
    let out = match runner.run(&Cmd::new("iptables", &["-S", "FORWARD"])) {
        Err(e) => return unknown(format!("没能运行路由器的防火墙工具 iptables：{e}")),
        Ok(out) if out.truncated => return unknown("防火墙规则太多，没有读全".into()),
        Ok(out) if !out.success() => return unknown(format!("读不出防火墙规则：{}", out.summary())),
        Ok(out) => out.stdout,
    };
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let accept_at = lines
        .iter()
        .position(|l| l.contains("--ctstate DNAT") && l.contains("-j ACCEPT"));
    let policy_accept = lines.contains(&"-P FORWARD ACCEPT");
    // Rules that drop, or hand the decision to another chain.
    let deciding = |l: &&str| {
        l.starts_with("-A FORWARD")
            && l.split_whitespace()
                .skip_while(|w| *w != "-j")
                .nth(1)
                .is_some_and(|t| !matches!(t, "ACCEPT" | "LOG" | "MARK" | "RETURN"))
    };
    let first_other = lines.iter().position(deciding);
    let proven = |accepts: bool, detail: &str| ForwardCheck {
        accepts: Some(accepts),
        detail: detail.to_owned(),
    };
    match (accept_at, first_other) {
        (Some(a), Some(o)) if o < a => unknown(format!("放行转发的规则前面还有别的规则：{}", lines[o])),
        (Some(_), _) => proven(true, "FORWARD 放行 DNAT 连接"),
        (None, None) if policy_accept => proven(true, "FORWARD 默认放行"),
        (None, None) => proven(false, "FORWARD 默认丢弃且没有放行 DNAT 连接"),
        (None, Some(o)) if lines[o] == "-A FORWARD -j DROP" => proven(false, "FORWARD 末尾丢弃且没有放行 DNAT 连接"),
        (None, Some(o)) => unknown(format!("由别的规则决定：{}", lines[o])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::fake::FakeRunner;
    use ratatoskr_sys::Output;

    fn plan() -> Plan {
        Plan {
            forwards: vec![
                Forward {
                    rule: "qb".into(),
                    iface: "ppp0".into(),
                    proto: Proto::Tcp,
                    port: 41000,
                    target: "192.168.77.8:9300".parse().unwrap(),
                },
                Forward {
                    rule: "ponte".into(),
                    iface: "ppp0".into(),
                    proto: Proto::Udp,
                    port: 41005,
                    target: "192.168.77.3:7208".parse().unwrap(),
                },
            ],
        }
    }

    fn out(text: &str) -> Output {
        Output {
            code: Some(0),
            stdout: text.into(),
            ..Output::default()
        }
    }

    #[test]
    fn restore_input_replaces_chain_and_fixes_jumps() {
        let live = Live {
            chain_exists: true,
            jumps: vec!["eth0".into(), "ppp0".into(), "ppp0".into()],
            ..Live::default()
        };
        let input = restore_input(&plan(), &live);
        assert_eq!(
            input,
            "*nat\n:RATATOSKR_DNAT - [0:0]\n\
             -A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 -j DNAT --to-destination 192.168.77.8:9300\n\
             -A RATATOSKR_DNAT -i ppp0 -p udp -m udp --dport 41005 -j DNAT --to-destination 192.168.77.3:7208\n\
             -D PREROUTING -i eth0 -j RATATOSKR_DNAT\n\
             -D PREROUTING -i ppp0 -j RATATOSKR_DNAT\n\
             COMMIT\n"
        );
        let fresh = restore_input(&plan(), &Live::default());
        assert!(fresh.contains("-I PREROUTING 1 -i ppp0 -j RATATOSKR_DNAT\n"));
    }

    #[test]
    fn live_parsing_and_match() {
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -t nat -S PREROUTING".into(),
            out("-P PREROUTING ACCEPT\n-A PREROUTING -j BIFROST_PREROUTING\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n-A PREROUTING -d 10.0.0.2/32 -j VSERVER\n"),
        ));
        r.replies.push((
            "iptables -t nat -S RATATOSKR_DNAT".into(),
            out("-N RATATOSKR_DNAT\n-A RATATOSKR_DNAT -i ppp0 -p udp -m udp --dport 41005 -m comment --comment \"ratatoskr: ponte\" -j DNAT --to-destination 192.168.77.3:7208\n-A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 -m comment --comment ratatoskr:qb -j DNAT --to-destination 192.168.77.8:9300\n"),
        ));
        let live = read_live(&r).unwrap();
        assert_eq!(live.jumps, vec!["ppp0"]);
        assert_eq!(live.first_jump_at, Some(2));
        assert!(live.unknown.is_empty(), "{:?}", live.unknown);
        assert!(matches(&plan(), &live));
        assert_eq!(
            verify(&plan(), &live).warnings.len(),
            1,
            "the jump above ours is not proven harmless"
        );
        apply(&r, &plan()).unwrap();
        assert!(
            !r.commands().iter().any(|(c, _)| c.starts_with("iptables-restore")),
            "no-op when matching"
        );
        let mut other = plan();
        other.forwards[0].target = "192.168.77.8:9999".parse().unwrap();
        assert!(!matches(&other, &live));
    }

    #[test]
    fn forwards_stay_on_their_own_interface() {
        let mut two = plan();
        two.forwards[1].iface = "wan1".into();
        let input = restore_input(&two, &Live::default());
        assert!(input.contains("-A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 "));
        assert!(input.contains("-A RATATOSKR_DNAT -i wan1 -p udp -m udp --dport 41005 "));
        assert!(input.contains("-I PREROUTING 1 -i ppp0 -j RATATOSKR_DNAT\n"));
        assert!(input.contains("-I PREROUTING 1 -i wan1 -j RATATOSKR_DNAT\n"));

        // Both jumps exist, but each forward matches only its own interface.
        let live = |chain: &str| {
            let mut r = FakeRunner::default();
            r.replies.push((
                "iptables -t nat -S PREROUTING".into(),
                out("-A PREROUTING -i wan1 -j RATATOSKR_DNAT\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n"),
            ));
            r.replies.push(("iptables -t nat -S RATATOSKR_DNAT".into(), out(chain)));
            read_live(&r).unwrap()
        };
        let own = live(
            "-N RATATOSKR_DNAT\n\
             -A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 -j DNAT --to-destination 192.168.77.8:9300\n\
             -A RATATOSKR_DNAT -i wan1 -p udp -m udp --dport 41005 -j DNAT --to-destination 192.168.77.3:7208\n",
        );
        assert!(matches(&two, &own));
        // Rules written by 0.3.1 and older match every interface.
        let shared = live(
            "-N RATATOSKR_DNAT\n\
             -A RATATOSKR_DNAT -p tcp -m tcp --dport 41000 -j DNAT --to-destination 192.168.77.8:9300\n\
             -A RATATOSKR_DNAT -p udp -m udp --dport 41005 -j DNAT --to-destination 192.168.77.3:7208\n",
        );
        assert!(!matches(&two, &shared));
        assert!(!matches(&plan(), &shared), "upgrades rewrite the chain");
    }

    #[test]
    fn apply_gives_up_when_read_back_differs() {
        let mut r = FakeRunner::default();
        r.replies
            .push(("iptables -t nat -S PREROUTING".into(), out("-P PREROUTING ACCEPT\n")));
        r.replies.push((
            "iptables -t nat -S RATATOSKR_DNAT".into(),
            Output {
                code: Some(1),
                stderr: "No chain/target/match by that name.".into(),
                ..Output::default()
            },
        ));
        let err = apply(&r, &plan()).unwrap_err();
        assert_eq!(err, "写入的转发规则和读回来的不一致");
        let restores = r
            .commands()
            .into_iter()
            .filter(|(c, _)| c.starts_with("iptables-restore"))
            .count();
        assert_eq!(restores, 3);
        assert!(apply(&r, &Plan::default()).is_err());
    }

    #[test]
    fn forward_check() {
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -S FORWARD".into(),
            out("-P FORWARD ACCEPT\n-A FORWARD -m conntrack --ctstate DNAT -j ACCEPT\n-A FORWARD -j DROP\n"),
        ));
        assert_eq!(forward_accepts_dnat(&r).accepts, Some(true));
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -S FORWARD".into(),
            out("-P FORWARD ACCEPT\n-A FORWARD -j DROP\n"),
        ));
        assert_eq!(forward_accepts_dnat(&r).accepts, Some(false));
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -S FORWARD".into(),
            out("-P FORWARD DROP\n-A FORWARD -i br0 -j SECURITY\n"),
        ));
        let c = forward_accepts_dnat(&r);
        assert_eq!(c.accepts, None, "another chain decides");
        assert!(c.detail.contains("SECURITY"));
    }

    fn table(pre: &str, chain: &str) -> FakeRunner {
        let mut r = FakeRunner::default();
        r.replies.push(("iptables -t nat -S PREROUTING".into(), out(pre)));
        r.replies.push(("iptables -t nat -S RATATOSKR_DNAT".into(), out(chain)));
        r
    }

    const CHAIN_OK: &str = "-N RATATOSKR_DNAT\n\
         -A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 -j DNAT --to-destination 192.168.77.8:9300\n\
         -A RATATOSKR_DNAT -i ppp0 -p udp -m udp --dport 41005 -j DNAT --to-destination 192.168.77.3:7208\n";

    #[test]
    fn foreign_rules_in_our_chain_and_odd_jumps_need_a_rewrite() {
        let extra = format!("{CHAIN_OK}-A RATATOSKR_DNAT -p tcp -j ACCEPT\n");
        let live = read_live(&table("-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n", &extra)).unwrap();
        assert_eq!(live.unknown.len(), 1);
        assert!(!matches(&plan(), &live));
        let odd = "-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n-A PREROUTING -i ppp0 -s 10.0.0.0/8 -j RATATOSKR_DNAT\n";
        let live = read_live(&table(odd, CHAIN_OK)).unwrap();
        assert_eq!(live.odd_jumps.len(), 1);
        assert!(!matches(&plan(), &live));
        assert!(restore_input(&plan(), &live).contains("-D PREROUTING -i ppp0 -s 10.0.0.0/8 -j RATATOSKR_DNAT\n"));
        let twice = "-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n";
        assert!(
            !matches(&plan(), &read_live(&table(twice, CHAIN_OK)).unwrap()),
            "duplicate jump"
        );
    }

    #[test]
    fn earlier_rules_that_catch_our_traffic() {
        let check = |before: &str| {
            let pre = format!("{before}\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n");
            verify(&plan(), &read_live(&table(&pre, CHAIN_OK)).unwrap())
        };
        let all = check("-A PREROUTING -i ppp0 -j ACCEPT");
        assert_eq!(all.shadowed.len(), 2, "both forwards: {all:?}");
        assert!(all.problems.is_empty(), "a rewrite cannot fix it: {all:?}");
        assert!(matches(
            &plan(),
            &read_live(&table(
                "-A PREROUTING -i ppp0 -j ACCEPT\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n",
                CHAIN_OK
            ))
            .unwrap()
        ));
        // Exactly our TCP port: that forward is dead; the UDP one is fine.
        let ours = check("-A PREROUTING -i ppp0 -p tcp -m tcp --dport 41000 -j DNAT --to-destination 10.0.0.9");
        assert!(ours.shadowed.len() == 1 && ours.warnings.is_empty(), "{ours:?}");
        let some = check("-A PREROUTING -i ppp0 -p tcp -s 10.0.0.0/8 -j RETURN");
        assert!(some.problems.is_empty() && some.warnings.len() == 1, "{some:?}");
        let chain = check("-A PREROUTING -j BIFROST_PREROUTING");
        assert!(chain.problems.is_empty() && chain.warnings.len() == 1, "{chain:?}");
        let other_iface = check("-A PREROUTING -i br0 -j ACCEPT");
        assert_eq!(other_iface, Verdict::default());
        let other_port = check("-A PREROUTING -i ppp0 -p tcp --dport 22 -j RETURN");
        assert_eq!(other_port, Verdict::default());
    }

    #[test]
    fn each_interface_is_checked_up_to_its_own_jump() {
        // A RETURN for ppp1 sits after the ppp0 jump but before ppp1's.
        let pre = "-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n\
                   -A PREROUTING -i ppp1 -j RETURN\n\
                   -A PREROUTING -i ppp1 -j RATATOSKR_DNAT\n";
        let live = read_live(&table(pre, CHAIN_OK)).unwrap();
        let (p, _) = path(&live, "ppp0", Some((Proto::Tcp, 41000)));
        assert!(p.is_empty(), "{p:?}");
        let (p, _) = path(&live, "ppp1", Some((Proto::Tcp, 41000)));
        assert_eq!(p[0].code, "shadowed");
        let (p, _) = path(&live, "eth9", None);
        assert_eq!(p[0].code, "missing");
        let twice = read_live(&table(
            "-A PREROUTING -j RATATOSKR_DNAT\n-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n",
            CHAIN_OK,
        ))
        .unwrap();
        let (p, _) = path(&twice, "ppp0", None);
        assert_eq!(p[0].code, "mismatch", "an unconditional and a ppp0 jump");
    }

    #[test]
    fn read_errors_are_not_a_missing_chain() {
        let mut r = FakeRunner::default();
        r.replies.push(("iptables -t nat -S PREROUTING".into(), out("")));
        r.replies.push((
            "iptables -t nat -S RATATOSKR_DNAT".into(),
            Output {
                code: Some(4),
                stderr: "Another app is currently holding the xtables lock.".into(),
                ..Output::default()
            },
        ));
        let err = read_live(&r).unwrap_err();
        assert!(err.contains("xtables lock"), "{err}");
        let tries = r
            .commands()
            .iter()
            .filter(|(c, _)| c.ends_with("RATATOSKR_DNAT"))
            .count();
        assert_eq!(tries, 3, "a lock error is retried");
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -t nat -S PREROUTING".into(),
            Output {
                code: Some(0),
                stdout: "-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n".into(),
                truncated: true,
                ..Output::default()
            },
        ));
        assert!(
            read_live(&r).unwrap_err().contains("截断"),
            "a cut table is never acted on"
        );
        assert!(apply(&r, &plan()).is_err());
        assert!(r.commands().iter().all(|(c, _)| !c.starts_with("iptables-restore")));
    }

    #[test]
    fn clear_reads_back_and_reports() {
        let r = table("-A PREROUTING -i ppp0 -j RATATOSKR_DNAT\n", CHAIN_OK);
        let err = clear(&r).unwrap_err();
        assert!(err.contains("仍然存在"), "the fake table never changes: {err}");
        let cmds: Vec<String> = r.commands().into_iter().map(|(c, _)| c).collect();
        assert!(cmds.contains(&"iptables -t nat -D PREROUTING -i ppp0 -j RATATOSKR_DNAT".to_owned()));
        assert!(cmds.contains(&"iptables -t nat -X RATATOSKR_DNAT".to_owned()));
        let mut gone = FakeRunner::default();
        gone.replies
            .push(("iptables -t nat -S PREROUTING".into(), out("-P PREROUTING ACCEPT\n")));
        gone.replies.push((
            "iptables -t nat -S RATATOSKR_DNAT".into(),
            Output {
                code: Some(1),
                stderr: "iptables: No chain/target/match by that name.".into(),
                ..Output::default()
            },
        ));
        clear(&gone).unwrap();
    }

    #[test]
    fn conntrack_cleanup_is_scoped_and_read() {
        let mut r = FakeRunner::default();
        r.replies.push((
            "conntrack".into(),
            Output {
                code: Some(0),
                stderr: "conntrack v1.4.6 (conntrack-tools): 2 flow entries have been deleted.".into(),
                ..Output::default()
            },
        ));
        let old = "192.168.77.8:9300".parse().unwrap();
        assert_eq!(flush_conntrack(&r, Proto::Udp, 41005, old), Flushed::Deleted(2));
        assert_eq!(
            r.commands()[0].0,
            "conntrack -D -p udp --orig-port-dst 41005 --reply-src 192.168.77.8 --reply-port-src 9300"
        );
        let mut none = FakeRunner::default();
        none.replies.push((
            "conntrack".into(),
            Output {
                code: Some(1),
                stderr: "conntrack v1.4.6 (conntrack-tools): 0 flow entries have been deleted.".into(),
                ..Output::default()
            },
        ));
        assert_eq!(flush_conntrack(&none, Proto::Tcp, 1, old), Flushed::Deleted(0));
        let mut bad = FakeRunner::default();
        bad.replies.push((
            "conntrack".into(),
            Output {
                code: Some(1),
                stderr: "conntrack: Operation not permitted".into(),
                ..Output::default()
            },
        ));
        assert!(matches!(flush_conntrack(&bad, Proto::Tcp, 1, old), Flushed::Failed(_)));
    }
}
