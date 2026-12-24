//! What one mapping event does, stage by stage (PLAN §4.8):
//!
//! 1. `sync` steps;
//! 2. the DNAT stage: a `follow` rule switches only when every sync step
//!    succeeded (otherwise DNAT keeps its old target), a `fixed` rule's
//!    forward is read back, `none` needs nothing;
//! 3. `publish` steps;
//! 4. `notify` steps, only when everything before them succeeded.
//!
//! Before the first notification goes out, the daemon saves the event, the
//! end of the business stages and every message the notify stage will
//! send (see [`Hooks::persist`]); when that save fails, nothing is sent and
//! the run counts as unfinished. Receipts are saved per note and channel
//! as they come back; a restart sends only what has none. A message a
//! channel was given just before the daemon stopped, whose receipt did not
//! reach the disk, goes out again after the restart: delivery is at least
//! once. A copy carries the same rule, event and time as the first
//! (`data.rule`, `data.event`, `data.time`).
//!
//! "Stop on failure" skips every later step that is not a notification. A
//! failed notification does not make the event fail: the event result
//! decides retries, and retrying would rerun the port sync. A `fixed` rule
//! whose DNAT is not in effect fails the event.
//!
//! Every result that did not run says why in `reason`, a code the page
//! translates (see `docs/dev/ui-rpc.md`).

use std::net::SocketAddrV4;
use std::time::Instant;

use serde::Serialize;

use crate::actions::{Event, Exec, Gate, Message, Outcome};
use crate::config::{DnatMode, Rule, Stage, Step};
use crate::notice;
use crate::state::{EventRecord, Reached, RuleState, StepResult};

/// Why a DNAT was not confirmed: a code for the page and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unverified {
    /// `read_failed`, `missing`, `mismatch`, `shadowed`, `conflict`,
    /// `invalid_target`, `apply_failed`, `persist_failed`, `stale`.
    pub reason: &'static str,
    pub message: String,
}

impl Unverified {
    #[must_use]
    pub fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// Hooks the daemon provides.
pub struct Hooks<'a> {
    /// Points a `follow` rule's DNAT at the new port; returns the target
    /// read back.
    pub switch: &'a dyn Fn(u16) -> Result<String, Unverified>,
    /// Reads back a `fixed` rule's DNAT: the target, or why it is not in
    /// effect.
    pub fixed: &'a dyn Fn() -> Result<String, Unverified>,
    /// The target a `follow` rule's DNAT holds now (the last confirmed
    /// one); `None` when it has none yet.
    pub kept: &'a dyn Fn() -> Option<String>,
    /// Saves, at once, the event as far as it got (the business results
    /// and their outcome), the end of its business stages and what the
    /// notify stage will send. Asked once before the notify stage sends
    /// anything; false: the save failed, nothing is sent.
    pub persist: Persist<'a>,
    /// Stop, clock, and whether this run is still about the session's
    /// current mapping and the settings it began with (`gate.current`): a
    /// run that is not stops before its next step, attempt or write.
    pub gate: Gate<'a>,
}

/// Saves the event before the notify stage (see [`Hooks::persist`]).
pub type Persist<'a> = &'a dyn Fn(&Outcome, &[StepResult], &[Intent]) -> bool;

/// A message the notify stage is about to send: the step, the channel and
/// what it says.
pub struct Intent {
    pub step: String,
    pub channel: String,
    pub msg: Message,
}

/// The result of one run.
pub struct Done {
    pub record: EventRecord,
    /// For the system notification.
    pub outcome: Outcome,
    /// The channels the notify steps reached, and what each was told.
    pub delivered: Vec<Reached>,
    /// The mapping was replaced while the run went on.
    pub stale: bool,
    /// The notify stage was skipped: its save failed (see
    /// [`Hooks::persist`]).
    pub unsaved: bool,
}

