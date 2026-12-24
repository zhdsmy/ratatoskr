//! Notification text and the system notifications (PLAN §4.8): failure and
//! recovery, STUN down and up, the built-in templates, and deduplication.
//! Notify steps render with the same variables and the `success` template.
//! System notifications go out on the daemon's outbox thread, so a send
//! failure never fails an event or reruns its pipeline.

use std::net::SocketAddrV4;

use crate::actions::{Carried, Event, Message, Outcome, event_json};
use crate::config::{Config, Rule, Template};
use crate::state::{EventRecord, RuleState};
use crate::template::{self, Context, Vars};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Notify steps, and the recovery after a failure notification.
    Success,
    Failure,
    Down,
    Up,
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Down => "down",
            Self::Up => "up",
        }
    }

    /// Is this system notification on? `Success` is the recovery, which
    /// goes with failure notifications.
    #[must_use]
    pub const fn enabled(self, cfg: &Config) -> bool {
        let n = &cfg.notify;
        match self {
            Self::Success | Self::Failure => n.failure,
            Self::Down => n.down,
            Self::Up => n.up,
        }
    }

    fn configured(self, cfg: &Config) -> &Template {
        let t = &cfg.notify.templates;
        match self {
            Self::Success => &t.success,
            Self::Failure => &t.failure,
            Self::Down => &t.down,
            Self::Up => &t.up,
        }
    }
}

pub const KINDS: [Kind; 4] = [Kind::Success, Kind::Failure, Kind::Down, Kind::Up];

/// Built-in title and body for `kind`.
#[must_use]
pub const fn default_template(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Success => (
            "{{name}} {{headline}}",
            "公网地址：{{addr}}\n原地址：{{old_addr}}\n转发到：{{target}}\n中断时长：{{down_for}}\n{{note}}\n{{result}}",
        ),
        Kind::Failure => (
            "{{name}} 同步失败",
            "公网地址：{{addr}}\n{{error}}\n{{result}}\n{{note}}",
        ),
        Kind::Down => (
            "{{name}} 穿透中断",
            "已中断 {{down_for}}\n上次的公网地址：{{addr}}\n原因：{{error}}",
        ),
        Kind::Up => ("{{name}} 穿透已恢复", "公网地址：{{addr}}\n中断时长：{{down_for}}"),
    }
}

/// Does this rule send system notifications at all?
#[must_use]
pub fn active(cfg: &Config, rule: &Rule) -> bool {
    !rule.alert_channels(cfg).is_empty()
}

/// The headline of a success after a failure notification.
pub const RECOVERED: &str = "同步已恢复";

/// The one-line description of a successful event of this kind.
#[must_use]
pub fn headline(event: &str) -> &'static str {
    match event {
        "mapped" => "已获得公网地址",
        "resync" => "已重新同步",
        "drift" => "端口已修正",
        "test" => "测试通知",
        _ => "公网地址已更新",
    }
}

/// What to do about a pipeline event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Not applicable (off, or the event kind is disabled).
    None,
    Send(Kind),
    /// Suppressed, with the reason recorded on the event.
    Skip(&'static str),
}

/// Has a failure of this rule gone out (accepted by a channel, or still on
/// its way to one) and not yet recovered?
#[must_use]
pub fn failure_notified(rs: Option<&RuleState>) -> bool {
    rs.and_then(|s| s.failure.as_ref())
        .is_some_and(|f| f.recovered.is_none() && f.channels.values().any(|s| s == "delivered" || s == "pending"))
}

/// The failed steps of an event as a dedup key part: `stage:type:id` each,
/// the DNAT stage as `!dnat` (no user step can have that ID), sorted.
fn failure_ids(failed: &[&crate::state::StepResult]) -> String {
    let mut ids: Vec<String> = failed
        .iter()
        .map(|a| {
            if a.kind == "dnat" {
                "!dnat".to_owned()
            } else {
                format!("{}:{}:{}", a.stage, a.kind, a.id)
            }
        })
        .collect();
    ids.sort_unstable();
    ids.join(",")
}

