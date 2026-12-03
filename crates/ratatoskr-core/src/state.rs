//! Persisted per-rule state (`state.json`): the last accepted mapping, the
//! DNAT port a `follow` rule has confirmed, and recent history. Written
//! only when something changes, so jffs sees few writes.

use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddrV4;
use std::path::Path;

use serde::{Deserialize, Serialize};

use ratatoskr_sys::fsx;

pub const HISTORY: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub rules: BTreeMap<String, RuleState>,
    /// App connections by ID.
    #[serde(default)]
    pub apps: BTreeMap<String, AppState>,
}

/// Runtime state of an app connection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// Paused after an auth failure: the reason; empty when active.
    pub paused: String,
    pub since: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleState {
    pub mapped: Option<SocketAddrV4>,
    pub since: u64,
    /// `follow` rules: the port the DNAT points at, confirmed by port sync.
    pub confirmed_port: Option<u16>,
    /// Newest first.
    pub history: Vec<Mapping>,
    /// Newest first.
    pub events: Vec<EventRecord>,
    /// The last failure notification sent, to send each failure once.
    pub notified: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    pub addr: SocketAddrV4,
    pub time: u64,
}

/// What one event did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventRecord {
    pub time: u64,
    /// `mapped`, `changed`, `resync`, `retry`, `drift`.
    pub kind: String,
    pub addr: Option<SocketAddrV4>,
    pub old: Option<SocketAddrV4>,
    pub ok: bool,
    /// In stage order; the DNAT switch is a step with the ID `dnat`.
    /// Events saved before 0.4.0 call them `actions` and have no stage.
    #[serde(alias = "actions")]
    pub steps: Vec<StepResult>,
    pub finished: u64,
    /// What happened to the global notification; empty when none applies.
    pub notice: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepResult {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// `sync`, `dnat`, `publish`, `notify`.
    pub stage: String,
    /// `ok`, `failed`, `skipped`.
    pub status: String,
    pub message: String,
    pub attempts: u32,
    pub ms: u64,
    /// Failure class: `offline`, `auth`, `mismatch`, `setup` or empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub class: String,
    /// The channels a notify step reached (not saved).
    #[serde(skip)]
    pub reached: Vec<String>,
}

impl StepResult {
    #[must_use]
    pub fn ok(&self) -> bool {
        self.status == "ok"
    }
}

impl State {
    /// Loads `path`; a missing or unreadable file starts empty.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        match fsx::read_optional(path) {
            Ok(Some(data)) => serde_json::from_slice(&data).unwrap_or_default(),
            _ => Self::default(),
        }
    }

    /// # Errors
    /// Serialization or the atomic write failed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fsx::write_atomic(path, &data, 0o600)
    }

    pub fn rule_mut(&mut self, id: &str) -> &mut RuleState {
        self.rules.entry(id.to_owned()).or_default()
    }

    /// Drops state of rules that no longer exist.
    pub fn retain(&mut self, ids: &[&str]) {
        self.rules.retain(|k, _| ids.contains(&k.as_str()));
    }

    /// Drops state of app connections that no longer exist.
    pub fn retain_apps(&mut self, ids: &[&str]) {
        self.apps.retain(|k, _| ids.contains(&k.as_str()));
    }

    /// IDs of paused app connections.
    #[must_use]
    pub fn paused(&self) -> Vec<String> {
        self.apps
            .iter()
            .filter(|(_, a)| !a.paused.is_empty())
            .map(|(id, _)| id.clone())
            .collect()
    }
}

impl RuleState {
    /// Records a new accepted mapping. Returns the previous one.
    pub fn record_mapping(&mut self, addr: SocketAddrV4, time: u64) -> Option<SocketAddrV4> {
        let old = self.mapped.replace(addr);
        if old != Some(addr) {
            self.since = time;
            self.history.insert(0, Mapping { addr, time });
            self.history.truncate(HISTORY);
        }
        old
    }

    pub fn record_event(&mut self, record: EventRecord) {
        self.events.insert(0, record);
        self.events.truncate(HISTORY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_bounded_and_newest_first() {
        let mut rs = RuleState::default();
        for i in 0..30u16 {
            let addr = SocketAddrV4::new([203, 0, 113, 1].into(), 1000 + i);
            rs.record_mapping(addr, u64::from(i));
        }
        assert_eq!(rs.history.len(), HISTORY);
        assert_eq!(rs.history[0].addr.port(), 1029);
        let same = rs.mapped.unwrap();
        assert_eq!(rs.record_mapping(same, 99), Some(same));
        assert_eq!(rs.history.len(), HISTORY);
        assert_eq!(rs.since, 29);
    }

    #[test]
    fn events_from_before_steps_keep_their_results() {
        let old = r#"{"time": 1, "kind": "changed", "ok": true, "dnat": "192.168.1.10:41000",
            "actions": [{"id": "qb", "name": "", "type": "app", "status": "ok", "message": "", "attempts": 1, "ms": 5}]}"#;
        let ev: EventRecord = serde_json::from_str(old).unwrap();
        assert_eq!(ev.steps.len(), 1);
        assert_eq!((ev.steps[0].id.as_str(), ev.steps[0].stage.as_str()), ("qb", ""));
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut st = State::default();
        st.rule_mut("a").confirmed_port = Some(40000);
        st.save(&path).unwrap();
        assert_eq!(State::load(&path), st);
        assert_eq!(State::load(&dir.join("missing.json")), State::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