struct Run<'a, 'h> {
    exec: &'a Exec<'a>,
    hooks: &'a Hooks<'h>,
    ev: &'a Event,
    halted: Option<&'static str>,
    results: Vec<StepResult>,
    stale: bool,
}

/// Steps skipped because the mapping changed mid-run say this.
pub const STALE: &str = "地址或规则变了，这次同步作废";

/// Runs the pipeline for one event. `extra` is what the notify steps say
/// beyond the event; the pipeline adds the outcome.
pub fn run(exec: &Exec<'_>, hooks: &Hooks<'_>, rule: &Rule, ev: &Event, extra: &notice::Extra<'_>) -> Done {
    let mut run = Run::new(exec, hooks, ev);
    let steps = enabled(rule);
    let mut sync_ok = true;
    for s in steps.iter().filter(|s| s.stage == Stage::Sync) {
        sync_ok &= run.step(s);
    }
    run.dnat(rule.dnat.mode, sync_ok);
    for s in steps.iter().filter(|s| s.stage == Stage::Publish) {
        run.step(s);
    }
    run.notify(rule, &steps, extra)
}

/// Finishes the event of a `fixed` rule that failed only because its DNAT
/// could not be confirmed: reads the DNAT back and, when it is in effect,
/// runs the notify steps. The steps that already succeeded (sync, publish)
/// do not run again. The record is of kind `repair`.
pub fn repair(exec: &Exec<'_>, hooks: &Hooks<'_>, rule: &Rule, ev: &Event, extra: &notice::Extra<'_>) -> Done {
    let mut run = Run::new(exec, hooks, ev);
    run.dnat(DnatMode::Fixed, true);
    run.notify(rule, &enabled(rule), extra)
}

/// Did `rec` fail for its fixed DNAT alone? Every other business step
/// succeeded or waits for review, and nothing was cut short.
#[must_use]
pub fn only_dnat_failed(rec: &EventRecord) -> bool {
    let dnat_failed = rec
        .steps
        .iter()
        .any(|r| r.kind == "dnat" && r.dnat_mode == "fixed" && r.status == "failed");
    let rest_fine = rec
        .steps
        .iter()
        .filter(|r| r.kind != "dnat" && r.stage != "notify")
        .all(|r| r.ok() || (r.status == "skipped" && r.reason == "review"));
    dnat_failed && rest_fine
}

fn enabled(rule: &Rule) -> Vec<&Step> {
    rule.steps.iter().filter(|s| s.enabled).collect()
}

const REVIEW: &str = "等你确认，没有执行";

impl<'a, 'h> Run<'a, 'h> {
    const fn new(exec: &'a Exec<'a>, hooks: &'a Hooks<'h>, ev: &'a Event) -> Self {
        Self {
            exec,
            hooks,
            ev,
            halted: None,
            results: Vec::new(),
            stale: false,
        }
    }

    /// Asks the daemon whether the mapping is still the one this run is
    /// for; remembers a no.
    fn still_current(&mut self) -> bool {
        if !self.stale && !(self.hooks.gate.current)() {
            self.stale = true;
        }
        !self.stale
    }

    /// Runs one step that is not a notification. Returns whether it
    /// succeeded (a step waiting for review counts as no failure).
    fn step(&mut self, s: &Step) -> bool {
        let result = if s.review {
            self.results.push(skipped(s, "review", REVIEW));
            return true;
        } else if let Some(why) = self.halted {
            skipped(s, "halted", why)
        } else if !self.still_current() {
            skipped(s, "stale", STALE)
        } else if (self.hooks.gate.stop)() {
            skipped(s, "stopped", "后台服务正在停止")
        } else if self.exec.needs_clock(s) && !self.hooks.gate.wait_clock() {
            failed(s, "clock", "系统时间尚未同步")
        } else {
            self.exec.run(s, self.ev, None, &self.hooks.gate)
        };
        let ok = result.ok();
        if result.reason == "stale" {
            self.stale = true;
        }
        if result.status == "failed" && s.stop_on_failure {
            self.halted = Some("前面的步骤失败，所以没有执行");
        }
        self.results.push(result);
        ok
    }

