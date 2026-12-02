//! Global notifications (PLAN §4.7): which event sends what, the built-in
//! templates, and deduplication. Sending happens on the daemon's outbox
//! thread, so a send failure never fails an event or reruns its pipeline.

use std::net::SocketAddrV4;

use crate::actions::{Event, Message, Outcome, event_json};
use crate::config::{Config, Rule, Template};
use crate::state::{EventRecord, RuleState};
use crate::template::{self, Context, Vars};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Update,
    Failure,
    Down,
    Up,
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Failure => "failure",
            Self::Down => "down",
            Self::Up => "up",
        }
    }

    #[must_use]
    pub const fn enabled(self, cfg: &Config) -> bool {
        let n = &cfg.notify;
        match self {
            Self::Update => n.update,
            Self::Failure => n.failure,
            Self::Down => n.down,
            Self::Up => n.up,
        }
    }

    fn configured(self, cfg: &Config) -> &Template {
        let t = &cfg.notify.templates;
        match self {
            Self::Update => &t.update,
            Self::Failure => &t.failure,
            Self::Down => &t.down,
            Self::Up => &t.up,
        }
    }
}

pub const KINDS: [Kind; 4] = [Kind::Update, Kind::Failure, Kind::Down, Kind::Up];

/// Built-in title and body for `kind`.
#[must_use]
pub const fn default_template(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Update => (
            "{{name}} {{headline}}",
            "公网地址：{{addr}}\n原地址：{{old_addr}}\n转发到：{{target}}\n中断时长：{{down_for}}\n{{note}}\n{{result}}",
        ),
        Kind::Failure => ("{{name}} 联动失败", "公网地址：{{addr}}\n{{result}}\n{{note}}"),
        Kind::Down => (
            "{{name}} STUN 中断",
            "已中断 {{down_for}}\n上次的地址：{{addr}}\n错误：{{error}}",
        ),
        Kind::Up => ("{{name}} STUN 已恢复", "公网地址：{{addr}}\n中断时长：{{down_for}}"),
    }
}

/// Does this rule send global notifications at all?
#[must_use]
pub fn active(cfg: &Config, rule: &Rule) -> bool {
    rule.notify && !cfg.notify.channels.is_empty()
}

