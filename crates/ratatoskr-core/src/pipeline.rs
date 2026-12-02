//! What one mapping event does, in order:
//!
//! 1. port-sync actions;
//! 2. for `follow` rules, the DNAT switch, only when every port-sync action
//!    succeeded (otherwise DNAT keeps its old target);
//! 3. the other actions, honouring "stop on failure";
//! 4. notifications whose `when` matches the outcome.
//!
//! A failed notification does not make the event fail: the event result
//! decides retries, and retrying would rerun the port sync.

use std::cell::Cell;
use std::time::Duration;

use crate::actions::{Event, Exec, Outcome, notify_due};
use crate::config::{Action, ActionKind, DnatMode, Rule};
use crate::state::{ActionResult, EventRecord};

/// How long an HTTPS action waits for the clock before it fails.
const CLOCK_WAIT: Duration = Duration::from_secs(120);

/// Hooks the daemon provides.
pub struct Hooks<'a> {
    /// Points the rule's DNAT at the new port; returns the target text.
    pub switch: &'a dyn Fn(u16) -> Result<String, String>,
    /// Is the system clock set?
    pub clock: &'a dyn Fn() -> bool,
    /// Is the daemon stopping?
    pub stop: &'a dyn Fn() -> bool,
}

struct Run<'a, 'h> {
    exec: &'a Exec<'a>,
    hooks: &'a Hooks<'h>,
    ev: &'a Event,
    clock_ok: Cell<bool>,
    halted: Option<&'static str>,
    results: Vec<ActionResult>,
}

/// Runs the pipeline for one event and returns its record and the outcome
/// lines (for the global notification).
pub fn run(exec: &Exec<'_>, hooks: &Hooks<'_>, rule: &Rule, ev: &Event) -> (EventRecord, Outcome) {
    let mut run = Run {
        exec,
        hooks,
        ev,
        clock_ok: Cell::new(false),
        halted: None,
        results: Vec::new(),
    };
    let active: Vec<&Action> = rule.actions.iter().filter(|a| a.enabled).collect();
    for a in active.iter().filter(|a| a.review) {
        run.results.push(skipped(a, "导入的动作需要确认后才会执行"));
    }
    let active: Vec<&Action> = active.into_iter().filter(|a| !a.review).collect();
    let is_notify = |a: &&&Action| matches!(a.kind, ActionKind::Notify { .. });

    let mut sync_ok = true;
    for a in active.iter().filter(|a| a.port_sync && !is_notify(a)) {
        sync_ok &= run.step(a);
    }

    let mut lines = Vec::new();
    let mut dnat = None;
    let mut dnat_ok = true;
    if rule.dnat.mode == DnatMode::Follow {
        if !sync_ok {
            lines.push("DNAT 保持原目标：端口同步未全部成功".to_owned());
        } else if let Err(e) = (hooks.switch)(ev.addr.port()).map(|t| dnat = Some(t)) {
            dnat_ok = false;
            lines.push(format!("✗ DNAT：{e}"));
        }
    }

    for a in active.iter().filter(|a| !a.port_sync && !is_notify(a)) {
        run.step(a);
    }

    let ok = dnat_ok && run.results.iter().all(|r| r.status != "failed");
    let mut summary: Vec<String> = run.results.iter().map(line).collect();
    if let Some(t) = &dnat {
        summary.push(format!("✓ DNAT → {t}"));
    }
    summary.extend(lines);
    let outcome = Outcome { ok, lines: summary };

    for a in active.iter().filter(is_notify) {
        let ActionKind::Notify { when, .. } = &a.kind else {
            continue;
        };
        if !notify_due(*when, ok) {
            run.results.push(skipped(a, "不满足发送条件"));
        } else if (hooks.stop)() {
            run.results.push(skipped(a, "守护进程正在停止"));
        } else if !run.clock(a) {
            run.results.push(failed(a, "系统时间尚未同步"));
        } else {
            run.results.push(exec.run(a, ev, Some(&outcome), hooks.stop));
        }
    }

    let record = EventRecord {
        time: ev.time,
        kind: ev.kind.clone(),
        addr: Some(ev.addr),
        old: ev.old,
        ok,
        dnat,
        actions: run.results,
        finished: crate::time::now(),
        notice: String::new(),
    };
    (record, outcome)
}

impl Run<'_, '_> {
    /// Runs one non-notify action. Returns whether it succeeded.
    fn step(&mut self, a: &Action) -> bool {
        let result = if let Some(why) = self.halted {
            skipped(a, why)
        } else if (self.hooks.stop)() {
            skipped(a, "守护进程正在停止")
        } else if !self.clock(a) {
            failed(a, "系统时间尚未同步")
        } else {
            self.exec.run(a, self.ev, None, self.hooks.stop)
        };
        let ok = result.ok();
        if result.status == "failed" && a.stop_on_failure {
            self.halted = Some("前面的动作失败，已停止");
        }
        self.results.push(result);
        ok
    }