/// Decides the system notification for `rec`: the failure, or the recovery
/// (`Success`) after a failure notification. `rs` is the rule state before
/// `rec` is recorded. Returns the decision and the failure's dedup key.
/// Which channels a repeat of the same failure still goes to is the
/// daemon's call: those that neither accepted it nor have it on its way.
#[must_use]
pub fn for_event(cfg: &Config, rule: &Rule, rs: Option<&RuleState>, rec: &EventRecord) -> (Decision, Option<String>) {
    if rec.kind == "test" {
        return (Decision::None, None);
    }
    if rec.ok {
        let d = if active(cfg, rule) && failure_notified(rs) && Kind::Success.enabled(cfg) {
            Decision::Send(Kind::Success)
        } else {
            Decision::None
        };
        return (d, Some(String::new()));
    }
    if !active(cfg, rule) || !Kind::Failure.enabled(cfg) {
        return (Decision::None, None);
    }
    let failed: Vec<&crate::state::StepResult> = rec.steps.iter().filter(|a| a.status == "failed").collect();
    let addr = rec.addr.map(|a| a.to_string()).unwrap_or_default();
    let key = format!("failure|{addr}|{}", failure_ids(&failed));
    let previous_failed = rs
        .and_then(|s| s.events.first())
        .is_some_and(|e| !e.ok && e.addr == rec.addr);
    if rec.kind != "resync" && !failed.is_empty() && failed.iter().all(|a| a.class == "offline") && !previous_failed {
        return (Decision::Skip("下游暂时无法连接：自动重试仍失败才通知"), None);
    }
    (Decision::Send(Kind::Failure), Some(key))
}

/// What a notification says beyond the event itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extra<'a> {
    /// `{{headline}}`: see [`headline`] and [`RECOVERED`].
    pub headline: &'a str,
    /// Seconds STUN was down, when a `down` was sent.
    pub down_for: u64,
    /// The last STUN error.
    pub error: &'a str,
    /// The pipeline's result.
    pub outcome: Option<&'a Outcome>,
    /// For a message rendered per channel (see [`vars_for`]): the channels
    /// that took the failure notification (they read [`RECOVERED`]) and
    /// the channels that took the `down` (they read `{{down_for}}`).
    pub per_channel: Option<(&'a [String], &'a [String])>,
}

/// Template variables for a notification.
#[must_use]
pub fn vars(ev: &Event, rule: &Rule, x: &Extra<'_>) -> Vars {
    let mut v = ev.vars();
    if ev.addr.ip().is_unspecified() {
        for k in ["ip", "port", "addr"] {
            v.set(k, "");
        }
    }
    v.set("headline", x.headline.to_owned())
        .set("note", rule.note.clone())
        .set("error", x.error.to_owned())
        .set("is_test", if ev.kind == "test" { "true" } else { "" });
    if x.down_for > 0 {
        v.set("down_for", duration_text(x.down_for));
    }
    if let Some(o) = x.outcome {
        v.set("ok", if o.ok { "true" } else { "false" })
            .set("result", o.lines.join("\n"));
    }
    v
}

/// [`vars`] for one channel of a notify step: the recovery headline only
/// for a channel that took the failure notification, the outage only for
/// one that took the `down`. Others read the event's own headline.
#[must_use]
pub fn vars_for(ev: &Event, rule: &Rule, x: &Extra<'_>, channel: &str) -> Vars {
    let Some((recovered, down)) = x.per_channel else {
        return vars(ev, rule, x);
    };
    let normal = headline(&ev.kind);
    let has = |list: &[String]| list.iter().any(|c| c == channel);
    let own = Extra {
        headline: if x.headline == RECOVERED && !has(recovered) {
            normal
        } else {
            x.headline
        },
        down_for: if has(down) { x.down_for } else { 0 },
        ..*x
    };
    vars(ev, rule, &own)
}

/// Renders the message for `kind` with the configured or built-in template.
#[must_use]
pub fn message(cfg: &Config, kind: Kind, ev: &Event, vars: Vars) -> Message {
    message_with(cfg, kind, ev, vars, ("", ""))
}