    /// The DNAT stage, recorded as the step `dnat` with its mode: the
    /// switch of a `follow` rule, the read-back of a `fixed` one, or
    /// nothing to do.
    fn dnat(&mut self, mode: DnatMode, sync_ok: bool) {
        let started = Instant::now();
        let mut r = StepResult {
            id: "dnat".into(),
            name: "转发".into(),
            kind: "dnat".into(),
            stage: "dnat".into(),
            dnat_mode: mode.as_str().into(),
            ..StepResult::default()
        };
        let checked = |r: &mut StepResult, got: Result<String, Unverified>, ok: (&str, &str)| {
            r.timed = true;
            r.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match got {
                Ok(target) => {
                    r.status = "ok".into();
                    r.reason = ok.0.into();
                    r.message = format!("{}{target}", ok.1);
                    r.params.insert("target".into(), target.clone().into());
                    r.target = target;
                }
                Err(u) => {
                    r.status = if u.reason == "stale" { "skipped" } else { "failed" }.into();
                    r.reason = u.reason.into();
                    r.message = u.message;
                }
            }
        };
        match mode {
            DnatMode::None => {
                r.status = "skipped".into();
                r.reason = "not_required".into();
                r.message = "无需转发".into();
            }
            DnatMode::Fixed if !self.still_current() => {
                r.status = "skipped".into();
                r.reason = "stale".into();
                r.message = STALE.into();
            }
            DnatMode::Fixed => checked(&mut r, (self.hooks.fixed)(), ("verified", "已确认 → ")),
            DnatMode::Follow if !sync_ok => {
                r.status = "skipped".into();
                r.reason = "sync_failed".into();
                match (self.hooks.kept)() {
                    Some(t) => {
                        r.message = format!("切换前的步骤没有全部成功，继续转发到 {t}");
                        r.params.insert("target".into(), t.clone().into());
                        r.target = t;
                    }
                    None => r.message = "切换前的步骤没有全部成功，所以还没有转发".into(),
                }
            }
            DnatMode::Follow if !self.still_current() => {
                r.status = "skipped".into();
                r.reason = "stale".into();
                r.message = STALE.into();
            }
            DnatMode::Follow => checked(&mut r, (self.hooks.switch)(self.ev.addr.port()), ("switched", "→ ")),
        }
        if r.reason == "stale" {
            self.stale = true;
        }
        self.results.push(r);
    }

    /// The notify stage, then the record.
    fn notify(mut self, rule: &Rule, steps: &[&Step], extra: &notice::Extra<'_>) -> Done {
        let ok = !self.stale && self.results.iter().all(|r| r.status != "failed");
        let outcome = Outcome {
            ok,
            lines: self.results.iter().map(line).collect(),
        };
        let x = notice::Extra {
            outcome: Some(&outcome),
            ..*extra
        };
        let vars = |channel: &str| notice::vars_for(self.ev, rule, &x, channel);
        let sending: Vec<&&Step> = steps.iter().filter(|s| s.stage == Stage::Notify && !s.review).collect();
        let mut unsaved = false;
        if ok && !sending.is_empty() && self.still_current() && !(self.hooks.gate.stop)() {
            let intents: Vec<Intent> = sending
                .iter()
                .flat_map(|s| {
                    self.exec
                        .notify_messages(s, self.ev, Some(&vars))
                        .into_iter()
                        .map(|(channel, msg)| Intent {
                            step: s.id.clone(),
                            channel,
                            msg,
                        })
                })
                .collect();
            unsaved = !(self.hooks.persist)(&outcome, &self.results, &intents);
        }
        let mut delivered = Vec::new();
        for s in steps.iter().filter(|s| s.stage == Stage::Notify) {
            let result = if s.review {
                skipped(s, "review", REVIEW)
            } else if !ok {
                skipped(s, "prior_failed", "前面的步骤没有全部成功，不发送")
            } else if unsaved {
                skipped(s, "persist_failed", "状态无法保存，不发送：映射仍算未完成，稍后重试")
            } else if !self.still_current() {
                skipped(s, "stale", STALE)
            } else {
                // A stop after the pre-send commit leaves each unfinished
                // channel pending, including before the first attempt.
                self.exec.run(s, self.ev, Some(&vars), &self.hooks.gate)
            };
            if result.reason == "stale" {
                self.stale = true;
            }
            delivered.extend(result.reached.iter().cloned());
            self.results.push(result);
        }
        Done {
            record: EventRecord {
                time: self.ev.time,
                kind: self.ev.kind.clone(),
                addr: Some(self.ev.addr),
                old: self.ev.old,
                ok: ok && !self.stale,
                steps: self.results,
                finished: crate::time::now(),
                ..EventRecord::default()
            },
            outcome,
            delivered,
            stale: self.stale,
            unsaved,
        }
    }
}

