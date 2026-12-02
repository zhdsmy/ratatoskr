//! Router facts from nvram: the WAN interface and NTP state.

use std::time::Duration;

use ratatoskr_sys::{Cmd, Runner};

/// `nvram get <key>`; empty on any failure.
#[must_use]
pub fn nvram(runner: &dyn Runner, key: &str) -> String {
    runner
        .run(&Cmd::new("nvram", &["get", key]).timeout(Duration::from_secs(5)))
        .ok()
        .filter(ratatoskr_sys::Output::success)
        .map(|o| o.stdout.trim().to_owned())
        .unwrap_or_default()
}

/// The WAN interface: the configured one, else the primary WAN unit's PPP
/// interface for PPPoE/PPTP/L2TP, else its plain interface.
#[must_use]
pub fn wan_interface(runner: &dyn Runner, configured: &str) -> String {
    if !configured.is_empty() {
        return configured.to_owned();
    }
    let unit = match nvram(runner, "wan_primary").as_str() {
        "1" => "wan1",
        _ => "wan0",
    };
    let proto = nvram(runner, &format!("{unit}_proto"));
    if matches!(proto.as_str(), "pppoe" | "pptp" | "l2tp") {
        let ppp = nvram(runner, &format!("{unit}_pppoe_ifname"));
        if !ppp.is_empty() {
            return ppp;
        }
    }
    nvram(runner, &format!("{unit}_ifname"))
}

/// Asuswrt sets `ntp_ready=1` once the clock is synchronized. Without nvram
/// (tests, other systems) a plausible clock counts.
#[must_use]
pub fn ntp_ready(runner: &dyn Runner) -> bool {
    match nvram(runner, "ntp_ready").as_str() {
        "1" => true,
        "0" => false,
        _ => crate::time::plausible(crate::time::now()),
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::HashMap;
    use std::io;
    use std::sync::Mutex;

    use ratatoskr_sys::{Cmd, Output, Runner};

    /// Answers `nvram get` from a map and records every other command,
    /// answering it from `replies` (by display prefix) or with success.
    #[derive(Default)]
    pub struct FakeRunner {
        pub nvram: HashMap<String, String>,
        pub replies: Vec<(String, Output)>,
        pub log: Mutex<Vec<(String, String)>>,
    }

    impl Runner for FakeRunner {
        fn run(&self, cmd: &Cmd) -> io::Result<Output> {
            if cmd.program == "nvram" && cmd.args.first().is_some_and(|a| a == "get") {
                let value = cmd
                    .args
                    .get(1)
                    .and_then(|k| self.nvram.get(k))
                    .cloned()
                    .unwrap_or_default();
                return Ok(Output {
                    code: Some(0),
                    stdout: format!("{value}\n"),
                    ..Output::default()
                });
            }
            let shown = cmd.display();
            let stdin = cmd
                .stdin
                .as_ref()
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            if let Ok(mut log) = self.log.lock() {
                log.push((shown.clone(), stdin));
            }
            for (prefix, out) in &self.replies {
                if shown.starts_with(prefix.as_str()) {
                    return Ok(out.clone());
                }
            }
            Ok(Output {
                code: Some(0),
                ..Output::default()
            })
        }
    }

    impl FakeRunner {
        pub fn commands(&self) -> Vec<(String, String)> {
            self.log.lock().map(|l| l.clone()).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeRunner;
    use super::*;

    #[test]
    fn wan_from_nvram() {
        let mut r = FakeRunner::default();
        r.nvram.insert("wan0_proto".into(), "pppoe".into());
        r.nvram.insert("wan0_pppoe_ifname".into(), "ppp0".into());
        r.nvram.insert("wan0_ifname".into(), "eth0".into());
        assert_eq!(wan_interface(&r, ""), "ppp0");
        assert_eq!(wan_interface(&r, "eth9"), "eth9");
        r.nvram.insert("wan0_proto".into(), "dhcp".into());
        assert_eq!(wan_interface(&r, ""), "eth0");
        r.nvram.insert("ntp_ready".into(), "0".into());
        assert!(!ntp_ready(&r));
    }
}