/// Like [`message`], with a step's own title and body where they are set.
#[must_use]
pub fn message_with(cfg: &Config, kind: Kind, ev: &Event, vars: Vars, own: (&str, &str)) -> Message {
    let (title, body) = own;
    let t = kind.configured(cfg);
    let (dt, db) = default_template(kind);
    let pick = |own: &str, global: &str, builtin: &str| {
        [own, global]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(builtin)
            .to_owned()
    };
    let (title, title_used) = template::render_tracked(&pick(title, &t.title, dt), &vars, Context::Notify);
    let (body, body_used) = template::render_tracked(&pick(body, &t.body, db), &vars, Context::Notify);
    let used: Vec<&str> = title_used.into_iter().chain(body_used).collect();
    let carried = Carried::of(&used, &vars);
    let mut data = event_json(ev, kind != Kind::Failure && kind != Kind::Down);
    data["notice"] = kind.as_str().into();
    if ev.addr.ip().is_unspecified() {
        for k in ["ip", "port", "addr"] {
            data[k] = serde_json::Value::Null;
        }
    }
    Message {
        title,
        body,
        data,
        vars,
        carried,
    }
}

/// An event for a notification that has no pipeline run (down, up).
#[must_use]
pub fn bare_event(rule: &Rule, kind: &str, addr: Option<SocketAddrV4>) -> Event {
    Event {
        rule: rule.id.clone(),
        name: rule.display_name().to_owned(),
        proto: rule.proto,
        local_port: rule.local_port,
        kind: kind.to_owned(),
        addr: addr.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0)),
        old: None,
        target: None,
        time: crate::time::now(),
    }
}