/// Why a step test did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    /// `needs_review`, `disabled`, `busy`, `no_mapping`, `not_running`,
    /// `no_rule`, `no_step`, `config_stale`.
    pub code: &'static str,
    pub message: String,
}

/// What a step test knows about the rule's live state.
#[derive(Debug, Clone, Copy, Default)]
pub struct Live<'a> {
    /// The saved state of the rule.
    pub rs: Option<&'a RuleState>,
    /// The mapping the daemon's session holds now.
    pub current: Option<SocketAddrV4>,
    /// The rule's worker is running an event now.
    pub busy: bool,
    /// The DNAT target the rule has now (see `daemon::target_of`).
    pub target: Option<SocketAddrV4>,
}

/// Runs one saved step once, as a test. The daemon runs it on the rule's
/// own worker (never beside its pipeline or another test), for the page
/// and the command line alike. Nothing runs for a step marked for review, a
/// disabled rule or step, or without the mapping the session holds now
/// (`current`), notify steps included: no address is ever made up. The
/// step is tried exactly once (its retries do not apply), and `gate` stops
/// it when the mapping goes away meanwhile.
///
/// # Errors
/// The step was refused before anything ran.
pub fn test_step(
    exec: &Exec<'_>,
    rule: &Rule,
    step: &Step,
    live: Live<'_>,
    gate: &Gate<'_>,
) -> Result<StepResult, Refused> {
    if let Some(r) = refusal(rule, step) {
        return Err(r);
    }
    if live.busy {
        return Err(Refused {
            code: "busy",
            message: "这条规则的流程正在执行，请等它结束后再测试".into(),
        });
    }
    let Some(addr) = live.current else {
        return Err(Refused {
            code: "no_mapping",
            message: "没有当前有效的公网映射，不执行测试".into(),
        });
    };
    let rs = live.rs;
    let ev = Event {
        rule: rule.id.clone(),
        name: rule.display_name().to_owned(),
        proto: rule.proto,
        local_port: rule.local_port,
        kind: "test".into(),
        addr,
        old: rs.and_then(|s| s.history.get(1)).map(|m| m.addr),
        target: live.target,
        time: crate::time::now(),
    };
    let x = notice::Extra {
        headline: notice::headline("test"),
        ..notice::Extra::default()
    };
    let vars = |_: &str| notice::vars(&ev, rule, &x);
    let mut once = step.clone();
    once.retries = 0;
    Ok(exec.run(&once, &ev, Some(&vars), gate))
}

/// Why a step may not be tested whatever the mapping: it waits for review,
/// or it or its rule is disabled.
#[must_use]
pub fn refusal(rule: &Rule, step: &Step) -> Option<Refused> {
    if step.review {
        return Some(Refused {
            code: "needs_review",
            message: "这个步骤待复核：确认内容后才能测试".into(),
        });
    }
    if !rule.enabled || !step.enabled {
        return Some(Refused {
            code: "disabled",
            message: if rule.enabled {
                "这个步骤已停用：启用并保存后才能测试".into()
            } else {
                "规则已停用：启用并保存后才能测试".into()
            },
        });
    }
    None
}