    /// Waits for the clock if `a` needs it.
    fn clock(&self, a: &Action) -> bool {
        if self.clock_ok.get() || !self.exec.needs_clock(a) {
            return true;
        }
        let deadline = std::time::Instant::now() + CLOCK_WAIT;
        loop {
            if (self.hooks.clock)() {
                self.clock_ok.set(true);
                return true;
            }
            if (self.hooks.stop)() || std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn skipped(a: &Action, why: &str) -> ActionResult {
    ActionResult {
        id: a.id.clone(),
        name: a.name.clone(),
        kind: a.kind.type_name().to_owned(),
        status: "skipped".into(),
        message: why.into(),
        ..ActionResult::default()
    }
}

fn failed(a: &Action, why: &str) -> ActionResult {
    ActionResult {
        status: "failed".into(),
        ..skipped(a, why)
    }
}

fn line(r: &ActionResult) -> String {
    match r.status.as_str() {
        "ok" => format!("✓ {}", r.name),
        "skipped" => format!("– {}：{}", r.name, r.message),
        _ => format!("✗ {}：{}", r.name, r.message),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::actions::Http;
    use crate::config::{Channel, ChannelKind, Config, Dnat, Proto, When};
    use crate::paths::Paths;
    use crate::router::fake::FakeRunner;
    use ratatoskr_sys::Output;

    fn script(id: &str, body: &str, port_sync: bool, stop: bool) -> Action {
        Action {
            id: id.into(),
            name: id.to_uppercase(),
            enabled: true,
            port_sync,
            stop_on_failure: stop,
            retries: 0,
            timeout: 5,
            review: false,
            kind: ActionKind::Script { script: body.into() },
        }
    }

    fn notify(id: &str, when: When) -> Action {
        Action {
            kind: ActionKind::Notify {
                channel: "hook".into(),
                when,
                title: String::new(),
                body: String::new(),
            },
            ..script(id, "", false, false)
        }
    }

    fn setup(actions: Vec<Action>) -> (Config, Event) {
        let mut cfg = Config::default();
        cfg.channels.push(Channel {
            id: "hook".into(),
            name: "Hook".into(),
            kind: ChannelKind::Webhook {
                url: "http://127.0.0.1:9/".into(),
                method: "POST".into(),
                headers: vec![],
                body: String::new(),
            },
        });
        let mut rule: Rule =
            serde_json::from_value(serde_json::json!({"id": "qb", "name": "qB", "proto": "tcp", "local_port": 41000}))
                .unwrap();
        rule.dnat = Dnat {
            mode: DnatMode::Follow,
            host: "192.168.77.8".into(),
            port: 0,
        };
        rule.actions = actions;
        cfg.rules.push(rule);
        let ev = Event {
            rule: "qb".into(),
            name: "qB".into(),
            proto: Proto::Tcp,
            local_port: 41000,
            kind: "changed".into(),
            addr: "203.0.113.5:40001".parse().unwrap(),
            old: None,
            target: Some("192.168.77.8:40001".parse().unwrap()),
            time: 1,
        };
        (cfg, ev)
    }

    fn go(runner: &FakeRunner, cfg: &Config, ev: &Event, switched: &Mutex<Vec<u16>>) -> EventRecord {
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner,
            paths: &paths,
            cfg,
            secrets: vec![],
            paused: vec![],
        };
        let switch = |p: u16| {
            switched.lock().unwrap().push(p);
            Ok(format!("192.168.77.8:{p}"))
        };
        let hooks = Hooks {
            switch: &switch,
            clock: &|| true,
            stop: &|| false,
        };
        run(&exec, &hooks, &cfg.rules[0], ev).0
    }

    fn fail_on(prefix: &str) -> FakeRunner {
        let mut r = FakeRunner::default();
        r.replies.push((
            format!("/bin/sh -c {prefix}"),
            Output {
                code: Some(1),
                stderr: "nope".into(),
                ..Output::default()
            },
        ));
        r
    }

    #[test]
    fn dnat_switches_after_port_sync_then_other_actions_run() {
        let (cfg, ev) = setup(vec![
            script("gist", "gist", false, false),
            script("sync", "sync", true, false),
            notify("n", When::Success),
        ]);
        let runner = FakeRunner::default();
        let switched = Mutex::new(vec![]);
        let rec = go(&runner, &cfg, &ev, &switched);
        let order: Vec<String> = runner.commands().into_iter().map(|(c, _)| c).collect();
        assert_eq!(order, ["/bin/sh -c sync", "/bin/sh -c gist"]);
        assert_eq!(*switched.lock().unwrap(), [40001]);
        assert_eq!(rec.dnat.as_deref(), Some("192.168.77.8:40001"));
        // The webhook at port 9 refuses: the notification fails, the event does not.
        assert_eq!(rec.actions[2].status, "failed");
        assert!(rec.ok);
    }

    #[test]
    fn failed_port_sync_keeps_dnat_and_stop_on_failure_halts() {
        let (cfg, ev) = setup(vec![
            script("sync", "sync", true, true),
            script("gist", "gist", false, false),
            notify("ok", When::Success),
            notify("bad", When::Failure),
        ]);
        let runner = fail_on("sync");
        let switched = Mutex::new(vec![]);
        let rec = go(&runner, &cfg, &ev, &switched);
        assert!(switched.lock().unwrap().is_empty());
        assert_eq!(rec.dnat, None);
        let st: Vec<(&str, &str)> = rec.actions.iter().map(|r| (r.id.as_str(), r.status.as_str())).collect();
        assert_eq!(
            st,
            [
                ("sync", "failed"),
                ("gist", "skipped"),
                ("ok", "skipped"),
                ("bad", "failed")
            ]
        );
        assert_eq!(rec.actions[0].message, "exit 1: nope");
        assert!(!rec.ok);
    }

    #[test]
    fn review_actions_never_run() {
        let mut a = script("imported", "imported", false, false);
        a.review = true;
        let (cfg, ev) = setup(vec![a]);
        let runner = FakeRunner::default();
        let rec = go(&runner, &cfg, &ev, &Mutex::new(vec![]));
        assert!(runner.commands().is_empty());
        assert_eq!(rec.actions[0].status, "skipped");
        assert!(rec.ok);
    }
}
