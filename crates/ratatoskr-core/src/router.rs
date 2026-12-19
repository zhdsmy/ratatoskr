//! Router facts from nvram: the WAN interface and NTP state.

use std::io;
use std::time::Duration;

use ratatoskr_sys::{Cmd, Runner};

/// `nvram get <key>`; a key that is not set is empty. Without an `nvram`
/// program (tests, other systems) every key is empty.
///
/// # Errors
/// `nvram` could not start (for example out of memory), timed out or
/// failed.
pub fn nvram(runner: &dyn Runner, key: &str) -> Result<String, String> {
    match runner.run(&Cmd::new("nvram", &["get", key]).timeout(Duration::from_secs(5))) {
        Ok(o) if o.success() => Ok(o.stdout.trim().to_owned()),
        Ok(o) => Err(format!("nvram get {key}：{}", o.summary())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("nvram get {key}：{e}")),
    }
}

/// The WAN interface: the configured one, else the primary WAN unit's PPP
/// interface for PPPoE/PPTP/L2TP, else its plain interface.
///
/// # Errors
/// nvram could not be read.
pub fn wan_interface(runner: &dyn Runner, configured: &str) -> Result<String, String> {
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    let unit = match nvram(runner, "wan_primary")?.as_str() {
        "1" => "wan1",
        _ => "wan0",
    };
    let proto = nvram(runner, &format!("{unit}_proto"))?;
    if matches!(proto.as_str(), "pppoe" | "pptp" | "l2tp") {
        let ppp = nvram(runner, &format!("{unit}_pppoe_ifname"))?;
        if !ppp.is_empty() {
            return Ok(ppp);
        }
    }
    nvram(runner, &format!("{unit}_ifname"))
}

/// Asuswrt sets `ntp_ready=1` once the clock is synchronized. When nvram
/// has no answer (tests, other systems, a failed `nvram`) a plausible clock
/// counts.
#[must_use]
pub fn ntp_ready(runner: &dyn Runner) -> bool {
    match nvram(runner, "ntp_ready").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => crate::time::plausible(crate::time::now()),
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::HashMap;
    use std::io;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use ratatoskr_sys::{Cmd, Output, Runner};

    /// Answers `nvram get` from a map and records every other command,
    /// answering it from `replies` (by display prefix) or with success.
    /// While `nvram_down` is set `nvram` cannot start, as when the router
    /// is out of memory.
    #[derive(Default)]
    pub struct FakeRunner {
        pub nvram: HashMap<String, String>,
        pub nvram_down: AtomicBool,
        pub replies: Vec<(String, Output)>,
        pub log: Mutex<Vec<(String, String)>>,
    }

    impl Runner for FakeRunner {
        fn run(&self, cmd: &Cmd) -> io::Result<Output> {
            if cmd.program == "nvram" && cmd.args.first().is_some_and(|a| a == "get") {
                if self.nvram_down.load(Ordering::SeqCst) {
                    return Err(io::Error::from_raw_os_error(12));
                }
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
        assert_eq!(wan_interface(&r, ""), Ok("ppp0".to_owned()));
        assert_eq!(wan_interface(&r, "eth9"), Ok("eth9".to_owned()));
        r.nvram.insert("wan0_proto".into(), "dhcp".into());
        assert_eq!(wan_interface(&r, ""), Ok("eth0".to_owned()));
        r.nvram.insert("ntp_ready".into(), "0".into());
        assert!(!ntp_ready(&r));
    }

    #[test]
    fn a_failed_nvram_is_an_error() {
        let mut r = FakeRunner::default();
        r.nvram.insert("ntp_ready".into(), "0".into());
        r.nvram_down.store(true, std::sync::atomic::Ordering::SeqCst);
        let e = nvram(&r, "wan0_proto").unwrap_err();
        assert!(e.contains("wan0_proto") && e.contains("os error 12"), "{e}");
        assert!(wan_interface(&r, "").is_err());
        assert_eq!(wan_interface(&r, "eth9"), Ok("eth9".to_owned()));
        // Without an answer the clock judges itself.
        assert_eq!(ntp_ready(&r), crate::time::plausible(crate::time::now()));
    }

    /// Answers every command alike.
    struct Answer(fn() -> io::Result<ratatoskr_sys::Output>);

    impl Runner for Answer {
        fn run(&self, _: &Cmd) -> io::Result<ratatoskr_sys::Output> {
            (self.0)()
        }
    }

    #[test]
    fn nvram_failures_and_a_missing_program() {
        let failed = Answer(|| {
            Ok(ratatoskr_sys::Output {
                code: Some(1),
                stderr: "nvram: busy\n".into(),
                ..ratatoskr_sys::Output::default()
            })
        });
        let e = nvram(&failed, "k").unwrap_err();
        assert!(e.contains("exit 1") && e.contains("busy"), "{e}");
        let slow = Answer(|| {
            Ok(ratatoskr_sys::Output {
                timed_out: true,
                ..ratatoskr_sys::Output::default()
            })
        });
        assert!(nvram(&slow, "k").unwrap_err().contains("timed out"));
        // Not a router: every key is empty.
        let missing = Answer(|| Err(io::ErrorKind::NotFound.into()));
        assert_eq!(nvram(&missing, "k"), Ok(String::new()));
    }
}
