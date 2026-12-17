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
    /// The last event sequence number handed out; grows across restarts.
    #[serde(default)]
    pub seq: u64,
    /// System notifications not yet delivered to every channel.
    #[serde(default)]
    pub pending: Vec<PendingNote>,
    /// The last pause generation handed out (see [`AppState::pause_gen`]):
    /// it never goes back, also when a connection is deleted and made
    /// again under its ID.
    #[serde(default)]
    pub pause_seq: u64,
    /// The last incident ID handed out (outages and failure notices).
    #[serde(default)]
    pub incident_seq: u64,
    /// The last note ID handed out (see [`State::next_note_id`]).
    #[serde(default)]
    pub note_seq: u64,
}

/// A notification waiting for delivery: a system notification, or what a
/// notify step sends to one channel. Holds no secrets: channel IDs and the
/// target identity of each (see `config::Gens`), not channel settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingNote {
    pub id: u64,
    /// Original per-channel retry budget for a notify step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<StepPolicy>,
    pub rule: String,
    /// `success`, `failure`, `down`, `up`, `auth`; `step` for a notify
    /// step's message to one channel.
    pub kind: String,
    pub title: String,
    pub body: String,
    pub data: serde_json::Value,
    /// The public address, for Bark's copy field (notes from before 0.5.0;
    /// newer ones keep it in `vars`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub addr: String,
    /// The template variables a channel may render again (Bark `copy`,
    /// webhook headers and body): only the event's own, never a secret.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    /// Channels still to reach.
    pub channels: Vec<String>,
    /// The target identity of each channel when the note was made (see
    /// `config::Gens`). A channel whose target changed since, or a record
    /// from before 0.4.2 (a fingerprint), does not get the note.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, String>,
    pub time: u64,
    /// The event whose `notice_delivery` this note reports to; 0 for none.
    pub event_seq: u64,
    /// The incident it belongs to: the outage of a `down`, the failure of
    /// a `failure` or `success`; 0 for none.
    pub incident: u64,
    /// `step`: the notify step whose result gets the receipt.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub step: String,
    /// `step`: the run that made it sends it itself. Only a restart that
    /// cut the run short hands it to the outbox: a send that began before
    /// the stop may then go out twice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
    /// The event whose notify steps go first: the note waits until they
    /// ended, then leaves out the channels they told the same; 0 for none.
    #[serde(skip_serializing_if = "is_zero")]
    pub hold: u64,
    /// A recovery (`success`): channels whose failure receipt is still
    /// out. Each gets the recovery only once it accepted the failure.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wait: Vec<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepPolicy {
    pub retries: u32,
    pub timeout: u32,
    pub total: usize,
    pub attempts: u32,
}

impl PendingNote {
    /// About what the note takes in the state file.
    #[must_use]
    pub fn size(&self) -> usize {
        self.title.len()
            + self.body.len()
            + self.data.to_string().len()
            + self.vars.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>()
    }
}

/// Runtime state of an app connection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// Paused after an auth failure: the reason; empty when active.
    pub paused: String,
    pub since: u64,
    /// The generation of the newest pause (see [`State::pause_seq`]): a
    /// resume must name the pause it ends.
    pub pause_gen: u64,
}

/// An outage of a rule's STUN session that a `down` went out for, or a
/// failure a failure notification went out for. Kept in the state, so a
/// restart neither sends it again nor loses who got it: only the channels
/// that accepted the `down` get the `up`, only those that accepted the
/// failure get the recovery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Incident {
    pub id: u64,
    /// When the outage began (the first failed probe).
    pub since: u64,
    /// A failure: its dedup key (the address and the failed steps).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// Each alert channel: `pending`, `delivered` (it accepted the `down`
    /// or the failure), `failed`.
    pub channels: BTreeMap<String, String>,
    /// The target identity of each channel when it was sent to (see
    /// `config::Gens`).
    pub targets: BTreeMap<String, String>,
    /// Sends of the `down` so far, and when the next try may go (every
    /// channel failed).
    pub attempts: u32,
    pub next_try: u64,
    /// The rule mapped again: how long it was down (a failure: 0). The
    /// `up` waits until no channel is pending; a recovery waits per channel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovered: Option<u64>,
}

