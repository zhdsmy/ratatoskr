//! What one mapping event does, stage by stage (PLAN §4.8):
//!
//! 1. `sync` steps;
//! 2. for `follow` rules, the DNAT switch, only when every sync step
//!    succeeded (otherwise DNAT keeps its old target);
//! 3. `publish` steps;
//! 4. `notify` steps, only when everything before them succeeded.
//!
//! "Stop on failure" skips every later step that is not a notification. A
//! failed notification does not make the event fail: the event result
//! decides retries, and retrying would rerun the port sync.

use std::cell::Cell;
use std::time::Duration;

use crate::actions::{Event, Exec, Outcome};
use crate::config::{DnatMode, Rule, Stage, Step};
use crate::notice;
use crate::state::{EventRecord, StepResult};

/// How long an HTTPS step waits for the clock before it fails.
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

/// The result of one run.
pub struct Done {
    pub record: EventRecord,
    /// For the system notification.
    pub outcome: Outcome,
    /// The channels the notify steps reached.
    pub delivered: Vec<String>,
}

struct Run<'a, 'h> {
    exec: &'a Exec<'a>,
    hooks: &'a Hooks<'h>,
    ev: &'a Event,
    clock_ok: Cell<bool>,
    halted: Option<&'static str>,
    results: Vec<StepResult>,
}

/// Runs the pipeline for one event. `extra` is what the notify steps say
/// beyond the event; the pipeline adds the outcome.
pub fn run(exec: &Exec<'_>, hooks: &Hooks<'_>, rule: &Rule, ev: &Event, extra: &notice::Extra<'_>) -> Done {
    let mut run = Run {
        exec,
        hooks,
        ev,
        clock_ok: Cell::new(false),
        halted: None,
        results: Vec::new(),
    };
    let steps: Vec<&Step> = rule.steps.iter().filter(|s| s.enabled).collect();
    let stage = |st: Stage| steps.iter().copied().filter(move |s| s.stage == st);

    let mut sync_ok = true;
    for s in stage(Stage::Sync) {
        sync_ok &= run.step(s);
    }
    if rule.dnat.mode == DnatMode::Follow {
        run.switch(sync_ok);
    }
    for s in stage(Stage::Publish) {
        run.step(s);
    }

    let ok = run.results.iter().all(|r| r.status != "failed");
    let outcome = Outcome {
        ok,
        lines: run.results.iter().map(line).collect(),
    };
    let x = notice::Extra {
        outcome: Some(&outcome),
        ..*extra
    };
    let vars = notice::vars(ev, rule, &x);
    let mut delivered = Vec::new();
    for s in stage(Stage::Notify) {
        let result = if s.review {
            skipped(s, REVIEW)
        } else if !ok {
            skipped(s, "前面的步骤没有全部成功，不发送")
        } else if (hooks.stop)() {
            skipped(s, "守护进程正在停止")
        } else if !run.clock(s) {
            failed(s, "系统时间尚未同步")
        } else {
            exec.run(s, ev, Some(&vars), hooks.stop)
        };
        delivered.extend(result.reached.iter().cloned());
        run.results.push(result);
    }

    let record = EventRecord {
        time: ev.time,
        kind: ev.kind.clone(),
        addr: Some(ev.addr),
        old: ev.old,
        ok,
        steps: run.results,
        finished: crate::time::now(),
        notice: String::new(),
    };
    Done {
        record,
        outcome,
        delivered,
    }
}

const REVIEW: &str = "导入的步骤需要确认后才会执行";

impl Run<'_, '_> {
    /// Runs one step that is not a notification. Returns whether it
    /// succeeded (a step waiting for review counts as no failure).
    fn step(&mut self, s: &Step) -> bool {
        let result = if s.review {
            self.results.push(skipped(s, REVIEW));
            return true;
        } else if let Some(why) = self.halted {
            skipped(s, why)
        } else if (self.hooks.stop)() {
            skipped(s, "守护进程正在停止")
        } else if !self.clock(s) {
            failed(s, "系统时间尚未同步")
        } else {
            self.exec.run(s, self.ev, None, self.hooks.stop)
        };
        let ok = result.ok();
        if result.status == "failed" && s.stop_on_failure {
            self.halted = Some("前面的步骤失败，已停止");
        }
        self.results.push(result);
        ok
    }

    /// The DNAT switch of a `follow` rule, recorded as the step `dnat`.
    fn switch(&mut self, sync_ok: bool) {
        let (status, message) = if !sync_ok {
            ("skipped", "端口同步未全部成功，保持原目标".to_owned())
        } else {
            match (self.hooks.switch)(self.ev.addr.port()) {
                Ok(target) => ("ok", format!("→ {target}")),
                Err(e) => ("failed", e),
            }
        };
        self.results.push(StepResult {
            id: "dnat".into(),
            name: "DNAT".into(),
            kind: "dnat".into(),
            stage: "dnat".into(),
            status: status.into(),
            message,
            ..StepResult::default()
        });
    }

