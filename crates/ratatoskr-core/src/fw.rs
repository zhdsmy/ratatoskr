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
    /// Interfaces of PREROUTING jumps to our chain, in order; `""` for none.
    pub jumps: Vec<String>,
    /// Position (1-based) of the first jump in PREROUTING.
    pub first_jump_at: Option<usize>,
    pub forwards: Vec<LiveForward>,
}

/// Reads our part of the nat table.
///
/// # Errors
/// `iptables -S` failed.
pub fn read_live(runner: &dyn Runner) -> Result<Live, String> {
    let pre = run_ok(runner, &Cmd::new("iptables", &["-t", "nat", "-S", "PREROUTING"]))?;
    let mut live = Live::default();
    for (i, line) in pre.lines().filter(|l| l.starts_with("-A PREROUTING")).enumerate() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.windows(2).any(|w| w == ["-j", CHAIN]) {
            live.first_jump_at.get_or_insert(i + 1);
            let iface = words.windows(2).find(|w| w[0] == "-i").map_or("", |w| w[1]);
            live.jumps.push(iface.to_owned());
        }
    }
    let chain = runner
        .run(&Cmd::new("iptables", &["-t", "nat", "-S", CHAIN]))
        .map_err(|e| e.to_string())?;
    if chain.success() {
        live.chain_exists = true;
        for line in chain.stdout.lines() {
            if let Some(f) = parse_forward(line) {
                live.forwards.push(f);
            }
        }
    }
    Ok(live)
}

fn parse_forward(line: &str) -> Option<LiveForward> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.first() != Some(&"-A") || words.get(1) != Some(&CHAIN) {
        return None;
    }
    let arg = |flag: &str| words.windows(2).find(|w| w[0] == flag).map(|w| w[1]);
    let proto = match arg("-p")? {
        "tcp" => Proto::Tcp,
        "udp" => Proto::Udp,
        _ => return None,
    };
    Some((
        arg("-i").unwrap_or_default().to_owned(),
        proto,
        arg("--dport")?.parse().ok()?,
        arg("--to-destination")?.parse().ok()?,
    ))
}

/// Does the live table match the plan (chain content, each forward on its
/// own interface, and one jump per interface)?
#[must_use]
pub fn matches(plan: &Plan, live: &Live) -> bool {
    let mut want: Vec<_> = plan.forwards.iter().map(Forward::key).collect();
    let mut have = live.forwards.clone();
    want.sort();
    have.sort();
    let mut jumps = live.jumps.clone();
    jumps.sort();
    live.chain_exists && jumps == plan.interfaces() && want == have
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
        return Err("未找到 WAN 接口".to_owned());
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
                last = "写入后回读不一致".to_owned();
            }
            Ok(out) => last = format!("iptables-restore {}", out.summary()),
            Err(e) => last = format!("iptables-restore: {e}"),
        }
    }
    Err(last)
}

/// Removes the jump and the chain.
///
/// # Errors
/// The chain still exists afterwards.
pub fn clear(runner: &dyn Runner) -> Result<(), String> {
    let live = read_live(runner)?;
    for iface in &live.jumps {
        let spec = jump("-D", iface);
        let mut args = vec!["-t", "nat"];
        args.extend(spec.split_whitespace());
        let _ = runner.run(&Cmd::new("iptables", &args));
    }
    if live.chain_exists {
        let _ = runner.run(&Cmd::new("iptables", &["-t", "nat", "-F", CHAIN]));
        let _ = runner.run(&Cmd::new("iptables", &["-t", "nat", "-X", CHAIN]));
    }
    if read_live(runner)?.chain_exists {
        Err("链仍然存在".to_owned())
    } else {
        Ok(())
    }
}

/// Drops conntrack entries of inbound flows to `port`, so a changed target
/// takes effect for UDP peers that keep sending. Our own STUN flows leave
/// from `port`, so `--dport` does not touch them.
pub fn flush_conntrack(runner: &dyn Runner, proto: Proto, port: u16) -> String {
    let port = port.to_string();
    match runner.run(&Cmd::new("conntrack", &["-D", "-p", proto.as_str(), "--dport", &port])) {
        Ok(out) => out.last_line(),
        Err(e) => format!("conntrack: {e}"),
    }
}

/// Is the firmware letting DNATed traffic through FORWARD?
#[must_use]
pub fn forward_accepts_dnat(runner: &dyn Runner) -> Option<bool> {
    let out = runner
        .run(&Cmd::new("iptables", &["-S", "FORWARD"]))
        .ok()
        .filter(ratatoskr_sys::Output::success)?;
    let policy_accept = out.stdout.lines().any(|l| l.trim() == "-P FORWARD ACCEPT");
    let rule = out
        .stdout
        .lines()
        .any(|l| l.contains("--ctstate DNAT") && l.contains("-j ACCEPT"));
    // An ACCEPT policy still meets the firmware's catch-all DROP at the end.
    let catch_all_drop = out.stdout.lines().any(|l| l.trim() == "-A FORWARD -j DROP");
    Some(rule || (policy_accept && !catch_all_drop))
}

fn run_ok(runner: &dyn Runner, cmd: &Cmd) -> Result<String, String> {
    match runner.run(cmd) {
        Ok(out) if out.success() => Ok(out.stdout),
        Ok(out) => Err(format!("{} {}", cmd.display(), out.summary())),
        Err(e) => Err(format!("{}: {e}", cmd.display())),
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
            out("-N RATATOSKR_DNAT\n-A RATATOSKR_DNAT -i ppp0 -p udp -m udp --dport 41005 -m comment --comment \"ratatoskr:ponte\" -j DNAT --to-destination 192.168.77.3:7208\n-A RATATOSKR_DNAT -i ppp0 -p tcp -m tcp --dport 41000 -m comment --comment ratatoskr:qb -j DNAT --to-destination 192.168.77.8:9300\n"),
        ));
        let live = read_live(&r).unwrap();
        assert_eq!(live.jumps, vec!["ppp0"]);
        assert_eq!(live.first_jump_at, Some(2));
        assert!(matches(&plan(), &live));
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
        assert_eq!(err, "写入后回读不一致");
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
        assert_eq!(forward_accepts_dnat(&r), Some(true));
        let mut r = FakeRunner::default();
        r.replies.push((
            "iptables -S FORWARD".into(),
            out("-P FORWARD ACCEPT\n-A FORWARD -j DROP\n"),
        ));
        assert_eq!(forward_accepts_dnat(&r), Some(false));
    }
}