fn skipped(s: &Step, reason: &str, why: &str) -> StepResult {
    StepResult {
        id: s.id.clone(),
        name: s.name.clone(),
        kind: s.kind.type_name().to_owned(),
        stage: s.stage.as_str().to_owned(),
        status: "skipped".into(),
        reason: reason.into(),
        message: why.into(),
        ..StepResult::default()
    }
}

fn failed(s: &Step, reason: &str, why: &str) -> StepResult {
    StepResult {
        status: "failed".into(),
        ..skipped(s, reason, why)
    }
}

/// What a result line calls a step: the name the user gave it, else its
/// type in the words of the page. The page creates steps without a name.
fn label(r: &StepResult) -> &str {
    if !r.name.is_empty() {
        return &r.name;
    }
    match r.kind.as_str() {
        "app" => "应用",
        "http" => "HTTP 请求",
        "gist" => "Gist",
        "ssh" => "SSH 命令",
        "script" => "路由器脚本",
        _ => &r.id,
    }
}

fn line(r: &StepResult) -> String {
    match r.status.as_str() {
        "ok" if r.kind == "dnat" => format!("✓ 转发 {}", r.message),
        "ok" => format!("✓ {}", label(r)),
        "skipped" => format!("– {}：{}", label(r), r.message),
        _ => format!("✗ {}：{}", label(r), r.message),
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
            fixed: &|| Err(Unverified::new("missing", "固定转发未生效")),
            kept: &|| None,
            persist: &|_, _, _| true,
            gate: Gate::open(),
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

    #[test]
    fn a_test_runs_nothing_for_a_step_under_review_or_without_a_mapping() {
        let (mut cfg, ev) = setup(vec![script("sync", "touch /tmp/x", Stage::Sync, false), notify("n")]);
        cfg.rules[0].enabled = true;
        let rule = &cfg.rules[0];
        let runner = FakeRunner::default();
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &runner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        let now = Live {
            current: Some(ev.addr),
            ..Live::default()
        };
        let mut reviewed = rule.steps[0].clone();
        reviewed.review = true;
        let e = test_step(&exec, rule, &reviewed, now, &Gate::open()).unwrap_err();
        assert_eq!(e.code, "needs_review");
        // A saved mapping is not enough for a step that writes elsewhere.
        let mut rs = RuleState::default();
        rs.record_mapping(ev.addr, 1);
        let saved = Live {
            rs: Some(&rs),
            ..Live::default()
        };
        let e = test_step(&exec, rule, &rule.steps[0], saved, &Gate::open()).unwrap_err();
        assert_eq!(e.code, "no_mapping");
        let e = test_step(&exec, rule, &rule.steps[1], Live::default(), &Gate::open()).unwrap_err();
        assert_eq!(e.code, "no_mapping");
        assert!(runner.log.lock().unwrap().is_empty(), "nothing ran");
        // With the current mapping the step runs once, as a test.
        let r = test_step(
            &exec,
            rule,
            &rule.steps[0],
            Live { rs: Some(&rs), ..now },
            &Gate::open(),
        )
        .unwrap();
        assert_eq!(r.status, "ok");
        let log = runner.log.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert!(log[0].0.contains("touch /tmp/x"), "{}", log[0].0);
    }

    #[test]
    fn a_test_refuses_disabled_and_busy_rules_and_tries_once() {
        let mut failing = script("sync", "sync", Stage::Sync, false);
        failing.retries = 3;
        let (mut cfg, ev) = setup(vec![failing, notify("n")]);
        let runner = fail_on("sync");
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let now = Live {
            current: Some(ev.addr),
            ..Live::default()
        };
        let refused = |cfg: &Config, step: usize, live: Live<'_>| {
            let exec = Exec {
                http: &http,
                runner: &runner,
                paths: &paths,
                cfg,
                secrets: vec![],
                paused: vec![],
            };
            test_step(&exec, &cfg.rules[0], &cfg.rules[0].steps[step], live, &Gate::open())
                .map(|r| (r.status, r.attempts))
        };
        // The rule is off.
        assert_eq!(refused(&cfg, 0, now).unwrap_err().code, "disabled");
        cfg.rules[0].enabled = true;
        cfg.rules[0].steps[1].enabled = false;
        assert_eq!(refused(&cfg, 1, now).unwrap_err().code, "disabled", "the step is off");
        // The rule's own run is going on.
        let busy = Live { busy: true, ..now };
        assert_eq!(refused(&cfg, 0, busy).unwrap_err().code, "busy");
        assert!(runner.commands().is_empty(), "nothing ran");
        // Once, though the step has retries and fails.
        assert_eq!(refused(&cfg, 0, now).unwrap(), ("failed".to_owned(), 1));
        assert_eq!(runner.commands().len(), 1);
    }

    #[test]
    fn dnat_results_say_why_with_a_code() {
        let (mut cfg, ev) = setup(vec![script("sync", "sync", Stage::Sync, false)]);
        let switched = Mutex::new(vec![]);
        let dnat = |done: &Done| done.record.steps.iter().find(|r| r.kind == "dnat").cloned().unwrap();
        // follow: the switch is timed and names its target.
        let r = dnat(&go(&FakeRunner::default(), &cfg, &ev, &switched));
        assert_eq!(
            (r.status.as_str(), r.dnat_mode.as_str(), r.target.as_str(), r.timed),
            ("ok", "follow", "192.168.77.8:40001", true)
        );
        assert_eq!(r.reason, "switched");
        assert_eq!(r.params.get("target"), Some(&serde_json::json!("192.168.77.8:40001")));
        // follow, sync failed: no switch, and whether a target is kept.
        let r = dnat(&go(&fail_on("sync"), &cfg, &ev, &switched));
        assert_eq!(
            (r.status.as_str(), r.reason.as_str(), r.target.as_str(), r.timed),
            ("skipped", "sync_failed", "", false)
        );
        assert!(r.message.contains("还没有转发"), "{}", r.message);
        // fixed, not found: failed with its reason.
        cfg.rules[0].dnat.mode = DnatMode::Fixed;
        let r = dnat(&go(&FakeRunner::default(), &cfg, &ev, &switched));
        assert_eq!(
            (r.status.as_str(), r.reason.as_str(), r.dnat_mode.as_str()),
            ("failed", "missing", "fixed")
        );
        // none: nothing to do.
        cfg.rules[0].dnat.mode = DnatMode::None;
        let r = dnat(&go(&FakeRunner::default(), &cfg, &ev, &switched));
        assert_eq!(
            (r.status.as_str(), r.reason.as_str(), r.dnat_mode.as_str(), r.timed),
            ("skipped", "not_required", "none", false)
        );
        assert_eq!(*switched.lock().unwrap(), [40001], "only the first run switched");
    }

    #[test]
    fn a_follow_rule_keeps_its_confirmed_target_when_sync_fails() {
        let (cfg, ev) = setup(vec![script("sync", "sync", Stage::Sync, false)]);
        let runner = fail_on("sync");
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &runner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        let hooks = Hooks {
            switch: &|_| panic!("no switch after a failed sync"),
            fixed: &|| panic!("not fixed"),
            kept: &|| Some("192.168.77.8:40000".into()),
            persist: &|_, _, _| true,
            gate: Gate::open(),
        };
        let done = run(&exec, &hooks, &cfg.rules[0], &ev, &notice::Extra::default());
        let r = &done.record.steps[1];
        assert_eq!(
            (r.reason.as_str(), r.target.as_str()),
            ("sync_failed", "192.168.77.8:40000")
        );
        assert!(r.message.contains("继续转发到"), "{}", r.message);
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
        assert!(done.record.steps.iter().all(|r| r.timed), "every step ran");
        assert!(done.record.ok);
        assert!(done.delivered.is_empty());
        assert_eq!(done.outcome.lines[1], "✓ 转发 → 192.168.77.8:40001");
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
        // The script's output is not kept (it may hold secrets).
        assert_eq!(done.record.steps[0].message, "退出码 1");
        assert!(!done.record.ok);
        let reasons: Vec<&str> = done.record.steps.iter().map(|r| r.reason.as_str()).collect();
        assert_eq!(reasons, ["", "sync_failed", "halted", "prior_failed"]);
    }

    #[test]
    fn a_fixed_rule_records_its_dnat_and_fails_without_it() {
        let (mut cfg, ev) = setup(vec![script("gist", "gist", Stage::Publish, false), notify("n")]);
        cfg.rules[0].dnat.mode = DnatMode::Fixed;
        cfg.rules[0].dnat.port = 8080;
        let runner = FakeRunner::default();
        let switched = Mutex::new(vec![]);
        let done = go(&runner, &cfg, &ev, &switched);
        assert!(switched.lock().unwrap().is_empty());
        assert_eq!(
            statuses(&done.record),
            [
                ("dnat", "dnat", "failed"),
                ("gist", "publish", "ok"),
                ("n", "notify", "skipped")
            ]
        );
        assert!(!done.record.ok, "no success notification while fixed DNAT is down");
        assert!(only_dnat_failed(&done.record), "the publish step ran fine");
        assert_eq!(done.record.steps[2].reason, "prior_failed");
        cfg.rules[0].dnat.mode = DnatMode::None;
        let done = go(&runner, &cfg, &ev, &switched);
        assert_eq!(done.record.steps[0].status, "skipped");
        assert_eq!(done.record.steps[0].message, "无需转发");
    }

    #[test]
    fn a_replaced_mapping_stops_the_run_before_its_next_step() {
        let (cfg, ev) = setup(vec![
            script("sync", "sync", Stage::Sync, false),
            script("gist", "gist", Stage::Publish, false),
            notify("n"),
        ]);
        let runner = FakeRunner::default();
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &runner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        // Current for the first step (its check and its attempt), then not.
        let checks = std::sync::atomic::AtomicU32::new(0);
        let current = || checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2;
        let switch = |_: u16| -> Result<String, Unverified> { panic!("no switch for a stale run") };
        let hooks = Hooks {
            switch: &switch,
            fixed: &|| Ok(String::new()),
            kept: &|| None,
            persist: &|_, _, _| true,
            gate: Gate {
                current: &current,
                ..Gate::open()
            },
        };
        let done = run(&exec, &hooks, &cfg.rules[0], &ev, &notice::Extra::default());
        assert!(done.stale);
        assert!(!done.record.ok);
        assert_eq!(runner.commands().len(), 1, "only the step before the change ran");
        assert_eq!(
            statuses(&done.record),
            [
                ("sync", "sync", "ok"),
                ("dnat", "dnat", "skipped"),
                ("gist", "publish", "skipped"),
                ("n", "notify", "skipped")
            ]
        );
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

    #[test]
    fn a_result_line_names_a_step_without_a_name_by_its_type() {
        let step = |kind: &str, name: &str, status: &str| StepResult {
            id: "s1".into(),
            name: name.into(),
            kind: kind.into(),
            status: status.into(),
            message: "超时".into(),
            ..StepResult::default()
        };
        assert_eq!(line(&step("app", "", "ok")), "✓ 应用");
        assert_eq!(line(&step("script", "", "failed")), "✗ 路由器脚本：超时");
        assert_eq!(line(&step("http", "", "skipped")), "– HTTP 请求：超时");
        assert_eq!(line(&step("ssh", "NAS", "failed")), "✗ NAS：超时", "a name wins");
        assert_eq!(line(&step("later", "", "ok")), "✓ s1", "an unknown type shows the ID");
    }
}