    /// Waits for the clock if `s` needs it.
    fn clock(&self, s: &Step) -> bool {
        if self.clock_ok.get() || !self.exec.needs_clock(s) {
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

fn skipped(s: &Step, why: &str) -> StepResult {
    StepResult {
        id: s.id.clone(),
        name: s.name.clone(),
        kind: s.kind.type_name().to_owned(),
        stage: s.stage.as_str().to_owned(),
        status: "skipped".into(),
        message: why.into(),
        ..StepResult::default()
    }
}

fn failed(s: &Step, why: &str) -> StepResult {
    StepResult {
        status: "failed".into(),
        ..skipped(s, why)
    }
}

fn line(r: &StepResult) -> String {
    match r.status.as_str() {
        "ok" if r.kind == "dnat" => format!("✓ DNAT {}", r.message),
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
    use crate::config::{Channel, ChannelKind, Config, Dnat, Proto, StepKind};
    use crate::paths::Paths;
    use crate::router::fake::FakeRunner;
    use ratatoskr_sys::Output;

    fn script(id: &str, body: &str, stage: Stage, stop: bool) -> Step {
        Step {
            id: id.into(),
            name: id.to_uppercase(),
            enabled: true,
            stage,
            stop_on_failure: stop,
            retries: 0,
            timeout: 5,
            review: false,
            kind: StepKind::Script { script: body.into() },
        }
    }

    fn notify(id: &str) -> Step {
        Step {
            kind: StepKind::Notify {
                channel: "hook".into(),
                title: String::new(),
                body: String::new(),
            },
            ..script(id, "", Stage::Notify, false)
        }
    }

    fn setup(steps: Vec<Step>) -> (Config, Event) {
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
        rule.steps = steps;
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

    fn go(runner: &FakeRunner, cfg: &Config, ev: &Event, switched: &Mutex<Vec<u16>>) -> Done {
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
        let extra = notice::Extra {
            headline: "公网地址已更新",
            ..notice::Extra::default()
        };
        run(&exec, &hooks, &cfg.rules[0], ev, &extra)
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

    fn statuses(rec: &EventRecord) -> Vec<(&str, &str, &str)> {
        rec.steps
            .iter()
            .map(|r| (r.id.as_str(), r.stage.as_str(), r.status.as_str()))
            .collect()
    }

    #[test]
    fn stages_run_in_order_around_the_dnat_switch() {
        let (cfg, ev) = setup(vec![
            notify("n"),
            script("gist", "gist", Stage::Publish, false),
            script("sync", "sync", Stage::Sync, false),
        ]);
        let runner = FakeRunner::default();
        let switched = Mutex::new(vec![]);
        let done = go(&runner, &cfg, &ev, &switched);
        let order: Vec<String> = runner.commands().into_iter().map(|(c, _)| c).collect();
        assert_eq!(order, ["/bin/sh -c sync", "/bin/sh -c gist"]);
        assert_eq!(*switched.lock().unwrap(), [40001]);
        // The webhook at port 9 refuses: the notification fails, the event does not.
        assert_eq!(
            statuses(&done.record),
            [
                ("sync", "sync", "ok"),
                ("dnat", "dnat", "ok"),
                ("gist", "publish", "ok"),
                ("n", "notify", "failed")
            ]
        );
        assert_eq!(done.record.steps[1].message, "→ 192.168.77.8:40001");
        assert!(done.record.ok);
        assert!(done.delivered.is_empty());
        assert_eq!(done.outcome.lines[1], "✓ DNAT → 192.168.77.8:40001");
    }

    #[test]
    fn failed_sync_keeps_dnat_and_stop_on_failure_halts() {
        let (cfg, ev) = setup(vec![
            script("sync", "sync", Stage::Sync, true),
            script("gist", "gist", Stage::Publish, false),
            notify("n"),
        ]);
        let runner = fail_on("sync");
        let switched = Mutex::new(vec![]);
        let done = go(&runner, &cfg, &ev, &switched);
        assert!(switched.lock().unwrap().is_empty());
        assert_eq!(
            statuses(&done.record),
            [
                ("sync", "sync", "failed"),
                ("dnat", "dnat", "skipped"),
                ("gist", "publish", "skipped"),
                ("n", "notify", "skipped")
            ]
        );
        assert_eq!(done.record.steps[0].message, "exit 1: nope");
        assert!(!done.record.ok);
    }

    #[test]
    fn review_steps_never_run() {
        let mut a = script("imported", "imported", Stage::Sync, false);
        a.review = true;
        let (cfg, ev) = setup(vec![a]);
        let runner = FakeRunner::default();
        let switched = Mutex::new(vec![]);
        let done = go(&runner, &cfg, &ev, &switched);
        assert!(runner.commands().is_empty());
        assert_eq!(done.record.steps[0].status, "skipped");
        assert_eq!(*switched.lock().unwrap(), [40001]);
        assert!(done.record.ok);
    }
}