/// The one-line description of a successful event.
#[must_use]
pub fn headline(event: &str) -> &'static str {
    match event {
        "mapped" => "已获得公网地址",
        "resync" => "已重新同步",
        "retry" => "联动已恢复",
        "drift" => "端口已修正",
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

/// Decides the notification for `rec`. `rs` is the rule state before `rec`
/// is recorded. Returns the decision and the new dedupe key.
#[must_use]
pub fn for_event(cfg: &Config, rule: &Rule, rs: Option<&RuleState>, rec: &EventRecord) -> (Decision, Option<String>) {
    if !active(cfg, rule) || rec.kind == "test" {
        return (Decision::None, None);
    }
    if rec.ok {
        let d = if Kind::Update.enabled(cfg) {
            Decision::Send(Kind::Update)
        } else {
            Decision::None
        };
        return (d, Some(String::new()));
    }
    if !Kind::Failure.enabled(cfg) {
        return (Decision::None, None);
    }
    let failed: Vec<&crate::state::ActionResult> = rec.actions.iter().filter(|a| a.status == "failed").collect();
    let mut ids: Vec<&str> = failed.iter().map(|a| a.id.as_str()).collect();
    ids.sort_unstable();
    let addr = rec.addr.map(|a| a.to_string()).unwrap_or_default();
    let key = format!(
        "failure|{addr}|{}",
        if ids.is_empty() {
            "dnat".to_owned()
        } else {
            ids.join(",")
        }
    );
    let previous_failed = rs
        .and_then(|s| s.events.first())
        .is_some_and(|e| !e.ok && e.addr == rec.addr);
    if rec.kind != "resync" && !failed.is_empty() && failed.iter().all(|a| a.class == "offline") && !previous_failed {
        return (Decision::Skip("下游暂时无法连接：自动重试仍失败才通知"), None);
    }
    if rec.kind != "resync" && rs.is_some_and(|s| s.notified == key) {
        return (Decision::Skip("同一失败已通知过"), None);
    }
    (Decision::Send(Kind::Failure), Some(key))
}

/// Template variables for a global notification.
#[must_use]
pub fn vars(ev: &Event, rule: &Rule, outcome: Option<&Outcome>, down_for: u64, error: &str) -> Vars {
    let mut v = ev.vars();
    if ev.addr.ip().is_unspecified() {
        for k in ["ip", "port", "addr"] {
            v.set(k, "");
        }
    }
    v.set("headline", headline(&ev.kind))
        .set("note", rule.note.clone())
        .set("error", error.to_owned());
    if down_for > 0 {
        v.set("down_for", duration_text(down_for));
    }
    if let Some(o) = outcome {
        v.set("ok", if o.ok { "true" } else { "false" })
            .set("result", o.lines.join("\n"));
    }
    v
}

/// Renders the message for `kind` with the configured or built-in template.
#[must_use]
pub fn message(cfg: &Config, kind: Kind, ev: &Event, vars: Vars) -> Message {
    let t = kind.configured(cfg);
    let (dt, db) = default_template(kind);
    let pick = |s: &'static str, own: &str| if own.is_empty() { s.to_owned() } else { own.to_owned() };
    let title = template::render(&pick(dt, &t.title), &vars, Context::Notify);
    let body = template::render(&pick(db, &t.body), &vars, Context::Notify);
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
    use crate::state::ActionResult;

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
            actions: vec![ActionResult {
                id: "sync".into(),
                status: if ok { "ok" } else { "failed" }.into(),
                class: class.into(),
                ..ActionResult::default()
            }],
            ..EventRecord::default()
        }
    }

    #[test]
    fn success_sends_update_and_resets_the_key() {
        let c = cfg();
        let (d, key) = for_event(&c, &c.rules[0], None, &rec(true, "", "changed"));
        assert_eq!((d, key.as_deref()), (Decision::Send(Kind::Update), Some("")));
    }

    #[test]
    fn offline_failure_waits_for_the_retry_and_each_failure_is_sent_once() {
        let c = cfg();
        let rule = &c.rules[0];
        let first = rec(false, "offline", "changed");
        let (d, _) = for_event(&c, rule, None, &first);
        assert!(matches!(d, Decision::Skip(_)));
        let mut rs = RuleState::default();
        rs.events.insert(0, first);
        let (d, key) = for_event(&c, rule, Some(&rs), &rec(false, "offline", "retry"));
        assert_eq!(d, Decision::Send(Kind::Failure));
        rs.notified = key.unwrap();
        let (d, _) = for_event(&c, rule, Some(&rs), &rec(false, "offline", "retry"));
        assert_eq!(d, Decision::Skip("同一失败已通知过"));
        // A manual resync always reports.
        let (d, _) = for_event(&c, rule, Some(&rs), &rec(false, "offline", "resync"));
        assert_eq!(d, Decision::Send(Kind::Failure));
    }

    #[test]
    fn auth_failure_is_sent_at_once_and_rules_can_opt_out() {
        let mut c = cfg();
        let (d, _) = for_event(&c, &c.rules[0], None, &rec(false, "auth", "changed"));
        assert_eq!(d, Decision::Send(Kind::Failure));
        c.rules[0].notify = false;
        let (d, _) = for_event(&c, &c.rules[0], None, &rec(false, "auth", "changed"));
        assert_eq!(d, Decision::None);
    }

    #[test]
    fn templates_drop_empty_lines() {
        let c = cfg();
        let rule = &c.rules[0];
        let ev = bare_event(rule, "changed", Some("203.0.113.5:40001".parse().unwrap()));
        let m = message(&c, Kind::Update, &ev, vars(&ev, rule, None, 0, ""));
        assert_eq!(m.title, "Plex 公网地址已更新");
        assert_eq!(m.body, "公网地址：203.0.113.5:40001");
        let down = bare_event(rule, "down", None);
        let m = message(&c, Kind::Down, &down, vars(&down, rule, None, 420, "超时"));
        assert_eq!(m.body, "已中断 7 分钟\n错误：超时");
        assert_eq!(duration_text(90_000), "1 天 1 小时");
    }
}