impl Incident {
    /// Channels in `state`.
    #[must_use]
    pub fn with(&self, state: &str) -> Vec<String> {
        self.channels
            .iter()
            .filter(|(_, s)| *s == state)
            .map(|(c, _)| c.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleState {
    /// The last accepted mapping. Not proof that it still holds: the
    /// daemon's status tells the current one.
    pub mapped: Option<SocketAddrV4>,
    pub since: u64,
    /// `follow` rules: the port the DNAT points at, confirmed by port sync.
    pub confirmed_port: Option<u16>,
    /// What `confirmed_port` was confirmed for (see `daemon::confirm_key`):
    /// protocol, local port, target host and the sync steps. A port
    /// confirmed for another target or rule is no confirmation.
    pub confirmed_for: String,
    /// A definite shadow revokes even a forward kept during degraded startup.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shadowed: bool,
    /// Grows with every new mapping, so A→B→A is three mappings.
    #[serde(rename = "gen")]
    pub mapping_gen: u64,
    /// The newest `gen` whose pipeline ran to the end.
    pub completed_gen: u64,
    /// Newest first.
    pub history: Vec<Mapping>,
    /// Newest first.
    pub events: Vec<EventRecord>,
    /// The newest failure a failure notification went out for, per
    /// channel and target: a repeat goes only to the channels that neither
    /// accepted it nor have it on its way; its recovery only to those that
    /// accepted it. A newer failure replaces it. (State from before 0.4.2
    /// kept one key for the whole rule; it is dropped on load.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<Incident>,
    /// Older incidents with an unacknowledged failure or a waiting recovery.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Incident>,
    /// The open outage a `down` went out for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub down: Option<Incident>,
    /// Outages over whose `up` is not settled yet, oldest first: each
    /// waits for its own `down` receipts, so a new outage never takes
    /// them over.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settling: Vec<Incident>,
    /// Grows whenever an event of the rule is added or changes (a receipt
    /// came back): the page reloads the history when it moved.
    pub history_rev: u64,
    /// A `fixed` rule whose run did everything but find its DNAT: the
    /// upkeep pass checks the DNAT again and then only sends the success
    /// notification steps (see `daemon::Shared::repair_fixed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_fixed: Option<PendingFixed>,
}

/// What a pending fixed-DNAT check belongs to. It is void once the rule's
/// settings, its mapping or its mapping generation differ.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingFixed {
    #[serde(rename = "gen")]
    pub mapping_gen: u64,
    /// Per-owner generations as of the original run, never secret digests.
    pub targets: BTreeMap<String, String>,
    /// The non-secret settings of the original rule.
    pub rev: u64,
    pub addr: Option<SocketAddrV4>,
    /// The event that failed only for its DNAT.
    pub seq: u64,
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
    /// Grows with every event of any rule; 0 in events from before 0.5.0.
    pub seq: u64,
    /// The mapping generation the event ran for.
    #[serde(rename = "gen")]
    pub mapping_gen: u64,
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
    /// The rule as it was when the event ran.
    pub proto: String,
    pub local_port: u16,
    /// `none`, `fixed`, `follow`.
    pub dnat_mode: String,
    /// `default`, `off` or `custom:<n>` (n alert channels).
    pub alerts: String,
    /// Grows each time the record changes after it was saved (a system
    /// notification's delivery came back).
    pub rev: u64,
    /// The system notifications of this event and what each channel did.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notice_delivery: Vec<NoticeDelivery>,
}

/// One system notification of an event.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoticeDelivery {
    /// `failure`, `success` (the recovery) or `up` (STUN back).
    pub kind: String,
    /// `queued`, `delivered`, `partial`, `failed`; `merged` when the
    /// event's notify steps carried it to every channel; `skipped`.
    pub state: String,
    /// Why it was skipped: `offline_deferred` (an offline failure waits for
    /// the retry), `duplicate` (this failure was sent before), `no_receipt`
    /// (the failure was recorded before channel receipts existed).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Channels whose notify step already said it.
    pub merged: Vec<String>,
    /// Channels it went to on its own.
    pub channels: Vec<ChannelDelivery>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelDelivery {
    pub id: String,
    /// `pending`, `delivered` (the service accepted it), `failed`.
    pub state: String,
    pub attempts: u32,
    /// Why it failed or was dropped, as a code (see `docs/dev/ui-rpc.md`):
    /// `send_failed`, `spawn_failed`, `retargeted`, `gone`, `expired`,
    /// `outbox_full`, `stale`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    /// The error text, scrubbed of secrets.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl NoticeDelivery {
    /// Settles `state` from the channels.
    pub fn settle(&mut self) {
        let done = |s: &str| self.channels.iter().filter(|c| c.state == s).count();
        let (ok, failed, all) = (done("delivered"), done("failed"), self.channels.len());
        self.state = if all == 0 {
            "merged"
        } else if ok == all {
            "delivered"
        } else if failed == all {
            "failed"
        } else if ok + failed == all {
            "partial"
        } else {
            "queued"
        }
        .into();
    }
}

/// A channel that accepted a notify step, and whether the message it got
/// said what a recovery notice would say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reached {
    pub channel: String,
    /// The `{{headline}}` it showed was the recovery headline.
    pub carried_recovery_headline: bool,
    /// It showed how long STUN was down (`{{down_for}}`).
    pub carried_down_for: bool,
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
    /// Why it was skipped or failed, as a code (see `docs/dev/ui-rpc.md`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// DNAT steps: `none`, `fixed`, `follow`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dnat_mode: String,
    /// DNAT steps: the target the rule forwards to afterwards, read back;
    /// empty when there is none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// `ms` and `attempts` were measured: the step ran. Results from
    /// before 0.5.0 and steps that did not run have false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub timed: bool,
    /// What the result says beyond its `reason`: a notify step's `sent`
    /// and `failed` channels, a DNAT step's `target`.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// The channels a notify step reached (not saved).
    #[serde(skip)]
    pub reached: Vec<Reached>,
}

impl StepResult {
    #[must_use]
    pub fn ok(&self) -> bool {
        self.status == "ok"
    }
}

impl State {
    /// Loads `path`; a missing file starts empty.
    ///
    /// # Errors
    /// The file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fsx::read_optional(path) {
            Ok(Some(data)) => serde_json::from_slice(&data).map_err(|e| format!("状态文件无法解析：{e}")),
            Ok(None) => Ok(Self::default()),
            Err(e) => Err(format!("状态文件无法读取：{e}")),
        }
    }

    /// Loads `path` for the daemon. A broken file is copied aside
    /// (`state.json.bad-<time>`, never overwriting an earlier copy) and the
    /// daemon starts empty but degraded: the error comes back with it.
    /// When no copy could be made, `quarantine_failed` is set: the broken
    /// file is then the only copy, and must not be overwritten.
    #[must_use]
    pub fn load_or_quarantine(path: &Path, now: u64) -> Loaded {
        match Self::load(path) {
            Ok(state) => Loaded {
                state,
                ..Loaded::default()
            },
            Err(e) => {
                let kept = quarantine(path, now);
                let (msg, failed) = match kept {
                    Ok(copy) => (format!("{e}；已另存为 {copy}"), false),
                    Err(c) => (format!("{e}；另存失败：{c}，状态文件暂不写入"), true),
                };
                Loaded {
                    state: Self::default(),
                    problem: Some(msg),
                    quarantine_failed: failed,
                }
            }
        }
    }

    /// Lenient load for read-only views (doctor, the CLI).
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        Self::load(path).unwrap_or_default()
    }

    /// The next event sequence number.
    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The next note ID: past every ID handed out and every note kept, so
    /// an ID never comes back, also after the newest note was settled.
    pub fn next_note_id(&mut self) -> u64 {
        let kept = self.pending.iter().map(|p| p.id).max().unwrap_or(0);
        self.note_seq = self.note_seq.max(kept) + 1;
        self.note_seq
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

    /// The pause generation of each paused connection.
    #[must_use]
    pub fn pause_gen(&self, app: &str) -> Option<u64> {
        self.apps.get(app).filter(|a| !a.paused.is_empty()).map(|a| a.pause_gen)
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

/// What [`State::load_or_quarantine`] found.
#[derive(Debug, Default)]
pub struct Loaded {
    pub state: State,
    /// Why the saved state was not used.
    pub problem: Option<String>,
    /// The broken file could not be copied aside.
    pub quarantine_failed: bool,
}

/// Copies a broken state file aside under a name not used yet.
fn quarantine(path: &Path, now: u64) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map_or_else(|| "state.json".into(), |n| n.to_string_lossy().into_owned());
    for n in 0..100u32 {
        let suffix = if n == 0 { String::new() } else { format!(".{n}") };
        let copy = path.with_file_name(format!("{name}.bad-{now}{suffix}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&copy) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(&data).map_err(|e| e.to_string())?;
                let _ = std::fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o600));
                return Ok(copy.display().to_string());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("没有可用的文件名".into())
}

impl RuleState {
    /// Records a new accepted mapping. Returns the previous one. A change
    /// starts a new generation and voids a pending fixed-DNAT check.
    pub fn record_mapping(&mut self, addr: SocketAddrV4, time: u64) -> Option<SocketAddrV4> {
        let old = self.mapped.replace(addr);
        if old != Some(addr) {
            self.since = time;
            self.mapping_gen += 1;
            self.pending_fixed = None;
            self.history.insert(0, Mapping { addr, time });
            self.history.truncate(HISTORY);
        }
        old
    }

    /// The pipeline of the current mapping has not run to its end. State
    /// from before generations falls back to the newest event's address.
    #[must_use]
    pub fn unfinished(&self, addr: SocketAddrV4) -> bool {
        if self.mapping_gen > 0 {
            return self.completed_gen < self.mapping_gen;
        }
        self.events.first().is_none_or(|e| e.addr != Some(addr))
    }

    pub fn record_event(&mut self, record: EventRecord) {
        self.events.insert(0, record);
        self.events.truncate(HISTORY);
        self.history_rev += 1;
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
        assert_eq!(State::load(&path).unwrap(), st);
        assert_eq!(State::load(&dir.join("missing.json")).unwrap(), State::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_kept_aside_and_reported() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-state-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        std::fs::write(&path, b"{\"rules\": {").unwrap();
        assert!(State::load(&path).is_err());
        let got = State::load_or_quarantine(&path, 7);
        assert_eq!(got.state, State::default());
        assert!(got.problem.unwrap().contains("state.json.bad-7"));
        assert!(!got.quarantine_failed);
        let again = State::load_or_quarantine(&path, 7);
        assert!(
            again.problem.unwrap().contains("state.json.bad-7.1"),
            "an earlier copy is not overwritten"
        );
        assert_eq!(std::fs::read(dir.join("state.json.bad-7")).unwrap(), b"{\"rules\": {");
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"rules\": {", "the file itself stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_file_that_cannot_be_kept_aside_says_so() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-state-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        std::fs::write(&path, b"{").unwrap();
        // Every name a copy could take is in use.
        for n in 0..100u32 {
            let suffix = if n == 0 { String::new() } else { format!(".{n}") };
            std::fs::write(dir.join(format!("state.json.bad-7{suffix}")), b"x").unwrap();
        }
        let got = State::load_or_quarantine(&path, 7);
        assert!(got.quarantine_failed);
        assert!(got.problem.unwrap().contains("另存失败"));
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_mapping_that_comes_back_is_a_new_generation() {
        let a = SocketAddrV4::new([203, 0, 113, 1].into(), 1000);
        let b = SocketAddrV4::new([203, 0, 113, 1].into(), 2000);
        let mut rs = RuleState::default();
        rs.record_mapping(a, 1);
        rs.completed_gen = rs.mapping_gen;
        assert!(!rs.unfinished(a));
        rs.record_mapping(b, 2);
        // The daemon stopped before B finished; then A came back.
        rs.record_mapping(a, 3);
        assert_eq!(rs.mapping_gen, 3);
        assert!(rs.unfinished(a), "A again is not A done");
        let legacy = RuleState {
            mapped: Some(a),
            ..RuleState::default()
        };
        assert!(legacy.unfinished(a), "no event yet in state from before generations");
    }

    #[test]
    fn old_events_load_without_new_fields() {
        let ev: EventRecord = serde_json::from_str(r#"{"time": 1, "kind": "mapped", "ok": true}"#).unwrap();
        assert_eq!(
            (ev.seq, ev.mapping_gen, ev.proto.as_str(), ev.local_port),
            (0, 0, "", 0)
        );
        assert_eq!((ev.rev, ev.notice_delivery.len()), (0, 0));
        let old = r#"{"id": "dnat", "type": "dnat", "stage": "dnat", "status": "ok", "ms": 0}"#;
        let r: StepResult = serde_json::from_str(old).unwrap();
        assert!(!r.timed && r.reason.is_empty() && r.dnat_mode.is_empty());
        let rs: RuleState =
            serde_json::from_str(r#"{"notified": "failure|x", "notified_to": ["a"], "failure_id": 3}"#).unwrap();
        assert!(rs.failure.is_none() && rs.pending_fixed.is_none() && rs.settling.is_empty());
    }

    #[test]
    fn new_step_fields_are_left_out_when_empty() {
        let skipped = serde_json::to_value(StepResult {
            status: "skipped".into(),
            ..StepResult::default()
        })
        .unwrap();
        for k in ["reason", "dnat_mode", "target", "timed", "class"] {
            assert!(skipped.get(k).is_none(), "{k}");
        }
        let ran = serde_json::to_value(StepResult {
            timed: true,
            reason: "mismatch".into(),
            ..StepResult::default()
        })
        .unwrap();
        assert_eq!((&ran["timed"], &ran["reason"]), (&true.into(), &"mismatch".into()));
    }

    #[test]
    fn a_delivery_settles_from_its_channels() {
        let ch = |id: &str, state: &str| ChannelDelivery {
            id: id.into(),
            state: state.into(),
            attempts: 1,
            ..ChannelDelivery::default()
        };
        let mut d = NoticeDelivery {
            kind: "success".into(),
            channels: vec![ch("a", "pending"), ch("b", "delivered")],
            ..NoticeDelivery::default()
        };
        d.settle();
        assert_eq!(d.state, "queued");
        d.channels[0].state = "failed".into();
        d.settle();
        assert_eq!(d.state, "partial");
        d.channels[0].state = "delivered".into();
        d.settle();
        assert_eq!(d.state, "delivered");
        d.channels.clear();
        d.settle();
        assert_eq!(d.state, "merged");
    }

    #[test]
    fn a_new_mapping_voids_a_pending_fixed_check() {
        let mut rs = RuleState::default();
        let a = SocketAddrV4::new([203, 0, 113, 1].into(), 1000);
        rs.record_mapping(a, 1);
        rs.pending_fixed = Some(PendingFixed {
            mapping_gen: rs.mapping_gen,
            ..PendingFixed::default()
        });
        rs.record_mapping(a, 2);
        assert!(rs.pending_fixed.is_some(), "the same mapping keeps it");
        rs.record_mapping(SocketAddrV4::new([203, 0, 113, 1].into(), 1001), 3);
        assert!(rs.pending_fixed.is_none());
    }
}