/// `3 分钟`, `1 小时 5 分钟`, `2 天 3 小时`.
#[must_use]
pub fn duration_text(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs} 秒"),
        (0, 0, m) => format!("{m} 分钟"),
        (0, h, 0) => format!("{h} 小时"),
        (0, h, m) => format!("{h} 小时 {m} 分钟"),
        (d, 0, _) => format!("{d} 天"),
        (d, h, _) => format!("{d} 天 {h} 小时"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AlertMode;
    use crate::state::StepResult;

    fn cfg() -> Config {
        let mut c = crate::config::tests::sample();
        c.notify.channels = vec!["bark".into()];
        c
    }

    fn rec(ok: bool, class: &str, kind: &str) -> EventRecord {
        EventRecord {
            kind: kind.into(),
            addr: Some("203.0.113.5:40001".parse().unwrap()),
            ok,
            steps: vec![StepResult {
                id: "sync".into(),
                status: if ok { "ok" } else { "failed" }.into(),
                class: class.into(),
                ..StepResult::default()
            }],
            ..EventRecord::default()
        }
    }

    #[test]
    fn success_reports_a_recovery_only_after_a_failure_notification() {
        let c = cfg();
        let (d, key) = for_event(&c, &c.rules[0], None, &rec(true, "", "changed"));
        assert_eq!((d, key.as_deref()), (Decision::None, Some("")));
        let mut rs = RuleState {
            failure: Some(crate::state::Incident {
                key: "failure|x|sync".into(),
                channels: [("a".to_owned(), "failed".to_owned())].into(),
                ..crate::state::Incident::default()
            }),
            ..RuleState::default()
        };
        assert!(!failure_notified(Some(&rs)), "nobody has it");
        if let Some(f) = rs.failure.as_mut() {
            f.channels.insert("b".into(), "pending".into());
        }
        assert!(failure_notified(Some(&rs)), "on its way counts");
        let (d, key) = for_event(&c, &c.rules[0], Some(&rs), &rec(true, "", "retry"));
        assert_eq!((d, key.as_deref()), (Decision::Send(Kind::Success), Some("")));
    }

    #[test]
    fn offline_failure_waits_for_the_retry() {
        let c = cfg();
        let rule = &c.rules[0];
        let first = rec(false, "offline", "changed");
        let (d, _) = for_event(&c, rule, None, &first);
        assert!(matches!(d, Decision::Skip(_)));
        let mut rs = RuleState::default();
        rs.events.insert(0, first);
        let (d, key) = for_event(&c, rule, Some(&rs), &rec(false, "offline", "retry"));
        assert_eq!(d, Decision::Send(Kind::Failure));
        assert!(key.is_some_and(|k| k.starts_with("failure|")));
        // A manual resync always reports.
        let (d, _) = for_event(&c, rule, Some(&rs), &rec(false, "offline", "resync"));
        assert_eq!(d, Decision::Send(Kind::Failure));
    }

    #[test]
    fn auth_failure_is_sent_at_once_and_rules_can_opt_out() {
        let mut c = cfg();
        let (d, _) = for_event(&c, &c.rules[0], None, &rec(false, "auth", "changed"));
        assert_eq!(d, Decision::Send(Kind::Failure));
        c.rules[0].alerts.mode = AlertMode::Off;
        let (d, _) = for_event(&c, &c.rules[0], None, &rec(false, "auth", "changed"));
        assert_eq!(d, Decision::None);
    }

    #[test]
    fn templates_drop_empty_lines() {
        let c = cfg();
        let rule = &c.rules[0];
        let ev = bare_event(rule, "changed", Some("203.0.113.5:40001".parse().unwrap()));
        let x = Extra {
            headline: headline("changed"),
            ..Extra::default()
        };
        let m = message(&c, Kind::Success, &ev, vars(&ev, rule, &x));
        assert_eq!(m.title, "Plex 公网地址已更新");
        assert_eq!(m.body, "公网地址：203.0.113.5:40001");
        let down = bare_event(rule, "down", None);
        let x = Extra {
            down_for: 420,
            error: "超时",
            ..Extra::default()
        };
        let m = message(&c, Kind::Down, &down, vars(&down, rule, &x));
        assert_eq!(m.body, "已中断 7 分钟\n原因：超时");
        assert_eq!(duration_text(90_000), "1 天 1 小时");
        // A step's own title wins over the global and the built-in one.
        let m = message_with(
            &c,
            Kind::Success,
            &ev,
            vars(&ev, rule, &Extra::default()),
            ("{{port}}", ""),
        );
        assert_eq!(m.title, "40001");
    }

    #[test]
    fn failure_keys_tell_stages_and_dnat_apart() {
        let step = |id: &str, stage: &str, kind: &str| crate::state::StepResult {
            id: id.into(),
            stage: stage.into(),
            kind: kind.into(),
            status: "failed".into(),
            ..crate::state::StepResult::default()
        };
        let user = step("dnat", "sync", "script");
        let system = step("dnat", "dnat", "dnat");
        assert_eq!(failure_ids(&[&user]), "sync:script:dnat");
        assert_eq!(failure_ids(&[&system]), "!dnat");
        let moved = step("dnat", "publish", "script");
        assert_ne!(
            failure_ids(&[&user]),
            failure_ids(&[&moved]),
            "a step moved to another stage is another failure"
        );
        let retyped = step("dnat", "sync", "http");
        assert_ne!(failure_ids(&[&user]), failure_ids(&[&retyped]), "another type");
    }

    #[test]
    fn only_the_channels_that_took_the_failure_read_the_recovery() {
        let c = cfg();
        let rule = &c.rules[0];
        let ev = bare_event(rule, "changed", Some("203.0.113.5:40001".parse().unwrap()));
        let (took_failure, took_down) = (vec!["a".to_owned(), "b".to_owned()], vec!["a".to_owned()]);
        let x = Extra {
            headline: RECOVERED,
            down_for: 300,
            per_channel: Some((&took_failure, &took_down)),
            ..Extra::default()
        };
        let a = vars_for(&ev, rule, &x, "a");
        assert_eq!(
            (a.get("headline"), a.get("down_for")),
            (Some(RECOVERED), Some("5 分钟"))
        );
        let b = vars_for(&ev, rule, &x, "b");
        assert_eq!((b.get("headline"), b.get("down_for")), (Some(RECOVERED), None));
        let c3 = vars_for(&ev, rule, &x, "c");
        assert_eq!(
            (c3.get("headline"), c3.get("down_for")),
            (Some(headline("changed")), None)
        );
    }
}
