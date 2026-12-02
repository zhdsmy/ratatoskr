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
    /// `mapped`, `changed`, `resync`.
    pub kind: String,
    pub addr: Option<SocketAddrV4>,
    pub old: Option<SocketAddrV4>,
    pub ok: bool,
    /// DNAT change made by this event, e.g. `192.168.77.10:40001`.
    pub dnat: Option<String>,
    pub actions: Vec<ActionResult>,
    pub finished: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionResult {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// `ok`, `failed`, `skipped`.
    pub status: String,
    pub message: String,
    pub attempts: u32,
    pub ms: u64,
}

impl ActionResult {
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
