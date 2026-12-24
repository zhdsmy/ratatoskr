//! The daemon: one STUN session and one action worker per enabled rule,
//! DNAT upkeep, global notifications (sent from an outbox thread), app
//! reconciliation, the control socket and the status file.
//!
//! Lock order: `reloading` before `reconcile`; `status` before all others;
//! `live` before `state`; the firewall file lock before `state`. No other
//! lock is held while taking another, and the config file lock is never
//! held here.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(test)]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;

use ratatoskr_sys::{Runner, fsx, lock};

use crate::actions::{Event, Exec, Gate, Http, Message};
use crate::apps::Class;
use crate::config::{self, Channel, Config, DnatMode, Gens, Proto, Rule, Stage, StepKind};
use crate::ctl::{self, Request, Response};
use crate::fw;
use crate::notice::{self, Decision, Kind};
use crate::paths::Paths;
use crate::pipeline::{self, Hooks, Refused, Unverified};
use crate::session::{self, Ctl, Report, Timing};
use crate::state::{
    ChannelDelivery, EventRecord, Incident, Mapping, NoticeDelivery, PendingFixed, PendingNote, Reached, RuleState,
    State, StepPolicy, StepResult,
};
use crate::{error, info, router, time, warn};

const TICK: Duration = Duration::from_secs(1);
const CHECK_EVERY: Duration = Duration::from_secs(30);
const SESSION_STOP_WAIT: Duration = Duration::from_secs(10);
const RETRY_FIRST: u64 = 300;
const RETRY_MAX: u64 = 6 * 3600;
/// Waits before the further sends of a system notification to a channel.
const NOTE_RETRY: [u64; 3] = [10, 60, 300];
const NOTE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a TCP target check is trusted, in seconds.
const TARGET_TTL: u64 = 300;
/// Control connections served at once.
const CTL_WORKERS: usize = 8;
/// Further connections served when those are taken, for `ping` and `stop`
/// only.
const CTL_FAST: usize = 4;
/// The outbox in the state file: at most this many notes, this many bytes
/// of text, kept this long (seconds).
const OUTBOX_MAX: usize = 64;
const OUTBOX_BYTES: usize = 64 * 1024;
const OUTBOX_TTL: u64 = 24 * 3600;
/// Waits (seconds) before a `down` goes out again after every channel
/// refused it, and how often it is tried in all.
const DOWN_RETRY: [u64; 4] = [60, 300, 900, 1800];
const DOWN_TRIES: u32 = 5;
/// Channels a system notification is sent to at once.
const NOTE_THREADS: usize = 4;
/// How long a step test may take, waits for the clock included.
const TEST_WAIT: Duration = Duration::from_secs(900);
/// What a note keeps of its template variables for a send after a
/// restart: addresses, names and words of the event, nothing secret.
const NOTE_VARS: [&str; 19] = [
    "addr",
    "old_addr",
    "rule",
    "name",
    "proto",
    "local_port",
    "target",
    "event",
    "time",
    "note",
    "down_for",
    "error",
    "headline",
    "ip",
    "port",
    "old_ip",
    "old_port",
    "target_port",
    "is_test",
];
/// The start of the error of a DNAT change whose state could not be saved.
const PERSIST_FAILED: &str = "状态没有保存下来";
/// The start of the error of a forward that a rule above the jump stops.
const SHADOWED: &str = "转发被拦截";
/// How often one DNAT write follows inputs that changed while it wrote.
const PLAN_TRIES: u32 = 3;
/// The largest control response line.
const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;
/// Waits (ms) before each try to save the state.
const SAVE_WAITS: [u64; 3] = [0, 200, 1000];
/// How long the shutdown waits for threads.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);

fn lock_of<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a rule's session is doing, for the status file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LiveRule {
    /// `starting`, `mapped`, `failing`, `conflict` (the port is taken),
    /// `error` (a thread could not start).
    pub phase: &'static str,
    /// The session's newest mapping; current only in phase `mapped`.
    pub mapped: Option<SocketAddrV4>,
    pub servers: Vec<String>,
    pub last_probe: u64,
    pub error: String,
    /// Empty while the keepalive works.
    pub keepalive: String,
    pub busy: bool,
    /// TCP DNAT targets: did a connection from the router succeed?
    pub target_ok: Option<bool>,
    /// When that connection was tried; 0 when never (and for UDP).
    pub target_checked: u64,
    /// Start of the current run of failed probes; 0 when mapped.
    pub down_since: u64,
    /// What the newest mapping report led to: `queued:<event>`, `same`,
    /// `busy`, `retry`, `stale`, `blocked:persist`.
    pub trigger: String,
    /// Phase `conflict`: `self` (an old session of this rule still holds
    /// the port and is ending) or `external` (another program, a firmware
    /// port forward).
    #[serde(skip_serializing_if = "str::is_empty")]
    pub conflict: &'static str,
    /// Who set `busy`: only that run clears it.
    #[serde(skip)]
    busy_token: u64,
    /// Grows with every session start; a save reports the ones it started.
    #[serde(rename = "session")]
    epoch: u64,
}

/// A session a reload started, and the mapping saved before it.
#[derive(Debug, Clone, Serialize)]
pub struct Started {
    pub id: String,
    pub session: u64,
    pub saved: Option<SocketAddrV4>,
    /// The newest event seq at the reload: this session's events come after.
    pub seq: u64,
}

/// An app connection, for the status file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AppStatus {
    pub id: String,
    pub paused: bool,
    pub reason: String,
    pub since: u64,
    /// The pause a resume must name.
    pub pause_gen: u64,
    /// Last completed reconciliation: time, the port found, and an error.
    pub checked: u64,
    pub port: Option<u16>,
    /// Where `port` came from: `api` (read from the app) or `tcp` (the
    /// app answered on the public port at the DNAT target); empty when
    /// none.
    pub source: &'static str,
    pub error: String,
    /// The last TCP check of the target: when, and whether it answered.
    pub tcp_checked: u64,
    pub tcp_ok: Option<bool>,
    /// When the next reconciliation is due; 0 when none is planned.
    pub next_due: u64,
}

/// One channel of a system notification.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Delivery {
    pub id: String,
    /// `pending`, `delivered`, `failed`.
    pub state: &'static str,
    pub attempts: u32,
    /// Why it failed, as a code: `send_failed`, `spawn_failed`, `gone`,
    /// `retargeted`, `expired`, `stale`, `outbox_full`.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub code: &'static str,
    pub error: String,
}

/// The last global notification.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NoticeStatus {
    pub time: u64,
    /// Every channel got it.
    pub ok: bool,
    pub message: String,
    pub kind: String,
    pub channels: Vec<Delivery>,
}

#[derive(Debug, Clone, Default)]
struct AppLive {
    checked: u64,
    next_due: u64,
    port: Option<u16>,
    source: &'static str,
    error: String,
    tcp_checked: u64,
    tcp_ok: Option<bool>,
    /// Grows with every check queued: only the newest may record.
    req_gen: u64,
}

/// A check of one app connection a run is for: the connection, its
/// settings when queued, and the request generation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AppJob {
    app: String,
    rev: u64,
    req_gen: u64,
}

/// A session asked to stop, with the port it still holds.
type Ending = ((Proto, u16), JoinHandle<()>);

/// A system notification to queue: its kind (`success`, `failure`,
/// `down`, `up`, `auth`, `step`) and the message.
struct Outgoing {
    kind: &'static str,
    msg: Message,
    /// The event whose `notice_delivery` the receipts go to; 0 for none.
    event_seq: u64,
    /// The incident it belongs to (see [`PendingNote::incident`]).
    incident: u64,
    /// See [`PendingNote::step`], [`PendingNote::inline`],
    /// [`PendingNote::hold`] and [`PendingNote::wait`].
    step: String,
    inline: bool,
    hold: u64,
    wait: Vec<String>,
}

impl Outgoing {
    const fn new(kind: &'static str, msg: Message) -> Self {
        Self {
            kind,
            msg,
            event_seq: 0,
            incident: 0,
            step: String::new(),
            inline: false,
            hold: 0,
            wait: Vec::new(),
        }
    }
}

/// A system notification an event decided to send on its own.
struct Planned {
    kind: Kind,
    channels: Vec<String>,
    /// A recovery: the channels whose failure receipt is still out.
    wait: Vec<String>,
    incident: u64,
}

/// One global notification on its way out.
struct Note {
    id: u64,
    targets: BTreeMap<String, String>,
    policy: Option<StepPolicy>,
    rule: String,
    kind: String,
    channels: Vec<Channel>,
    msg: Message,
    secrets: Vec<String>,
    event_seq: u64,
    incident: u64,
    /// `step` notes: the notify step.
    step: String,
    /// Channels it will not go to (gone, pointing elsewhere now).
    dropped: Vec<Delivery>,
}

/// What a send to one channel came to: the result, the attempts, and a
/// code: empty when delivered, `send_failed`, `spawn_failed`, or
/// `interrupted` (a stop cut it short; the channel stays pending).
struct Sent {
    result: Result<String, String>,
    attempts: u32,
    code: &'static str,
}

/// What a check of an app connection found: the port it reads (or why
/// not), where that port came from (`api`, `tcp`), and the TCP check of
/// the target when one ran.
struct Check {
    read: Result<u16, String>,
    source: &'static str,
    tcp: Option<bool>,
    /// The port the app should have.
    want: u16,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FwStatus {
    /// The table was read and matches the plan (`message` says why not).
    pub ok: bool,
    pub message: String,
    /// Rules above our jump that may catch the traffic first.
    pub warnings: Vec<String>,
    pub checked: u64,
    pub forwards: usize,
    pub forward_dnat: Option<bool>,
    pub forward_detail: String,
}

/// Whether the saved state matches the daemon's.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PersistStatus {
    pub ok: bool,
    /// The last save error.
    pub message: String,
    /// Why the daemon started without its saved state; empty when it did not.
    pub degraded: String,
    /// The broken state file could not be copied aside: it is the only
    /// copy, so the daemon does not write the state at all.
    pub quarantine_failed: bool,
    /// Notifications kept back because their state could not be saved.
    pub held: usize,
}

/// The STUN agreement a rule's sessions use.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Quorum {
    /// Servers that must report the same mapping.
    pub need: usize,
    /// Distinct servers configured.
    pub servers: usize,
    pub warning: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuleStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub proto: Proto,
    pub local_port: u16,
    #[serde(flatten)]
    pub live: LiveRule,
    /// The mapping the session holds now; `None` unless phase `mapped`.
    pub current: Option<SocketAddrV4>,
    /// The last saved mapping; it may no longer hold.
    pub last_mapped: Option<SocketAddrV4>,
    pub since: u64,
    pub dnat: Option<SocketAddrV4>,
    pub history: Vec<Mapping>,
    pub last_event: Option<EventRecord>,
    /// The seq of the newest event of this rule; 0 when none.
    pub last_seq: u64,
    /// Grows whenever an event of the rule is added or changes: reload
    /// the history when it moved.
    pub history_rev: u64,
    pub quorum: Quorum,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub version: &'static str,
    pub commit: &'static str,
    pub pid: u32,
    /// Random for each daemon start.
    pub boot_id: String,
    /// Grows with every snapshot of this daemon start: with `boot_id` it
    /// orders snapshots, so an older one can be told apart.
    pub snapshot_seq: u64,
    /// `starting`, `running`, `stopping`.
    pub phase: &'static str,
    pub started: u64,
    pub now: u64,
    pub wan: String,
    pub clock: bool,
    pub fw: FwStatus,
    pub persist: PersistStatus,
    pub rules: Vec<RuleStatus>,
    pub apps: Vec<AppStatus>,
    pub notify: Option<NoticeStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Work {
    kind: &'static str,
    addr: SocketAddrV4,
    old: Option<SocketAddrV4>,
    /// Seconds STUN was down before this mapping, when a `down` was sent.
    down_for: u64,
    /// The channels that `down` reached: the candidates for the `up`.
    down_to: Vec<String>,
    /// The ended outages whose `up` the run carries (see
    /// [`Shared::claimed`]).
    downs: Vec<u64>,
    /// `check`: the app connections that are due.
    apps: Vec<AppJob>,
    /// What it is for, as one: the session, the mapping generation and the
    /// effective revision of the rule (see [`revs_of`]). Work of another
    /// identity is never folded into it.
    session: u64,
    mapping_gen: u64,
    rev: u64,
    /// `test`: the step to test and where the result goes.
    test: Option<TestJob>,
}

impl Work {
    const fn new(kind: &'static str, addr: SocketAddrV4, old: Option<SocketAddrV4>) -> Self {
        Self {
            kind,
            addr,
            old,
            down_for: 0,
            down_to: Vec::new(),
            downs: Vec::new(),
            apps: Vec::new(),
            session: 0,
            mapping_gen: 0,
            rev: 0,
            test: None,
        }
    }

    const fn identity(&self) -> (u64, u64, u64) {
        (self.session, self.mapping_gen, self.rev)
    }
}

/// A step test on a rule's worker.
#[derive(Debug, Clone)]
struct TestJob {
    step: String,
    /// The SHA-256 of the config file the caller confirmed: the test runs
    /// only while the daemon and the file both hold it.
    sha: String,
    reply: Sender<Result<StepResult, Refused>>,
    /// The caller stopped waiting: do not run it.
    cancelled: Arc<AtomicBool>,
}

impl PartialEq for TestJob {
    fn eq(&self, other: &Self) -> bool {
        self.step == other.step && self.sha == other.sha
    }
}

impl Eq for TestJob {}

/// Everything that restarts a session when it changes. The page predicts
/// restarts with a copy in `web/src/core/config.ts` (`sessionKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionKey {
    proto: Proto,
    port: u16,
    device: Option<String>,
    servers: Vec<String>,
    hosts: Vec<String>,
    timing: Timing,
    timeout: u32,
    validate: bool,
}

struct Task {
    key: SessionKey,
    ctl: Sender<Ctl>,
    handle: JoinHandle<()>,
}

struct Worker {
    tx: Sender<Work>,
    handle: JoinHandle<()>,
}

/// A TCP target check, valid for one rule revision and [`TARGET_TTL`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetCheck {
    proto: Proto,
    target: SocketAddrV4,
    rev: u64,
    ok: bool,
    at: u64,
}

pub struct Shared {
    paths: Paths,
    runner: Arc<dyn Runner>,
    http: Http,
    cfg: Mutex<Arc<Config>>,
    /// The effective revision of each rule of `cfg` (see [`revs_of`]).
    revs: Mutex<Arc<BTreeMap<String, u64>>>,
    /// SHA-256 of the config file `cfg` was read from. Cleared while a new
    /// config goes in: read it before and after the config to know both
    /// belong together.
    loaded_sha: Mutex<String>,
    /// The target identities of `cfg` (see [`config::Gens`]).
    gens: Mutex<Arc<Gens>>,
    state: Mutex<State>,
    /// The state file is broken and could not be copied aside: never
    /// overwrite it.
    frozen: bool,
    /// Notes whose state could not be saved: sent once it is.
    held: Mutex<Vec<u64>>,
    /// Ended outages a queued run carries (see [`Work::downs`]): the upkeep
    /// leaves their `up` to that run.
    claimed: Mutex<BTreeSet<u64>>,
    /// The channels of each note the outbox is sending to now: never sent
    /// to twice at once.
    sending: Mutex<BTreeSet<(u64, String)>>,
    /// Serializes state saves, so an older copy never replaces a newer one.
    saving: Mutex<()>,
    persist: Mutex<PersistStatus>,
    live: Mutex<BTreeMap<String, LiveRule>>,
    tasks: Mutex<BTreeMap<String, Task>>,
    workers: Mutex<BTreeMap<String, Worker>>,
    /// Workers of removed rules, still finishing their run.
    retired: Mutex<Vec<(String, JoinHandle<()>)>>,
    /// Sessions asked to stop that had not ended in time, with the port
    /// they still hold.
    ending: Mutex<Vec<Ending>>,
    reconcile: Mutex<()>,
    /// Held through a whole reload or upkeep pass.
    reloading: Mutex<()>,
    /// Serializes config invalidation and publication with final decisions.
    /// Never held over a network request, firewall operation or worker join.
    changing: Mutex<()>,
    /// Rules not started because their port is taken: the reason.
    blocked: Mutex<BTreeMap<String, String>>,
    wan: Mutex<String>,
    /// The last error reading the WAN interface; empty once it reads.
    wan_error: Mutex<String>,
    fw: Mutex<FwStatus>,
    /// The plan last written and read back; `None` until the first.
    applied: Mutex<Option<fw::Plan>>,
    targets: Mutex<BTreeMap<String, TargetCheck>>,
    probing: AtomicBool,
    /// A target check was asked for while one ran, or its result was for
    /// a target that changed meanwhile: check again.
    probe_again: AtomicBool,
    outbox: Mutex<Option<Sender<Note>>>,
    outbox_thread: Mutex<Option<JoinHandle<()>>>,
    notice: Mutex<Option<NoticeStatus>>,
    app_live: Mutex<BTreeMap<String, AppLive>>,
    /// Serializes status writes; holds the last write error.
    status: Mutex<String>,
    clock: AtomicBool,
    stop: Arc<AtomicBool>,
    epoch: AtomicU64,
    phase: Mutex<&'static str>,
    boot_id: String,
    started: u64,
    snapshot_seq: AtomicU64,
    /// Tokens of busy marks and of app check requests.
    busy_seq: AtomicU64,
    /// Rules with a step test queued or running.
    testing: Mutex<BTreeSet<String>>,
    /// Tests: this many state saves fail (`u32::MAX`: all).
    #[cfg(test)]
    fail_saves: AtomicU32,
    #[cfg(test)]
    interrupt_after_commit: AtomicBool,
}

/// A short digest of what a sync step does: the app connection's type,
/// URL and target generation, the request with its plain headers, the
/// command, the Gist file. Secrets, the headers that hold them and script
/// text count only through the target generation of their owner (see
/// [`config::Gens`]): the digest is saved, and must tell nothing about them.
/// What a step test answers when the config changed after the caller
/// confirmed it.
const CONFLICT: &str = "配置在确认后已被改变：请按新配置重新确认后再测试";

/// The SHA-256 of the config file now: empty without one, never a SHA
/// when it cannot be read.
fn disk_sha(paths: &Paths) -> String {
    match fsx::read_optional(&paths.config()) {
        Ok(Some(data)) => config::sha256_hex(&data),
        Ok(None) => String::new(),
        Err(_) => "unreadable".into(),
    }
}

fn step_digest(cfg: &Config, rule: &Rule, step: &config::Step, gens: &Gens) -> String {
    let own = || gens.of(&format!("rules/{}/steps/{}", rule.id, step.id));
    let what = match &step.kind {
        StepKind::App { app } => cfg.app(app).map_or_else(
            || "missing".to_owned(),
            |a| {
                format!(
                    "{}|{}|{}",
                    a.kind.type_name(),
                    a.kind.url(),
                    gens.of(&format!("apps/{app}"))
                )
            },
        ),
        StepKind::Http {
            method,
            url,
            headers,
            body,
            expect,
        } => {
            let shown: Vec<String> = headers
                .iter()
                .map(|h| {
                    if h.secret {
                        format!("{}:*", h.name)
                    } else {
                        format!("{}={}", h.name, h.value)
                    }
                })
                .collect();
            let shown = serde_json::to_string(&shown).unwrap_or_default();
            format!("{method}|{url}|{body}|{expect}|{shown}|{}", own())
        }
        StepKind::Ssh {
            host,
            port,
            user,
            command,
        } => format!("{user}@{host}:{port}|{command}"),
        StepKind::Script { .. } => own(),
        StepKind::Gist {
            gist_id, file, content, ..
        } => format!("{gist_id}|{file}|{content}|{}", own()),
        StepKind::Notify { .. } => String::new(),
    };
    config::sha256_hex(what.as_bytes())[..16].to_owned()
}

/// What a `follow` rule's confirmed port holds for: protocol, local port,
/// target host, and each enabled sync step with what it does (see
/// [`step_digest`]). A port confirmed for anything else does not count.
#[must_use]
pub fn confirm_key(cfg: &Config, rule: &Rule, gens: &Gens) -> String {
    let sync: Vec<String> = rule
        .steps
        .iter()
        .filter(|s| s.enabled && !s.review && s.stage == Stage::Sync)
        .map(|s| format!("{}:{}:{}", s.kind.type_name(), s.id, step_digest(cfg, rule, s, gens)))
        .collect();
    format!(
        "{}|{}|{}|{}",
        rule.proto.as_str(),
        rule.local_port,
        rule.dnat.host,
        sync.join(",")
    )
}

/// A stable 64-bit digest.
fn digest64(text: &str) -> u64 {
    let hex = config::sha256_hex(text.as_bytes());
    u64::from_str_radix(&hex[..16], 16).unwrap_or_default()
}

/// The effective revision of each rule: its settings and everything a run
/// of it uses (its app connections, its notify and alert channels, the
/// general and notification settings), secrets included: a run queued
/// under another revision is stale, so a changed URL path, token, secret
/// header or device key ends retries to the old target. Kept in memory
/// only, never saved, shown or logged (see [`saved_revs`]).
fn revs_of(cfg: &Config) -> BTreeMap<String, u64> {
    rule_revs(cfg)
}

/// The revision of each rule without its secrets (see [`config::for_ui`]):
/// the one a saved [`PendingFixed`] carries.
fn saved_revs(cfg: &Config) -> BTreeMap<String, u64> {
    rule_revs(&config::for_ui(cfg).0)
}

fn rule_targets(cfg: &Config, rule: &Rule, gens: &Gens) -> BTreeMap<String, String> {
    let mut targets = identities(cfg, gens, rule.alert_channels(cfg));
    for s in rule.steps.iter().filter(|s| s.enabled) {
        let owner = format!("rules/{}/steps/{}", rule.id, s.id);
        targets.insert(owner.clone(), gens.of(&owner));
        match &s.kind {
            StepKind::App { app } => {
                let key = format!("apps/{app}");
                targets.insert(key.clone(), gens.of(&key));
            }
            StepKind::Notify { .. } => targets.extend(identities(cfg, gens, s.channels(cfg))),
            _ => {}
        }
    }
    targets
}

fn work_revs(cfg: &Config, gens: &Gens) -> BTreeMap<String, u64> {
    let mut revs = revs_of(cfg);
    for rule in &cfg.rules {
        if let Some(rev) = revs.get_mut(&rule.id) {
            *rev = digest64(&format!("{rev}|{:?}", rule_targets(cfg, rule, gens)));
        }
    }
    revs
}

fn abandon_fixed(rs: &mut RuleState) {
    if let Some(p) = rs.pending_fixed.take()
        && let Some(ev) = rs.events.iter_mut().find(|ev| ev.seq == p.seq)
    {
        for step in ev
            .steps
            .iter_mut()
            .filter(|r| r.stage == "notify" && r.reason == "prior_failed")
        {
            step.reason = "stale".into();
            step.message = "设置或公网地址变了，不再补发".into();
        }
        ev.notice = "设置或公网地址变了，不再重新检查转发".into();
        ev.rev += 1;
        rs.history_rev += 1;
    }
}

fn rule_revs(cfg: &Config) -> BTreeMap<String, u64> {
    let shared = format!(
        "{}|{}",
        serde_json::to_string(&cfg.general).unwrap_or_default(),
        serde_json::to_string(&cfg.notify).unwrap_or_default()
    );
    cfg.rules
        .iter()
        .map(|rule| {
            let mut text = serde_json::to_string(rule).unwrap_or_default();
            text.push_str(&shared);
            for s in &rule.steps {
                match &s.kind {
                    StepKind::App { app } => {
                        text.push_str(&serde_json::to_string(&cfg.app(app)).unwrap_or_default());
                    }
                    StepKind::Notify { .. } => {
                        for c in s.channels(cfg) {
                            text.push_str(&serde_json::to_string(&cfg.channel(c)).unwrap_or_default());
                        }
                    }
                    _ => {}
                }
            }
            for c in rule.alert_channels(cfg) {
                text.push_str(&serde_json::to_string(&cfg.channel(c)).unwrap_or_default());
            }
            (rule.id.clone(), digest64(&text))
        })
        .collect()
}

/// The settings of an app connection, secrets included (kept in memory
/// only), and its generation (see [`Gens`]): a check is for the
/// connection as it was when queued, never one deleted and made again
/// under its ID.
fn app_rev(app: &config::App, gens: &Gens) -> u64 {
    let owner = format!("apps/{}", app.id);
    digest64(&format!(
        "{}|{}",
        serde_json::to_string(app).unwrap_or_default(),
        gens.of(&owner)
    ))
}

/// The DNAT target of a rule, from its mode and the confirmed port. A
/// `follow` port counts only when it was confirmed for the rule as it is
/// now (see [`confirm_key`]); an empty confirmation never does.
#[must_use]
pub fn target_of(cfg: &Config, rule: &Rule, rs: Option<&RuleState>, gens: &Gens) -> Option<SocketAddrV4> {
    let host: Ipv4Addr = rule.dnat.host.parse().ok()?;
    match rule.dnat.mode {
        DnatMode::None => None,
        DnatMode::Fixed => Some(SocketAddrV4::new(host, rule.dnat.port)),
        DnatMode::Follow => rs
            .filter(|s| !s.confirmed_for.is_empty() && s.confirmed_for == confirm_key(cfg, rule, gens))
            .and_then(|s| s.confirmed_port)
            .map(|p| SocketAddrV4::new(host, p)),
    }
}

/// Drops the confirmed ports that do not hold for the rules as they are
/// now (another target, port, protocol or sync, or no record of what they
/// were confirmed for): their pipeline must run again for the current
/// mapping. The daemon's start and every reload use it. Returns the rules
/// whose confirmation went.
fn void_confirmations(cfg: &Config, st: &mut State, gens: &Gens) -> Vec<String> {
    let mut gone = Vec::new();
    for rule in &cfg.rules {
        let Some(rs) = st.rules.get_mut(&rule.id) else {
            continue;
        };
        if rs.confirmed_port.is_none() {
            continue;
        }
        if rule.dnat.mode == DnatMode::Follow
            && !rs.confirmed_for.is_empty()
            && rs.confirmed_for == confirm_key(cfg, rule, gens)
        {
            continue;
        }
        info!(
            &rule.id,
            "DNAT 目标、协议、端口或同步步骤与确认时不同，之前确认的端口作废"
        );
        rs.confirmed_port = None;
        rs.confirmed_for.clear();
        // Its pipeline must run again for the current mapping.
        rs.completed_gen = rs.completed_gen.min(rs.mapping_gen.saturating_sub(1));
        gone.push(rule.id.clone());
    }
    gone
}

/// Why a rule cannot take its port: another program holds it, or an
/// enabled firmware port forward covers it.
#[must_use]
pub fn port_conflict(runner: &dyn Runner, cfg: &Config, rule: &Rule) -> Option<String> {
    let tcp = rule.proto == Proto::Tcp;
    if let Err(e) = ratatoskr_stun::net::check_port_free(rule.local_port, tcp) {
        return Some(format!(
            "{} 端口 {} 已被占用：{e}",
            rule.proto.as_str(),
            rule.local_port
        ));
    }
    // An unreadable nvram blocks no rule; `doctor` reports it.
    if router::nvram(runner, "vts_enable_x").is_ok_and(|v| v == "1") {
        let list = router::nvram(runner, "vts_rulelist").unwrap_or_default();
        if let Some(o) = crate::diag::vts_overlaps(cfg, &list)
            .into_iter()
            .find(|o| o.rule == rule.id)
        {
            return Some(format!("端口和路由器自带的端口转发「{}」重复", o.entry));
        }
    }
    None
}

/// `fw-apply` while the daemon does not run: under the firewall lock,
/// reads the config and the state, and applies the plan without the rules
/// whose port is taken or overlaps a firmware port forward, exactly as a
/// start would. Returns the forwards written and the rules left out.
///
/// # Errors
/// The lock, the config (missing or invalid), the state (unreadable) or
/// `iptables` failed.
pub fn apply_offline(runner: &dyn Runner, paths: &Paths) -> Result<(usize, Vec<String>), String> {
    let _guard = lock::acquire(&paths.fw_lock(), Duration::from_secs(10)).map_err(|e| format!("防火墙锁：{e}"))?;
    let (cfg, sha) = read_config(paths)?;
    if let Some(i) = config::validate(&cfg).first() {
        return Err(format!("配置无效，不应用 DNAT：{} {}", i.path, i.code));
    }
    // A confirmation counts only for the record of this very file.
    let gens = Gens::next(&Gens::local("offline", &Config::default()), None, &cfg, paths, &sha);
    let st = State::load(&paths.state()).map_err(|e| format!("状态文件无法读取，不应用 DNAT：{e}"))?;
    let wan =
        router::wan_interface(runner, &cfg.general.wan_interface).map_err(|e| format!("无法读取 WAN 接口：{e}"))?;
    let mut out = plan(&cfg, &st, &wan, &gens);
    let mut skipped = Vec::new();
    out.forwards.retain(|f| {
        let why = cfg.rule(&f.rule).and_then(|r| port_conflict(runner, &cfg, r));
        if let Some(why) = &why {
            skipped.push(format!("{}：{why}", f.rule));
        }
        why.is_none()
    });
    apply_locked(runner, &out)?;
    Ok((out.forwards.len(), skipped))
}

/// The DNAT plan for the enabled rules.
#[must_use]
pub fn plan(cfg: &Config, st: &State, wan: &str, gens: &Gens) -> fw::Plan {
    let mut plan = fw::Plan::default();
    for rule in cfg.rules.iter().filter(|r| r.enabled) {
        if let Some(target) = target_of(cfg, rule, st.rules.get(&rule.id), gens) {
            let iface = if rule.interface.is_empty() {
                wan
            } else {
                &rule.interface
            };
            plan.forwards.push(fw::Forward {
                rule: rule.id.clone(),
                iface: iface.to_owned(),
                proto: rule.proto,
                port: rule.local_port,
                target,
            });
        }
    }
    plan
}

/// Applies `plan`; an empty plan removes the chain. The caller holds the
/// firewall lock.
fn apply_locked(runner: &dyn Runner, plan: &fw::Plan) -> Result<(), String> {
    if plan.forwards.is_empty() {
        let live = fw::read_live(runner)?;
        return if live.chain_exists || !live.jumps.is_empty() || !live.odd_jumps.is_empty() {
            fw::clear(runner)
        } else {
            Ok(())
        };
    }
    fw::apply(runner, plan)
}

/// Drops conntrack entries of forwards the new plan no longer has (a
/// target or port that changed, a rule that went), scoped to the old
/// target. Logs what it found.
fn cleanup_conntrack(runner: &dyn Runner, old: &[fw::LiveForward], new: &fw::Plan) {
    for (iface, proto, port, target) in old {
        let kept = new
            .forwards
            .iter()
            .any(|f| &f.iface == iface && f.proto == *proto && f.port == *port && f.target == *target);
        if kept {
            continue;
        }
        match fw::flush_conntrack(runner, *proto, *port, *target) {
            fw::Flushed::Deleted(0) => {}
            fw::Flushed::Deleted(n) => info!("daemon", "已清除 {n} 条到 {target} 的旧连接跟踪"),
            fw::Flushed::Missing => warn!("daemon", "没有 conntrack，旧连接可能继续发往 {target}"),
            fw::Flushed::Failed(e) => warn!("daemon", "清除到 {target} 的连接跟踪失败：{e}"),
        }
    }
}

/// Connects to each TCP target in `plan` whose last check is missing, for
/// another target or rule revision, failed, or older than [`TARGET_TTL`].
/// UDP rules lose their entry. A result is kept only while `still(forward,
/// rev)` holds after the connection: returns false when one was dropped
/// for that. Logs only when a kept result changes.
fn probe_targets(
    seen: &Mutex<BTreeMap<String, TargetCheck>>,
    plan: &fw::Plan,
    revs: &BTreeMap<String, u64>,
    still: &dyn Fn(&fw::Forward, u64) -> bool,
) -> bool {
    let now = time::now();
    let due: Vec<(fw::Forward, u64, Option<bool>)> = {
        let mut seen = lock_of(seen);
        seen.retain(|id, _| plan.forwards.iter().any(|f| &f.rule == id && f.proto == Proto::Tcp));
        plan.forwards
            .iter()
            .filter(|f| f.proto == Proto::Tcp)
            .filter_map(|f| {
                let rev = revs.get(&f.rule).copied().unwrap_or_default();
                let before = seen
                    .get(&f.rule)
                    .filter(|c| c.target == f.target && c.rev == rev && c.proto == f.proto);
                let fresh = before.is_some_and(|c| c.ok && now < c.at.saturating_add(TARGET_TTL));
                (!fresh).then(|| (f.clone(), rev, before.map(|c| c.ok)))
            })
            .collect()
    };
    let mut all_kept = true;
    for (f, rev, before) in due {
        let ok = std::net::TcpStream::connect_timeout(&f.target.into(), Duration::from_secs(3)).is_ok();
        if !still(&f, rev) {
            // The target or rule changed while it was checked.
            all_kept = false;
            continue;
        }
        match (before, ok) {
            (None | Some(true), false) => warn!(&f.rule, "DNAT 目标 {} 没有响应 TCP 连接", f.target),
            (Some(false), true) => info!(&f.rule, "DNAT 目标 {} 已响应", f.target),
            _ => {}
        }
        let check = TargetCheck {
            proto: f.proto,
            target: f.target,
            rev,
            ok,
            at: time::now(),
        };
        lock_of(seen).insert(f.rule.clone(), check);
    }
    all_kept
}

fn log_result(id: &str, record: &EventRecord) {
    if record.ok {
        info!(id, "{} 处理完成（{} 个步骤）", record.kind, record.steps.len());
        return;
    }
    let failed: Vec<&str> = record
        .steps
        .iter()
        .filter(|a| a.status == "failed")
        .map(|a| a.name.as_str())
        .collect();
    warn!(id, "{} 处理未全部成功：{}", record.kind, failed.join("、"));
}

/// The app connection a step of `rule` syncs, by step ID.
fn app_of<'a>(rule: &'a Rule, step: &str) -> Option<&'a str> {
    rule.steps.iter().find(|s| s.id == step).and_then(|s| match &s.kind {
        StepKind::App { app } => Some(app.as_str()),
        _ => None,
    })
}

/// The enabled, reviewed app steps of `rule`: (step timeout, connection).
fn app_steps(rule: &Rule) -> impl Iterator<Item = (u32, &str)> {
    rule.steps
        .iter()
        .filter(|s| s.enabled && !s.review)
        .filter_map(|s| match &s.kind {
            StepKind::App { app } => Some((s.timeout, app.as_str())),
            _ => None,
        })
}

/// Failed events for the current mapping are retried after 5 minutes,
/// doubling up to 6 hours.
fn retry_due(rs: &RuleState, addr: SocketAddrV4, now: u64) -> bool {
    let failed = rs.events.iter().take_while(|e| e.addr == Some(addr) && !e.ok).count();
    let Some(last) = rs.events.first().filter(|_| failed > 0) else {
        return false;
    };
    if pipeline::only_dnat_failed(last) {
        return false;
    }
    let shift = u32::try_from(failed - 1).unwrap_or(u32::MAX).min(16);
    let delay = RETRY_FIRST.saturating_mul(1 << shift).min(RETRY_MAX);
    now >= last.finished.saturating_add(delay)
}

/// Coalesces queued work: the newest address and stamp, the oldest
/// previous address. A reconciliation check yields to any real work.
fn merge(mut w: Work, next: Work) -> Work {
    // A fixed DNAT repair yields to any other work but a check.
    if next.kind == "repair" && w.kind != "check" {
        return w;
    }
    if next.kind == "check" {
        if w.kind == "check" {
            w.addr = next.addr;
            (w.session, w.mapping_gen, w.rev) = (next.session, next.mapping_gen, next.rev);
            for job in next.apps {
                // The newer request for a connection replaces the older.
                w.apps.retain(|j| j.app != job.app);
                w.apps.push(job);
            }
        }
        return w;
    }
    if w.kind == "check" || w.kind == "repair" {
        return next;
    }
    let real = |k: &str| matches!(k, "mapped" | "changed");
    if !(real(w.kind) && !real(next.kind)) {
        w.kind = next.kind;
    }
    w.addr = next.addr;
    (w.session, w.mapping_gen, w.rev) = (next.session, next.mapping_gen, next.rev);
    w.down_for = w.down_for.max(next.down_for);
    for c in next.down_to {
        if !w.down_to.contains(&c) {
            w.down_to.push(c);
        }
    }
    w.downs.extend(next.downs);
    w
}

/// The next run of a worker's queue: the first item, with the items right
/// behind it of the same identity folded in (see [`merge`]). A step test
/// is never folded, nor anything into it.
fn take_next(queue: &mut VecDeque<Work>) -> Option<Work> {
    let mut w = queue.pop_front()?;
    while w.test.is_none()
        && queue
            .front()
            .is_some_and(|n| n.test.is_none() && n.identity() == w.identity())
    {
        if let Some(n) = queue.pop_front() {
            w = merge(w, n);
        }
    }
    Some(w)
}

/// `channels` without `reached`, each once.
fn except(channels: &[String], reached: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in channels {
        if !reached.contains(c) && !out.contains(c) {
            out.push(c.clone());
        }
    }
    out
}

/// Records the receipts of a system notification on the event it was
/// for and moves the event's revision.
fn settle_receipts(ev: &mut EventRecord, kind: &str, deliveries: &[Delivery]) {
    let Some(nd) = ev.notice_delivery.iter_mut().find(|n| n.kind == kind) else {
        return;
    };
    for d in deliveries {
        if let Some(c) = nd.channels.iter_mut().find(|c| c.id == d.id) {
            d.state.clone_into(&mut c.state);
            c.attempts = d.attempts;
            d.code.clone_into(&mut c.code);
            d.error.clone_into(&mut c.detail);
        }
    }
    nd.settle();
    if kind != "up" {
        let text = match nd.state.as_str() {
            "delivered" => "已通知",
            "partial" => "部分渠道已通知",
            "failed" => "通知发送失败",
            _ => "已排队",
        };
        text.clone_into(&mut ev.notice);
    }
    ev.rev += 1;
}

/// Moves the channels a notify step told the same (`merged`) out of an
/// event's queued system notification of `kind`.
fn merge_delivery(ev: &mut EventRecord, kind: &str, merged: &[String]) {
    let Some(nd) = ev.notice_delivery.iter_mut().find(|n| n.kind == kind) else {
        return;
    };
    nd.channels.retain(|c| !merged.contains(&c.id));
    for c in merged {
        if !nd.merged.contains(c) {
            nd.merged.push(c.clone());
        }
    }
    nd.settle();
    if kind != "up" && nd.channels.is_empty() {
        "已并入通知步骤".clone_into(&mut ev.notice);
    }
    ev.rev += 1;
}

/// A system notification queued for `channels`, and the channels a notify
/// step already told (`merged`).
fn queued(kind: Kind, channels: &[String], merged: Vec<String>) -> NoticeDelivery {
    let mut nd = NoticeDelivery {
        kind: kind.as_str().into(),
        merged,
        channels: channels
            .iter()
            .map(|c| ChannelDelivery {
                id: c.clone(),
                state: "pending".into(),
                ..ChannelDelivery::default()
            })
            .collect(),
        ..NoticeDelivery::default()
    };
    nd.settle();
    nd
}

fn skipped_notice(kind: Kind, reason: &str) -> NoticeDelivery {
    NoticeDelivery {
        kind: kind.as_str().into(),
        state: "skipped".into(),
        reason: reason.into(),
        ..NoticeDelivery::default()
    }
}

/// The channels in `eligible` a notify step told what `carried` asks.
fn merged_into(eligible: &[String], reached: &[Reached], carried: fn(&Reached) -> bool) -> Vec<String> {
    eligible
        .iter()
        .filter(|c| reached.iter().any(|r| &r.channel == *c && carried(r)))
        .cloned()
        .collect()
}

/// A random hex ID for this daemon start.
fn new_boot_id() -> String {
    let b = ratatoskr_stun::probe::transaction_id().unwrap_or_else(|_| {
        let mut b = [0u8; 12];
        b[..8].copy_from_slice(&(time::now() ^ u64::from(std::process::id()).rotate_left(32)).to_be_bytes());
        b
    });
    b[..8].iter().map(|x| format!("{x:02x}")).collect()
}

/// The agreement a rule's sessions use (the same count the session gets,
/// see `session::transport`; validation refuses duplicate servers), and a
/// warning when validation is on but cannot work.
fn quorum(cfg: &Config, rule: &Rule) -> Quorum {
    let n = rule.servers(&cfg.general).len();
    let need = session::need(cfg.general.validate, n);
    let warning = if cfg.general.validate && n < 2 {
        format!("开了「核对公网地址」，但只有 {n} 台 STUN 服务器，所以收到一个结果就采用")
    } else {
        String::new()
    };
    Quorum {
        need,
        servers: n,
        warning,
    }
}

impl Shared {
    /// A daemon for `paths` with `cfg`, read from the file with SHA-256
    /// `sha` (empty: no file), before any thread runs. A broken state file
    /// is kept aside and the daemon starts degraded.
    #[must_use]
    pub fn new(paths: Paths, runner: Arc<dyn Runner>, read: (Config, String), stop: Arc<AtomicBool>) -> Arc<Self> {
        let (cfg, sha) = read;
        let loaded = State::load_or_quarantine(&paths.state(), time::now());
        let mut st = loaded.state;
        let problem = loaded.problem;
        let boot_id = new_boot_id();
        let gens = Gens::next(&Gens::local(&boot_id, &Config::default()), None, &cfg, &paths, &sha);
        // The same check a reload makes: a confirmation counts only for the
        // rule as it is now, also after an edit while the daemon was off.
        void_confirmations(&cfg, &mut st, &gens);
        if let Some(p) = &problem {
            error!("daemon", "状态文件损坏，以空状态启动：{p}");
        }
        Arc::new(Self {
            state: Mutex::new(st),
            frozen: loaded.quarantine_failed,
            held: Mutex::default(),
            claimed: Mutex::default(),
            sending: Mutex::default(),
            saving: Mutex::default(),
            persist: Mutex::new(PersistStatus {
                ok: problem.is_none(),
                message: String::new(),
                degraded: problem.unwrap_or_default(),
                quarantine_failed: loaded.quarantine_failed,
                held: 0,
            }),
            paths,
            runner,
            http: Http::new(),
            revs: Mutex::new(Arc::new(work_revs(&cfg, &gens))),
            loaded_sha: Mutex::new(sha),
            gens: Mutex::new(Arc::new(gens)),
            cfg: Mutex::new(Arc::new(cfg)),
            live: Mutex::default(),
            tasks: Mutex::default(),
            workers: Mutex::default(),
            retired: Mutex::default(),
            ending: Mutex::default(),
            reconcile: Mutex::default(),
            reloading: Mutex::default(),
            changing: Mutex::default(),
            blocked: Mutex::default(),
            wan: Mutex::default(),
            wan_error: Mutex::default(),
            fw: Mutex::default(),
            applied: Mutex::default(),
            targets: Mutex::default(),
            probing: AtomicBool::new(false),
            probe_again: AtomicBool::new(false),
            outbox: Mutex::default(),
            outbox_thread: Mutex::default(),
            notice: Mutex::default(),
            app_live: Mutex::default(),
            status: Mutex::default(),
            clock: AtomicBool::new(false),
            stop,
            epoch: AtomicU64::new(0),
            phase: Mutex::new("starting"),
            boot_id,
            started: time::now(),
            snapshot_seq: AtomicU64::new(0),
            busy_seq: AtomicU64::new(0),
            testing: Mutex::default(),
            #[cfg(test)]
            fail_saves: AtomicU32::new(0),
            #[cfg(test)]
            interrupt_after_commit: AtomicBool::new(false),
        })
    }

    fn config(&self) -> Arc<Config> {
        Arc::clone(&lock_of(&self.cfg))
    }

    /// The target identities of `cfg`, read from the file with SHA-256
    /// `sha`, after the config in effect now.
    fn gens_for(&self, cfg: &Config, sha: &str) -> Gens {
        Gens::next(&self.gens(), Some(&self.config()), cfg, &self.paths, sha)
    }

    fn gens(&self) -> Arc<Gens> {
        Arc::clone(&lock_of(&self.gens))
    }

    /// The channel settings and their target generations must be from one
    /// load, even when an outbox worker races a reload.
    fn config_with_gens(&self) -> (Arc<Config>, Arc<Gens>) {
        let cfg = lock_of(&self.cfg);
        (Arc::clone(&cfg), self.gens())
    }

    /// Puts a new config in effect, with its rule revisions and target
    /// identities. `sha` is cleared meanwhile (see [`Shared::loaded_sha`]).
    fn set_config(&self, cfg: Config, sha: String, gens: Gens) {
        let revs = Arc::new(work_revs(&cfg, &gens));
        lock_of(&self.loaded_sha).clear();
        {
            let mut current = lock_of(&self.cfg);
            *current = Arc::new(cfg);
            *lock_of(&self.revs) = revs;
            *lock_of(&self.gens) = Arc::new(gens);
        }
        *lock_of(&self.loaded_sha) = sha;
    }

    /// The effective revision of a rule now.
    fn rev_of(&self, id: &str) -> Option<u64> {
        lock_of(&self.revs).get(id).copied()
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn degraded(&self) -> bool {
        !lock_of(&self.persist).degraded.is_empty()
    }

    /// Applies `change` to a copy of the state and saves the copy; only once
    /// it is saved does the copy take the state's place, so nothing changes
    /// when the save fails. Holds the state lock throughout: nothing else
    /// changes the state meanwhile.
    fn commit<R>(&self, change: impl FnOnce(&mut State) -> R) -> Option<R> {
        let _serial = lock_of(&self.saving);
        let mut st = lock_of(&self.state);
        let mut next = st.clone();
        let out = change(&mut next);
        let written = self.write_state(&next);
        if written.is_ok() {
            *st = next;
        }
        drop(st);
        self.saved(written).then_some(out)
    }

    /// Saves the state, retrying briefly. Records the outcome for the
    /// status; false while the disk differs from memory. Never writes over
    /// a broken state file that could not be copied aside.
    fn save_state(&self) -> bool {
        let _serial = lock_of(&self.saving);
        let copy = lock_of(&self.state).clone();
        let written = self.write_state(&copy);
        self.saved(written)
    }

    /// Writes `st` to the state file, retrying briefly (see [`SAVE_WAITS`]).
    fn write_state(&self, st: &State) -> Result<(), String> {
        if self.frozen {
            return Err("状态文件已损坏，又没能备份，所以暂时不写入，免得盖掉原文件".into());
        }
        #[cfg(test)]
        if self
            .fail_saves
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |k| match k {
                0 => None,
                u32::MAX => Some(k),
                k => Some(k - 1),
            })
            .is_ok()
        {
            return Err("测试：写入失败".into());
        }
        let mut last = String::new();
        for wait in SAVE_WAITS {
            thread::sleep(Duration::from_millis(wait));
            match st.save(&self.paths.state()) {
                Ok(()) => return Ok(()),
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }

    /// Records the outcome of a save for the status.
    fn saved(&self, written: Result<(), String>) -> bool {
        let mut p = lock_of(&self.persist);
        match written {
            Ok(()) => {
                if !p.ok {
                    info!("daemon", "状态已重新保存");
                }
                p.ok = true;
                p.message.clear();
                true
            }
            Err(why) => {
                if p.message != why {
                    error!("daemon", "保存状态失败：{why}");
                }
                p.ok = false;
                p.message = why;
                false
            }
        }
    }

    fn device(&self, rule: &Rule) -> Option<String> {
        let d = if rule.interface.is_empty() {
            lock_of(&self.wan).clone()
        } else {
            rule.interface.clone()
        };
        (!d.is_empty()).then_some(d)
    }

    fn key(&self, cfg: &Config, rule: &Rule) -> SessionKey {
        SessionKey {
            proto: rule.proto,
            port: rule.local_port,
            device: self.device(rule),
            servers: rule.servers(&cfg.general).to_vec(),
            hosts: rule.keepalive(&cfg.general).to_vec(),
            timing: Timing::of(rule),
            timeout: rule.timeout,
            validate: cfg.general.validate,
        }
    }

    /// Stops the sessions whose rule went or changed; waits for them a
    /// while. Returns the (protocol, port) pairs still held by a session
    /// that has not ended, from this pass or an earlier one: no new session
    /// takes such a port before the old one is gone.
    fn stop_sessions(&self, wanted: &BTreeMap<String, SessionKey>) -> BTreeSet<(Proto, u16)> {
        let stopping: Vec<(String, Task)> = {
            let mut tasks = lock_of(&self.tasks);
            let gone: Vec<String> = tasks
                .iter()
                .filter(|(id, t)| wanted.get(*id) != Some(&t.key))
                .map(|(id, _)| id.clone())
                .collect();
            gone.into_iter()
                .filter_map(|id| tasks.remove(&id).map(|t| (id, t)))
                .collect()
        };
        {
            // Reports of a session asked to stop no longer count.
            let mut live = lock_of(&self.live);
            for (id, t) in &stopping {
                let _ = t.ctl.send(Ctl::Stop);
                if let Some(l) = live.get_mut(id) {
                    l.epoch = 0;
                }
            }
        }
        let deadline = Instant::now() + SESSION_STOP_WAIT;
        for (id, t) in stopping {
            while !t.handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            if t.handle.is_finished() {
                let _ = t.handle.join();
            } else {
                warn!(&id, "旧会话未在 10 秒内结束");
                lock_of(&self.ending).push(((t.key.proto, t.key.port), t.handle));
            }
        }
        let mut ending = lock_of(&self.ending);
        let (done, left): (Vec<_>, Vec<_>) = ending.drain(..).partition(|(_, h)| h.is_finished());
        *ending = left;
        for (_, h) in done {
            let _ = h.join();
        }
        ending.iter().map(|(k, _)| *k).collect()
    }

    /// Starts, stops and restarts sessions and workers to match the config.
    fn reconcile(self: &Arc<Self>) {
        let _serial = lock_of(&self.reconcile);
        let cfg = self.config();
        let wanted: BTreeMap<String, SessionKey> = cfg
            .rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| (r.id.clone(), self.key(&cfg, r)))
            .collect();
        let held = self.stop_sessions(&wanted);
        {
            let mut workers = lock_of(&self.workers);
            let gone: Vec<String> = workers.keys().filter(|id| !wanted.contains_key(*id)).cloned().collect();
            let mut retired = lock_of(&self.retired);
            for id in gone {
                if let Some(w) = workers.remove(&id) {
                    // Dropping the sender ends the worker after its run.
                    retired.push((id, w.handle));
                }
            }
            retired.retain(|(_, h)| !h.is_finished());
        }
        lock_of(&self.live).retain(|id, _| wanted.contains_key(id));
        lock_of(&self.blocked).retain(|id, _| wanted.contains_key(id));
        for (id, key) in wanted {
            if lock_of(&self.tasks).contains_key(&id) {
                continue;
            }
            let Some(rule) = cfg.rule(&id) else {
                continue;
            };
            if held.contains(&(rule.proto, rule.local_port)) {
                // A second session would probe beside the old one; the next
                // upkeep pass tries again.
                self.block(&id, "上一个连接还没有结束，稍后自动重试".into(), "self");
                continue;
            }
            if let Some(why) = port_conflict(self.runner.as_ref(), &cfg, rule) {
                self.block(&id, why, "external");
                continue;
            }
            if lock_of(&self.blocked).remove(&id).is_some() {
                info!(&id, "端口冲突已解除");
            }
            if let Err(e) = self.start(&cfg, rule, key) {
                error!(&id, "{e}");
            }
        }
    }

    /// Marks a rule as not started: `conflict` is `self` (an old session of
    /// ours still holds the port) or `external`. Only an external conflict
    /// keeps the rule out of the DNAT plan.
    fn block(&self, id: &str, why: String, conflict: &'static str) {
        let mut blocked = lock_of(&self.blocked);
        let mut live = lock_of(&self.live);
        let l = live.entry(id.to_owned()).or_default();
        if l.phase != "conflict" || l.error != why {
            warn!(id, "不启动：{why}");
        }
        l.phase = "conflict";
        l.conflict = conflict;
        l.error.clone_from(&why);
        if conflict == "external" {
            blocked.insert(id.to_owned(), why);
        } else {
            blocked.remove(id);
        }
    }

    /// The worker of a rule, started when missing. A new worker for an ID
    /// first waits for the retired one of that ID: two runs of one rule
    /// never write at once.
    fn ensure_worker(self: &Arc<Self>, id: &str) -> Result<bool, String> {
        if lock_of(&self.workers).contains_key(id) {
            return Ok(false);
        }
        let before: Vec<JoinHandle<()>> = {
            let mut retired = lock_of(&self.retired);
            let (same, rest): (Vec<_>, Vec<_>) = retired.drain(..).partition(|(r, _)| r == id);
            *retired = rest;
            same.into_iter().map(|(_, h)| h).collect()
        };
        let (tx, rx) = mpsc::channel();
        let me = Arc::clone(self);
        let wid = id.to_owned();
        let handle = thread::Builder::new()
            .name(format!("w-{id}"))
            .spawn(move || {
                for h in before {
                    let _ = h.join();
                }
                me.worker(&wid, &rx);
            })
            .map_err(|e| format!("没能启动同步任务：{e}"))?;
        lock_of(&self.workers).insert(id.to_owned(), Worker { tx, handle });
        Ok(true)
    }

    /// Starts the worker and the session of a rule as one: when the
    /// session cannot start, a worker started for it goes too, the rule
    /// shows the error, and the next upkeep pass tries again.
    fn start(self: &Arc<Self>, cfg: &Config, rule: &Rule, key: SessionKey) -> Result<(), String> {
        let id = rule.id.clone();
        let fresh_worker = match self.ensure_worker(&id) {
            Ok(f) => f,
            Err(e) => {
                self.start_failed(&id, &e);
                return Err(e);
            }
        };
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut live = lock_of(&self.live);
            let l = live.entry(id.clone()).or_default();
            // A new session: its target checks start over.
            *l = LiveRule {
                phase: "starting",
                busy: l.busy,
                busy_token: l.busy_token,
                epoch,
                ..LiveRule::default()
            };
        }
        let mut transport = session::transport(
            rule,
            key.device.clone(),
            key.servers.clone(),
            key.hosts.clone(),
            cfg.general.validate,
        );
        let (tx, rx) = mpsc::channel();
        let me = Arc::clone(self);
        let sid = id.clone();
        let timing = key.timing;
        let spawned = thread::Builder::new().name(format!("s-{id}")).spawn(move || {
            session::run(transport.as_mut(), timing, &rx, &mut |r| me.on_report(&sid, epoch, r));
        });
        match spawned {
            Ok(handle) => {
                info!(
                    &id,
                    "会话已启动（{} {}，接口 {}）",
                    rule.proto.as_str(),
                    rule.local_port,
                    key.device.as_deref().unwrap_or("默认")
                );
                lock_of(&self.tasks).insert(id, Task { key, ctl: tx, handle });
                Ok(())
            }
            Err(e) => {
                if fresh_worker && let Some(w) = lock_of(&self.workers).remove(&id) {
                    lock_of(&self.retired).push((id.clone(), w.handle));
                }
                let e = format!("没能启动穿透任务：{e}");
                self.start_failed(&id, &e);
                Err(e)
            }
        }
    }

    fn start_failed(&self, id: &str, why: &str) {
        let mut live = lock_of(&self.live);
        let l = live.entry(id.to_owned()).or_default();
        l.phase = "error";
        why.clone_into(&mut l.error);
    }

    fn on_report(self: &Arc<Self>, id: &str, epoch: u64, report: Report) {
        let now = time::now();
        let mut settle = false;
        let work = {
            let mut live = lock_of(&self.live);
            let Some(l) = live.get_mut(id).filter(|l| l.epoch == epoch && epoch > 0) else {
                return;
            };
            match report {
                Report::Mapped(m) => {
                    l.last_probe = now;
                    l.error.clear();
                    l.phase = "mapped";
                    l.servers = m.servers;
                    l.mapped = Some(m.addr);
                    let work = self.on_mapped(id, l, m.addr, now);
                    settle = work.is_none();
                    work.map(|w| self.stamp(id, w, epoch))
                }
                Report::ProbeFailed(e) => {
                    l.last_probe = now;
                    if l.error != e {
                        warn!(id, "探测失败：{e}");
                    }
                    l.error = e;
                    l.phase = "failing";
                    if l.down_since == 0 {
                        l.down_since = now;
                    }
                    None
                }
                Report::Keepalive(Ok(())) => {
                    if !l.keepalive.is_empty() {
                        info!(id, "保活已恢复");
                    }
                    l.keepalive.clear();
                    None
                }
                Report::Keepalive(Err(e)) => {
                    if l.keepalive != e {
                        warn!(id, "保活失败：{e}");
                    }
                    l.keepalive = e;
                    None
                }
                Report::Reprobe(why) => {
                    info!(id, "{why}，重新探测");
                    l.keepalive.clear();
                    None
                }
            }
        };
        if let Some(w) = work {
            self.enqueue(id, w);
        }
        if settle {
            // No run carries the `up` of an outage that just ended.
            self.settle_all();
        }
        self.write_status();
    }

    /// Fills in what a run is for: the session, the mapping generation and
    /// the effective rule revision now.
    fn stamp(&self, id: &str, mut w: Work, session: u64) -> Work {
        w.session = session;
        w.mapping_gen = lock_of(&self.state).rules.get(id).map_or(0, |r| r.mapping_gen);
        w.rev = self.rev_of(id).unwrap_or_default();
        w
    }

    /// Is a run still about what it was queued for: the same session,
    /// mapping generation and effective rule revision?
    fn is_current(&self, id: &str, w: &Work) -> bool {
        let session = lock_of(&self.live).get(id).is_some_and(|l| l.epoch == w.session);
        let mapping = lock_of(&self.state)
            .rules
            .get(id)
            .is_some_and(|r| r.mapping_gen == w.mapping_gen && r.mapped == Some(w.addr));
        session && mapping && self.rev_of(id) == Some(w.rev)
    }

    /// [`Self::is_healthy`] with the live rules and the state the caller
    /// holds locked.
    fn healthy_in(&self, live: &BTreeMap<String, LiveRule>, st: &State, id: &str, w: &Work) -> bool {
        live.get(id)
            .is_some_and(|l| l.phase == "mapped" && l.mapped == Some(w.addr) && l.epoch == w.session)
            && st
                .rules
                .get(id)
                .is_some_and(|r| r.mapping_gen == w.mapping_gen && r.mapped == Some(w.addr))
            && self.rev_of(id) == Some(w.rev)
    }

    /// [`Self::is_current`], and the session holds the mapping right now.
    fn is_healthy(&self, id: &str, w: &Work) -> bool {
        let live = lock_of(&self.live)
            .get(id)
            .is_some_and(|l| l.phase == "mapped" && l.mapped == Some(w.addr));
        live && self.is_current(id, w)
    }

    /// The current mapping of a rule, stamped as work of `kind`; `None`
    /// unless the session holds one now.
    fn current_work(&self, id: &str, kind: &'static str) -> Option<Work> {
        let (epoch, addr) = {
            let live = lock_of(&self.live);
            let l = live.get(id).filter(|l| l.phase == "mapped")?;
            (l.epoch, l.mapped?)
        };
        let w = self.stamp(id, Work::new(kind, addr, None), epoch);
        self.is_healthy(id, &w).then_some(w)
    }

    fn set_trigger(&self, id: &str, what: &str) {
        if let Some(l) = lock_of(&self.live).get_mut(id) {
            what.clone_into(&mut l.trigger);
        }
    }

    /// Ends an outage and records the mapping. Returns the work to run and,
    /// when the outage's `up` may go now but no work carries it, how long
    /// STUN was down and the channels to tell.
    fn on_mapped(&self, id: &str, l: &mut LiveRule, addr: SocketAddrV4, now: u64) -> Option<Work> {
        if l.down_since > 0 {
            info!(
                id,
                "STUN 已恢复（中断 {}）",
                notice::duration_text(now.saturating_sub(l.down_since))
            );
        }
        l.down_since = 0;
        let up = self.recover(id, now);
        let (work, trigger) = self.note_mapping(id, addr, now, l.busy);
        l.trigger = trigger;
        match (work, up) {
            // The event's notify steps carry the outage; the `up` goes with
            // the event to the channels they did not reach.
            (Some(mut w), Some((down_for, to, incident))) => {
                w.down_for = down_for;
                w.down_to = to;
                w.downs = vec![incident];
                lock_of(&self.claimed).insert(incident);
                Some(w)
            }
            (work, _) => work,
        }
    }

    /// Ends the open outage of a rule: it moves to the outages whose `up`
    /// is not settled (see [`RuleState::settling`]). When no `down` is still
    /// on its way, returns how long STUN was down, the channels that
    /// accepted the `down` and still get alerts at the same target, and the
    /// outage, for an event to carry (see [`Self::claimed`]); otherwise the
    /// `up` waits for the receipts (see [`Self::settle_downs`]).
    fn recover(&self, id: &str, now: u64) -> Option<(u64, Vec<String>, u64)> {
        let (cfg, gens) = self.config_with_gens();
        let (ready, waiting) = {
            let mut st = lock_of(&self.state);
            let rs = st.rules.get_mut(id)?;
            let mut inc = rs.down.take()?;
            let down_for = now.saturating_sub(inc.since);
            inc.recovered = Some(down_for);
            let waiting = !inc.with("pending").is_empty();
            let ready = (!waiting).then(|| (down_for, up_channels(&cfg, &gens, id, &inc), inc.id));
            rs.settling.push(inc);
            // Outstanding sends already consume an outbox slot. Ready
            // outages leave here as soon as their worker releases them.
            (ready, waiting)
        };
        if waiting {
            info!(id, "「中断」通知仍在发送，恢复通知等它的回执");
        }
        self.save_state();
        ready
    }

    /// The message of a notification without an event (down, up, auth).
    fn bare_message(
        cfg: &Config,
        rule: &Rule,
        kind: Kind,
        addr: Option<SocketAddrV4>,
        x: &notice::Extra<'_>,
    ) -> Message {
        let ev = notice::bare_event(rule, kind.as_str(), addr);
        let vars = notice::vars(&ev, rule, x);
        notice::message(cfg, kind, &ev, vars)
    }

    /// Stages an `up` for outage `inc` in `st`: to the channels that
    /// accepted its `down`, still get alerts at the same target, and are
    /// not in `told`. Returns the note ID.
    fn stage_up(
        &self,
        st: &mut State,
        cx: (&Config, &Gens),
        (id, inc): (&str, &Incident),
        told: &[String],
    ) -> Option<u64> {
        let (cfg, gens) = cx;
        let rule = cfg.rule(id)?;
        if !notice::active(cfg, rule) || !Kind::Up.enabled(cfg) {
            return None;
        }
        let to = except(&up_channels(cfg, gens, id, inc), told);
        if to.is_empty() {
            info!(id, "没有渠道收到「中断」通知，不发恢复通知");
            return None;
        }
        let addr = st.rules.get(id).and_then(|s| s.mapped);
        let x = notice::Extra {
            down_for: inc.recovered.unwrap_or_default(),
            ..notice::Extra::default()
        };
        let msg = Self::bare_message(cfg, rule, Kind::Up, addr, &x);
        let mut up = Outgoing::new("up", msg);
        up.incident = inc.id;
        self.stage(st, (cfg, gens), (id, &to), up)
    }

    /// Settles the outages of a rule in `st`: an outage whose `down` every
    /// channel refused is tried again later (see [`DOWN_RETRY`]); an ended
    /// one that no event carries and whose `down` is no longer on its way
    /// gets its `up` and closes. Returns the notes staged.
    fn settle_downs(&self, st: &mut State, cx: (&Config, &Gens), id: &str, claimed: &BTreeSet<u64>) -> Vec<u64> {
        let now = time::now();
        let Some(rs) = st.rules.get_mut(id) else {
            return Vec::new();
        };
        if let Some(inc) = rs.down.as_mut()
            && inc.with("pending").is_empty()
            && inc.with("delivered").is_empty()
            && inc.next_try == 0
            && inc.attempts < DOWN_TRIES
        {
            let i = usize::try_from(inc.attempts.saturating_sub(1))
                .unwrap_or(usize::MAX)
                .min(DOWN_RETRY.len() - 1);
            inc.next_try = now.saturating_add(DOWN_RETRY[i]);
        }
        let (ready, kept): (Vec<Incident>, Vec<Incident>) = std::mem::take(&mut rs.settling)
            .into_iter()
            .partition(|i| i.with("pending").is_empty() && !claimed.contains(&i.id));
        rs.settling = kept;
        ready
            .iter()
            .filter_map(|inc| self.stage_up(st, cx, (id, inc), &[]))
            .collect()
    }

    /// Closes the ended outages `downs` that a run carried but did not
    /// record: their `up` goes on its own to the channels the run did not
    /// tell (`told`).
    fn close_downs(&self, id: &str, downs: &[u64], told: &[String]) {
        if downs.is_empty() {
            return;
        }
        let (cfg, gens) = self.config_with_gens();
        let ids = {
            let mut st = lock_of(&self.state);
            let Some(rs) = st.rules.get_mut(id) else {
                return;
            };
            let (mine, kept): (Vec<Incident>, Vec<Incident>) = std::mem::take(&mut rs.settling)
                .into_iter()
                .partition(|i| downs.contains(&i.id));
            rs.settling = kept;
            mine.iter()
                .filter_map(|inc| self.stage_up(&mut st, (&cfg, &gens), (id, inc), told))
                .collect::<Vec<u64>>()
        };
        self.unclaim(downs);
        self.send_staged(&ids);
    }

    fn unclaim(&self, downs: &[u64]) {
        let mut claimed = lock_of(&self.claimed);
        for d in downs {
            claimed.remove(d);
        }
    }

    /// Settles the outages of every rule (see [`Self::settle_downs`]) and
    /// sends what that staged.
    fn settle_all(&self) {
        let (cfg, gens) = self.config_with_gens();
        let claimed = lock_of(&self.claimed).clone();
        let ids: Vec<u64> = {
            let mut st = lock_of(&self.state);
            let rules: Vec<String> = st.rules.keys().cloned().collect();
            rules
                .iter()
                .flat_map(|id| self.settle_downs(&mut st, (&cfg, &gens), id, &claimed))
                .collect()
        };
        if !ids.is_empty() {
            self.send_staged(&ids);
        }
    }

    /// Gives up the notes in `st` past [`OUTBOX_TTL`], in the change that
    /// stages a new one: their receipts settle as `expired` at once, so a
    /// note ID is never handed out twice and a new note never goes with an
    /// old one.
    fn expire(&self, st: &mut State, now: u64) {
        let (expired, kept): (Vec<PendingNote>, Vec<PendingNote>) = std::mem::take(&mut st.pending)
            .into_iter()
            .partition(|p| now >= p.time.saturating_add(OUTBOX_TTL));
        st.pending = kept;
        for p in expired {
            warn!(&p.rule, "通知「{}」超过 24 小时未送达，已放弃", p.title);
            let gone: Vec<Delivery> = p
                .channels
                .iter()
                .map(|c| dropped(c, "expired", "超过 24 小时未送达，已放弃"))
                .collect();
            if let Some(rs) = st.rules.get_mut(&p.rule) {
                take_receipts(rs, &receipt_of(&p), &gone, &st.pending);
            }
            self.unsent(&p.kind, "已放弃", gone);
        }
    }

    /// Shows a note settled without being sent as the last notification.
    fn unsent(&self, kind: &str, message: &str, channels: Vec<Delivery>) {
        *lock_of(&self.notice) = Some(NoticeStatus {
            time: time::now(),
            ok: false,
            message: message.to_owned(),
            kind: kind.to_owned(),
            channels,
        });
    }

    /// Puts a note in the outbox of `st`, after giving up the expired ones
    /// in the same change (see [`Self::expire`]). It goes out once `st` is
    /// saved (see [`Self::send_staged`]). The outbox holds at most
    /// [`OUTBOX_MAX`] notes and [`OUTBOX_BYTES`] of text, a notify step's
    /// notes aside. Returns the note ID; `None` when there is no channel or
    /// the outbox is full (recorded as failed on its event).
    fn stage(&self, st: &mut State, cx: (&Config, &Gens), to: (&str, &[String]), note: Outgoing) -> Option<u64> {
        let ((cfg, gens), (rule, channels)) = (cx, to);
        if channels.is_empty() {
            return None;
        }
        let now = time::now();
        self.expire(st, now);
        let Outgoing {
            kind,
            msg,
            event_seq,
            incident,
            step,
            inline,
            hold,
            wait,
        } = note;
        let policy = cfg
            .rule(rule)
            .and_then(|r| r.steps.iter().find(|s| inline && s.id == step))
            .map(|s| StepPolicy {
                retries: s.retries.min(5),
                timeout: s.timeout.clamp(1, 300),
                total: s.channels(cfg).len(),
                attempts: 0,
            });
        let pending = PendingNote {
            id: 0,
            policy,
            rule: rule.to_owned(),
            kind: kind.to_owned(),
            title: msg.title,
            body: msg.body,
            data: msg.data,
            addr: String::new(),
            vars: msg
                .vars
                .iter()
                .filter(|(k, _)| NOTE_VARS.contains(k))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            channels: channels.to_vec(),
            targets: identities(cfg, gens, channels),
            time: now,
            event_seq,
            incident,
            step,
            inline,
            hold,
            wait,
        };
        let queued: Vec<&PendingNote> = st.pending.iter().filter(|p| !p.inline).collect();
        let bytes: usize = queued.iter().map(|p| p.size()).sum();
        if !inline && (queued.len() >= OUTBOX_MAX || bytes + pending.size() > OUTBOX_BYTES) {
            warn!(rule, "待发通知过多，通知「{}」未排队", pending.title);
            let gone: Vec<Delivery> = channels
                .iter()
                .map(|c| dropped(c, "outbox_full", "待发通知过多，未排队"))
                .collect();
            if let Some(rs) = st.rules.get_mut(rule) {
                take_receipts(rs, &receipt_of(&pending), &gone, &st.pending);
            }
            self.unsent(kind, "待发通知过多，未排队", gone);
            return None;
        }
        let id = st.next_note_id();
        st.pending.push(PendingNote { id, ..pending });
        Some(id)
    }

    /// Saves the state and sends the notes staged in it; when the save
    /// fails, they wait until one succeeds (see [`PersistStatus::held`]).
    fn send_staged(&self, ids: &[u64]) {
        if self.save_state() {
            if !ids.is_empty() {
                self.replay(Some(ids), false);
            }
        } else {
            warn!("daemon", "状态无法保存，{} 条通知暂不发送", ids.len());
            let mut held = lock_of(&self.held);
            held.extend_from_slice(ids);
            lock_of(&self.persist).held = held.len();
        }
    }

    /// Queues a system notification and keeps it in the state until every
    /// channel has it or gave up; it goes out once saved (see
    /// [`Self::stage`], [`Self::send_staged`]).
    /// Returns the note ID (0 when there is no channel).
    ///
    /// # Errors
    /// `outbox_full`: the note was refused, and recorded as failed.
    fn send_note(&self, cfg: &Config, rule: &str, channels: &[String], note: Outgoing) -> Result<u64, &'static str> {
        if channels.is_empty() {
            return Ok(0);
        }
        let gens = self.gens();
        let id = {
            let mut st = lock_of(&self.state);
            self.stage(&mut st, (cfg, &gens), (rule, channels), note)
        };
        let id = id.ok_or("outbox_full")?;
        self.send_staged(&[id]);
        Ok(id)
    }

    /// Sends the saved notes (all, or the ones in `only`) that may go now:
    /// see [`Self::note_of`]. `boot`: the daemon just started, so no run
    /// is sending its notify steps and none holds its notes.
    fn replay(&self, only: Option<&[u64]>, boot: bool) {
        let (cfg, gens) = self.config_with_gens();
        let now = time::now();
        let notes: Vec<PendingNote> = {
            let mut st = lock_of(&self.state);
            let mut out = Vec::new();
            for p in st
                .pending
                .iter_mut()
                .filter(|p| only.is_none_or(|ids| ids.contains(&p.id)))
            {
                if boot {
                    // The run that sent or held it is gone.
                    p.inline = false;
                    p.hold = 0;
                } else if p.inline || p.hold > 0 {
                    continue;
                }
                out.push(p.clone());
            }
            out
        };
        for p in notes {
            let note = self.note_of(&cfg, &gens, p, now);
            self.dispatch_note(note);
        }
    }

    /// A saved note, ready to go out: only while its rule is enabled, its
    /// incident is still the rule's and it is younger than [`OUTBOX_TTL`];
    /// only to channels whose target is the one it was made for (see
    /// [`config::Gens`]) and that are not being sent to already. A
    /// recovery goes to a channel whose failure receipt is still out only
    /// once that channel accepted the failure. Its template variables are
    /// the safe ones it kept.
    fn note_of(&self, cfg: &Config, gens: &Gens, p: PendingNote, now: u64) -> Note {
        let (whole, failure): (Option<(&'static str, &str)>, Option<Incident>) = {
            let st = lock_of(&self.state);
            let rs = st.rules.get(&p.rule);
            let whole = if !cfg.rule(&p.rule).is_some_and(|r| r.enabled) {
                Some(("gone", "规则已删除或停用"))
            } else if now >= p.time.saturating_add(OUTBOX_TTL) {
                Some(("expired", "超过 24 小时未送达，已放弃"))
            } else if !incident_holds(&p, rs) {
                Some(("stale", "所属的故障或中断已经过去"))
            } else {
                None
            };
            (whole, rs.and_then(|r| failure_for(r, p.incident)).cloned())
        };
        let mut sending = lock_of(&self.sending);
        let mut channels = Vec::new();
        let mut gone = Vec::new();
        let mut held = Vec::new();
        for c in &p.channels {
            if sending.contains(&(p.id, c.clone())) {
                continue;
            }
            let ch = cfg.channel(c);
            let why = whole.or_else(|| channel_verdict((gens, ch.is_some()), &p, c, failure.as_ref()));
            match (why, ch) {
                (None, Some(ch)) => {
                    sending.insert((p.id, c.clone()));
                    channels.push(ch.clone());
                }
                (Some(("", _)), _) => held.push(c.clone()),
                (Some((code, error)), _) => gone.push(dropped(c, code, error)),
                (None, None) => {}
            }
        }
        drop(sending);
        let vars = saved_vars(&p);
        Note {
            id: p.id,
            targets: p.targets,
            policy: p.policy,
            rule: p.rule,
            kind: p.kind,
            channels,
            msg: Message {
                title: p.title,
                body: p.body,
                data: p.data,
                vars,
                carried: crate::actions::Carried::default(),
            },
            secrets: config::secret_values(cfg),
            event_seq: p.event_seq,
            incident: p.incident,
            step: p.step,
            dropped: gone,
        }
    }

    /// Hands a note to the outbox; a note left with no channel to send to
    /// records its dropped channels at once.
    fn dispatch_note(&self, note: Note) {
        if note.channels.is_empty() {
            if !note.dropped.is_empty() {
                self.note_done(&note, Vec::new());
            }
            return;
        }
        if let Some(tx) = lock_of(&self.outbox).as_ref() {
            let _ = tx.send(note);
        }
    }

    /// Recheck the queued identity against the current snapshot, without
    /// keeping a lock over a wait or an external request.
    fn invalid_delivery(&self, note: &Note, ch: &Channel) -> Option<(&'static str, &'static str)> {
        if self.stopping() {
            return Some(("interrupted", "守护进程正在停止"));
        }
        let _guard = lock_of(&self.changing);
        let (cfg, gens) = self.config_with_gens();
        let state = lock_of(&self.state);
        let Some(p) = state
            .pending
            .iter()
            .find(|p| p.id == note.id && p.channels.contains(&ch.id))
        else {
            return Some(("stale", "这条通知已经处理过"));
        };
        let rs = state.rules.get(&p.rule);
        if !cfg.rule(&p.rule).is_some_and(|r| r.enabled) {
            return Some(("gone", "规则已删除或停用"));
        }
        if !incident_holds(p, rs) {
            return Some(("stale", "所属的故障或中断已经过去"));
        }
        if time::now() >= p.time.saturating_add(OUTBOX_TTL) {
            return Some(("expired", "超过 24 小时未送达，已放弃"));
        }
        if let Some(why) = channel_verdict(
            (&gens, cfg.channel(&ch.id).is_some()),
            p,
            &ch.id,
            rs.and_then(|r| failure_for(r, p.incident)),
        ) {
            return Some(why);
        }
        if note.targets.get(&ch.id) != Some(&gens.channel(&ch.id)) {
            return Some(("retargeted", "接收地址变了"));
        }
        None
    }

    fn deliver(&self, http: &Http, ch: &Channel, note: &Note) -> Sent {
        let (mut attempts, waits, timeout) = match note.policy {
            Some(p) => (
                p.attempts,
                &crate::actions::BACKOFF[..usize::try_from(p.retries.min(5)).unwrap_or_default()],
                Duration::from_secs(u64::from(p.timeout.clamp(1, 300))),
            ),
            None if note.kind == "step" => (0, &[][..], NOTE_TIMEOUT),
            None => (0, &NOTE_RETRY[..], NOTE_TIMEOUT),
        };
        let check = |attempts| {
            self.invalid_delivery(note, ch).map(|(code, why)| Sent {
                result: Err(why.into()),
                attempts,
                code,
            })
        };
        if let Some(end) = check(attempts) {
            return end;
        }
        if crate::actions::channel_needs_clock(&ch.kind) {
            let deadline = Instant::now() + Duration::from_secs(600);
            while !self.clock_ready() {
                if let Some(end) = check(attempts) {
                    return end;
                }
                if Instant::now() >= deadline {
                    return Sent {
                        result: Err("系统时间尚未同步".into()),
                        attempts,
                        code: "clock",
                    };
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        loop {
            if let Some(end) = check(attempts) {
                return end;
            }
            if attempts > u32::try_from(waits.len()).unwrap_or_default() {
                return Sent {
                    result: Err("重试次数已用完".into()),
                    attempts,
                    code: "send_failed",
                };
            }
            attempts += 1;
            let result = crate::actions::send(http, &ch.kind, &note.msg, timeout);
            if result.is_ok() {
                return Sent {
                    result,
                    attempts,
                    code: "",
                };
            }
            let Some(wait) = waits.get(usize::try_from(attempts - 1).unwrap_or(usize::MAX)) else {
                return Sent {
                    result,
                    attempts,
                    code: "send_failed",
                };
            };
            let until = Instant::now() + Duration::from_secs(*wait);
            while Instant::now() < until {
                if let Some(end) = check(attempts) {
                    return end;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    /// The outbox thread: sends each note to its channels on at most
    /// [`NOTE_THREADS`] threads (channels without HTTPS first, so none waits
    /// behind a wait for the clock), then records every outcome.
    fn outbox(&self, rx: &Receiver<Note>) {
        let http = Http::new();
        while let Ok(mut note) = rx.recv() {
            if self.stopping() {
                // Still pending: the next start sends it.
                continue;
            }
            note.channels
                .sort_by_key(|c| crate::actions::channel_needs_clock(&c.kind));
            let job = |i: usize| self.deliver(&http, &note.channels[i], &note);
            let lost = |_: usize, e: String| Sent {
                result: Err(format!("没能开始发送：{e}")),
                attempts: 0,
                code: "spawn_failed",
            };
            let results = crate::actions::fan_out(note.channels.len(), NOTE_THREADS, &job, &lost);
            self.note_done(&note, results);
        }
    }

    /// Records the outcome of a note: per channel, on the event it reports
    /// to and on its incident (see [`take_receipts`]). A channel leaves the
    /// note once it has a result; channels a stop cut short stay pending.
    /// Then settles the rule's outages, lets a recovery that waited for
    /// these failure receipts go on, and saves.
    fn note_done(&self, note: &Note, results: Vec<Sent>) {
        let interrupted = results.iter().find(|s| s.code == "interrupted").map(|s| s.attempts);
        let mut deliveries = deliveries_of(note, results);
        let (cfg, gens) = self.config_with_gens();
        let claimed = lock_of(&self.claimed).clone();
        let (staged, waiting) = {
            let mut state = lock_of(&self.state);
            let st = &mut *state;
            if let Some(p) = st.pending.iter_mut().find(|p| p.id == note.id) {
                deliveries.retain(|d| p.channels.contains(&d.id) && p.targets.get(&d.id) == note.targets.get(&d.id));
                if let (Some(attempts), Some(policy)) = (interrupted, p.policy.as_mut()) {
                    policy.attempts = attempts;
                }
                let handled: Vec<_> = deliveries.iter().map(|d| &d.id).collect();
                p.channels.retain(|c| !handled.contains(&c));
                p.wait.retain(|c| !handled.contains(&c));
            } else {
                deliveries.clear();
            }
            st.pending.retain(|p| p.id != note.id || !p.channels.is_empty());
            if let Some(rs) = st.rules.get_mut(&note.rule) {
                if let Some(attempts) = interrupted
                    && let Some(ch) = note.channels.first()
                    && note.kind == "step"
                    && let Some(e) = rs.events.iter_mut().find(|e| e.seq == note.event_seq)
                    && let Some(r) = e.steps.iter_mut().find(|r| r.id == note.step)
                {
                    r.reason = "interrupted".into();
                    r.status = "pending".into();
                    r.attempts += attempts.saturating_sub(note.policy.map_or(0, |p| p.attempts));
                    r.params.entry("attempts").or_insert_with(|| serde_json::json!({}))[&ch.id] = attempts.into();
                    e.rev += 1;
                    rs.history_rev += 1;
                }
                if !deliveries.is_empty() {
                    take_receipts(rs, note, &deliveries, &st.pending);
                }
            }
            let staged = self.settle_downs(st, (&cfg, &gens), &note.rule, &claimed);
            // A recovery that waited for these failure receipts.
            let waiting: Vec<u64> = st
                .pending
                .iter()
                .filter(|p| note.kind == "failure" && p.rule == note.rule && !p.wait.is_empty())
                .map(|p| p.id)
                .collect();
            (staged, waiting)
        };
        {
            let mut sending = lock_of(&self.sending);
            for ch in &note.channels {
                sending.remove(&(note.id, ch.id.clone()));
            }
        }
        let saved = self.save_state();
        if saved {
            self.replay(Some(&[staged.as_slice(), waiting.as_slice()].concat()), false);
        } else if !staged.is_empty() || !waiting.is_empty() {
            let mut held = lock_of(&self.held);
            held.extend(staged.iter().chain(&waiting));
            lock_of(&self.persist).held = held.len();
        }
        if !deliveries.is_empty() {
            *lock_of(&self.notice) = Some(notice_status(&note.kind, deliveries, saved));
        }
        self.write_status();
    }

    fn start_outbox(self: &Arc<Self>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let me = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("outbox".into())
            .spawn(move || me.outbox(&rx))
            .map_err(|e| format!("通知线程：{e}"))?;
        *lock_of(&self.outbox) = Some(tx);
        *lock_of(&self.outbox_thread) = Some(handle);
        self.replay(None, true);
        self.settle_all();
        Ok(())
    }

    fn clock_ready(&self) -> bool {
        self.clock.load(Ordering::Relaxed) || router::ntp_ready(self.runner.as_ref())
    }

    /// Records an accepted mapping; returns work when actions must run, and
    /// what was decided.
    fn note_mapping(&self, id: &str, addr: SocketAddrV4, now: u64, busy: bool) -> (Option<Work>, String) {
        let mut st = lock_of(&self.state);
        let rs = st.rule_mut(id);
        if rs.mapped == Some(addr) {
            if busy {
                return (None, "busy".into());
            }
            if rs.unfinished(addr) {
                let old = rs.history.get(1).map(|m| m.addr);
                info!(id, "公网映射 {addr} 的流程还没有完成，重新执行");
                let kind = if old.is_some() { "changed" } else { "mapped" };
                return (Some(Work::new(kind, addr, old)), format!("queued:{kind}"));
            }
            if rs
                .pending_fixed
                .as_ref()
                .is_some_and(|p| p.mapping_gen == rs.mapping_gen && p.addr == Some(addr))
            {
                // The upkeep checks the fixed DNAT; a retry would run the
                // steps that succeeded again.
                return (None, "pending:fixed".into());
            }
            return if retry_due(rs, addr, now) {
                (Some(Work::new("retry", addr, None)), "queued:retry".into())
            } else {
                (None, "same".into())
            };
        }
        let old = rs.record_mapping(addr, now);
        match old {
            Some(o) => info!(id, "公网映射变化：{o} → {addr}"),
            None => info!(id, "公网映射：{addr}"),
        }
        drop(st);
        self.save_state();
        let kind = if old.is_some() { "changed" } else { "mapped" };
        (Some(Work::new(kind, addr, old)), format!("queued:{kind}"))
    }

    /// Queues work for a rule's worker; false when there is none.
    fn enqueue(&self, id: &str, w: Work) -> bool {
        lock_of(&self.workers).get(id).is_some_and(|wk| wk.tx.send(w).is_ok())
    }

    /// A rule's worker: one run at a time, in order. Runs of the same
    /// identity (session, mapping generation, revision) fold into one; runs
    /// of another identity never do, and a step test is never folded.
    fn worker(self: &Arc<Self>, id: &str, rx: &Receiver<Work>) {
        let mut queue: VecDeque<Work> = VecDeque::new();
        loop {
            if queue.is_empty() {
                match rx.recv() {
                    Ok(w) => queue.push_back(w),
                    Err(_) => return,
                }
            }
            while let Ok(next) = rx.try_recv() {
                queue.push_back(next);
            }
            let Some(w) = take_next(&mut queue) else {
                continue;
            };
            if self.stopping() {
                return;
            }
            if w.test.is_some() {
                self.run_test(id, &w);
                continue;
            }
            if !self.is_healthy(id, &w) {
                // Queued for a mapping, session or setting that is gone.
                info!(id, "{} 已过时，不执行", w.kind);
                self.set_trigger(id, "stale");
                if w.kind == "check" {
                    self.reschedule(w.apps.iter().map(|j| j.app.as_str()));
                }
                self.carry(id, w, &mut queue);
                continue;
            }
            if w.kind == "check" {
                self.reconcile_rule(id, &w);
            } else {
                self.run_event(id, &w);
            }
        }
    }

    /// What a dropped run still owed goes to the next run in the queue: the
    /// outage it carried and, when that run starts from the dropped one's
    /// address, the older address. Without one, the `up` goes out alone.
    fn carry(&self, id: &str, w: Work, queue: &mut VecDeque<Work>) {
        let next = queue
            .iter_mut()
            .find(|n| n.test.is_none() && !matches!(n.kind, "check" | "repair"));
        match next {
            Some(next) => {
                if matches!(w.kind, "mapped" | "changed") && next.old == Some(w.addr) {
                    next.old = w.old;
                    if w.kind == "mapped" && next.kind == "changed" {
                        next.kind = "mapped";
                    }
                }
                next.down_for = next.down_for.max(w.down_for);
                for c in w.down_to {
                    if !next.down_to.contains(&c) {
                        next.down_to.push(c);
                    }
                }
                next.downs.extend(w.downs);
            }
            None => self.close_downs(id, &w.downs, &[]),
        }
    }

    /// Marks a rule busy; returns the token that clears it.
    fn set_busy(&self, id: &str) -> u64 {
        let token = self.busy_seq.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(l) = lock_of(&self.live).get_mut(id) {
            l.busy = true;
            l.busy_token = token;
        }
        self.write_status();
        token
    }

    /// Clears the busy mark set with `token`; a newer mark stays.
    fn clear_busy(&self, id: &str, token: u64) {
        if let Some(l) = lock_of(&self.live).get_mut(id).filter(|l| l.busy_token == token) {
            l.busy = false;
        }
        self.write_status();
    }

    /// Runs the step test of `w` and answers it.
    fn run_test(self: &Arc<Self>, id: &str, w: &Work) {
        let Some(job) = &w.test else {
            return;
        };
        if job.cancelled.load(Ordering::Acquire) {
            return;
        }
        let _ = job.reply.send(self.test_once(id, w, job));
    }

    /// One step test on the rule's worker, for the mapping it was queued
    /// for (see [`pipeline::test_step`]).
    fn test_once(self: &Arc<Self>, id: &str, w: &Work, job: &TestJob) -> Result<StepResult, Refused> {
        // Read before the check: a config read now and still loaded after
        // is the one the caller confirmed (see `set_config`).
        let cfg = self.config();
        if !self.holds(&job.sha) {
            return Err(Refused {
                code: "config_conflict",
                message: CONFLICT.into(),
            });
        }
        if !self.is_healthy(id, w) {
            return Err(Refused {
                code: "no_mapping",
                message: "没有当前有效的公网映射，不执行测试".into(),
            });
        }
        let step = job.step.as_str();
        let rule = cfg.rule(id).ok_or_else(|| Refused {
            code: "no_rule",
            message: "规则不存在".into(),
        })?;
        let s = rule.steps.iter().find(|s| s.id == step).ok_or_else(|| Refused {
            code: "no_step",
            message: "步骤不存在".into(),
        })?;
        let st = lock_of(&self.state).clone();
        let exec = Exec {
            http: &self.http,
            runner: self.runner.as_ref(),
            paths: &self.paths,
            cfg: &cfg,
            secrets: config::secret_values(&cfg),
            paused: st.paused(),
        };
        let token = self.set_busy(id);
        let clock = || self.clock_ready();
        let stop = || self.stopping();
        let current = || self.is_healthy(id, w);
        let gate = Gate {
            stop: &stop,
            clock: &clock,
            current: &current,
        };
        let live = pipeline::Live {
            rs: st.rules.get(id),
            current: Some(w.addr),
            busy: false,
            target: target_of(&cfg, rule, st.rules.get(id), &self.gens()),
        };
        let out = pipeline::test_step(&exec, rule, s, live, &gate);
        self.clear_busy(id, token);
        out
    }

    /// The event for a run, and its headline.
    fn event_for(&self, rule: &Rule, w: &Work) -> (Event, &'static str) {
        let st = lock_of(&self.state);
        let rs = st.rules.get(&rule.id);
        // A retry reruns the event that failed first for this mapping.
        let first = rs
            .filter(|_| matches!(w.kind, "retry" | "repair"))
            .and_then(|s| s.events.iter().take_while(|e| e.addr == Some(w.addr) && !e.ok).last());
        let headline = if notice::failure_notified(rs) {
            notice::RECOVERED
        } else {
            notice::headline(first.map_or(w.kind, |e| &e.kind))
        };
        let host = rule.dnat.host.parse::<Ipv4Addr>().ok();
        let target = match rule.dnat.mode {
            DnatMode::None => None,
            DnatMode::Fixed => host.map(|h| SocketAddrV4::new(h, rule.dnat.port)),
            DnatMode::Follow => host.map(|h| SocketAddrV4::new(h, w.addr.port())),
        };
        let ev = Event {
            rule: rule.id.clone(),
            name: rule.display_name().to_owned(),
            proto: rule.proto,
            local_port: rule.local_port,
            kind: w.kind.to_owned(),
            addr: w.addr,
            old: first.map_or(w.old, |e| e.old),
            target,
            time: time::now(),
        };
        (ev, headline)
    }

    /// The channels that accepted the rule's open failure notification and
    /// still point where they did: their notify steps read the recovery.
    fn took_failure(&self, cfg: &Config, gens: &Gens, id: &str) -> Vec<String> {
        let st = lock_of(&self.state);
        st.rules
            .get(id)
            .and_then(|rs| rs.failure.as_ref())
            .filter(|f| f.recovered.is_none())
            .map(|f| still(cfg, gens, id, f, "delivered"))
            .unwrap_or_default()
    }

    /// The `up` an unrecorded run of `w` was to carry goes on its own to
    /// the channels the run did not tell.
    fn unrecorded_up(&self, id: &str, w: &Work, delivered: &[Reached]) {
        let told: Vec<String> = delivered
            .iter()
            .filter(|r| r.carried_down_for)
            .map(|r| r.channel.clone())
            .collect();
        self.close_downs(id, &w.downs, &told);
    }

    fn run_snapshot(&self, id: &str, w: &Work) -> Option<(Arc<Config>, Arc<Gens>)> {
        let _guard = lock_of(&self.changing);
        if !self.is_healthy(id, w) {
            return None;
        }
        // No irreversible work while the mapping is missing from disk.
        if !lock_of(&self.persist).ok && !self.save_state() {
            warn!(id, "状态无法保存，暂不执行 {}", w.kind);
            self.set_trigger(id, "blocked:persist");
            return None;
        }
        Some((self.config(), self.gens()))
    }

    fn run_event(self: &Arc<Self>, id: &str, w: &Work) {
        let Some((cfg, gens)) = self.run_snapshot(id, w) else {
            return;
        };
        let Some(rule) = cfg.rule(id).filter(|r| r.enabled) else {
            return;
        };
        let token = self.set_busy(id);
        let (ev, headline) = self.event_for(rule, w);
        let took_failure = self.took_failure(&cfg, &gens, id);
        let exec = Exec {
            http: &self.http,
            runner: self.runner.as_ref(),
            paths: &self.paths,
            cfg: &cfg,
            secrets: config::secret_values(&cfg),
            paused: lock_of(&self.state).paused(),
        };
        let switch = |port: u16| self.switch(id, port, w);
        let fixed = || self.fixed_state(id, w);
        let kept = || self.applied_target(id).map(|t| t.to_string());
        let current = || self.is_healthy(id, w);
        let clock = || self.clock_ready();
        let stop = || self.stopping();
        let extra = notice::Extra {
            headline,
            down_for: w.down_for,
            per_channel: Some((&took_failure, &w.down_to)),
            ..notice::Extra::default()
        };
        // The event as far as the business stages got, saved before the
        // notify stage sends anything (see `pipeline::Hooks::persist`).
        let begun: Mutex<Option<u64>> = Mutex::new(None);
        let persist = |outcome: &crate::actions::Outcome, business: &[StepResult], intents: &[pipeline::Intent]| {
            let _guard = lock_of(&self.changing);
            if self.stopping() || !self.is_healthy(id, w) {
                return false;
            }
            let x = notice::Extra {
                outcome: Some(outcome),
                per_channel: None,
                ..extra
            };
            let record = begun_record(&ev, rule, outcome.ok, business, intents);
            match self.persist_begun(
                (&cfg, &gens, rule),
                w,
                Recorded::new(&ev, &x, record, &[], true),
                intents,
            ) {
                Some(seq) => {
                    *lock_of(&begun) = Some(seq);
                    #[cfg(test)]
                    if self.interrupt_after_commit.load(Ordering::SeqCst) {
                        self.stop.store(true, Ordering::SeqCst);
                    }
                    self.unclaim(&w.downs);
                    true
                }
                None => false,
            }
        };
        let hooks = Hooks {
            switch: &switch,
            fixed: &fixed,
            kept: &kept,
            persist: &persist,
            gate: Gate {
                stop: &stop,
                clock: &clock,
                current: &current,
            },
        };
        let done = if w.kind == "repair" {
            pipeline::repair(&exec, &hooks, rule, &ev, &extra)
        } else {
            pipeline::run(&exec, &hooks, rule, &ev, &extra)
        };
        let begun = *lock_of(&begun);
        self.end_run((&cfg, &gens, rule), w, (&ev, &extra), (begun, done));
        self.clear_busy(id, token);
    }

    /// Ends run `w` of the pipeline (`done`): finishes the event it saved
    /// before its notify stage (`begun`, its seq), or records it now, or,
    /// when it no longer counts, records nothing and lets its mapping run
    /// again.
    fn end_run(
        &self,
        cx: (&Config, &Gens, &Rule),
        w: &Work,
        (ev, extra): (&Event, &notice::Extra<'_>),
        (begun, done): (Option<u64>, pipeline::Done),
    ) {
        let id = cx.2.id.as_str();
        let _guard = lock_of(&self.changing);
        let current_cfg = self.config();
        let current_gens = self.gens();
        let auth = done.record.steps.iter().any(|r| r.class == "auth" && r.kind == "app");
        let changed = app_steps(cx.2).any(|(_, id)| {
            cx.0.app(id).map(|a| app_rev(a, cx.1)) != current_cfg.app(id).map(|a| app_rev(a, &current_gens))
        }) || (auth && {
            let sha = lock_of(&self.loaded_sha).clone();
            !sha.is_empty() && sha != disk_sha(&self.paths)
        });
        if let Some(seq) = begun {
            log_result(id, &done.record);
            self.finish_event(id, seq, &done);
        } else if done.unsaved {
            // Nothing went out and nothing is recorded: the mapping stays
            // unfinished and runs again once the state can be saved.
            warn!(id, "状态无法保存：通知没有发送，本次 {} 不记录，稍后重试", w.kind);
            self.set_trigger(id, "blocked:persist");
            self.unrecorded_up(id, w, &[]);
        } else if self.stopping() || changed || done.stale || !self.is_healthy(id, w) {
            // Unrecorded, the mapping still counts as unfinished.
            info!(
                id,
                "本次 {} 不记录结果：守护进程正在停止，或映射、会话、设置已变化", w.kind
            );
            self.unrecorded_up(id, w, &done.delivered);
        } else {
            log_result(id, &done.record);
            let x = notice::Extra {
                outcome: Some(&done.outcome),
                per_channel: None,
                ..*extra
            };
            let recorded = Recorded::new(ev, &x, done.record, &done.delivered, false);
            self.record_run(cx, w, recorded);
        }
    }

    /// Saves, in one change, the event a run began (`done`, its notes
    /// held) and the notes its notify steps will send (`intents`).
    /// Returns the event's seq; `None`: the save failed, nothing changed.
    fn persist_begun(
        &self,
        cx: (&Config, &Gens, &Rule),
        w: &Work,
        done: Recorded<'_, '_>,
        intents: &[pipeline::Intent],
    ) -> Option<u64> {
        let (cfg, gens, rule) = cx;
        self.commit(|st| {
            let (seq, _, _) = self.stage_event(st, cx, w, done);
            for i in intents {
                let mut note = Outgoing::new("step", i.msg.clone());
                note.event_seq = seq;
                note.step.clone_from(&i.step);
                note.inline = true;
                self.stage(st, (cfg, gens), (&rule.id, std::slice::from_ref(&i.channel)), note);
            }
            seq
        })
    }

    /// Records a finished run that saved nothing before (no notify step
    /// ran) and sends its notes.
    fn record_run(&self, cx: (&Config, &Gens, &Rule), w: &Work, done: Recorded<'_, '_>) {
        let (ids, newly) = {
            let mut st = lock_of(&self.state);
            let (_, ids, newly) = self.stage_event(&mut st, cx, w, done);
            (ids, newly)
        };
        self.unclaim(&w.downs);
        self.send_staged(&ids);
        if !lock_of(&self.persist).ok {
            self.set_trigger(&cx.2.id, "blocked:persist");
        }
        if !newly.is_empty() {
            self.write_status();
        }
    }

    /// Records `record` for the run `w` in `st`, with its system
    /// notifications staged (see [`notices`]): marks the mapping generation
    /// done, pauses app connections that failed authentication and closes
    /// the outages it carries. `hold`: the notes wait for the event's notify
    /// stage (see [`Self::finish_event`]). Returns the event's seq, the
    /// notes staged and the connections paused now.
    fn stage_event(
        &self,
        st: &mut State,
        cx: (&Config, &Gens, &Rule),
        w: &Work,
        done: Recorded<'_, '_>,
    ) -> (u64, Vec<u64>, Vec<String>) {
        let (cfg, gens, rule) = cx;
        let Recorded {
            ev,
            x,
            mut record,
            reached,
            hold,
        } = done;
        let Notices { planned, downs } = notices(st, cx, w, (&mut record, reached));
        let seq = st.next_seq();
        record.seq = seq;
        record.mapping_gen = w.mapping_gen;
        record.proto = rule.proto.as_str().to_owned();
        record.local_port = rule.local_port;
        rule.dnat.mode.as_str().clone_into(&mut record.dnat_mode);
        record.alerts = match rule.alerts.mode {
            config::AlertMode::Global => "default".into(),
            config::AlertMode::Off => "off".into(),
            config::AlertMode::Custom => format!("custom:{}", rule.alerts.channels.len()),
        };
        let newly = pause_failed_apps(st, rule, &record);
        // Only its fixed DNAT check failed: the upkeep checks it again and
        // sends what is left, without running the steps that succeeded.
        let pending =
            (rule.dnat.mode == DnatMode::Fixed && pipeline::only_dnat_failed(&record)).then_some(PendingFixed {
                mapping_gen: w.mapping_gen,
                targets: rule_targets(cfg, rule, gens),
                rev: saved_revs(cfg).get(&rule.id).copied().unwrap_or_default(),
                addr: Some(w.addr),
                seq,
            });
        let rs = st.rule_mut(&rule.id);
        rs.pending_fixed = pending;
        rs.completed_gen = rs.completed_gen.max(w.mapping_gen);
        rs.record_event(record);
        let mut ids = Vec::new();
        for p in planned {
            let down_for = downs.iter().filter_map(|d| d.recovered).max().unwrap_or(w.down_for);
            let msg = if p.kind == Kind::Up {
                let x = notice::Extra {
                    down_for,
                    ..notice::Extra::default()
                };
                Self::bare_message(cfg, rule, Kind::Up, st.rules.get(&rule.id).and_then(|s| s.mapped), &x)
            } else {
                notice::message(cfg, p.kind, ev, notice::vars(ev, rule, x))
            };
            let mut note = Outgoing::new(p.kind.as_str(), msg);
            note.event_seq = seq;
            note.incident = p.incident;
            note.wait = p.wait;
            note.hold = if hold { seq } else { 0 };
            if let Some(id) = self.stage(st, (cfg, gens), (&rule.id, &p.channels), note) {
                ids.push(id);
            }
        }
        (seq, ids, newly)
    }

    /// Ends an event saved before its notify stage (see
    /// [`Self::stage_event`]): records the notify steps' results, drops
    /// their notes (a note a stop cut short stays for the next start), and
    /// lets the event's system notes go, without the channels a notify step
    /// told the same.
    fn finish_event(&self, id: &str, seq: u64, done: &pipeline::Done) {
        let stopping = self.stopping();
        let mut released = Vec::new();
        {
            let mut st = lock_of(&self.state);
            let st = &mut *st;
            let has = |step: &str, c: &str| {
                done.record.steps.iter().any(|r| {
                    r.stage == "notify"
                        && r.id == step
                        && ["sent", "failed"].iter().any(|k| {
                            r.params
                                .get(*k)
                                .and_then(|v| v.as_array())
                                .is_some_and(|a| a.iter().any(|x| x == c || x.get("id").is_some_and(|i| i == c)))
                        })
                })
            };
            st.pending.retain_mut(|p| {
                if !p.inline || p.event_seq != seq {
                    return true;
                }
                let row = done.record.steps.iter().find(|r| r.id == p.step && r.stage == "notify");
                p.channels.retain(|c| !has(&p.step, c));
                if p.channels.is_empty() {
                    return false;
                }
                if let (Some(policy), Some(r)) = (p.policy.as_mut(), row) {
                    policy.attempts = r
                        .params
                        .get("attempts")
                        .and_then(|v| v.get(&p.channels[0]))
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or_default();
                }
                row.is_some_and(|r| r.reason == "interrupted" || (stopping && r.reason == "stopped"))
            });
            let rs = st.rule_mut(id);
            let mut merges: Vec<(String, Vec<String>)> = Vec::new();
            if let Some(e) = rs.events.iter_mut().find(|e| e.seq == seq) {
                e.steps.clone_from(&done.record.steps);
                e.finished = done.record.finished;
                e.rev += 1;
            }
            rs.history_rev += 1;
            for p in st.pending.iter_mut().filter(|p| p.hold == seq && p.rule == id) {
                let carried: fn(&Reached) -> bool = match p.kind.as_str() {
                    "success" => |r| r.carried_recovery_headline,
                    "up" => |r| r.carried_down_for,
                    _ => |_| false,
                };
                let merged = merged_into(&p.channels, &done.delivered, carried);
                p.channels.retain(|c| !merged.contains(c));
                p.wait.retain(|c| !merged.contains(c));
                p.hold = 0;
                if !p.channels.is_empty() {
                    released.push(p.id);
                }
                merges.push((p.kind.clone(), merged));
            }
            st.pending
                .retain(|p| p.event_seq != seq || p.inline || !p.channels.is_empty());
            if let Some(e) = st.rule_mut(id).events.iter_mut().find(|e| e.seq == seq) {
                for (kind, merged) in merges {
                    merge_delivery(e, &kind, &merged);
                }
            }
        }
        self.send_staged(&released);
    }
    /// Records a finished check if it is still current: for the
    /// connection as it was queued (settings and generation), the newest
    /// request for it, and the mapping it was queued for. An
    /// authentication failure (`auth`) pauses the connection in the same
    /// step. All under the `app_live` lock, which a change of the
    /// connection takes first to move its request generation on (see
    /// [`Self::forget_changed`]): nothing can change the connection
    /// between this last look and the record. `None`: stale, nothing
    /// recorded or paused; else whether the port drifted and whether this
    /// check paused the connection.
    fn commit_check(&self, (id, w): (&str, &Work), job: &AppJob, c: Check, auth: Option<&str>) -> Option<(bool, bool)> {
        let _guard = lock_of(&self.changing);
        let mut live = lock_of(&self.app_live);
        let l = live.get_mut(&job.app).filter(|l| l.req_gen == job.req_gen)?;
        let (cfg, gens) = (self.config(), self.gens());
        let conn = cfg.app(&job.app).filter(|a| app_rev(a, &gens) == job.rev)?;
        if !self.is_healthy(id, w) {
            return None;
        }
        let paused = auth.is_some_and(|e| pause_in(&mut lock_of(&self.state), &job.app, e));
        Some((record_check(l, id, &conn.name, c), paused))
    }

    /// Reconciles the due app connections of one rule against the public
    /// port; on a mismatch runs the whole pipeline as a `drift` event. An
    /// authentication failure pauses the connection at once and alerts.
    /// A result counts only while its check is current (see
    /// [`Self::job_current`]).
    fn reconcile_rule(self: &Arc<Self>, id: &str, w: &Work) {
        let cfg = self.config();
        let Some(rule) = cfg.rule(id).filter(|r| r.enabled) else {
            return;
        };
        let gens = self.gens();
        let paused = lock_of(&self.state).paused();
        let secrets = config::secret_values(&cfg);
        let want = w.addr.port();
        let mut drift = false;
        let mut stale: Vec<&str> = Vec::new();
        for (timeout, app) in app_steps(rule) {
            let Some(job) = w.apps.iter().find(|j| j.app == app) else {
                continue;
            };
            let Some(conn) = cfg.app(app).filter(|_| !paused.iter().any(|p| p == app)) else {
                continue;
            };
            if app_rev(conn, &gens) != job.rev {
                stale.push(app);
                continue;
            }
            let host = rule
                .dnat
                .host
                .parse::<Ipv4Addr>()
                .ok()
                .filter(|_| conn.kind.listens() && rule.dnat.mode == DnatMode::Follow);
            let tcp = host.map(|h| {
                std::net::TcpStream::connect_timeout(&SocketAddrV4::new(h, want).into(), Duration::from_secs(3)).is_ok()
            });
            let (read, source) = if tcp == Some(true) {
                (Ok(want), "tcp")
            } else {
                (
                    crate::apps::read(&self.http, conn, Duration::from_secs(u64::from(timeout.clamp(1, 300)))),
                    "api",
                )
            };
            let auth = match &read {
                Err(f) if f.class == Class::Auth => Some(config::scrub(&f.message, &secrets)),
                _ => None,
            };
            let check = Check {
                read: read.map_err(|f| config::scrub(&f.message, &secrets)),
                source,
                tcp,
                want,
            };
            // A stale check records nothing, pauses nothing, alerts no one.
            let Some((drifted, newly)) = self.commit_check((id, w), job, check, auth.as_deref()) else {
                stale.push(app);
                continue;
            };
            drift |= drifted;
            if let Some(e) = auth.filter(|_| newly) {
                self.save_state();
                warn!(id, "对账：连接 {} 认证失败，已暂停：{e}", conn.name);
                self.alert_auth(&cfg, rule, &conn.name, &e);
            }
        }
        if !stale.is_empty() {
            info!(id, "对账期间连接、映射或设置已变化，这次结果不记录");
            self.reschedule(stale);
        }
        if drift && self.is_healthy(id, w) {
            self.run_event(
                id,
                &Work {
                    kind: "drift",
                    apps: Vec::new(),
                    ..w.clone()
                },
            );
        } else {
            self.write_status();
        }
    }

    /// One failure notification for a connection paused by reconciliation.
    fn alert_auth(&self, cfg: &Config, rule: &Rule, name: &str, error: &str) {
        if !notice::active(cfg, rule) || !Kind::Failure.enabled(cfg) {
            return;
        }
        let addr = lock_of(&self.state).rules.get(&rule.id).and_then(|s| s.mapped);
        let ev = notice::bare_event(rule, "check", addr);
        let why = format!("「{name}」登录失败，已暂停同步：{error}");
        let x = notice::Extra {
            headline: "应用登录失败",
            error: &why,
            ..notice::Extra::default()
        };
        let vars = notice::vars(&ev, rule, &x);
        let msg = notice::message(cfg, Kind::Failure, &ev, vars);
        let channels = except(rule.alert_channels(cfg), &[]);
        let _ = self.send_note(cfg, &rule.id, &channels, Outgoing::new("auth", msg));
    }

    /// Makes checks of these connections due again at the next upkeep pass.
    fn reschedule<'a>(&self, apps: impl IntoIterator<Item = &'a str>) {
        let mut live = lock_of(&self.app_live);
        for app in apps {
            if let Some(l) = live.get_mut(app) {
                l.next_due = time::now();
            }
        }
    }

    /// Queues reconciliation for rules whose app connections are due. Only
    /// a finished check moves `checked`; `next_due` moves when one is
    /// queued, and each queued check gets a new request generation.
    fn schedule_checks(&self, cfg: &Config) {
        let now = time::now();
        let gens = self.gens();
        let paused = lock_of(&self.state).paused();
        for rule in cfg.rules.iter().filter(|r| r.enabled) {
            let Some(w) = self.current_work(&rule.id, "check") else {
                continue;
            };
            // A failed event for this mapping is the retry's job.
            let done_ok = lock_of(&self.state)
                .rules
                .get(&rule.id)
                .and_then(|rs| rs.events.first())
                .is_some_and(|e| e.ok && e.addr == Some(w.addr));
            let busy = lock_of(&self.live).get(&rule.id).is_some_and(|l| l.busy);
            if !done_ok || busy {
                continue;
            }
            let mut due: Vec<AppJob> = Vec::new();
            {
                let mut live = lock_of(&self.app_live);
                for (_, app) in app_steps(rule) {
                    let Some(conn) = cfg.app(app) else {
                        continue;
                    };
                    let interval = u64::from(conn.kind.interval());
                    let l = live.entry(app.to_owned()).or_default();
                    if interval == 0 || paused.iter().any(|p| p == app) {
                        l.next_due = 0;
                        continue;
                    }
                    // The first check waits one interval after start.
                    if l.next_due == 0 {
                        l.next_due = now.saturating_add(interval);
                    }
                    if now >= l.next_due {
                        l.next_due = now.saturating_add(interval);
                        l.req_gen = self.busy_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        due.push(AppJob {
                            app: app.to_owned(),
                            rev: app_rev(conn, &gens),
                            req_gen: l.req_gen,
                        });
                    }
                }
            }
            if !due.is_empty() {
                self.enqueue(&rule.id, Work { apps: due, ..w });
            }
        }
    }

    /// Opens an incident for each outage longer than `down_after` and
    /// sends its `down` to the rule's alert channels; sends it again, a
    /// bounded number of times, when every channel refused it.
    fn check_down(&self, cfg: &Config) {
        let now = time::now();
        let gens = self.gens();
        let after = u64::from(cfg.notify.down_after);
        let failing: Vec<(String, u64, String)> = lock_of(&self.live)
            .iter()
            .filter(|(_, l)| l.down_since > 0 && now.saturating_sub(l.down_since) >= after)
            .map(|(id, l)| (id.clone(), l.down_since, l.error.clone()))
            .collect();
        let mut ids = Vec::new();
        {
            let mut st = lock_of(&self.state);
            let mut sends: Vec<(DownSend, String)> = Vec::new();
            for (id, since, error) in failing {
                let Some(rule) = cfg.rule(&id).filter(|r| notice::active(cfg, r)) else {
                    continue;
                };
                let open = st.rules.get(&id).is_some_and(|r| r.down.is_some());
                if open || !Kind::Down.enabled(cfg) {
                    continue;
                }
                st.incident_seq += 1;
                let incident = st.incident_seq;
                let to = except(rule.alert_channels(cfg), &[]);
                st.rule_mut(&id).down = Some(Incident {
                    id: incident,
                    since,
                    channels: to.iter().map(|c| (c.clone(), "pending".to_owned())).collect(),
                    targets: identities(cfg, &gens, &to),
                    attempts: 1,
                    ..Incident::default()
                });
                sends.push(((id, incident, to, since), error));
            }
            sends.extend(
                retry_downs(&mut st, cfg, &gens, now)
                    .into_iter()
                    .map(|d| (d, String::new())),
            );
            if sends.is_empty() {
                return;
            }
            for ((id, incident, to, since), error) in sends {
                // The outage and its `down` are saved together.
                let staged = cfg.rule(&id).and_then(|rule| {
                    let x = notice::Extra {
                        down_for: now.saturating_sub(since),
                        error: &error,
                        ..notice::Extra::default()
                    };
                    let addr = st.rules.get(&id).and_then(|s| s.mapped);
                    let msg = Self::bare_message(cfg, rule, Kind::Down, addr, &x);
                    let mut note = Outgoing::new("down", msg);
                    note.incident = incident;
                    self.stage(&mut st, (cfg, &gens), (&id, &to), note)
                });
                match staged {
                    Some(n) => ids.push(n),
                    None => {
                        // Nothing goes out: an outage nobody hears of needs
                        // no `up`.
                        if let Some(rs) = st.rules.get_mut(&id)
                            && rs.down.as_ref().is_some_and(|d| d.id == incident && d.attempts <= 1)
                        {
                            rs.down = None;
                        } else if let Some(inc) = st.rules.get_mut(&id).and_then(|r| r.down.as_mut()) {
                            for c in &to {
                                inc.channels.insert(c.clone(), "failed".into());
                            }
                        }
                    }
                }
            }
        }
        self.send_staged(&ids);
    }
}

/// A change to the state that a firewall write carries (see
/// [`Shared::fw_commit`]).
type StateChange<'a> = &'a dyn Fn(&Config, &mut State);

/// Is the work a firewall write is for still current? Asked with the live
/// rules and the state locked (see [`Shared::fw_commit`]).
type Still<'a> = &'a dyn Fn(&Config, &BTreeMap<String, LiveRule>, &State) -> bool;

/// A run's result to record (see [`Shared::stage_event`]): the event and
/// what its messages add, the record, the channels its notify steps
/// reached, and whether its notes wait for the event's notify stage
/// (`hold`).
struct Recorded<'a, 'x> {
    ev: &'a Event,
    x: &'a notice::Extra<'x>,
    record: EventRecord,
    reached: &'a [Reached],
    hold: bool,
}

impl<'a, 'x> Recorded<'a, 'x> {
    const fn new(
        ev: &'a Event,
        x: &'a notice::Extra<'x>,
        record: EventRecord,
        reached: &'a [Reached],
        hold: bool,
    ) -> Self {
        Self {
            ev,
            x,
            record,
            reached,
            hold,
        }
    }
}

/// What the writes of one DNAT transaction left (see
/// [`Shared::fw_write`]): the plan last written, how they ended, whether
/// the work went stale, why its forward was not reachable, and the rules
/// above the jump that may catch some of its traffic.
struct Written {
    plan: fw::Plan,
    wrote: Wrote,
    stale: bool,
    shadow: Option<String>,
    warnings: Vec<String>,
}

/// How the writes of one DNAT transaction ended.
enum Wrote {
    /// The table holds the plan for the inputs now; `signed`: with the
    /// change, recorded in the state.
    Done { signed: bool },
    /// A write failed.
    Failed(String),
    /// The inputs kept changing: the table is not known to be right.
    Unsettled,
}

/// A `down` to send: the rule, its incident, the channels and when the
/// outage began.
type DownSend = (String, u64, Vec<String>, u64);

/// The `down`s due again because every channel refused them: to the
/// failed channels that still get alerts at the same target.
fn retry_downs(st: &mut State, cfg: &Config, gens: &Gens, now: u64) -> Vec<DownSend> {
    let mut sends = Vec::new();
    for (id, rs) in &mut st.rules {
        let Some(inc) = rs.down.as_mut().filter(|d| d.next_try > 0 && now >= d.next_try) else {
            continue;
        };
        inc.next_try = 0;
        let Some(rule) = cfg.rule(id) else {
            continue;
        };
        let to: Vec<String> = inc
            .with("failed")
            .into_iter()
            .filter(|c| rule.alert_channels(cfg).contains(c) && same_target(cfg, gens, c, inc.targets.get(c)))
            .collect();
        if to.is_empty() {
            continue;
        }
        inc.attempts += 1;
        for c in &to {
            inc.channels.insert(c.clone(), "pending".into());
        }
        info!(id, "「中断」通知全部发送失败，第 {} 次重发", inc.attempts);
        sends.push((id.clone(), inc.id, to, inc.since));
    }
    sends
}

/// The target identity of each of `channels` that exists (see
/// [`config::Gens`]).
fn identities(cfg: &Config, gens: &Gens, channels: &[String]) -> BTreeMap<String, String> {
    channels
        .iter()
        .filter(|c| cfg.channel(c).is_some())
        .map(|c| (c.clone(), gens.channel(c)))
        .collect()
}

/// Does channel `c` still exist with the target identity `t`? A record
/// without one, or with a fingerprint from before 0.4.2, never does.
fn same_target(cfg: &Config, gens: &Gens, c: &str, t: Option<&String>) -> bool {
    cfg.channel(c).is_some() && t == Some(&gens.channel(c))
}

/// The channels of an incident in `state` that still get the rule's
/// alerts at the same target.
fn still(cfg: &Config, gens: &Gens, id: &str, inc: &Incident, state: &str) -> Vec<String> {
    let Some(rule) = cfg.rule(id) else {
        return Vec::new();
    };
    inc.with(state)
        .into_iter()
        .filter(|c| rule.alert_channels(cfg).contains(c) && same_target(cfg, gens, c, inc.targets.get(c)))
        .collect()
}

/// The channels an outage's `up` goes to: those that accepted its `down`,
/// still get the rule's alerts and still point where they did.
fn up_channels(cfg: &Config, gens: &Gens, id: &str, inc: &Incident) -> Vec<String> {
    still(cfg, gens, id, inc, "delivered")
}

/// Is the incident of a saved note still the rule's: an outage whose `up`
/// is not settled for a `down`, the newest failure for a `failure` or its
/// recovery?
fn failure_for(rs: &RuleState, incident: u64) -> Option<&Incident> {
    rs.failure.iter().chain(&rs.failures).find(|f| f.id == incident)
}

fn incident_holds(p: &PendingNote, rs: Option<&RuleState>) -> bool {
    match p.kind.as_str() {
        "down" => rs.is_some_and(|r| r.down.iter().chain(&r.settling).any(|d| d.id == p.incident)),
        "failure" | "success" => rs.and_then(|r| failure_for(r, p.incident)).is_some(),
        _ => true,
    }
}

/// A channel a note does not go to, and why.
fn dropped(channel: &str, code: &'static str, why: &str) -> Delivery {
    Delivery {
        id: channel.to_owned(),
        state: "failed",
        attempts: 0,
        code,
        error: why.to_owned(),
    }
}

/// A saved note as the outbox would report on it, for receipts that settle
/// without sending (expired, outbox full).
fn receipt_of(p: &PendingNote) -> Note {
    Note {
        id: p.id,
        targets: p.targets.clone(),
        policy: p.policy,
        rule: p.rule.clone(),
        kind: p.kind.clone(),
        channels: Vec::new(),
        msg: Message {
            title: p.title.clone(),
            body: String::new(),
            data: serde_json::Value::Null,
            vars: crate::template::Vars::default(),
            carried: crate::actions::Carried::default(),
        },
        secrets: Vec::new(),
        event_seq: p.event_seq,
        incident: p.incident,
        step: p.step.clone(),
        dropped: Vec::new(),
    }
}

/// Applies a note's receipts to its rule: per channel on its incident (the
/// failure of a `failure`, the outage of a `down`; a channel moves from
/// `pending` only, so a repeated receipt changes nothing), and on the event
/// it reports to (that event alone).
fn take_receipts(rs: &mut RuleState, note: &Note, deliveries: &[Delivery], pending: &[PendingNote]) {
    let inc = match note.kind.as_str() {
        "failure" => rs
            .failure
            .iter_mut()
            .chain(&mut rs.failures)
            .find(|f| f.id == note.incident),
        "down" => rs
            .down
            .iter_mut()
            .chain(rs.settling.iter_mut())
            .find(|d| d.id == note.incident),
        _ => None,
    };
    if let Some(inc) = inc {
        for d in deliveries {
            // An attempt is the pending note ID, scoped by incident,
            // channel and generation. A success is sticky. A failure
            // cannot settle another live attempt, in either order.
            if inc.targets.get(&d.id) != note.targets.get(&d.id) {
                continue;
            }
            if d.state != "delivered"
                && pending.iter().any(|p| {
                    p.id != note.id
                        && p.rule == note.rule
                        && p.kind == note.kind
                        && p.incident == note.incident
                        && p.channels.contains(&d.id)
                        && p.targets.get(&d.id) == note.targets.get(&d.id)
                })
            {
                continue;
            }
            if let Some(s) = inc.channels.get_mut(&d.id).filter(|s| *s == "pending") {
                d.state.clone_into(s);
            }
        }
    }
    rs.failures
        .retain(|f| pending.iter().any(|p| p.rule == note.rule && p.incident == f.id));
    if note.event_seq > 0
        && let Some(ev) = rs.events.iter_mut().find(|e| e.seq == note.event_seq)
    {
        if note.kind == "step" {
            settle_step(ev, note, deliveries);
        } else {
            settle_receipts(ev, &note.kind, deliveries);
        }
        rs.history_rev += 1;
    }
}

/// Records on an event what a notify step's note, sent after a restart,
/// came to.
fn settle_step(ev: &mut EventRecord, note: &Note, deliveries: &[Delivery]) {
    let Some(r) = ev.steps.iter_mut().find(|r| r.id == note.step && r.stage == "notify") else {
        return;
    };
    for d in deliveries {
        if let Some(a) = r.params.get_mut("pending").and_then(serde_json::Value::as_array_mut) {
            a.retain(|id| id != &d.id);
        }
        let counts = r.params.entry("attempts").or_insert_with(|| serde_json::json!({}));
        counts[&d.id] = d.attempts.max(note.policy.map_or(0, |p| p.attempts)).into();
        let (key, value) = if d.state == "delivered" {
            ("sent", serde_json::json!(d.id))
        } else {
            ("failed", serde_json::json!({"id":d.id,"error":d.error,"code":d.code}))
        };
        if let Some(a) = r
            .params
            .entry(key)
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
        {
            a.push(value);
        }
    }
    r.attempts = r
        .params
        .get("attempts")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
        .sum();
    let count = |k: &str| r.params.get(k).and_then(|v| v.as_array()).map_or(0, Vec::len);
    let (sent, failed) = (count("sent"), count("failed"));
    let pending = count("pending").max(note.policy.map_or(0, |p| p.total.saturating_sub(sent + failed)));
    let (status, reason) = match (pending, sent, failed) {
        (1.., _, _) => ("pending", "sending"),
        (_, _, 0) => ("ok", "sent"),
        (_, 0, _) => ("failed", "failed"),
        _ => ("failed", "partial"),
    };
    r.status = status.into();
    r.reason = reason.into();
    r.message = format!("重启后补发：已送达 {sent}，失败 {failed}，待发 {pending}");
    ev.rev += 1;
}

/// What an event's system notifications come to.
struct Notices {
    planned: Vec<Planned>,
    /// The outages whose `up` the event settles.
    downs: Vec<Incident>,
}

/// Decides the system notifications of `record` and writes the decision on
/// it (`notice`, `notice_delivery`) and on the rule's failure in `st`. A
/// failure goes to the alert channels that neither accepted it nor have it
/// on its way at their current target (see [`config::Gens`]); a recovery
/// only to those that accepted it or still may (it waits for their
/// receipt), an `up` only to those that took the `down`; a channel a
/// notify step told the same (see [`Reached`]) gets neither on its own.
fn notices(st: &mut State, cx: (&Config, &Gens, &Rule), w: &Work, done: (&mut EventRecord, &[Reached])) -> Notices {
    let (cfg, _, rule) = cx;
    let (record, reached) = done;
    let (decision, key) = notice::for_event(cfg, rule, st.rules.get(&rule.id), record);
    let mut out = Notices {
        planned: Vec::new(),
        downs: Vec::new(),
    };
    let mut deliveries = Vec::new();
    match decision {
        Decision::None => {
            if record.ok
                && let Some(f) = st.rule_mut(&rule.id).failure.as_mut()
            {
                f.recovered = Some(0);
            }
        }
        Decision::Skip(why) => {
            record.notice = why.into();
            deliveries.push(skipped_notice(Kind::Failure, "offline_deferred"));
        }
        Decision::Send(Kind::Success) => out
            .planned
            .extend(plan_recovery(st, cx, (record, reached), &mut deliveries)),
        Decision::Send(kind) => {
            let what = (kind, key.unwrap_or_default());
            out.planned.extend(plan_failure(st, cx, record, what, &mut deliveries));
        }
    }
    if w.down_for > 0 {
        let (downs, up) = plan_ups(st, cx, w, reached, &mut deliveries);
        out.downs = downs;
        out.planned.extend(up);
    }
    record.notice_delivery = deliveries;
    out
}

/// The recovery of the rule's open failure (see [`notices`]): to the
/// alert channels that accepted the failure or may still (it waits for
/// their receipt), but not to those a notify step told.
fn plan_recovery(
    st: &mut State,
    (cfg, gens, rule): (&Config, &Gens, &Rule),
    (record, reached): (&mut EventRecord, &[Reached]),
    deliveries: &mut Vec<NoticeDelivery>,
) -> Option<Planned> {
    let id = rule.id.as_str();
    let alert = rule.alert_channels(cfg);
    let inc = st.rule_mut(id).failure.as_mut()?;
    let accepted = still(cfg, gens, id, inc, "delivered");
    let maybe = still(cfg, gens, id, inc, "pending");
    let eligible: Vec<String> = alert
        .iter()
        .filter(|c| accepted.contains(c) || maybe.contains(c))
        .cloned()
        .collect();
    let merged = merged_into(&eligible, reached, |r| r.carried_recovery_headline);
    let channels = except(&eligible, &merged);
    inc.recovered = Some(0);
    if eligible.is_empty() {
        record.notice = "收到故障通知的渠道已不在告警渠道中或目标已修改，不补发恢复通知".into();
        deliveries.push(skipped_notice(Kind::Success, "not_eligible"));
        None
    } else if channels.is_empty() {
        record.notice = "已并入通知步骤".into();
        deliveries.push(queued(Kind::Success, &[], merged));
        None
    } else {
        record.notice = "已排队".into();
        deliveries.push(queued(Kind::Success, &channels, merged));
        Some(Planned {
            kind: Kind::Success,
            wait: channels.iter().filter(|c| maybe.contains(c)).cloned().collect(),
            channels,
            incident: inc.id,
        })
    }
}

/// A failure notice of `kind` for failure `key` (see [`notices`]): a new
/// incident, or the same failure again, then only where it is neither
/// accepted nor on its way (a resync tells every channel again).
fn plan_failure(
    st: &mut State,
    (cfg, gens, rule): (&Config, &Gens, &Rule),
    record: &mut EventRecord,
    (kind, key): (Kind, String),
    deliveries: &mut Vec<NoticeDelivery>,
) -> Option<Planned> {
    let id = rule.id.as_str();
    let alert = rule.alert_channels(cfg);
    let same = st
        .rules
        .get(id)
        .and_then(|r| r.failure.as_ref())
        .filter(|f| f.key == key && f.recovered.is_none())
        .map(|f| {
            (
                f.id,
                still(cfg, gens, id, f, "delivered"),
                still(cfg, gens, id, f, "pending"),
            )
        });
    let repeat = same.is_some();
    let (incident, to) = match same {
        Some((fid, has, out_now)) => {
            let to: Vec<String> = alert
                .iter()
                .filter(|c| record.kind == "resync" || !(has.contains(c) || out_now.contains(c)))
                .cloned()
                .collect();
            (fid, to)
        }
        None => {
            st.incident_seq += 1;
            let fid = st.incident_seq;
            if let Some(old) = st.rule_mut(id).failure.take()
                && st.pending.iter().any(|p| p.rule == id && p.incident == old.id)
            {
                st.rule_mut(id).failures.push(old);
            }
            st.rule_mut(id).failure = Some(Incident {
                id: fid,
                since: record.time,
                key,
                ..Incident::default()
            });
            (fid, except(alert, &[]))
        }
    };
    if repeat && to.is_empty() {
        record.notice = "同一失败已通知过".into();
        deliveries.push(skipped_notice(Kind::Failure, "duplicate"));
        return None;
    }
    if let Some(inc) = st.rule_mut(id).failure.as_mut() {
        for c in &to {
            if inc.targets.get(c) != Some(&gens.channel(c)) || inc.channels.get(c).is_none_or(|s| s != "delivered") {
                inc.channels.insert(c.clone(), "pending".into());
                inc.targets.insert(c.clone(), gens.channel(c));
            }
        }
    }
    record.notice = "已排队".into();
    deliveries.push(queued(kind, &to, Vec::new()));
    Some(Planned {
        kind,
        channels: to,
        wait: Vec::new(),
        incident,
    })
}

/// The ended outages run `w` carries, taken out of `settling` (one
/// settled meanwhile already had its `up`), and their `up`: to the alert
/// channels that took a `down`, but not to those a notify step told.
fn plan_ups(
    st: &mut State,
    (cfg, gens, rule): (&Config, &Gens, &Rule),
    w: &Work,
    reached: &[Reached],
    deliveries: &mut Vec<NoticeDelivery>,
) -> (Vec<Incident>, Option<Planned>) {
    let id = rule.id.as_str();
    let mut downs = Vec::new();
    if let Some(rs) = st.rules.get_mut(id) {
        let (mine, kept): (Vec<Incident>, Vec<Incident>) = std::mem::take(&mut rs.settling)
            .into_iter()
            .partition(|i| w.downs.contains(&i.id));
        rs.settling = kept;
        downs = mine;
    }
    if downs.is_empty() || !notice::active(cfg, rule) || !Kind::Up.enabled(cfg) {
        return (downs, None);
    }
    let took: Vec<String> = downs.iter().flat_map(|inc| up_channels(cfg, gens, id, inc)).collect();
    let eligible: Vec<String> = rule
        .alert_channels(cfg)
        .iter()
        .filter(|c| took.contains(c))
        .cloned()
        .collect();
    let merged = merged_into(&eligible, reached, |r| r.carried_down_for);
    let channels = except(&eligible, &merged);
    if eligible.is_empty() {
        // No channel that still gets alerts took the `down`.
        deliveries.push(skipped_notice(Kind::Up, "not_eligible"));
    } else {
        deliveries.push(queued(Kind::Up, &channels, merged));
    }
    let up = (!channels.is_empty()).then_some(Planned {
        kind: Kind::Up,
        channels,
        wait: Vec::new(),
        incident: 0,
    });
    (downs, up)
}

/// The event a run began, as its notify stage starts: the business
/// results, and each notify step that will send still `pending`.
fn begun_record(
    ev: &Event,
    rule: &Rule,
    ok: bool,
    business: &[StepResult],
    intents: &[pipeline::Intent],
) -> EventRecord {
    let mut steps = business.to_vec();
    for i in intents {
        if !steps.iter().any(|r| r.stage == "notify" && r.id == i.step) {
            let pending: Vec<_> = intents
                .iter()
                .filter(|x| x.step == i.step)
                .map(|x| &x.channel)
                .collect();
            let mut params = serde_json::Map::new();
            params.insert("pending".into(), serde_json::json!(pending));
            params.insert("total".into(), pending.len().into());
            params.insert("attempts".into(), serde_json::json!({}));
            steps.push(StepResult {
                params,
                id: i.step.clone(),
                name: rule
                    .steps
                    .iter()
                    .find(|s| s.id == i.step)
                    .map(|s| s.name.clone())
                    .unwrap_or_default(),
                kind: "notify".into(),
                stage: "notify".into(),
                status: "pending".into(),
                reason: "sending".into(),
                message: "正在发送".into(),
                ..StepResult::default()
            });
        }
    }
    EventRecord {
        time: ev.time,
        kind: ev.kind.clone(),
        addr: Some(ev.addr),
        old: ev.old,
        ok,
        steps,
        finished: time::now(),
        ..EventRecord::default()
    }
}

/// What happened to each channel of `note`: the ones dropped before it
/// went out, then the results of the ones it went to (logged). A channel
/// a stop cut short has none: it stays pending.
fn deliveries_of(note: &Note, results: Vec<Sent>) -> Vec<Delivery> {
    let mut deliveries = note.dropped.clone();
    for d in &note.dropped {
        warn!(&note.rule, "通知「{}」不发往 {}：{}", note.msg.title, d.id, d.error);
    }
    for (ch, s) in note.channels.iter().zip(results) {
        let name = if ch.name.is_empty() { &ch.id } else { &ch.name };
        if s.code == "interrupted" {
            continue;
        }
        let (state, code, error) = match s.result {
            Ok(_) => {
                info!(&note.rule, "通知「{}」已发送到 {name}", note.msg.title);
                ("delivered", "", String::new())
            }
            Err(e) => {
                let e = config::scrub(&e, &note.secrets);
                warn!(&note.rule, "通知「{}」发送到 {name} 失败：{e}", note.msg.title);
                ("failed", if s.code.is_empty() { "send_failed" } else { s.code }, e)
            }
        };
        deliveries.push(Delivery {
            id: ch.id.clone(),
            state,
            attempts: s.attempts,
            code,
            error,
        });
    }
    deliveries
}

/// The last notification's status for the page; `saved`: its receipts
/// are on disk.
fn notice_status(kind: &str, deliveries: Vec<Delivery>, saved: bool) -> NoticeStatus {
    let got = deliveries.iter().any(|d| d.state == "delivered");
    let failed: Vec<String> = deliveries
        .iter()
        .filter(|d| d.state == "failed")
        .map(|d| format!("{}：{}", d.id, d.error))
        .collect();
    let message = if !failed.is_empty() {
        failed.join("；")
    } else if got {
        "已发送".to_owned()
    } else {
        "未发送".to_owned()
    };
    NoticeStatus {
        time: time::now(),
        ok: failed.is_empty() && got,
        message: if saved {
            message
        } else {
            format!("{message}（发送结果没有保存下来）")
        },
        kind: kind.to_owned(),
        channels: deliveries,
    }
}

/// Why a saved note does not go to channel `c` now (see
/// [`Shared::note_of`]); `("", "")`: it waits for the failure receipt of
/// that channel. `exists`: the channel is in the config.
fn channel_verdict(
    (gens, exists): (&Gens, bool),
    p: &PendingNote,
    c: &str,
    failure: Option<&Incident>,
) -> Option<(&'static str, &'static str)> {
    let target = p.targets.get(c);
    if !exists {
        Some(("gone", "通知方式已删除"))
    } else if target.is_none_or(|t| !t.contains(['.', ':'])) {
        Some(("retargeted", "这条通知是旧版本留下的，没法确认该发给谁，所以没有发"))
    } else if target != Some(&gens.channel(c)) {
        Some(("retargeted", "接收地址变了，没有发到新地址"))
    } else if p.wait.iter().any(|w| w == c) {
        match failure.filter(|f| f.id == p.incident).and_then(|f| f.channels.get(c)) {
            Some(s) if s == "delivered" => None,
            Some(s) if s == "pending" => Some(("", "")),
            _ => Some(("not_eligible", "它没有收到出问题的通知，所以不发恢复通知")),
        }
    } else {
        None
    }
}

/// The template variables a saved note kept (see [`NOTE_VARS`]).
fn saved_vars(p: &PendingNote) -> crate::template::Vars {
    let mut vars = crate::template::Vars::default();
    for (k, v) in &p.vars {
        if let Some(name) = crate::template::known(k) {
            vars.set(name, v.clone());
        }
    }
    if !p.addr.is_empty() && vars.get("addr").is_none() {
        vars.set("addr", p.addr.clone());
    }
    vars
}

/// Records a finished check of a connection in `l`; true when the app's
/// port drifted.
fn record_check(l: &mut AppLive, id: &str, name: &str, c: Check) -> bool {
    let want = c.want;
    let now = time::now();
    l.checked = now;
    if let Some(ok) = c.tcp {
        l.tcp_checked = now;
        l.tcp_ok = Some(ok);
    }
    match c.read {
        Ok(p) => {
            l.port = Some(p);
            l.source = c.source;
            l.error.clear();
            if p != want {
                info!(id, "对账：{name} 的端口是 {p}，应为 {want}");
            }
            p != want
        }
        Err(e) => {
            if l.error != e {
                warn!(id, "对账：读取 {name} 失败：{e}");
            }
            l.port = None;
            l.source = "";
            l.error = e;
            false
        }
    }
}

/// Pauses a connection; false when it was paused already.
/// Its generation comes from [`State::pause_seq`]: it never repeats, also
/// for a connection deleted and made again under the same ID.
fn pause_in(st: &mut State, app: &str, reason: &str) -> bool {
    if st.apps.get(app).is_some_and(|a| !a.paused.is_empty()) {
        return false;
    }
    let newest = st.apps.values().map(|a| a.pause_gen).max().unwrap_or(0);
    st.pause_seq = st.pause_seq.max(newest) + 1;
    let pause_gen = st.pause_seq;
    let a = st.apps.entry(app.to_owned()).or_default();
    reason.clone_into(&mut a.paused);
    a.since = time::now();
    a.pause_gen = pause_gen;
    true
}

/// Pauses each app connection whose step failed authentication; returns
/// the ones paused now.
fn pause_failed_apps(st: &mut State, rule: &Rule, record: &EventRecord) -> Vec<String> {
    let mut newly = Vec::new();
    for r in record.steps.iter().filter(|r| r.class == "auth") {
        let Some(app) = app_of(rule, &r.id) else {
            continue;
        };
        if pause_in(st, app, &r.message) {
            warn!(&rule.id, "连接 {app} 已暂停：{}", r.message);
            newly.push(app.to_owned());
        }
    }
    newly
}

/// Waits for `h` until `deadline`; leaves it running after that.
fn join_until(h: JoinHandle<()>, deadline: Instant) -> bool {
    while !h.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    if h.is_finished() {
        let _ = h.join();
        true
    } else {
        false
    }
}

impl Shared {
    /// One DNAT transaction under the firewall lock. The plan is bound to
    /// what it was made from: the config, the WAN, the state and, with a
    /// `change`, the work `still` names (its session and mapping). Each
    /// write is checked against the plan for the inputs right after it;
    /// when they moved, the plan for the inputs now is written instead (at
    /// most [`PLAN_TRIES`] times). `change` is recorded in the state only
    /// together with a last look at `still`, under the live and state
    /// locks, and only when the table holds it: stale work is never
    /// signed, and the table goes back to the plan without it. `reach`:
    /// before signing, the forwards of this rule must be reachable (see
    /// [`fw::path`]): a rule above the jump that catches the traffic leaves
    /// it unsigned and the firewall marked not working. On a failed write
    /// the last plan that worked goes back; when that fails too, or the
    /// inputs never settle, the table is unknown (`applied` is none).
    /// Conntrack cleanup and target checks run after the lock.
    ///
    /// # Errors
    /// [`pipeline::STALE`]; [`SHADOWED`]; the lock, `iptables` or the
    /// read-back failed; or the table changed but the state could not be
    /// saved (the error starts with [`PERSIST_FAILED`]).
    fn fw_commit(
        self: &Arc<Self>,
        change: Option<StateChange<'_>>,
        still: Still<'_>,
        reach: Option<&fw::Forward>,
    ) -> Result<(), String> {
        let guard = lock::acquire(&self.paths.fw_lock(), Duration::from_secs(10))
            .map_err(|e| format!("防火墙正被别的操作占用：{e}"))?;
        if !self.looks(still, &self.config()) {
            return Err(pipeline::STALE.to_owned());
        }
        let runner = self.runner.as_ref();
        let before = fw::read_live(runner);
        let Written {
            plan,
            wrote,
            stale,
            shadow,
            warnings,
        } = self.fw_write((change, still, reach), before.as_ref());
        let mut result = match &wrote {
            Wrote::Done { signed: true } => Ok(()),
            Wrote::Done { signed: false } => match &shadow {
                Some(e) if change.is_some() => Err(e.clone()),
                _ if stale => Err(pipeline::STALE.to_owned()),
                _ => Ok(()),
            },
            Wrote::Failed(e) => Err(e.clone()),
            Wrote::Unsettled => Err("写入转发规则时，设置、外网接口或公网地址一直在变，不确定有没有写对".to_owned()),
        };
        {
            let mut applied = lock_of(&self.applied);
            match &wrote {
                Wrote::Done { .. } => *applied = Some(plan.clone()),
                Wrote::Unsettled => *applied = None,
                Wrote::Failed(_) => {
                    if let Some(prev) = applied.as_mut()
                        && let Some(f) = reach
                        && shadow.as_ref().is_some_and(|e| e.starts_with(SHADOWED))
                    {
                        prev.forwards.retain(|old| old.rule != f.rule);
                    }
                    if let Some(prev) = applied.clone()
                        && let Err(e) = apply_locked(runner, &prev)
                    {
                        error!("daemon", "恢复上一份 DNAT 失败：{e}");
                        *applied = None;
                        if let Err(first) = &mut result {
                            first.push_str(&format!("；恢复原来的转发规则也失败：{e}"));
                        }
                    }
                }
            }
            let mut fs = lock_of(&self.fw);
            fs.ok = matches!(wrote, Wrote::Done { .. }) && shadow.is_none();
            fs.message = match (&wrote, &shadow) {
                (Wrote::Done { .. }, Some(e)) => e.clone(),
                _ => result.as_ref().err().cloned().unwrap_or_default(),
            };
            fs.checked = time::now();
            fs.forwards = plan.forwards.len();
            for w in warnings {
                if !fs.warnings.contains(&w) {
                    fs.warnings.push(w);
                }
            }
        }
        if matches!(wrote, Wrote::Done { signed: true }) && !self.save_state() {
            let why = lock_of(&self.persist).message.clone();
            result = Err(format!("{PERSIST_FAILED}：{why}"));
        }
        drop(guard);
        if matches!(wrote, Wrote::Done { .. }) {
            if let Ok(live) = &before {
                cleanup_conntrack(runner, &live.forwards, &plan);
            }
            self.publish_targets();
            self.probe_targets_async();
        }
        result
    }

    /// The writes of [`Self::fw_commit`]: the plan for the inputs now, as
    /// often as they move while it writes, with `change` signed only once
    /// the table holds it, it is reachable (`reach`) and `still` holds.
    fn fw_write(
        &self,
        job: (Option<StateChange<'_>>, Still<'_>, Option<&fw::Forward>),
        before: Result<&fw::Live, &String>,
    ) -> Written {
        let (change, still, reach) = job;
        let runner = self.runner.as_ref();
        let mut sign = change.is_some();
        let (mut stale, mut shadow, mut warnings) = (false, None::<String>, Vec::new());
        let mut tries = 0;
        let (plan, wrote) = loop {
            tries += 1;
            let cfg = self.config();
            if sign && !self.looks(still, &cfg) {
                (sign, stale) = (false, true);
            }
            let plan = self.plan_now(&cfg, change.filter(|_| sign), before.ok());
            if let Err(e) = before.map_err(Clone::clone).and_then(|_| apply_locked(runner, &plan)) {
                break (plan, Wrote::Failed(e));
            }
            if sign && let Some(expected) = reach {
                if !plan.forwards.contains(expected) {
                    (sign, stale) = (false, true);
                    continue;
                }
                match self.reach(expected) {
                    Ok(w) => warnings = w,
                    Err(e) => {
                        // Written but not reachable: back to the plan
                        // without it.
                        if e.starts_with(SHADOWED) {
                            let mut st = lock_of(&self.state);
                            let rs = st.rule_mut(&expected.rule);
                            rs.confirmed_port = None;
                            rs.confirmed_for.clear();
                            rs.shadowed = true;
                            drop(st);
                            self.save_state();
                        }
                        shadow = Some(e);
                        sign = false;
                        continue;
                    }
                }
            }
            let cfg = self.config();
            if self.plan_now(&cfg, change.filter(|_| sign), before.ok()) == plan {
                match change.filter(|_| sign) {
                    None => break (plan, Wrote::Done { signed: false }),
                    Some(change) if self.sign(still, change, reach) => break (plan, Wrote::Done { signed: true }),
                    Some(_) => (sign, stale) = (false, true),
                }
            }
            if tries >= PLAN_TRIES {
                break (plan, Wrote::Unsettled);
            }
        };
        Written {
            plan,
            wrote,
            stale,
            shadow,
            warnings,
        }
    }

    /// Asks `still` with the live rules and the state locked.
    fn looks(&self, still: Still<'_>, cfg: &Config) -> bool {
        let live = lock_of(&self.live);
        let st = lock_of(&self.state);
        still(cfg, &live, &st)
    }

    /// Records `change` in the state if `still` holds, both under the live
    /// and state locks: no report comes between the last look and the
    /// record.
    fn sign(&self, still: Still<'_>, change: StateChange<'_>, reach: Option<&fw::Forward>) -> bool {
        let _guard = lock_of(&self.changing);
        let cfg = self.config();
        let blocked = lock_of(&self.blocked);
        let wan = lock_of(&self.wan);
        if let Some(f) = reach
            && (blocked.contains_key(&f.rule)
                || f.iface.is_empty()
                || cfg.rule(&f.rule).is_none_or(|r| {
                    !r.enabled
                        || r.dnat.mode != DnatMode::Follow
                        || f.iface != *(if r.interface.is_empty() { &*wan } else { &r.interface })
                }))
        {
            return false;
        }
        let live = lock_of(&self.live);
        let mut st = lock_of(&self.state);
        if !still(&cfg, &live, &st) {
            return false;
        }
        change(&cfg, &mut st);
        true
    }

    /// The plan for the config `cfg`, the WAN and the state now, with
    /// `change` applied to a copy of the state.
    fn plan_now(&self, cfg: &Config, change: Option<StateChange<'_>>, live: Option<&fw::Live>) -> fw::Plan {
        let wan = lock_of(&self.wan).clone();
        let mut next = lock_of(&self.state).clone();
        if let Some(change) = change {
            change(cfg, &mut next);
        }
        self.want(cfg, &next, &wan, live)
    }

    /// Does traffic reach the forwards of rule `id` in `plan`, in the table
    /// now (see [`fw::path`])? `Err` starts with [`SHADOWED`] when a rule
    /// above the jump catches it all; `Ok` has the rules that may catch
    /// some of it (warnings only).
    fn reach(&self, f: &fw::Forward) -> Result<Vec<String>, String> {
        let live = fw::read_live(self.runner.as_ref()).map_err(|e| format!("转发规则写入后读不出来：{e}"))?;
        let mut matches = live
            .forwards
            .iter()
            .filter(|(iface, proto, port, _)| *iface == f.iface && *proto == f.proto && *port == f.port);
        if matches.next().map(|t| t.3) != Some(f.target) || matches.next().is_some() {
            return Err("转发规则写入后，读回来的目标不对".into());
        }
        let (problems, warnings) = fw::path(&live, &f.iface, Some((f.proto, f.port)));
        if let Some(p) = problems.iter().find(|p| p.code == "shadowed") {
            warn!(&f.rule, "DNAT 已写入但到不了：{}", p.message);
            return Err(format!("{SHADOWED}：{}", p.message));
        }
        if let Some(p) = problems.first() {
            return Err(p.message.clone());
        }
        for line in &warnings {
            info!(&f.rule, "{line}");
        }
        Ok(warnings)
    }

    /// The plan to write: the rules' plan without rules whose port another
    /// program holds. While the saved state is lost, a `follow` rule with
    /// no confirmed port keeps the forward the table has for it: dropping
    /// it would need the history the daemon no longer has.
    fn want(&self, cfg: &Config, st: &State, wan: &str, live: Option<&fw::Live>) -> fw::Plan {
        let blocked = lock_of(&self.blocked).clone();
        let mut out = plan(cfg, st, wan, &self.gens());
        out.forwards.retain(|f| !blocked.contains_key(&f.rule));
        let Some(live) = live.filter(|_| self.degraded()) else {
            return out;
        };
        let follow = cfg
            .rules
            .iter()
            .filter(|r| r.enabled && r.dnat.mode == DnatMode::Follow && !blocked.contains_key(&r.id));
        for rule in follow {
            if st.rules.get(&rule.id).is_some_and(|r| r.shadowed) || out.forwards.iter().any(|f| f.rule == rule.id) {
                continue;
            }
            let host = rule.dnat.host.parse::<Ipv4Addr>().ok();
            let kept = live
                .forwards
                .iter()
                .find(|(_, p, port, t)| *p == rule.proto && *port == rule.local_port && Some(*t.ip()) == host);
            if let Some((iface, proto, port, target)) = kept {
                out.forwards.push(fw::Forward {
                    rule: rule.id.clone(),
                    iface: iface.clone(),
                    proto: *proto,
                    port: *port,
                    target: *target,
                });
            }
        }
        out
    }

    /// Writes the plan for the current config and state.
    fn apply_fw(self: &Arc<Self>) -> Result<(), String> {
        self.fw_commit(None, &|_, _, _| true, None)
    }

    /// Points a `follow` rule's DNAT at `port` for the run `w`, if that run
    /// is still healthy once the firewall lock is held.
    fn switch(self: &Arc<Self>, id: &str, port: u16, w: &Work) -> Result<String, Unverified> {
        let cfg = self.config();
        let rule = cfg.rule(id).ok_or_else(|| Unverified::new("missing", "规则已删除"))?;
        let host: Ipv4Addr = rule
            .dnat
            .host
            .parse()
            .map_err(|_| Unverified::new("invalid_target", "设备地址或端口无效"))?;
        if let Some(why) = lock_of(&self.blocked).get(id) {
            return Err(Unverified::new("conflict", format!("没有转发：{why}")));
        }
        let gens = self.gens();
        let change = |cfg: &Config, st: &mut State| {
            if let Some(rule) = cfg.rule(id) {
                let rs = st.rule_mut(id);
                rs.shadowed = false;
                rs.confirmed_port = Some(port);
                rs.confirmed_for = confirm_key(cfg, rule, &gens);
            }
        };
        let key = confirm_key(&cfg, rule, &gens);
        let still = |cfg: &Config, live: &BTreeMap<String, LiveRule>, st: &State| {
            cfg.rule(id)
                .is_some_and(|r| r.enabled && confirm_key(cfg, r, &self.gens()) == key)
                && self.healthy_in(live, st, id, w)
        };
        let expected = fw::Forward {
            rule: id.to_owned(),
            iface: if rule.interface.is_empty() {
                lock_of(&self.wan).clone()
            } else {
                rule.interface.clone()
            },
            proto: rule.proto,
            port: rule.local_port,
            target: SocketAddrV4::new(host, port),
        };
        self.fw_commit(Some(&change), &still, Some(&expected))
            .map_err(|e| commit_error(&e))?;
        let target = SocketAddrV4::new(host, port);
        info!(id, "DNAT → {target}");
        Ok(target.to_string())
    }

    /// The DNAT of a `fixed` rule, read back from the table now: its
    /// forward, and the path to it on its interface (see [`fw::path`]):
    /// the jump, nothing above it that catches the traffic. Writes the
    /// plan first when it does not have the rule yet, while `w` holds.
    fn fixed_state(self: &Arc<Self>, id: &str, w: &Work) -> Result<String, Unverified> {
        let cfg = self.config();
        let rule = cfg.rule(id).ok_or_else(|| Unverified::new("missing", "规则已删除"))?;
        if let Some(why) = lock_of(&self.blocked).get(id) {
            return Err(Unverified::new("conflict", format!("没有转发：{why}")));
        }
        let target = target_of(&cfg, rule, None, &self.gens())
            .ok_or_else(|| Unverified::new("invalid_target", "设备地址或端口无效"))?;
        if self.applied_target(id) != Some(target) || !lock_of(&self.fw).ok {
            // Not written yet (a rule added just now), or the table drifted.
            self.fw_commit(None, &|_, live, st| self.healthy_in(live, st, id, w), None)
                .map_err(|e| commit_error(&e))?;
        }
        let iface = lock_of(&self.applied)
            .as_ref()
            .and_then(|p| p.forwards.iter().find(|f| f.rule == id).map(|f| f.iface.clone()))
            .ok_or_else(|| Unverified::new("missing", "要写入的转发规则里没有这一条"))?;
        let live = fw::read_live(self.runner.as_ref())
            .map_err(|e| Unverified::new("read_failed", format!("读不出转发规则：{e}")))?;
        let found: Vec<SocketAddrV4> = live
            .forwards
            .iter()
            .filter(|f| f.0 == iface && f.1 == rule.proto && f.2 == rule.local_port)
            .map(|f| f.3)
            .collect();
        if found.is_empty() {
            return Err(Unverified::new(
                "missing",
                format!("转发规则里缺少这一条（应为 → {target}）"),
            ));
        }
        if found != [target] {
            let have: Vec<String> = found.iter().map(ToString::to_string).collect();
            return Err(Unverified::new(
                "mismatch",
                format!("转发指向了 → {}，应为 → {target}", have.join("、")),
            ));
        }
        let (problems, _) = fw::path(&live, &iface, Some((rule.proto, rule.local_port)));
        if let Some(p) = problems.into_iter().next() {
            return Err(Unverified::new(p.code, p.message));
        }
        Ok(target.to_string())
    }

    fn applied_target(&self, id: &str) -> Option<SocketAddrV4> {
        lock_of(&self.applied)
            .as_ref()
            .and_then(|p| p.forwards.iter().find(|f| f.rule == id).map(|f| f.target))
    }

    /// Shows each rule's target check, only while it is for the target in
    /// effect and the rule's revision now.
    fn publish_targets(&self) {
        let applied = lock_of(&self.applied).clone();
        let revs = Arc::clone(&lock_of(&self.revs));
        let seen = lock_of(&self.targets).clone();
        let mut live = lock_of(&self.live);
        for (id, l) in live.iter_mut() {
            let target = applied
                .as_ref()
                .and_then(|p| p.forwards.iter().find(|f| &f.rule == id).map(|f| f.target));
            let c = seen
                .get(id)
                .filter(|c| Some(c.target) == target && revs.get(id) == Some(&c.rev));
            l.target_ok = c.map(|c| c.ok);
            l.target_checked = c.map_or(0, |c| c.at);
        }
    }

    /// Checks the TCP targets of the plan in effect on a thread of its own.
    /// A request while a check runs makes it check again once done; so
    /// does a result for a target or revision that changed meanwhile,
    /// which is not kept.
    fn probe_targets_async(self: &Arc<Self>) {
        self.probe_again.store(true, Ordering::Release);
        if self.probing.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = Arc::clone(self);
        let spawned = thread::Builder::new().name("targets".into()).spawn(move || {
            while me.probe_again.swap(false, Ordering::AcqRel) && !me.stopping() {
                let Some(plan) = lock_of(&me.applied).clone() else {
                    break;
                };
                let revs = Arc::clone(&lock_of(&me.revs));
                let still = |f: &fw::Forward, rev: u64| {
                    me.applied_target(&f.rule) == Some(f.target) && me.rev_of(&f.rule) == Some(rev)
                };
                if !probe_targets(&me.targets, &plan, &revs, &still) {
                    me.probe_again.store(true, Ordering::Release);
                }
                me.publish_targets();
                me.write_status();
            }
            me.probing.store(false, Ordering::Release);
        });
        if spawned.is_err() {
            self.probing.store(false, Ordering::Release);
        }
    }

    /// Reads the WAN interface again; true when it changed. When nvram
    /// cannot be read the interface stays as it was.
    fn refresh_wan(&self, cfg: &Config) -> bool {
        let wan = match router::wan_interface(self.runner.as_ref(), &cfg.general.wan_interface) {
            Ok(w) => w,
            Err(e) => {
                let mut last = lock_of(&self.wan_error);
                if *last != e {
                    let cur = lock_of(&self.wan);
                    if cur.is_empty() {
                        warn!("daemon", "无法读取 WAN 接口：{e}");
                    } else {
                        warn!("daemon", "无法读取 WAN 接口，继续使用 {cur}：{e}");
                    }
                    *last = e;
                }
                return false;
            }
        };
        lock_of(&self.wan_error).clear();
        let mut cur = lock_of(&self.wan);
        let changed = *cur != wan;
        if changed {
            info!(
                "daemon",
                "WAN 接口：{} → {}",
                if cur.is_empty() { "无" } else { cur.as_str() },
                if wan.is_empty() { "无" } else { &wan }
            );
            *cur = wan;
        }
        changed
    }

    /// Compares the table to the plan under the firewall lock, with the
    /// config and state as they are then; repairs it when it drifted or
    /// `force` asks. Always records whether the table is right.
    fn check_fw(self: &Arc<Self>, force: bool) {
        let fail = |e: String| {
            let mut fs = lock_of(&self.fw);
            fs.ok = false;
            fs.message = e;
            fs.checked = time::now();
        };
        let guard = match lock::acquire(&self.paths.fw_lock(), Duration::from_secs(10)) {
            Ok(g) => g,
            Err(e) => return fail(format!("防火墙正被别的操作占用：{e}")),
        };
        let cfg = self.config();
        let wan = lock_of(&self.wan).clone();
        let live = match fw::read_live(self.runner.as_ref()) {
            Ok(live) => live,
            Err(e) => return fail(e),
        };
        let st = lock_of(&self.state).clone();
        let plan = self.want(&cfg, &st, &wan, Some(&live));
        let verdict = if plan.forwards.is_empty() {
            let left = live.chain_exists || !live.jumps.is_empty() || !live.odd_jumps.is_empty();
            fw::Verdict {
                problems: if left {
                    vec!["多余的 DNAT 链或跳转".into()]
                } else {
                    Vec::new()
                },
                ..fw::Verdict::default()
            }
        } else {
            fw::verify(&plan, &live)
        };
        if force || !verdict.problems.is_empty() {
            lock_of(&self.fw).warnings.clone_from(&verdict.warnings);
            drop(guard);
            if !verdict.problems.is_empty() {
                warn!("daemon", "DNAT 与配置不一致，重新应用：{}", verdict.problems.join("；"));
            }
            // Under the lock again, with the config and state of then.
            if let Err(e) = self.apply_fw() {
                error!("daemon", "应用 DNAT 失败：{e}");
            }
            return;
        }
        {
            // A rule above the jump that catches the traffic: the table is
            // ours as planned, but the forward does not work.
            let mut applied = lock_of(&self.applied);
            let mut fs = lock_of(&self.fw);
            fs.ok = verdict.shadowed.is_empty();
            fs.message = verdict.shadowed.join("；");
            fs.warnings = verdict.warnings;
            fs.checked = time::now();
            fs.forwards = plan.forwards.len();
            *applied = Some(plan);
        }
        drop(guard);
        self.publish_targets();
        // An app that moved to a synced port may listen a few seconds after
        // the DNAT switch.
        self.probe_targets_async();
    }

    /// Periodic upkeep: WAN interface, clock, sessions that could not
    /// start, the DNAT table, state saves and held notes, outages,
    /// reconciliation, and RPC files left behind. Skipped while a reload
    /// runs.
    fn check(self: &Arc<Self>) {
        let _serial = match self.reloading.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let cfg = self.config();
        let changed = self.refresh_wan(&cfg);
        self.clock
            .store(router::ntp_ready(self.runner.as_ref()), Ordering::Relaxed);
        let retry = !lock_of(&self.blocked).is_empty()
            || lock_of(&self.live)
                .values()
                .any(|l| l.phase == "error" || l.conflict == "self");
        if changed || retry {
            self.reconcile();
        }
        self.check_fw(changed);
        let fc = fw::forward_accepts_dnat(self.runner.as_ref());
        {
            let mut fs = lock_of(&self.fw);
            fs.forward_dnat = fc.accepts;
            fs.forward_detail = fc.detail;
        }
        self.release_held();
        self.check_down(&cfg);
        self.settle_all();
        self.repair_fixed(&cfg);
        self.schedule_checks(&cfg);
        let pruned = crate::maint::prune_rpc(&self.paths);
        if pruned > 0 {
            info!("daemon", "已清理 {pruned} 个遗留的页面请求文件");
        }
        self.write_status();
    }

    /// Saves the state again when it differs from the disk, and once it
    /// is saved sends the notes held back meanwhile.
    fn release_held(&self) {
        let held = !lock_of(&self.held).is_empty();
        if !(held || !lock_of(&self.persist).ok) || !self.save_state() || !held {
            return;
        }
        let ids = {
            let mut held = lock_of(&self.held);
            lock_of(&self.persist).held = 0;
            std::mem::take(&mut *held)
        };
        info!("daemon", "状态已保存，发送暂缓的 {} 条通知", ids.len());
        self.replay(Some(&ids), false);
    }

    /// For each rule whose event failed only at its fixed DNAT check: drops
    /// the mark once the mapping or rule changed; otherwise, when the table
    /// now has the rule, queues a `repair` run that checks it again and
    /// sends the notify steps, and nothing else.
    fn repair_fixed(self: &Arc<Self>, cfg: &Config) {
        for rule in cfg.rules.iter().filter(|r| r.enabled && r.dnat.mode == DnatMode::Fixed) {
            let Some(p) = lock_of(&self.state)
                .rules
                .get(&rule.id)
                .and_then(|r| r.pending_fixed.clone())
            else {
                continue;
            };
            if lock_of(&self.live).get(&rule.id).is_some_and(|l| l.busy) {
                continue;
            }
            let Some(w) = self.current_work(&rule.id, "repair") else {
                continue;
            };
            let rev = saved_revs(cfg).get(&rule.id).copied();
            if p.mapping_gen != w.mapping_gen
                || rev != Some(p.rev)
                || p.addr != Some(w.addr)
                || p.targets != rule_targets(cfg, rule, &self.gens())
            {
                info!(&rule.id, "映射或规则已变化，不再补做固定转发核对");
                abandon_fixed(lock_of(&self.state).rule_mut(&rule.id));
                self.save_state();
                continue;
            }
            if self.fixed_state(&rule.id, &w).is_ok() {
                self.set_trigger(&rule.id, "queued:repair");
                self.enqueue(&rule.id, w);
            }
        }
    }

    fn rule_status(&self, cfg: &Config, r: &Rule, live: &BTreeMap<String, LiveRule>, st: &State) -> RuleStatus {
        let rs = st.rules.get(&r.id);
        let l = live.get(&r.id).cloned().unwrap_or_default();
        RuleStatus {
            id: r.id.clone(),
            name: r.display_name().to_owned(),
            enabled: r.enabled,
            proto: r.proto,
            local_port: r.local_port,
            current: l.mapped.filter(|_| l.phase == "mapped"),
            live: l,
            last_mapped: rs.and_then(|s| s.mapped),
            since: rs.map_or(0, |s| s.since),
            dnat: if r.enabled { self.applied_target(&r.id) } else { None },
            history: rs
                .map(|s| s.history.iter().take(5).cloned().collect())
                .unwrap_or_default(),
            last_event: rs.and_then(|s| s.events.first().cloned()),
            last_seq: rs.and_then(|s| s.events.first()).map_or(0, |e| e.seq),
            history_rev: rs.map_or(0, |s| s.history_rev),
            quorum: quorum(cfg, r),
        }
    }

    /// The status now. Its `snapshot_seq` is taken together with the live
    /// and saved state it shows, so a higher seq never shows older state.
    #[must_use]
    pub fn snapshot(&self) -> Status {
        let cfg = self.config();
        let (live, st, snapshot_seq) = {
            let live = lock_of(&self.live);
            let st = lock_of(&self.state);
            let seq = self.snapshot_seq.fetch_add(1, Ordering::Relaxed) + 1;
            (live.clone(), st.clone(), seq)
        };
        let rules = cfg
            .rules
            .iter()
            .map(|r| self.rule_status(&cfg, r, &live, &st))
            .collect();
        let app_live = lock_of(&self.app_live).clone();
        let apps = cfg
            .apps
            .iter()
            .map(|a| {
                let ps = st.apps.get(&a.id).cloned().unwrap_or_default();
                let l = app_live.get(&a.id).cloned().unwrap_or_default();
                AppStatus {
                    id: a.id.clone(),
                    paused: !ps.paused.is_empty(),
                    reason: ps.paused,
                    since: ps.since,
                    pause_gen: ps.pause_gen,
                    checked: l.checked,
                    port: l.port,
                    source: l.source,
                    error: l.error,
                    tcp_checked: l.tcp_checked,
                    tcp_ok: l.tcp_ok,
                    next_due: l.next_due,
                }
            })
            .collect();
        Status {
            version: crate::VERSION,
            commit: crate::COMMIT,
            pid: std::process::id(),
            boot_id: self.boot_id.clone(),
            snapshot_seq,
            phase: *lock_of(&self.phase),
            started: self.started,
            now: time::now(),
            wan: lock_of(&self.wan).clone(),
            clock: self.clock.load(Ordering::Relaxed),
            fw: lock_of(&self.fw).clone(),
            persist: lock_of(&self.persist).clone(),
            rules,
            apps,
            notify: lock_of(&self.notice).clone(),
        }
    }

    /// Publishes a fresh snapshot. Serialized, so an older snapshot never
    /// replaces a newer one; a failure is logged when it first appears.
    fn write_status(&self) {
        let mut last = lock_of(&self.status);
        let result = serde_json::to_vec(&self.snapshot())
            .map_err(|e| e.to_string())
            .and_then(|data| fsx::write_atomic(&self.paths.status(), &data, 0o644).map_err(|e| e.to_string()));
        let error = result.err().unwrap_or_default();
        if !error.is_empty() && *last != error {
            warn!("daemon", "写入状态文件失败：{error}");
        }
        *last = error;
    }

    /// The current session of each rule (none while it is not started).
    fn sessions(&self) -> BTreeMap<String, u64> {
        lock_of(&self.live)
            .iter()
            .filter(|(_, l)| l.epoch > 0)
            .map(|(id, l)| (id.clone(), l.epoch))
            .collect()
    }

    /// Drops state of removed rules and connections, gives changed
    /// connections another chance, drops fixed-DNAT checks of another rule
    /// revision, and voids DNAT confirmations that do not hold for `cfg`
    /// (see [`void_confirmations`]). Returns the rules whose confirmation
    /// went.
    fn forget_changed(&self, old: &Config, cfg: &Config, gens: &Gens) -> Vec<String> {
        // Another connection under the ID: other settings, or deleted and
        // made again (another generation).
        let was = self.gens();
        let changed = |id: &str| {
            let owner = format!("apps/{id}");
            cfg.app(id).is_none() || old.app(id) != cfg.app(id) || was.of(&owner) != gens.of(&owner)
        };
        // A changed connection's last check says nothing about the new one,
        // and its request generation moves on at once, before the new
        // config is in effect: a check of the old connection can no longer
        // record (see `commit_check`).
        for (id, l) in lock_of(&self.app_live).iter_mut() {
            if changed(id) {
                *l = AppLive {
                    req_gen: self.busy_seq.fetch_add(1, Ordering::Relaxed) + 1,
                    ..AppLive::default()
                };
            }
        }
        let revs = saved_revs(cfg);
        let mut st = lock_of(&self.state);
        let ids: Vec<&str> = cfg.apps.iter().map(|a| a.id.as_str()).collect();
        st.retain_apps(&ids);
        for a in &cfg.apps {
            if changed(&a.id)
                && let Some(s) = st.apps.get_mut(&a.id)
                && !s.paused.is_empty()
            {
                info!("daemon", "连接 {} 已修改，恢复使用", a.id);
                s.paused.clear();
                s.since = 0;
            }
        }
        let rules: Vec<&str> = cfg.rules.iter().map(|r| r.id.as_str()).collect();
        st.retain(&rules);
        for (id, rs) in &mut st.rules {
            if rs.pending_fixed.as_ref().is_some_and(|p| {
                revs.get(id) != Some(&p.rev) || cfg.rule(id).is_none_or(|r| p.targets != rule_targets(cfg, r, gens))
            }) {
                abandon_fixed(rs);
            }
        }
        let gone = void_confirmations(cfg, &mut st, gens);
        drop(st);
        self.save_state();
        gone
    }

    /// Queues the pipeline again for rules whose current mapping has no
    /// finished run.
    fn requeue_unfinished(&self, ids: &[String]) {
        for id in ids {
            let Some(w) = self.current_work(id, "mapped") else {
                continue;
            };
            let (unfinished, old) = {
                let st = lock_of(&self.state);
                let rs = st.rules.get(id);
                (
                    rs.is_some_and(|r| r.unfinished(w.addr)),
                    rs.and_then(|r| r.history.get(1)).map(|m| m.addr),
                )
            };
            if unfinished {
                let kind = if old.is_some() { "changed" } else { "mapped" };
                self.set_trigger(id, &format!("queued:{kind}"));
                self.enqueue(id, Work { kind, old, ..w });
            }
        }
    }

    /// Applies the saved config; returns the sessions it started. Holds the
    /// reload lock throughout, so an upkeep pass never sees half of it.
    fn reload(self: &Arc<Self>) -> Result<Vec<Started>, String> {
        let _serial = lock_of(&self.reloading);
        let (cfg, sha) = read_config(&self.paths)?;
        let issues = config::validate(&cfg);
        if let Some(i) = issues.first() {
            return Err(format!(
                "配置里有 {} 处不对，第一处是 {} {}",
                issues.len(),
                i.path,
                i.code
            ));
        }
        let old = self.config();
        let gens = self.gens_for(&cfg, &sha);
        let transition = lock_of(&self.changing);
        self.forget_changed(&old, &cfg, &gens);
        let before = self.sessions();
        // Read before a new session can store its first mapping.
        let (saved, seq) = {
            let st = lock_of(&self.state);
            let saved: BTreeMap<String, SocketAddrV4> = st
                .rules
                .iter()
                .filter_map(|(id, r)| r.mapped.map(|m| (id.clone(), m)))
                .collect();
            (saved, st.seq)
        };
        // A new WAN setting applies now, not at the next check.
        self.refresh_wan(&cfg);
        self.set_config(cfg, sha, gens);
        drop(transition);
        info!("daemon", "配置已重新加载");
        self.reconcile();
        let started: Vec<Started> = self
            .sessions()
            .into_iter()
            .filter(|(id, session)| before.get(id) != Some(session))
            .map(|(id, session)| Started {
                saved: saved.get(&id).copied(),
                id,
                session,
                seq,
            })
            .collect();
        let result = self.apply_fw();
        let cfg = self.config();
        let kept: Vec<String> = cfg
            .rules
            .iter()
            .filter(|r| r.enabled && !started.iter().any(|s| s.id == r.id))
            .map(|r| r.id.clone())
            .collect();
        self.requeue_unfinished(&kept);
        self.write_status();
        result
            .map(|()| started)
            .map_err(|e| format!("转发规则没有写入成功：{e}"))
    }

    /// Serves one control connection. One taken on the fast lane answers
    /// `ping` and `stop` only; anything else gets `busy`.
    fn handle(self: &Arc<Self>, stream: &UnixStream, fast: bool) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let resp = match ctl::read_line(stream) {
            Err(e) => Response::fail(e.code(), e.to_string()),
            Ok(l) => match serde_json::from_str::<Request>(&l) {
                Err(e) => Response::fail("bad_request", format!("请求无法解析：{e}")),
                Ok(req) if fast && !matches!(req, Request::Ping | Request::Stop) => {
                    Response::fail("busy", "后台服务正忙，稍后再试")
                }
                Ok(req) => self.dispatch(req),
            },
        };
        let line = match serde_json::to_string(&resp) {
            Ok(l) if l.len() < RESPONSE_LIMIT => l,
            Ok(_) => serde_json::to_string(&Response::fail("too_large", "响应过大")).unwrap_or_default(),
            Err(e) => serde_json::to_string(&Response::fail("internal", e.to_string())).unwrap_or_default(),
        };
        let _ = std::io::Write::write_all(&mut &*stream, format!("{line}\n").as_bytes());
    }

    fn resume(&self, app: &str, pause_gen: Option<u64>) -> Response {
        let mut st = lock_of(&self.state);
        let cur = st.pause_gen(app);
        // A pause newer than the check that passed stays.
        let stale = matches!((pause_gen, cur), (Some(want), Some(have)) if want != have);
        let resumed = cur.is_some() && !stale;
        if resumed && let Some(a) = st.apps.get_mut(app) {
            a.paused.clear();
            a.since = 0;
        }
        drop(st);
        if resumed {
            info!("daemon", "连接 {app} 检查通过，恢复使用");
            self.save_state();
            self.reschedule([app]);
        }
        self.write_status();
        Response::ok(Some(
            serde_json::json!({ "resumed": resumed, "stale": stale, "pause_gen": cur }),
        ))
    }

    fn resync(&self, rule: &str) -> Response {
        if !lock_of(&self.workers).contains_key(rule) {
            return Response::fail("no_rule", "规则不存在或未启用");
        }
        let Some(w) = self.current_work(rule, "resync") else {
            return Response::fail("no_mapping", "还没有当前有效的公网映射");
        };
        if self.enqueue(rule, w) {
            self.set_trigger(rule, "queued:resync");
            Response::ok(None)
        } else {
            Response::fail("queue_failed", "流程线程不可用")
        }
    }

    /// Do the daemon and the config file both hold the file of SHA-256
    /// `sha`? Read the config first: see [`Self::test_once`].
    fn holds(&self, sha: &str) -> bool {
        *lock_of(&self.loaded_sha) == sha && disk_sha(&self.paths) == sha
    }

    /// Runs a step test on the rule's worker and waits for it (see
    /// [`Request::TestStep`]): never beside the rule's pipeline, a resync,
    /// a check or another test, and only for the config file the caller
    /// read and the mapping the session holds.
    fn queue_test(&self, rule: &str, step: &str, sha: &str) -> Response {
        let refused = |r: Refused| Response::fail(r.code, r.message);
        let cfg = self.config();
        if disk_sha(&self.paths) != sha {
            return Response::fail("config_conflict", CONFLICT);
        }
        if *lock_of(&self.loaded_sha) != sha {
            return Response::fail(
                "config_stale",
                "守护进程加载的配置与配置文件不同：请先保存并等待重新加载后再测试",
            );
        }
        let Some(r) = cfg.rule(rule) else {
            return Response::fail("no_rule", "规则不存在");
        };
        let Some(s) = r.steps.iter().find(|s| s.id == step) else {
            return Response::fail("no_step", "步骤不存在");
        };
        if let Some(why) = pipeline::refusal(r, s) {
            return refused(why);
        }
        if !lock_of(&self.workers).contains_key(rule) {
            return Response::fail("not_running", "这条规则的流程线程没有运行");
        }
        if lock_of(&self.live).get(rule).is_some_and(|l| l.busy) {
            return Response::fail("busy", "这条规则的流程正在执行，请等它结束后再测试");
        }
        let Some(mut w) = self.current_work(rule, "test") else {
            return Response::fail("no_mapping", "没有当前有效的公网映射，不执行测试");
        };
        if !lock_of(&self.testing).insert(rule.to_owned()) {
            return Response::fail("busy", "这条规则已有一个测试在执行");
        }
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        w.test = Some(TestJob {
            step: step.to_owned(),
            sha: sha.to_owned(),
            reply: tx,
            cancelled: Arc::clone(&cancelled),
        });
        let out = if self.enqueue(rule, w) {
            rx.recv_timeout(TEST_WAIT)
        } else {
            Err(mpsc::RecvTimeoutError::Disconnected)
        };
        cancelled.store(true, Ordering::Release);
        lock_of(&self.testing).remove(rule);
        match out {
            Ok(Ok(result)) => Response::ok(Some(serde_json::json!({ "result": result }))),
            Ok(Err(r)) => refused(r),
            Err(mpsc::RecvTimeoutError::Timeout) => Response::fail("timeout", "测试超时"),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Response::fail("not_running", "守护进程正在停止或规则已停用，测试没有执行")
            }
        }
    }

    fn dispatch(self: &Arc<Self>, req: Request) -> Response {
        let phase = *lock_of(&self.phase);
        let early = matches!(req, Request::Ping | Request::Status | Request::Stop);
        if phase != "running" && !early {
            return Response::fail(phase, format!("后台服务{}，稍后再试", phase_text(phase)));
        }
        match req {
            Request::Ping => Response::ok(Some(serde_json::json!({
                "pong": true,
                "version": crate::VERSION,
                "boot_id": self.boot_id,
                "phase": phase,
                "pid": std::process::id(),
            }))),
            Request::Status => Response::ok(serde_json::to_value(self.snapshot()).ok()),
            Request::Reload => match self.reload() {
                Ok(started) => Response::ok(Some(serde_json::json!({ "restarted": started }))),
                Err(e) => Response::fail("reload_failed", e),
            },
            Request::Probe { rule } => match lock_of(&self.tasks).get(&rule) {
                Some(t) if t.ctl.send(Ctl::Probe).is_ok() => Response::ok(None),
                Some(_) => Response::fail("queue_failed", "会话线程不可用"),
                None => Response::fail("no_rule", "规则不存在或未启用"),
            },
            Request::Resync { rule } => self.resync(&rule),
            Request::FwApply => match self.apply_fw() {
                Ok(()) => Response::ok(None),
                Err(e) => Response::fail("fw_failed", e),
            },
            Request::Resume { app, pause_gen } => self.resume(&app, pause_gen),
            Request::TestStep { rule, step, config_sha } => self.queue_test(&rule, &step, &config_sha),
            Request::Stop => {
                self.stop.store(true, Ordering::Relaxed);
                Response::ok(None)
            }
        }
    }

    /// Serves the control socket until `stop`: at most [`CTL_WORKERS`]
    /// connections at once, and when those are taken [`CTL_FAST`] more for
    /// `ping` and `stop` only; beyond that a `busy` answer. On stop, waits
    /// for the connections still served until `deadline` of the shutdown.
    fn serve(self: &Arc<Self>, listener: &UnixListener) {
        let mut conns: Vec<JoinHandle<()>> = Vec::new();
        let mut fast: Vec<JoinHandle<()>> = Vec::new();
        while !self.stopping() {
            conns.retain(|h| !h.is_finished());
            fast.retain(|h| !h.is_finished());
            let stream = match listener.accept() {
                Ok((s, _)) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            let _ = stream.set_nonblocking(false);
            let lane = if conns.len() < CTL_WORKERS {
                Some(false)
            } else if fast.len() < CTL_FAST {
                Some(true)
            } else {
                None
            };
            let Some(is_fast) = lane else {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                let busy = serde_json::to_string(&Response::fail("busy", "后台服务正忙，稍后再试")).unwrap_or_default();
                let _ = std::io::Write::write_all(&mut &stream, format!("{busy}\n").as_bytes());
                continue;
            };
            let me = Arc::clone(self);
            if let Ok(h) = thread::Builder::new()
                .name("ctl-conn".into())
                .spawn(move || me.handle(&stream, is_fast))
            {
                if is_fast {
                    fast.push(h);
                } else {
                    conns.push(h);
                }
            }
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        for h in conns.into_iter().chain(fast) {
            join_until(h, deadline);
        }
    }

    /// Initial setup after the control socket serves: WAN, clock, outbox,
    /// sessions and DNAT. The control socket answers `starting` until then.
    fn boot(self: &Arc<Self>) -> Result<(), String> {
        let _serial = lock_of(&self.reloading);
        let cfg = self.config();
        self.refresh_wan(&cfg);
        self.clock
            .store(router::ntp_ready(self.runner.as_ref()), Ordering::Relaxed);
        self.start_outbox()?;
        self.reconcile();
        if let Err(e) = self.apply_fw() {
            error!("daemon", "应用 DNAT 失败：{e}");
        }
        *lock_of(&self.phase) = "running";
        self.write_status();
        Ok(())
    }

    /// Stops sessions, workers and the outbox and waits for them, the
    /// control thread included, for at most [`SHUTDOWN_WAIT`]. The outbox
    /// records what it delivered; what a stop cut short stays pending.
    fn shutdown(&self, ctl: JoinHandle<()>) {
        *lock_of(&self.phase) = "stopping";
        info!("daemon", "停止");
        let tasks: Vec<Task> = std::mem::take(&mut *lock_of(&self.tasks)).into_values().collect();
        for t in &tasks {
            let _ = t.ctl.send(Ctl::Stop);
        }
        // Dropping the senders ends the workers after their run.
        let mut handles: Vec<JoinHandle<()>> = std::mem::take(&mut *lock_of(&self.workers))
            .into_values()
            .map(|w| w.handle)
            .collect();
        handles.extend(tasks.into_iter().map(|t| t.handle));
        handles.extend(lock_of(&self.retired).drain(..).map(|(_, h)| h));
        handles.extend(lock_of(&self.ending).drain(..).map(|(_, h)| h));
        *lock_of(&self.outbox) = None;
        handles.extend(lock_of(&self.outbox_thread).take());
        handles.push(ctl);
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        let left = handles
            .into_iter()
            .map(|h| join_until(h, deadline))
            .filter(|done| !done)
            .count();
        if left > 0 {
            warn!("daemon", "{left} 个线程未在时限内结束");
        }
        let _ = std::fs::remove_file(self.paths.socket());
        let _ = std::fs::remove_file(self.paths.pid());
        let _ = std::fs::remove_file(self.paths.status());
    }
}

/// The [`Unverified`] reason of a failed DNAT transaction.
fn commit_error(e: &str) -> Unverified {
    if e == pipeline::STALE {
        Unverified::new("stale", e)
    } else if e.starts_with(PERSIST_FAILED) {
        Unverified::new("persist_failed", e)
    } else if e.starts_with(SHADOWED) {
        Unverified::new("shadowed", e)
    } else {
        Unverified::new("apply_failed", e)
    }
}

fn phase_text(phase: &str) -> &'static str {
    match phase {
        "starting" => "正在启动",
        "stopping" => "正在停止",
        _ => "暂不可用",
    }
}

/// The config file and the SHA-256 of the bytes read (empty when there is
/// no file); a missing file is the default config.
fn read_config(paths: &Paths) -> Result<(Config, String), String> {
    let data = fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?;
    let sha = data.as_deref().map(config::sha256_hex).unwrap_or_default();
    let cfg = match data {
        Some(d) => Config::parse(&d)?.0,
        None => Config::default(),
    };
    Ok((cfg, sha))
}

/// Converts an older config file in place, keeping the old file next to it.
/// While an install or uninstall runs, only the daemon that install started
/// may convert (it carries the install's token); any other start leaves the
/// file alone and fails, so the install's snapshot stays the latest copy.
fn upgrade_config(paths: &Paths) -> Result<(), String> {
    let _guard = lock::acquire(&paths.config_lock(), Duration::from_secs(10)).map_err(|e| format!("配置锁：{e}"))?;
    let lock = crate::maint::migrate_token(paths).unwrap_or_default();
    if lock.is_empty() && crate::maint::active(paths) && config::needs_upgrade(&paths.config()) {
        return Err(format!("{}（{}）", crate::maint::MESSAGE, crate::maint::CODE));
    }
    config::upgrade_config(paths, &lock)
}

fn bind_socket(paths: &Paths) -> Result<UnixListener, String> {
    let sock = paths.socket();
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| format!("控制套接字：{e}"))?;
    let _ = std::fs::set_permissions(&sock, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    listener.set_nonblocking(true).map_err(|e| format!("控制套接字：{e}"))?;
    Ok(listener)
}

/// Runs the daemon until `stop` is set (by a signal or a `stop` request).
/// The control socket answers first, in phase `starting`.
///
/// # Errors
/// Another daemon runs, or the configuration or socket cannot be set up.
pub fn run(paths: Paths, runner: Arc<dyn Runner>, stop: Arc<AtomicBool>) -> Result<(), String> {
    fsx::ensure_dir(&paths.run_dir, 0o700).map_err(|e| format!("创建运行目录：{e}"))?;
    if let Err(e) = fsx::ensure_shared_dir(&paths.upload_dir, 0o755) {
        warn!("daemon", "状态目录不可写：{}：{e}", paths.upload_dir.display());
    }
    let _instance = lock::acquire(&paths.run_dir.join("ratatoskrd.lock"), Duration::ZERO)
        .map_err(|_| "守护进程已在运行".to_owned())?;
    upgrade_config(&paths)?;
    let (cfg, sha) = read_config(&paths)?;
    if let Some(i) = config::validate(&cfg).first() {
        return Err(format!("配置无效：{} {}", i.path, i.code));
    }
    let _ = fsx::write_atomic(&paths.pid(), format!("{}\n", std::process::id()).as_bytes(), 0o644);
    let listener = bind_socket(&paths)?;
    let shared = Shared::new(paths, runner, (cfg, sha), stop);
    info!("daemon", "启动 {} ({})", crate::VERSION, crate::COMMIT);
    shared.write_status();
    let server = Arc::clone(&shared);
    let ctl = thread::Builder::new()
        .name("ctl".into())
        .spawn(move || server.serve(&listener))
        .map_err(|e| format!("控制线程：{e}"))?;
    if let Err(e) = shared.boot() {
        shared.stop.store(true, Ordering::Relaxed);
        shared.shutdown(ctl);
        return Err(e);
    }
    let mut next_check = Instant::now() + CHECK_EVERY;
    while !shared.stopping() {
        thread::sleep(TICK);
        if Instant::now() >= next_check {
            shared.check();
            next_check = Instant::now() + CHECK_EVERY;
        }
    }
    shared.shutdown(ctl);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::fake::FakeRunner;
    use crate::state::EventRecord;

    fn addr(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new([203, 0, 113, 5].into(), port)
    }

    fn no_chain() -> ratatoskr_sys::Output {
        ratatoskr_sys::Output {
            code: Some(1),
            stderr: "iptables: No chain/target/match by that name.\n".into(),
            ..ratatoskr_sys::Output::default()
        }
    }

    /// A router without our DNAT chain.
    fn bare_router() -> FakeRunner {
        let mut fake = FakeRunner::default();
        fake.replies
            .push(("iptables -t nat -S RATATOSKR_DNAT".into(), no_chain()));
        fake
    }

    /// A daemon without threads, keeping its files under `root`.
    fn daemon_with(root: &std::path::Path, cfg: Config, runner: FakeRunner) -> Arc<Shared> {
        let paths = Paths::under(root);
        for d in [&paths.config_dir, &paths.upload_dir, &paths.run_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let d = Shared::new(
            paths,
            Arc::new(runner),
            (cfg, String::new()),
            Arc::new(AtomicBool::new(false)),
        );
        *lock_of(&d.phase) = "running";
        d
    }

    /// Puts `cfg` in effect as a reload would, without a config file.
    fn put(d: &Shared, cfg: Config) {
        let gens = d.gens_for(&cfg, "");
        d.set_config(cfg, String::new(), gens);
    }

    fn daemon(root: &std::path::Path, cfg: Config) -> Arc<Shared> {
        daemon_with(root, cfg, bare_router())
    }

    /// Waits for the target checks a DNAT write started in the background
    /// (they write the status file).
    fn settle_down(d: &Shared) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while d.probing.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(20));
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("ratatoskr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn an_unreadable_nvram_keeps_the_wan() {
        let root = temp_root("nvram-down");
        let mut fake = bare_router();
        fake.nvram.insert("wan0_proto".into(), "pppoe".into());
        fake.nvram.insert("wan0_pppoe_ifname".into(), "ppp0".into());
        let fake = Arc::new(fake);
        let paths = Paths::under(&root);
        let d = Shared::new(paths, fake.clone(), (Config::default(), String::new()), Arc::default());
        let cfg = d.config();
        assert!(d.refresh_wan(&cfg));
        assert_eq!(*lock_of(&d.wan), "ppp0");
        // Out of memory: `nvram` cannot start. The WAN stays.
        fake.nvram_down.store(true, Ordering::SeqCst);
        assert!(!d.refresh_wan(&cfg));
        assert!(!d.refresh_wan(&cfg));
        assert_eq!(*lock_of(&d.wan), "ppp0");
        assert!(lock_of(&d.wan_error).contains("os error 12"));
        fake.nvram_down.store(false, Ordering::SeqCst);
        assert!(!d.refresh_wan(&cfg));
        assert!(lock_of(&d.wan_error).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn done(a: SocketAddrV4, finished: u64) -> EventRecord {
        EventRecord {
            addr: Some(a),
            ok: true,
            finished,
            ..EventRecord::default()
        }
    }

    /// The session of `id` holds `a`; returns `w` stamped for it.
    fn hold(d: &Shared, id: &str, a: SocketAddrV4, w: Work) -> Work {
        lock_of(&d.live).insert(
            id.into(),
            LiveRule {
                phase: "mapped",
                mapped: Some(a),
                epoch: 7,
                ..LiveRule::default()
            },
        );
        d.stamp(id, w, 7)
    }

    fn idle_worker(d: &Shared, id: &str) -> Receiver<Work> {
        let (tx, rx) = mpsc::channel();
        lock_of(&d.workers).insert(
            id.into(),
            Worker {
                tx,
                handle: thread::spawn(|| {}),
            },
        );
        rx
    }

    fn json_cfg(v: serde_json::Value) -> Config {
        serde_json::from_value(v).unwrap()
    }

    fn sent_ok(attempts: u32) -> Sent {
        Sent {
            result: Ok(String::new()),
            attempts,
            code: "",
        }
    }

    fn sent_err(e: &str, attempts: u32) -> Sent {
        Sent {
            result: Err(e.into()),
            attempts,
            code: "send_failed",
        }
    }

    /// A check of `app` as the upkeep would queue it now.
    fn job(d: &Shared, app: &str) -> AppJob {
        let rev = app_rev(d.config().app(app).unwrap(), &d.gens());
        let mut live = lock_of(&d.app_live);
        let l = live.entry(app.into()).or_default();
        l.req_gen += 1;
        AppJob {
            app: app.into(),
            rev,
            req_gen: l.req_gen,
        }
    }

    fn message(title: &str) -> Message {
        Message {
            title: title.into(),
            body: "b".into(),
            data: serde_json::Value::Null,
            vars: crate::template::Vars::default(),
            carried: crate::actions::Carried::default(),
        }
    }

    #[test]
    fn restart_runs_the_actions_of_an_unfinished_mapping() {
        let root = temp_root("unfinished");
        let (a, b) = (addr(1), addr(2));
        let work = |d: &Shared, w, now, busy| d.note_mapping("r", w, now, busy).0;
        {
            let d = daemon(&root, Config::default());
            assert_eq!(work(&d, a, 100, false), Some(Work::new("mapped", a, None)));
        }
        // Stopped before the first event: the next start runs it.
        let d = daemon(&root, Config::default());
        assert_eq!(work(&d, a, 150, false), Some(Work::new("mapped", a, None)));
        let finish = |d: &Shared, at, finished| {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.completed_gen = rs.mapping_gen;
            rs.record_event(done(at, finished));
        };
        finish(&d, a, 160);
        assert_eq!(d.note_mapping("r", a, 170, false), (None, "same".into()), "finished");
        // The mapping changes and is saved; the daemon stops before the event.
        assert_eq!(work(&d, b, 200, false), Some(Work::new("changed", b, Some(a))));
        drop(d);

        let d = daemon(&root, Config::default());
        assert_eq!(d.note_mapping("r", b, 300, true), (None, "busy".into()));
        assert_eq!(work(&d, b, 300, false), Some(Work::new("changed", b, Some(a))));
        finish(&d, b, 310);
        assert_eq!(work(&d, b, 400, false), None);
        // A failed event is the retry's job, with its backoff.
        lock_of(&d.state).rule_mut("r").record_event(EventRecord {
            ok: false,
            ..done(b, 500)
        });
        assert_eq!(work(&d, b, 501, false), None);
        assert_eq!(work(&d, b, 500 + RETRY_FIRST, false), Some(Work::new("retry", b, None)));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mapping_that_comes_back_is_not_taken_as_done() {
        let root = temp_root("aba");
        let d = daemon(&root, Config::default());
        let (a, b) = (addr(1), addr(2));
        assert!(d.note_mapping("r", a, 100, false).0.is_some());
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.completed_gen = rs.mapping_gen;
            rs.record_event(done(a, 110));
        }
        // B arrives and its run never finishes; then A comes back.
        assert!(d.note_mapping("r", b, 200, false).0.is_some());
        let back = d.note_mapping("r", a, 300, false).0.unwrap();
        assert_eq!((back.kind, back.old), ("changed", Some(b)));
        // A restart still sees the new A as unfinished.
        drop(d);
        let d = daemon(&root, Config::default());
        assert_eq!(d.note_mapping("r", a, 400, false).1, "queued:changed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_event_cut_short_by_stop_is_not_recorded() {
        let root = temp_root("stopping");
        let d = daemon(&root, crate::config::tests::sample());
        let a = addr(1);
        let w = d.note_mapping("plex", a, 100, false).0.unwrap();
        let w = hold(&d, "plex", a, w);
        d.stop.store(true, Ordering::Relaxed);
        d.run_event("plex", &w);
        assert!(lock_of(&d.state).rules["plex"].events.is_empty());
        d.stop.store(false, Ordering::Relaxed);
        assert_eq!(
            d.note_mapping("plex", a, 200, false).0,
            Some(Work::new("mapped", a, None)),
            "runs again"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stale_work_is_dropped_at_dequeue() {
        let root = temp_root("stale");
        let d = daemon(&root, crate::config::tests::sample());
        let a = addr(1);
        let w = d.note_mapping("plex", a, 100, false).0.unwrap();
        let w = hold(&d, "plex", a, w);
        // A new session started after the work was queued.
        lock_of(&d.live).get_mut("plex").unwrap().epoch = 8;
        let (tx, rx) = mpsc::channel();
        tx.send(w.clone()).unwrap();
        drop(tx);
        d.worker("plex", &rx);
        assert!(lock_of(&d.state).rules["plex"].events.is_empty());
        assert_eq!(lock_of(&d.live)["plex"].trigger, "stale");
        // A newer mapping replaced it.
        let w = hold(&d, "plex", a, w);
        assert!(d.is_healthy("plex", &w));
        d.note_mapping("plex", addr(2), 200, false);
        assert!(!d.is_current("plex", &w));
        // The rule's settings changed.
        let w = hold(&d, "plex", addr(2), Work::new("changed", addr(2), None));
        let mut cfg = (*d.config()).clone();
        cfg.rules[0].timeout = 9;
        put(&d, cfg);
        assert!(!d.is_current("plex", &w));
        // The session lost its mapping: current, but not healthy.
        let w = hold(&d, "plex", addr(2), Work::new("changed", addr(2), None));
        assert!(d.is_healthy("plex", &w));
        lock_of(&d.live).get_mut("plex").unwrap().phase = "failing";
        assert!(d.is_current("plex", &w) && !d.is_healthy("plex", &w));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn resync_needs_a_current_mapping_and_a_worker() {
        let root = temp_root("resync");
        let d = daemon(&root, crate::config::tests::sample());
        assert_eq!(d.resync("plex").code, "no_rule");
        let rx = idle_worker(&d, "plex");
        assert_eq!(d.resync("plex").code, "no_mapping");
        let a = addr(1);
        d.note_mapping("plex", a, 100, false);
        // Saved, but the session does not hold it now.
        assert_eq!(d.resync("plex").code, "no_mapping");
        hold(&d, "plex", a, Work::new("mapped", a, None));
        assert!(d.resync("plex").ok);
        assert_eq!(rx.try_recv().unwrap().kind, "resync");
        drop(rx);
        assert_eq!(d.resync("plex").code, "queue_failed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn checks_only_the_connections_that_are_due() {
        let root = temp_root("checks");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "apps": [
                {"id": "qb", "type": "qbittorrent", "url": "http://127.0.0.1:1", "interval": 60},
                {"id": "ds", "type": "downloadstation", "url": "http://127.0.0.1:1", "interval": 0}
            ],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "dnat": {"mode": "fixed", "host": "127.0.0.1", "port": 1},
                "steps": [
                    {"id": "q", "type": "app", "app": "qb", "stage": "sync"},
                    {"id": "d", "type": "app", "app": "ds", "stage": "sync"}
                ]
            }]
        }));
        let d = daemon(&root, cfg);
        let a = addr(1);
        {
            let mut st = lock_of(&d.state);
            st.rule_mut("r").record_mapping(a, 100);
            st.rule_mut("r").record_event(done(a, 110));
        }
        hold(&d, "r", a, Work::new("mapped", a, None));
        let rx = idle_worker(&d, "r");

        let cfg = d.config();
        d.schedule_checks(&cfg);
        assert!(rx.try_recv().is_err(), "the first check waits one interval");
        let due = lock_of(&d.app_live)["qb"].next_due;
        assert!(due > 0);
        lock_of(&d.app_live).get_mut("qb").unwrap().next_due = time::now() - 1;
        d.schedule_checks(&cfg);
        let w = rx.try_recv().unwrap();
        let apps: Vec<&str> = w.apps.iter().map(|j| j.app.as_str()).collect();
        assert_eq!((w.kind, apps.as_slice()), ("check", ["qb"].as_slice()));
        assert_eq!(lock_of(&d.app_live)["qb"].checked, 0, "queued is not checked");

        d.reconcile_rule("r", &w);
        let live = lock_of(&d.app_live).clone();
        assert!(!live["qb"].error.is_empty(), "qb was read");
        assert!(live["qb"].checked > 0);
        assert_eq!(live["ds"].checked, 0, "ds (interval 0) was not read");
        assert_eq!(live["ds"].next_due, 0);

        let mut changed = (*cfg).clone();
        changed.apps[0].name = "renamed".into();
        let req_gen = lock_of(&d.app_live)["qb"].req_gen;
        d.forget_changed(&cfg, &changed, &d.gens_for(&changed, ""));
        let live = lock_of(&d.app_live).clone();
        assert_eq!(live["qb"].checked, 0, "a changed connection starts over");
        assert!(
            live["qb"].req_gen > req_gen,
            "a check queued for the old connection never counts"
        );
        assert!(
            live["ds"].next_due == 0 && live.contains_key("ds"),
            "an unchanged one keeps its state"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Answers every HTTP request with `status` until dropped.
    fn answer_all(status: u16) -> (u16, Arc<AtomicU64>) {
        answer_sequence(status, status)
    }

    fn answer_sequence(first: u16, later: u16) -> (u16, Arc<AtomicU64>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&hits);
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let status = if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    first
                } else {
                    later
                };
                let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
                let mut buf = [0u8; 8192];
                let _ = s.read(&mut buf);
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (port, hits)
    }

    #[test]
    fn an_auth_failure_in_reconciliation_pauses_at_once_and_alerts_once() {
        let root = temp_root("authcheck");
        let (port, _) = answer_all(401);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["w"], "failure": true},
            "channels": [{"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/", "method": "POST"}],
            "apps": [{"id": "qb", "type": "qbittorrent", "url": format!("http://127.0.0.1:{port}"),
                      "username": "u", "password": "p", "interval": 60}],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "dnat": {"mode": "fixed", "host": "127.0.0.1", "port": 1},
                "steps": [{"id": "q", "type": "app", "app": "qb", "stage": "sync"}]
            }]
        }));
        let d = daemon(&root, cfg);
        let (tx, notes) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(1);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(
            &d,
            "r",
            a,
            Work {
                apps: vec![job(&d, "qb")],
                ..Work::new("check", a, None)
            },
        );
        d.reconcile_rule("r", &w);
        assert_eq!(lock_of(&d.state).pause_gen("qb"), Some(1));
        let sent: Vec<Note> = notes.try_iter().collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].kind, "auth");
        // Paused now: not read again, no second alert.
        d.reconcile_rule("r", &w);
        assert_eq!(notes.try_iter().count(), 0);
        // A resume for an older pause does nothing.
        let r = d.resume("qb", Some(0));
        assert_eq!(r.data.as_ref().unwrap()["stale"], true);
        assert_eq!(lock_of(&d.state).pause_gen("qb"), Some(1));
        let r = d.resume("qb", Some(1));
        assert_eq!(r.data.as_ref().unwrap()["resumed"], true);
        assert_eq!(lock_of(&d.state).pause_gen("qb"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A daemon for `cfg` saved as the config file with its record, as a
    /// start reads it: target identities hold across restarts.
    fn saved_daemon(root: &std::path::Path, cfg: Config) -> Arc<Shared> {
        let paths = Paths::under(root);
        for dir in [&paths.config_dir, &paths.upload_dir, &paths.run_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        if read_config(&paths).map(|(c, _)| c).ok().as_ref() != Some(&cfg) {
            config::write_config(&paths, &cfg, config::Write::default()).unwrap();
        }
        let (cfg, sha) = read_config(&paths).unwrap();
        let d = Shared::new(
            paths,
            Arc::new(bare_router()),
            (cfg, sha),
            Arc::new(AtomicBool::new(false)),
        );
        *lock_of(&d.phase) = "running";
        d
    }

    /// Rule `r`'s failure `key` (a new incident), accepted by `took` at
    /// their current targets.
    fn failed_to(d: &Shared, key: &str, took: &[&str]) -> u64 {
        let gens = d.gens();
        let mut st = lock_of(&d.state);
        st.incident_seq += 1;
        let id = st.incident_seq;
        st.rule_mut("r").failure = Some(Incident {
            id,
            key: key.into(),
            channels: took.iter().map(|c| ((*c).to_owned(), "delivered".to_owned())).collect(),
            targets: took.iter().map(|c| ((*c).to_owned(), gens.channel(c))).collect(),
            ..Incident::default()
        });
        id
    }

    /// An ended outage of rule `r` whose `down` reached `took`; returns its
    /// ID.
    fn ended(d: &Shared, took: &[&str]) -> u64 {
        let gens = d.gens();
        let mut st = lock_of(&d.state);
        st.incident_seq += 1;
        let id = st.incident_seq;
        st.rule_mut("r").settling.push(Incident {
            id,
            since: 1,
            channels: took.iter().map(|c| ((*c).to_owned(), "delivered".to_owned())).collect(),
            targets: took.iter().map(|c| ((*c).to_owned(), gens.channel(c))).collect(),
            attempts: 1,
            recovered: Some(600),
            ..Incident::default()
        });
        drop(st);
        lock_of(&d.claimed).insert(id);
        id
    }

    #[test]
    fn a_failure_note_keeps_each_channel_until_it_has_a_receipt() {
        let root = temp_root("pending");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [{"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/", "method": "POST"}],
            "rules": [{"id": "r", "enabled": true, "proto": "tcp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let fid = failed_to(&d, "failure|k", &[]);
        if let Some(f) = lock_of(&d.state).rule_mut("r").failure.as_mut() {
            f.channels.insert("w".into(), "pending".into());
            f.targets.insert("w".into(), d.gens().channel("w"));
        }
        let mut out = Outgoing::new("failure", message("t"));
        out.incident = fid;
        d.send_note(&cfg, "r", &["w".into()], out).unwrap();
        let note = rx.try_recv().unwrap();
        assert_eq!(lock_of(&d.state).pending.len(), 1);
        drop(d);
        // Not delivered before a restart: the next start sends it again.
        let d = saved_daemon(&root, cfg);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        let again = rx.try_recv().unwrap();
        assert_eq!(again.id, note.id);
        let state = |d: &Shared| lock_of(&d.state).rules["r"].failure.as_ref().unwrap().channels["w"].clone();
        // Every channel failed: a repeat of the failure goes again.
        d.note_done(&again, vec![sent_err("down", 4)]);
        assert!(lock_of(&d.state).pending.is_empty());
        assert_eq!(state(&d), "failed");
        let n = lock_of(&d.notice).clone().unwrap();
        assert_eq!(
            (n.ok, n.channels[0].state, n.channels[0].attempts),
            (false, "failed", 4)
        );
        // A late duplicate receipt changes nothing.
        d.note_done(&again, vec![sent_ok(1)]);
        assert_eq!(state(&d), "failed");
        // A receipt of an older failure changes nothing either.
        failed_to(&d, "failure|k2", &[]);
        if let Some(f) = lock_of(&d.state).rule_mut("r").failure.as_mut() {
            f.channels.insert("w".into(), "pending".into());
        }
        d.note_done(&again, vec![sent_ok(1)]);
        assert_eq!(state(&d), "pending");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn targets_are_checked_again_after_a_change_or_their_ttl() {
        let local = |l: &std::net::TcpListener| match l.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            std::net::SocketAddr::V6(_) => panic!("bound to IPv4"),
        };
        // A free port: bind, note it, release it.
        let target = local(&std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let forward = |proto| fw::Forward {
            rule: "r".into(),
            iface: "ppp0".into(),
            proto,
            port: 41000,
            target,
        };
        let plan = fw::Plan {
            forwards: vec![forward(Proto::Tcp)],
        };
        let seen = Mutex::new(BTreeMap::new());
        let ok = |seen: &Mutex<BTreeMap<String, TargetCheck>>| lock_of(seen)["r"].ok;
        let revs = BTreeMap::from([("r".to_owned(), 1)]);
        probe_targets(&seen, &plan, &revs, &|_, _| true);
        assert!(!ok(&seen));

        // The app starts listening after the DNAT switch.
        let app = std::net::TcpListener::bind(target).unwrap();
        probe_targets(&seen, &plan, &revs, &|_, _| true);
        assert!(ok(&seen));

        // A good result is kept for its TTL.
        drop(app);
        probe_targets(&seen, &plan, &revs, &|_, _| true);
        assert!(ok(&seen));
        // Not past it, and not for another revision of the rule.
        lock_of(&seen).get_mut("r").unwrap().at -= TARGET_TTL;
        probe_targets(&seen, &plan, &revs, &|_, _| true);
        assert!(!ok(&seen));
        let app = std::net::TcpListener::bind(target).unwrap();
        probe_targets(&seen, &plan, &revs, &|_, _| true);
        drop(app);
        probe_targets(&seen, &plan, &BTreeMap::from([("r".to_owned(), 2)]), &|_, _| true);
        assert!(!ok(&seen));

        let udp = fw::Plan {
            forwards: vec![forward(Proto::Udp)],
        };
        probe_targets(&seen, &udp, &revs, &|_, _| true);
        assert!(lock_of(&seen).is_empty(), "UDP rules have no check");
        // The target changed while it was checked: the result is not kept.
        assert!(!probe_targets(&seen, &plan, &revs, &|_, _| false));
        assert!(lock_of(&seen).is_empty());
    }

    #[test]
    fn retry_backs_off() {
        let mut rs = RuleState::default();
        assert!(!retry_due(&rs, addr(1), 10_000));
        rs.record_event(EventRecord {
            addr: Some(addr(1)),
            ok: false,
            finished: 1000,
            ..EventRecord::default()
        });
        assert!(!retry_due(&rs, addr(1), 1000 + RETRY_FIRST - 1));
        assert!(retry_due(&rs, addr(1), 1000 + RETRY_FIRST));
        assert!(!retry_due(&rs, addr(2), 1_000_000), "only for the current mapping");
        rs.record_event(EventRecord {
            addr: Some(addr(1)),
            ok: false,
            finished: 2000,
            ..EventRecord::default()
        });
        assert!(!retry_due(&rs, addr(1), 2000 + RETRY_FIRST));
        assert!(retry_due(&rs, addr(1), 2000 + 2 * RETRY_FIRST));
        rs.record_event(EventRecord {
            addr: Some(addr(1)),
            ok: true,
            finished: 3000,
            ..EventRecord::default()
        });
        assert!(!retry_due(&rs, addr(1), 1_000_000));
    }

    #[test]
    fn merge_keeps_real_changes() {
        let a = Work::new("changed", addr(1), Some(addr(0)));
        let b = Work::new("retry", addr(2), None);
        assert_eq!(merge(a, b), Work::new("changed", addr(2), Some(addr(0))));
        let c = Work::new("resync", addr(1), None);
        let d = Work::new("changed", addr(3), Some(addr(1)));
        assert_eq!(merge(c, d).kind, "changed");
        // A reconciliation check never replaces real work, and yields to it.
        let e = Work::new("changed", addr(4), None);
        assert_eq!(merge(e.clone(), Work::new("check", addr(4), None)), e);
        assert_eq!(merge(Work::new("check", addr(4), None), e.clone()), e);
        // Two checks check the connections of both.
        let check = |apps: &[&str]| Work {
            apps: apps
                .iter()
                .map(|&a| AppJob {
                    app: a.into(),
                    rev: 0,
                    req_gen: 0,
                })
                .collect(),
            ..Work::new("check", addr(4), None)
        };
        // The newer request for a connection replaces the older one.
        assert_eq!(merge(check(&["qb"]), check(&["ds", "qb"])), check(&["ds", "qb"]));
        // The newest stamp wins.
        let newer = Work {
            session: 2,
            mapping_gen: 3,
            ..Work::new("retry", addr(5), None)
        };
        let m = merge(Work::new("changed", addr(4), None), newer);
        assert_eq!((m.session, m.mapping_gen), (2, 3));
    }

    fn follow(cfg: &mut Config) {
        cfg.rules[0].dnat = crate::config::Dnat {
            mode: DnatMode::Follow,
            host: "192.168.77.8".into(),
            port: 0,
        };
    }

    #[test]
    fn plan_uses_confirmed_ports() {
        let mut cfg = crate::config::tests::sample();
        follow(&mut cfg);
        let mut st = State::default();
        assert!(
            plan(&cfg, &st, "ppp0", &Gens::default()).forwards.is_empty(),
            "follow without a confirmed port"
        );
        st.rule_mut(&cfg.rules[0].id).confirmed_port = Some(40001);
        assert!(
            plan(&cfg, &st, "ppp0", &Gens::default()).forwards.is_empty(),
            "a confirmation for nothing in particular never counts"
        );
        st.rule_mut(&cfg.rules[0].id).confirmed_for = confirm_key(&cfg, &cfg.rules[0], &Gens::default());
        let p = plan(&cfg, &st, "ppp0", &Gens::default());
        assert_eq!(p.forwards[0].iface, "ppp0");
        assert_eq!(p.forwards[0].target, "192.168.77.8:40001".parse().unwrap());
        cfg.rules[0].interface = "wan1".into();
        st.rule_mut(&cfg.rules[0].id).confirmed_for = confirm_key(&cfg, &cfg.rules[0], &Gens::default());
        assert_eq!(
            plan(&cfg, &st, "ppp0", &Gens::default()).forwards[0].iface,
            "wan1",
            "a rule's own interface"
        );
        // A port confirmed for another target does not count.
        st.rule_mut(&cfg.rules[0].id).confirmed_for = "tcp|41002|192.168.77.9|".into();
        assert!(plan(&cfg, &st, "ppp0", &Gens::default()).forwards.is_empty());
        st.rule_mut(&cfg.rules[0].id).confirmed_for = confirm_key(&cfg, &cfg.rules[0], &Gens::default());
        assert_eq!(plan(&cfg, &st, "ppp0", &Gens::default()).forwards.len(), 1);
        cfg.rules[0].enabled = false;
        assert!(plan(&cfg, &st, "ppp0", &Gens::default()).forwards.is_empty());
    }

    #[test]
    fn a_changed_target_voids_the_confirmed_port() {
        let root = temp_root("voids");
        let mut old = crate::config::tests::sample();
        follow(&mut old);
        let d = daemon(&root, old.clone());
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("plex");
            rs.record_mapping(addr(1), 100);
            rs.completed_gen = rs.mapping_gen;
            rs.confirmed_port = Some(40001);
            rs.confirmed_for = confirm_key(&old, &old.rules[0], &d.gens());
            st.rule_mut("gone").confirmed_port = Some(1);
        }
        assert!(
            d.forget_changed(&old, &old, &d.gens_for(&old, "")).is_empty(),
            "nothing changed"
        );
        assert!(!lock_of(&d.state).rules.contains_key("gone"), "removed rules go");
        let mut new = old.clone();
        new.rules[0].dnat.host = "192.168.77.9".into();
        assert_eq!(d.forget_changed(&old, &new, &d.gens_for(&new, "")), ["plex"]);
        let st = lock_of(&d.state).clone();
        let rs = &st.rules["plex"];
        assert_eq!((rs.confirmed_port, rs.confirmed_for.as_str()), (None, ""));
        assert!(rs.unfinished(addr(1)), "its pipeline runs again");
        let on_disk = State::load(&d.paths.state()).unwrap();
        assert_eq!(on_disk.rules["plex"].confirmed_port, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The nat table holding exactly `plan`.
    fn table(plan: &fw::Plan) -> FakeRunner {
        let mut chain = String::from("-N RATATOSKR_DNAT\n");
        let mut pre = String::from("-P PREROUTING ACCEPT\n");
        for f in &plan.forwards {
            let p = f.proto.as_str();
            chain.push_str(&format!(
                "-A RATATOSKR_DNAT -i {} -p {p} -m {p} --dport {} -j DNAT --to-destination {}\n",
                f.iface, f.port, f.target
            ));
            pre.push_str(&format!("-A PREROUTING -i {} -j RATATOSKR_DNAT\n", f.iface));
        }
        let ok = |stdout: String| ratatoskr_sys::Output {
            code: Some(0),
            stdout,
            ..ratatoskr_sys::Output::default()
        };
        let mut fake = FakeRunner::default();
        fake.nvram.insert("wan0_ifname".into(), "ppp0".into());
        fake.replies
            .push(("iptables -t nat -S RATATOSKR_DNAT".into(), ok(chain)));
        fake.replies.push(("iptables -t nat -S PREROUTING".into(), ok(pre)));
        fake
    }

    #[test]
    fn a_failed_dnat_switch_keeps_the_old_port() {
        let root = temp_root("switch");
        let mut cfg = crate::config::tests::sample();
        follow(&mut cfg);
        let mut st = State::default();
        st.rule_mut("plex").confirmed_port = Some(40001);
        st.rule_mut("plex").confirmed_for = confirm_key(&cfg, &cfg.rules[0], &Gens::default());
        // The table holds the forward to 40001 and never takes another.
        let fake = table(&plan(&cfg, &st, "ppp0", &Gens::default()));
        let d = daemon_with(&root, cfg, fake);
        *lock_of(&d.wan) = "ppp0".into();
        *lock_of(&d.state) = st;
        let a = addr(40001);
        lock_of(&d.state).rule_mut("plex").record_mapping(a, 100);
        let w = hold(&d, "plex", a, Work::new("mapped", a, None));
        assert_eq!(d.switch("plex", 40001, &w).unwrap(), "192.168.77.8:40001");
        assert!(lock_of(&d.fw).ok);
        let e = d.switch("plex", 40002, &w).unwrap_err();
        assert_eq!(e.reason, "apply_failed");
        assert!(e.message.contains("读回来的不一致"), "{}", e.message);
        assert_eq!(lock_of(&d.state).rules["plex"].confirmed_port, Some(40001));
        assert_eq!(d.applied_target("plex"), Some("192.168.77.8:40001".parse().unwrap()));
        assert!(!lock_of(&d.fw).ok);
        // A run that is no longer current changes nothing.
        lock_of(&d.live).get_mut("plex").unwrap().epoch = 99;
        let e = d.switch("plex", 40001, &w).unwrap_err();
        assert_eq!((e.reason, e.message.as_str()), ("stale", pipeline::STALE));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_taken_port_blocks_the_rule_and_its_dnat() {
        let root = temp_root("conflict");
        let taken = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "a", "enabled": true, "proto": "udp", "local_port": port,
                 "stun_servers": ["127.0.0.1:9"], "timeout": 1,
                 "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 80}},
                {"id": "b", "enabled": true, "proto": "udp", "local_port": 47011,
                 "stun_servers": ["127.0.0.1:9"], "timeout": 1}
            ]
        }));
        let mut fake = bare_router();
        fake.nvram.insert("vts_enable_x".into(), "1".into());
        fake.nvram
            .insert("vts_rulelist".into(), "<nas>47011>192.168.77.2>47011>UDP>".into());
        let d = daemon_with(&root, cfg.clone(), fake);
        d.reconcile();
        assert!(lock_of(&d.tasks).is_empty(), "neither starts");
        let blocked = lock_of(&d.blocked).clone();
        assert!(blocked["a"].contains("已被占用"), "{}", blocked["a"]);
        assert!(blocked["b"].contains("nas"), "{}", blocked["b"]);
        assert_eq!(lock_of(&d.live)["a"].phase, "conflict");
        let st = lock_of(&d.state).clone();
        assert!(d.want(&cfg, &st, "ppp0", None).forwards.is_empty(), "no DNAT");
        let e = d.fixed_state("a", &Work::new("mapped", addr(1), None)).unwrap_err();
        assert_eq!(e.reason, "conflict");
        assert!(e.message.contains("已被占用"), "{}", e.message);
        drop(taken);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_broken_state_file_is_kept_and_follow_dnat_stays() {
        let root = temp_root("broken");
        let mut cfg = crate::config::tests::sample();
        follow(&mut cfg);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.state(), b"{not json").unwrap();
        let d = daemon(&root, cfg.clone());
        let p = lock_of(&d.persist).clone();
        assert!(!p.degraded.is_empty());
        let kept: Vec<_> = std::fs::read_dir(&paths.config_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("state.json.bad-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read(kept[0].path()).unwrap(), b"{not json");
        // The table forwards the rule's port; without history it stays.
        let live = fw::Live {
            chain_exists: true,
            forwards: vec![("ppp0".into(), Proto::Tcp, 41002, "192.168.77.8:40001".parse().unwrap())],
            ..fw::Live::default()
        };
        let st = lock_of(&d.state).clone();
        let want = d.want(&cfg, &st, "ppp0", Some(&live));
        assert_eq!(want.forwards.len(), 1);
        assert_eq!(want.forwards[0].target, "192.168.77.8:40001".parse().unwrap());
        // A forward to another host is not ours to keep.
        let other = fw::Live {
            forwards: vec![("ppp0".into(), Proto::Tcp, 41002, "192.168.77.9:1".parse().unwrap())],
            ..live
        };
        assert!(d.want(&cfg, &st, "ppp0", Some(&other)).forwards.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn events_wait_while_the_state_cannot_be_saved() {
        let root = temp_root("persist");
        let d = daemon(&root, crate::config::tests::sample());
        let a = addr(1);
        lock_of(&d.state).rule_mut("plex").record_mapping(a, 100);
        // A directory where the state file goes: every save fails.
        std::fs::create_dir_all(d.paths.state().join("x")).unwrap();
        assert!(!d.save_state());
        assert!(!lock_of(&d.persist).ok);
        let w = hold(&d, "plex", a, Work::new("mapped", a, None));
        d.run_event("plex", &w);
        assert!(lock_of(&d.state).rules["plex"].events.is_empty());
        assert_eq!(lock_of(&d.live)["plex"].trigger, "blocked:persist");
        assert!(!d.snapshot().persist.ok);
        std::fs::remove_dir_all(d.paths.state()).unwrap();
        assert!(d.save_state());
        assert!(d.snapshot().persist.ok);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_ping_and_status_answer_while_starting() {
        let root = temp_root("starting");
        let d = daemon(&root, Config::default());
        *lock_of(&d.phase) = "starting";
        let r = d.dispatch(Request::Ping);
        let data = r.data.unwrap();
        assert_eq!(
            (data["phase"].as_str(), data["boot_id"].as_str()),
            (Some("starting"), Some(d.boot_id.as_str()))
        );
        assert_eq!(d.boot_id.len(), 16);
        assert!(d.dispatch(Request::Status).ok);
        assert_eq!(d.dispatch(Request::Reload).code, "starting");
        assert_eq!(d.dispatch(Request::FwApply).code, "starting");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn validation_with_one_server_warns() {
        let mut cfg = crate::config::tests::sample();
        cfg.general.validate = true;
        cfg.rules[0].stun_servers = vec!["a:1".into()];
        let q = quorum(&cfg, &cfg.rules[0]);
        assert_eq!((q.need, q.servers), (1, 1));
        assert!(!q.warning.is_empty());
        cfg.rules[0].stun_servers = vec!["a:1".into(), "b:1".into()];
        let q = quorum(&cfg, &cfg.rules[0]);
        assert_eq!((q.need, q.servers, q.warning.as_str()), (2, 2, ""));
    }

    #[test]
    fn reload_reports_the_sessions_it_starts() {
        let root = temp_root("reload");
        // Unreachable servers: the sessions start and fail, nothing leaves the host.
        let mut cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "a", "enabled": true, "proto": "udp", "local_port": 47001, "stun_servers": ["127.0.0.1:9"], "timeout": 1},
                {"id": "b", "enabled": true, "proto": "udp", "local_port": 47002, "stun_servers": ["127.0.0.1:9"], "timeout": 1}
            ]
        }));
        let d = daemon(&root, Config::default());
        lock_of(&d.state).rule_mut("a").record_mapping(addr(1), 100);
        lock_of(&d.state).seq = 41;
        let reload = |cfg: &Config| {
            cfg.save(&d.paths.config()).unwrap();
            d.reload()
                .unwrap()
                .into_iter()
                .map(|s| (s.id, s.session, s.saved, s.seq))
                .collect::<Vec<_>>()
        };

        let first = reload(&cfg);
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].0.as_str(), first[0].2, first[0].3), ("a", Some(addr(1)), 41));
        assert_eq!((first[1].0.as_str(), first[1].2), ("b", None));
        assert_eq!(reload(&cfg), vec![], "nothing changed");

        cfg.rules[1].local_port = 47003;
        let next = reload(&cfg);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].0, "b");
        assert!(next[0].1 > first[1].1, "a new session");
        let status = serde_json::to_value(d.snapshot()).unwrap();
        assert_eq!(status["rules"][1]["session"], next[0].1);

        // The sessions write the status as they end: wait for them.
        let tasks: Vec<Task> = std::mem::take(&mut *lock_of(&d.tasks)).into_values().collect();
        for t in &tasks {
            let _ = t.ctl.send(Ctl::Stop);
        }
        for t in tasks {
            join_until(t.handle, Instant::now() + Duration::from_secs(5));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Accepts one HTTP request with a JSON body and returns its text.
    fn accept_one(listener: std::net::TcpListener) -> thread::JoinHandle<String> {
        use std::io::{Read, Write};
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            while !String::from_utf8_lossy(&req).ends_with('}') {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "connection closed early");
                req.extend_from_slice(&buf[..n]);
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            String::from_utf8_lossy(&req).into_owned()
        })
    }

    #[test]
    fn recovery_and_stun_up_fold_into_a_notify_step() {
        let root = temp_root("fold");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = accept_one(listener);
        // The notify step reaches `a`; `b` refuses.
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["a", "b"], "failure": true, "up": true},
            "channels": [
                {"id": "a", "type": "webhook", "url": format!("http://127.0.0.1:{port}/"), "method": "POST"},
                {"id": "b", "type": "webhook", "url": "http://127.0.0.1:9/", "method": "POST"}
            ],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "steps": [{"id": "n", "type": "notify", "stage": "notify", "retries": 0}]
            }]
        }));
        let d = daemon(&root, cfg);
        let (a, old) = (addr(2), addr(1));
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.record_mapping(a, 100);
            rs.record_event(EventRecord {
                kind: "changed".into(),
                old: Some(old),
                ok: false,
                ..done(a, 110)
            });
        }
        failed_to(&d, &format!("failure|{a}|sync:x"), &["a", "b"]);
        let down = ended(&d, &["a", "b"]);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);

        let w = hold(
            &d,
            "r",
            a,
            Work {
                down_for: 600,
                down_to: vec!["a".into(), "b".into()],
                downs: vec![down],
                ..Work::new("retry", a, None)
            },
        );
        d.run_event("r", &w);
        let step = server.join().unwrap();
        assert!(step.contains("同步已恢复") && step.contains("10 分钟"), "{step}");
        let notes: Vec<Note> = rx.try_iter().collect();
        let sent: Vec<(&str, Vec<&str>)> = notes
            .iter()
            .map(|n| {
                (
                    n.msg.data["notice"].as_str().unwrap(),
                    n.channels.iter().map(|c| c.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(sent, [("success", vec!["b"]), ("up", vec!["b"])]);
        assert!(notes[0].msg.title.contains("同步已恢复"), "{}", notes[0].msg.title);
        assert!(
            notes[0].msg.body.contains(&old.to_string()),
            "the retried event's old address"
        );
        check_fold_receipts(&d, &notes);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The fold test, after the run: the event says what is queued, and
    /// each receipt settles its part.
    fn check_fold_receipts(d: &Shared, notes: &[Note]) {
        {
            let st = lock_of(&d.state);
            let rs = &st.rules["r"];
            assert!(rs.events[0].ok, "a failed notification does not fail the event");
            let n = rs.events[0].steps.iter().find(|s| s.id == "n").unwrap();
            assert_eq!(n.status, "failed");
            assert_eq!(rs.events[0].notice, "已排队", "not notified before a receipt");
            assert!(rs.events[0].seq > 0);
            assert_eq!(rs.completed_gen, rs.mapping_gen);
            assert_eq!(rs.failure.as_ref().unwrap().recovered, Some(0), "the failure is over");
            assert!(rs.settling.is_empty(), "the event settles the outage it carries");
            assert!(lock_of(&d.claimed).is_empty());
            assert_eq!(st.pending.len(), 2, "the step's own notes are gone once it ran");
            assert!(st.pending.iter().all(|p| p.event_seq == rs.events[0].seq));
            let nd = &rs.events[0].notice_delivery;
            assert_eq!(nd.len(), 2);
            assert_eq!((nd[0].kind.as_str(), nd[0].state.as_str()), ("success", "queued"));
            assert_eq!(nd[0].merged, ["a"]);
            assert_eq!(
                (nd[0].channels[0].id.as_str(), nd[0].channels[0].state.as_str()),
                ("b", "pending")
            );
            assert_eq!(
                (nd[1].kind.as_str(), nd[1].merged.as_slice()),
                ("up", ["a".to_owned()].as_slice())
            );
        }
        let rev = lock_of(&d.state).rules["r"].events[0].rev;
        d.note_done(&notes[0], vec![sent_ok(1)]);
        {
            let st = lock_of(&d.state);
            let rs = &st.rules["r"];
            assert_eq!(st.pending.len(), 1);
            let ev = &rs.events[0];
            assert_eq!(ev.rev, rev + 1, "a receipt moves the revision");
            assert_eq!(ev.notice, "已通知");
            assert_eq!(ev.notice_delivery[0].state, "delivered");
            assert_eq!(ev.notice_delivery[0].channels[0].attempts, 1);
        }
        d.note_done(&notes[1], vec![sent_err("拒绝", 3)]);
        let st = lock_of(&d.state);
        let up = &st.rules["r"].events[0].notice_delivery[1];
        assert_eq!((up.state.as_str(), up.channels[0].state.as_str()), ("failed", "failed"));
        assert_eq!(
            st.rules["r"].events[0].notice, "已通知",
            "the up does not change the summary"
        );
        drop(st);
    }

    #[test]
    fn a_retry_keeps_the_headline_of_the_event_it_retries() {
        let root = temp_root("headline");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = accept_one(listener);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [{"id": "a", "type": "webhook", "url": format!("http://127.0.0.1:{port}/"), "method": "POST"}],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "alerts": {"mode": "off"},
                "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]
            }]
        }));
        let d = daemon(&root, cfg);
        let a = addr(2);
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.record_mapping(a, 100);
            rs.record_event(EventRecord {
                kind: "mapped".into(),
                ok: false,
                ..done(a, 110)
            });
        }
        let w = hold(&d, "r", a, Work::new("retry", a, None));
        d.run_event("r", &w);
        let step = server.join().unwrap();
        assert!(step.contains("已获得公网地址"), "{step}");
        let st = lock_of(&d.state);
        assert_eq!(st.rules["r"].events[0].notice, "");
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A rule `r` with one notify step on the default channels, after a
    /// failed event (see [`failed_to`] for who took its notice).
    fn recovering(root: &std::path::Path, channels: &serde_json::Value, step: serde_json::Value) -> Arc<Shared> {
        let ids: Vec<&str> = channels
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ids, "failure": true, "up": true},
            "channels": channels,
            "rules": [{
                "id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                "steps": [step]
            }]
        }));
        let d = daemon(root, cfg);
        let a = addr(2);
        let mut st = lock_of(&d.state);
        let rs = st.rule_mut("r");
        rs.record_mapping(a, 100);
        rs.record_event(EventRecord {
            kind: "changed".into(),
            ok: false,
            ..done(a, 110)
        });
        drop(st);
        d
    }

    fn hook(id: &str, port: u16) -> serde_json::Value {
        serde_json::json!({"id": id, "type": "webhook", "url": format!("http://127.0.0.1:{port}/"), "method": "POST"})
    }

    /// Runs a retry of `r` with a `down` that reached `down_to`; returns the
    /// notes queued.
    fn recover(d: &Arc<Shared>, down_to: &[&str]) -> Vec<(String, Vec<String>)> {
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        let downs = vec![ended(d, down_to)];
        let w = hold(
            d,
            "r",
            a,
            Work {
                down_for: 600,
                down_to: down_to.iter().map(|c| (*c).to_owned()).collect(),
                downs,
                ..Work::new("retry", a, None)
            },
        );
        d.run_event("r", &w);
        rx.try_iter()
            .map(|n: Note| (n.kind, n.channels.iter().map(|c| c.id.clone()).collect()))
            .collect()
    }

    #[test]
    fn a_recovery_goes_only_where_the_failure_went_and_was_not_told() {
        let root = temp_root("abc");
        let (pa, hits_a) = answer_all(200);
        let (pc, hits_c) = answer_all(200);
        // A took the failure and gets the notify step; B took the failure
        // but refuses the step; C never got the failure.
        let channels = serde_json::json!([hook("a", pa), hook("b", 9), hook("c", pc)]);
        let d = recovering(
            &root,
            &channels,
            serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "retries": 0}),
        );
        failed_to(&d, "failure|x", &["a", "b"]);
        let sent = recover(&d, &["a", "b"]);
        assert_eq!(hits_a.load(Ordering::Relaxed), 1);
        assert_eq!(hits_c.load(Ordering::Relaxed), 1, "C gets the plain success");
        let want: Vec<(String, Vec<String>)> =
            vec![("success".into(), vec!["b".into()]), ("up".into(), vec!["b".into()])];
        assert_eq!(sent, want, "B alone gets the recovery and the up; C gets neither");
        let st = lock_of(&d.state);
        let nd = &st.rules["r"].events[0].notice_delivery;
        assert_eq!(
            (nd[0].kind.as_str(), nd[0].merged.as_slice()),
            ("success", ["a".to_owned()].as_slice())
        );
        assert!(st.rules["r"].events[0].ok, "a failed notice leaves the event ok");
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_template_without_the_recovery_does_not_count_as_one() {
        let root = temp_root("tmpl");
        let (pa, hits) = answer_all(200);
        let channels = serde_json::json!([hook("a", pa)]);
        let step = serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "retries": 0,
                                      "title": "端口 {{port}}", "body": "{{addr}}"});
        let d = recovering(&root, &channels, step);
        failed_to(&d, "failure|x", &["a"]);
        let sent = recover(&d, &["a"]);
        assert_eq!(hits.load(Ordering::Relaxed), 1, "the step went out");
        let want: Vec<(String, Vec<String>)> =
            vec![("success".into(), vec!["a".into()]), ("up".into(), vec!["a".into()])];
        assert_eq!(sent, want, "its text said neither, so both go on their own");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failure_from_before_receipts_gets_no_recovery_broadcast() {
        let root = temp_root("legacy");
        let channels = serde_json::json!([hook("a", 9)]);
        let step = serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "enabled": false});
        let d = recovering(&root, &channels, step);
        // A whole-rule failure mark from an older version is dropped on load.
        let legacy: RuleState =
            serde_json::from_str(r#"{"notified": "failure|x", "notified_to": ["a"], "failure_id": 3}"#).unwrap();
        lock_of(&d.state).rule_mut("r").failure = legacy.failure;
        let sent = recover(&d, &[]);
        assert!(sent.is_empty(), "{sent:?}");
        let st = lock_of(&d.state);
        let rs = &st.rules["r"];
        assert!(rs.events[0].notice_delivery.iter().all(|n| n.kind != "success"));
        assert!(rs.failure.is_none());
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Records the failed event `failed` of rule `r` as a run of `w` would
    /// (no notify stage); returns its seq and the notes it queued.
    fn record_failed(d: &Shared, w: &Work, failed: EventRecord) -> (u64, Vec<u64>) {
        let cfg = d.config();
        let gens = d.gens();
        let rule = &cfg.rules[0];
        let ev = notice::bare_event(rule, &failed.kind, failed.addr);
        let x = notice::Extra::default();
        let (seq, ids, _) = {
            let mut st = lock_of(&d.state);
            d.stage_event(
                &mut st,
                (&cfg, &gens, rule),
                w,
                Recorded::new(&ev, &x, failed, &[], false),
            )
        };
        d.send_staged(&ids);
        (seq, ids)
    }

    fn sync_failed(a: SocketAddrV4, step: &str) -> EventRecord {
        EventRecord {
            kind: "mapped".into(),
            ok: false,
            steps: vec![crate::state::StepResult {
                id: step.into(),
                stage: "sync".into(),
                status: "failed".into(),
                ..crate::state::StepResult::default()
            }],
            ..done(a, 120)
        }
    }

    #[test]
    fn failure_receipts_decide_who_gets_the_recovery() {
        let root = temp_root("receipts");
        let channels = serde_json::json!([hook("a", 9), hook("b", 9)]);
        let step = serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "enabled": false});
        let d = recovering(&root, &channels, step);
        lock_of(&d.state).rule_mut("r").events.clear();
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        let rev_before = lock_of(&d.state).rules["r"].history_rev;
        let (_, ids) = record_failed(&d, &w, sync_failed(a, "x"));
        assert_eq!(ids.len(), 1);
        let inc = lock_of(&d.state).rules["r"].failure.clone().unwrap();
        assert!(inc.id > 0, "a failure opens an incident");
        assert_eq!(inc.with("pending"), ["a", "b"], "on its way, not yet accepted");
        let rev_recorded = lock_of(&d.state).rules["r"].history_rev;
        assert!(rev_recorded > rev_before, "a new event moves the history");
        let n = rx.try_recv().unwrap();
        d.note_done(&n, vec![sent_ok(1), sent_err("拒绝", 3)]);
        let st = lock_of(&d.state);
        let rs = &st.rules["r"];
        let inc = rs.failure.as_ref().unwrap();
        assert_eq!(
            (inc.with("delivered"), inc.with("failed")),
            (vec!["a".to_owned()], vec!["b".to_owned()])
        );
        let nd = &rs.events[0].notice_delivery[0];
        assert_eq!(
            (nd.state.as_str(), rs.events[0].notice.as_str()),
            ("partial", "部分渠道已通知")
        );
        let b = nd.channels.iter().find(|c| c.id == "b").unwrap();
        assert_eq!(
            (b.state.as_str(), b.code.as_str(), b.detail.as_str()),
            ("failed", "send_failed", "拒绝")
        );
        let rev_now = rs.history_rev;
        assert!(rev_now > rev_recorded, "a receipt moves the history too");
        drop(st);
        let shown = d.snapshot().rules.iter().find(|r| r.id == "r").map(|r| r.history_rev);
        assert_eq!(shown, Some(rev_now), "the status shows it");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_repeat_of_a_failure_goes_only_where_it_did_not_arrive() {
        let root = temp_root("repeat");
        let channels = serde_json::json!([hook("a", 9), hook("b", 9)]);
        let step = serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "enabled": false});
        let d = recovering(&root, &channels, step);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        let w = hold(&d, "r", a, Work::new("retry", a, None));
        record_failed(&d, &w, sync_failed(a, "x"));
        let first = rx.try_recv().unwrap();
        // While the first is on its way, a repeat goes nowhere.
        record_failed(&d, &w, sync_failed(a, "x"));
        assert!(rx.try_recv().is_err());
        let ev = lock_of(&d.state).rules["r"].events[0].clone();
        assert_eq!(
            (ev.notice.as_str(), ev.notice_delivery[0].reason.as_str()),
            ("同一失败已通知过", "duplicate")
        );
        // A accepted, B failed: the repeat goes to B alone.
        d.note_done(&first, vec![sent_ok(1), sent_err("拒绝", 1)]);
        record_failed(&d, &w, sync_failed(a, "x"));
        let again = rx.try_recv().unwrap();
        assert_eq!(ids(&again), ["b"]);
        let inc = lock_of(&d.state).rules["r"].failure.clone().unwrap();
        assert_eq!(
            (inc.channels["a"].as_str(), inc.channels["b"].as_str()),
            ("delivered", "pending")
        );
        // Another failure is a new incident and goes to both.
        record_failed(&d, &w, sync_failed(a, "y"));
        let other = rx.try_recv().unwrap();
        assert_eq!(ids(&other), ["a", "b"]);
        assert!(lock_of(&d.state).rules["r"].failure.as_ref().unwrap().id > inc.id);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_recovery_before_the_failure_receipts_waits_for_them() {
        let root = temp_root("early");
        let channels = serde_json::json!([hook("a", 9), hook("b", 9)]);
        let step = serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "enabled": false});
        let d = recovering(&root, &channels, step);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        let w = hold(&d, "r", a, Work::new("retry", a, None));
        record_failed(&d, &w, sync_failed(a, "x"));
        let failure = rx.try_recv().unwrap();
        // The run succeeds before any failure receipt came back.
        record_failed(&d, &w, done(a, 130));
        assert!(rx.try_recv().is_err(), "the recovery waits for the receipts");
        let held = lock_of(&d.state)
            .pending
            .iter()
            .find(|p| p.kind == "success")
            .cloned()
            .unwrap();
        assert_eq!(held.wait, ["a", "b"]);
        assert!(!notice::failure_notified(lock_of(&d.state).rules.get("r")));
        // A restart keeps the wait.
        drop(rx);
        let gens = d.gens();
        let note = d.note_of(&d.config(), &gens, held.clone(), time::now());
        assert!(note.channels.is_empty() && note.dropped.is_empty());
        // Late receipts: A accepted the failure, B did not.
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.note_done(&failure, vec![sent_ok(1), sent_err("拒绝", 1)]);
        let recovery = rx.try_recv().unwrap();
        assert_eq!((recovery.kind.as_str(), ids(&recovery)), ("success", vec!["a"]));
        assert_eq!(
            (
                recovery.dropped.len(),
                recovery.dropped[0].id.as_str(),
                recovery.dropped[0].code
            ),
            (1, "b", "not_eligible")
        );
        d.note_done(&recovery, vec![sent_ok(1)]);
        assert!(lock_of(&d.state).pending.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Commands go to `before` until `flipped`, then to `after`.
    struct Flip {
        before: FakeRunner,
        after: FakeRunner,
        flipped: AtomicBool,
        log: Mutex<Vec<String>>,
    }

    impl Runner for Flip {
        fn run(&self, cmd: &ratatoskr_sys::Cmd) -> std::io::Result<ratatoskr_sys::Output> {
            let stdin = cmd.stdin.as_ref().map(|s| String::from_utf8_lossy(s).into_owned());
            lock_of(&self.log).push(format!("{} {}", cmd.display(), stdin.unwrap_or_default()));
            if self.flipped.load(Ordering::Relaxed) {
                self.after.run(cmd)
            } else {
                self.before.run(cmd)
            }
        }
    }

    /// A fixed DNAT rule `r` with a publish script and a notify step to
    /// a webhook on `port`, whose forward was written and then wiped: the
    /// table has it again once the runner is flipped.
    fn wiped_fixed_rule(root: &std::path::Path, port: u16) -> (Arc<Shared>, Arc<Flip>, Config) {
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("a", port)],
            "rules": [{
                "id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                "alerts": {"mode": "off"},
                "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 80},
                "steps": [
                    {"id": "p", "type": "script", "stage": "publish", "script": "echo published"},
                    {"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}
                ]
            }]
        }));
        let paths = Paths::under(root);
        for dir in [&paths.config_dir, &paths.upload_dir, &paths.run_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let st = State::default();
        let want = plan(&cfg, &st, "ppp0", &Gens::default());
        assert_eq!(want.forwards.len(), 1);
        // The plan was written, then the chain went away.
        let mut before = FakeRunner::default();
        before
            .replies
            .push(("iptables -t nat -S RATATOSKR_DNAT".into(), no_chain()));
        let flip = Arc::new(Flip {
            before,
            after: table(&want),
            flipped: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
        });
        let runner: Arc<dyn Runner> = flip.clone();
        let d = Shared::new(
            paths,
            runner,
            (cfg.clone(), String::new()),
            Arc::new(AtomicBool::new(false)),
        );
        *lock_of(&d.phase) = "running";
        *lock_of(&d.wan) = "ppp0".into();
        *lock_of(&d.applied) = Some(want);
        lock_of(&d.fw).ok = true;
        (d, flip, cfg)
    }

    #[test]
    fn a_fixed_dnat_checked_later_sends_only_what_is_left() {
        let root = temp_root("repair");
        let (port, hits) = answer_all(200);
        let (d, flip, cfg) = wiped_fixed_rule(&root, port);
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let rx = idle_worker(&d, "r");
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        d.run_event("r", &w);
        let published = || {
            lock_of(&flip.log)
                .iter()
                .filter(|c| c.contains("echo published"))
                .count()
        };
        {
            let st = lock_of(&d.state);
            let rs = &st.rules["r"];
            let ev = &rs.events[0];
            assert!(!ev.ok);
            let dnat = ev.steps.iter().find(|s| s.kind == "dnat").unwrap();
            assert_eq!((dnat.status.as_str(), dnat.reason.as_str()), ("failed", "missing"));
            let n = ev.steps.iter().find(|s| s.id == "n").unwrap();
            assert_eq!((n.status.as_str(), n.reason.as_str()), ("skipped", "prior_failed"));
            let p = rs.pending_fixed.as_ref().unwrap();
            assert_eq!((p.seq, p.addr), (ev.seq, Some(a)));
        }
        assert_eq!(published(), 1);
        assert_eq!(
            hits.load(Ordering::Relaxed),
            0,
            "no success before the DNAT is verified"
        );
        // The retry waits for the check instead of publishing again.
        let later = time::now() + 1_000_000;
        assert_eq!(d.note_mapping("r", a, later, false), (None, "pending:fixed".into()));
        // Still missing: nothing is queued.
        d.repair_fixed(&cfg);
        assert!(rx.try_recv().is_err());
        flip.flipped.store(true, Ordering::Relaxed);
        d.repair_fixed(&cfg);
        let r = rx.try_recv().unwrap();
        assert_eq!(r.kind, "repair");
        d.run_event("r", &r);
        assert_eq!(published(), 1, "the publish step ran once");
        assert_eq!(hits.load(Ordering::Relaxed), 1, "the success went out after the check");
        let st = lock_of(&d.state);
        let rs = &st.rules["r"];
        let ev = &rs.events[0];
        assert_eq!((ev.kind.as_str(), ev.ok), ("repair", true));
        let dnat = ev.steps.iter().find(|s| s.kind == "dnat").unwrap();
        assert_eq!((dnat.status.as_str(), dnat.target.as_str()), ("ok", "192.168.77.10:80"));
        assert!(ev.steps.iter().all(|s| s.id != "p"), "a repair runs no publish step");
        assert!(rs.pending_fixed.is_none());
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_pending_fixed_check_ends_with_its_rule() {
        let root = temp_root("repair-void");
        let mut cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [{
                "id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 80}
            }]
        }));
        let d = daemon(&root, cfg.clone());
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let rx = idle_worker(&d, "r");
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        lock_of(&d.state).rule_mut("r").pending_fixed = Some(PendingFixed {
            targets: BTreeMap::new(),
            mapping_gen: w.mapping_gen,
            rev: w.rev,
            addr: Some(a),
            seq: 1,
        });
        let old = cfg.clone();
        cfg.rules[0].dnat.port = 81;
        d.forget_changed(&old, &cfg, &d.gens_for(&cfg, ""));
        assert!(lock_of(&d.state).rules["r"].pending_fixed.is_none());
        // A mark for another revision is dropped at the next pass.
        lock_of(&d.state).rule_mut("r").pending_fixed = Some(PendingFixed {
            targets: BTreeMap::new(),
            mapping_gen: w.mapping_gen,
            rev: w.rev + 1,
            addr: Some(a),
            seq: 1,
        });
        d.repair_fixed(&old);
        assert!(lock_of(&d.state).rules["r"].pending_fixed.is_none());
        assert!(rx.try_recv().is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn status_snapshots_are_numbered() {
        let root = temp_root("snap");
        let d = daemon(&root, Config::default());
        let (a, b) = (d.snapshot(), d.snapshot());
        assert!(b.snapshot_seq > a.snapshot_seq);
        assert_eq!(a.boot_id, b.boot_id);
        let ping = d.dispatch(Request::Ping).data.unwrap();
        assert_eq!(ping["version"], crate::VERSION);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn daemon_answers_on_its_socket() {
        let root = std::env::temp_dir().join(format!("ratatoskr-daemon-{}", std::process::id()));
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        Config::default().save(&paths.config()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let runner: Arc<dyn Runner> = Arc::new(bare_router());
        let (p, s) = (paths.clone(), Arc::clone(&stop));
        let daemon = thread::spawn(move || run(p, runner, s));
        // Retry until the socket answers and the start is done.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match ctl::call(&paths, &Request::Ping, Duration::from_secs(5)) {
                Ok(Some(d)) if d["phase"] == "running" => break,
                Ok(_) | Err(ctl::CallError::NotRunning | ctl::CallError::Unavailable(_))
                    if Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                r => panic!("{r:?}"),
            }
        }
        let status = ctl::call(&paths, &Request::Status, Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(status["rules"], serde_json::json!([]));
        assert_eq!(status["phase"], "running");
        assert!(paths.status().exists());
        let e = ctl::call(&paths, &Request::Probe { rule: "x".into() }, Duration::from_secs(5)).unwrap_err();
        assert_eq!((e.code(), e.to_string().as_str()), ("no_rule", "规则不存在或未启用"));
        ctl::call(&paths, &Request::Reload, Duration::from_secs(5)).unwrap();
        ctl::call(&paths, &Request::Stop, Duration::from_secs(5)).unwrap();
        daemon.join().unwrap().unwrap();
        assert!(!paths.socket().exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn ids(n: &Note) -> Vec<&str> {
        n.channels.iter().map(|c| c.id.as_str()).collect()
    }

    /// Answers every HTTP request with 200 until dropped; keeps each
    /// request's text.
    fn answer_log() -> (u16, Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
                let mut req = Vec::new();
                let mut buf = [0u8; 8192];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    let body_len = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().to_owned())
                        })
                        .and_then(|v| v.parse::<usize>().ok());
                    if let (Some(len), Some(end)) = (body_len, text.find("\r\n\r\n"))
                        && req.len() >= end + 4 + len
                    {
                        break;
                    }
                }
                lock_of(&log).push(String::from_utf8_lossy(&req).into_owned());
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        (port, seen)
    }

    /// A nat table that takes what `iptables-restore` writes: the chain is
    /// replaced, jumps go and come. `above` sits before every jump. While
    /// `broken`, a restore leaves a rule of someone else in the chain and
    /// fails. `hook` runs once, right after the next restore went in.
    #[derive(Default)]
    struct Table {
        above: Vec<String>,
        chain: Mutex<Option<Vec<String>>>,
        jumps: Mutex<Vec<String>>,
        broken: AtomicBool,
        hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl Table {
        /// The forwards in the chain, as `iface port target`.
        fn forwards(&self) -> Vec<String> {
            lock_of(&self.chain)
                .clone()
                .unwrap_or_default()
                .iter()
                .map(|l| {
                    let w: Vec<&str> = l.split_whitespace().collect();
                    format!("{} {} {}", w[3], w[9], w[13])
                })
                .collect()
        }
    }

    impl Runner for Table {
        fn run(&self, cmd: &ratatoskr_sys::Cmd) -> std::io::Result<ratatoskr_sys::Output> {
            let ok = |stdout: String| ratatoskr_sys::Output {
                code: Some(0),
                stdout,
                ..ratatoskr_sys::Output::default()
            };
            let shown = cmd.display();
            if shown.starts_with("iptables -t nat -S RATATOSKR_DNAT") {
                return Ok(match &*lock_of(&self.chain) {
                    None => no_chain(),
                    Some(lines) => ok(format!("-N RATATOSKR_DNAT\n{}", lines.join(""))),
                });
            }
            if shown.starts_with("iptables -t nat -S PREROUTING") {
                let mut out = String::from("-P PREROUTING ACCEPT\n");
                for l in self.above.iter().chain(lock_of(&self.jumps).iter()) {
                    out.push_str(l);
                    out.push('\n');
                }
                return Ok(ok(out));
            }
            if cmd.program == "iptables-restore" {
                let input = cmd
                    .stdin
                    .as_ref()
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .unwrap_or_default();
                if self.broken.load(Ordering::SeqCst) {
                    *lock_of(&self.chain) = Some(vec!["-A RATATOSKR_DNAT -j ACCEPT\n".into()]);
                    return Ok(ratatoskr_sys::Output {
                        code: Some(1),
                        stderr: "iptables-restore: line 3 failed".into(),
                        ..ratatoskr_sys::Output::default()
                    });
                }
                let mut chain = Vec::new();
                let mut jumps = lock_of(&self.jumps);
                for line in input.lines() {
                    if line.starts_with("-A RATATOSKR_DNAT") {
                        chain.push(format!("{line}\n"));
                    } else if let Some(rest) = line.strip_prefix("-D PREROUTING ") {
                        let gone = format!("-A PREROUTING {rest}");
                        if let Some(i) = jumps.iter().position(|j| *j == gone) {
                            jumps.remove(i);
                        }
                    } else if let Some(rest) = line.strip_prefix("-I PREROUTING 1 ") {
                        jumps.insert(0, format!("-A PREROUTING {rest}"));
                    }
                }
                *lock_of(&self.chain) = Some(chain);
                drop(jumps);
                let hook = lock_of(&self.hook).take();
                if let Some(f) = hook {
                    f();
                }
            }
            Ok(ok(String::new()))
        }
    }

    /// A daemon on `runner` with the WAN on ppp0.
    fn daemon_on(root: &std::path::Path, cfg: Config, runner: Arc<dyn Runner>) -> Arc<Shared> {
        let paths = Paths::under(root);
        for d in [&paths.config_dir, &paths.upload_dir, &paths.run_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let d = Shared::new(paths, runner, (cfg, String::new()), Arc::new(AtomicBool::new(false)));
        *lock_of(&d.phase) = "running";
        *lock_of(&d.wan) = "ppp0".into();
        d
    }

    #[test]
    fn work_of_another_identity_is_never_folded() {
        let at = |kind, session, mapping| Work {
            session,
            mapping_gen: mapping,
            ..Work::new(kind, addr(1), None)
        };
        let (tx, _rx) = mpsc::channel();
        let test = Work {
            test: Some(TestJob {
                step: "s".into(),
                sha: String::new(),
                reply: tx,
                cancelled: Arc::default(),
            }),
            ..at("test", 1, 1)
        };
        let mut queue: VecDeque<Work> = [
            at("changed", 1, 1),
            at("retry", 1, 1),
            at("changed", 1, 2),
            test,
            at("resync", 1, 2),
        ]
        .into();
        let first = take_next(&mut queue).unwrap();
        assert_eq!(
            (first.kind, first.mapping_gen),
            ("changed", 1),
            "two of one identity fold"
        );
        assert_eq!(
            take_next(&mut queue).unwrap().mapping_gen,
            2,
            "another mapping is its own run"
        );
        assert!(take_next(&mut queue).unwrap().test.is_some(), "a test is never folded");
        assert_eq!(take_next(&mut queue).unwrap().kind, "resync");
        assert!(take_next(&mut queue).is_none());
    }

    #[test]
    fn busy_is_cleared_only_by_its_owner() {
        let root = temp_root("busy");
        let d = daemon(&root, Config::default());
        lock_of(&d.live).insert("r".into(), LiveRule::default());
        let old = d.set_busy("r");
        let new = d.set_busy("r");
        d.clear_busy("r", old);
        assert!(lock_of(&d.live)["r"].busy, "a newer run still holds it");
        d.clear_busy("r", new);
        assert!(!lock_of(&d.live)["r"].busy);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_step_test_runs_on_the_rule_worker_alone() {
        let root = temp_root("teststep");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [{
                "id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                "steps": [
                    {"id": "s", "type": "script", "stage": "publish", "script": "echo hi"},
                    {"id": "n", "type": "notify", "stage": "notify"}
                ]
            }]
        }));
        let d = daemon(&root, cfg);
        assert_eq!(d.queue_test("r", "s", "").code, "not_running");
        assert_eq!(d.queue_test("r", "x", "").code, "no_step");
        d.ensure_worker("r").unwrap();
        assert_eq!(d.queue_test("r", "s", "").code, "no_mapping");
        assert_eq!(d.queue_test("r", "n", "").code, "no_mapping", "a notify step too");
        let a = addr(1);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        // The daemon runs another config than the caller read.
        *lock_of(&d.loaded_sha) = "other".into();
        assert_eq!(d.queue_test("r", "s", "").code, "config_stale");
        *lock_of(&d.loaded_sha) = String::new();
        // Another test of the rule is queued or running; the pipeline runs.
        lock_of(&d.testing).insert("r".into());
        assert_eq!(d.queue_test("r", "s", "").code, "busy");
        lock_of(&d.testing).clear();
        let token = d.set_busy("r");
        assert_eq!(d.queue_test("r", "s", "").code, "busy");
        d.clear_busy("r", token);
        let r = d.queue_test("r", "s", "");
        assert!(r.ok, "{r:?}");
        let result = &r.data.unwrap()["result"];
        assert_eq!(
            (result["status"].as_str(), result["attempts"].as_u64()),
            (Some("ok"), Some(1))
        );
        assert!(lock_of(&d.testing).is_empty());
        assert!(!lock_of(&d.live)["r"].busy);
        // A test whose mapping went before its turn does not run.
        let (tx, rx) = mpsc::channel();
        let gone = Work {
            test: Some(TestJob {
                step: "s".into(),
                sha: String::new(),
                reply: tx,
                cancelled: Arc::default(),
            }),
            ..w
        };
        lock_of(&d.live).get_mut("r").unwrap().phase = "failing";
        d.run_test("r", &gone);
        assert_eq!(rx.try_recv().unwrap().unwrap_err().code, "no_mapping");
        lock_of(&d.workers).clear();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ping_and_stop_get_through_a_full_socket() {
        let root = std::env::temp_dir().join(format!("ratatoskr-fast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        Config::default().save(&paths.config()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let runner: Arc<dyn Runner> = Arc::new(bare_router());
        let (p, s) = (paths.clone(), Arc::clone(&stop));
        let daemon = thread::spawn(move || run(p, runner, s));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(ctl::call(&paths, &Request::Ping, Duration::from_secs(5)), Ok(Some(d)) if d["phase"] == "running")
        {
            assert!(Instant::now() < deadline, "the daemon did not start");
            thread::sleep(Duration::from_millis(20));
        }
        // Eight connections that never send a request take every slot.
        let idle: Vec<UnixStream> = (0..CTL_WORKERS)
            .map(|_| UnixStream::connect(paths.socket()).unwrap())
            .collect();
        thread::sleep(Duration::from_millis(400));
        let ping = ctl::call(&paths, &Request::Ping, Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(ping["pong"], true);
        let e = ctl::call(&paths, &Request::Status, Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.code(), "busy");
        ctl::call(&paths, &Request::Stop, Duration::from_secs(5)).unwrap();
        drop(idle);
        daemon.join().unwrap().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_saved_note_never_goes_to_a_new_target() {
        let root = temp_root("retarget");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("w", 9), hook("v", 9), hook("u", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let all: Vec<String> = ["w", "v", "u"].map(String::from).to_vec();
        d.send_note(&cfg, "r", &all, Outgoing::new("auth", message("t")))
            .unwrap();
        // A `down` of an outage that is over by the restart.
        let mut down = Outgoing::new("down", message("d"));
        down.incident = 5;
        lock_of(&d.state).rule_mut("r").down = Some(Incident {
            id: 5,
            ..Incident::default()
        });
        d.send_note(&cfg, "r", &["u".into()], down).unwrap();
        let saved = lock_of(&d.state).pending.clone();
        assert_eq!(saved.len(), 2);
        assert!(saved[0].targets.len() == 3 && saved[0].vars.keys().all(|k| NOTE_VARS.contains(&k.as_str())));
        lock_of(&d.state).rule_mut("r").down = None;
        assert!(d.save_state());
        drop(d);
        // The same IDs after the restart: w points elsewhere, v is gone.
        let mut new = cfg.clone();
        new.channels[0] = serde_json::from_value(hook("w", 10)).unwrap();
        new.channels.remove(1);
        let d = saved_daemon(&root, new);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        let out: Vec<Note> = rx.try_iter().collect();
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].kind.as_str(), ids(&out[0])), ("auth", vec!["u"]));
        let dropped: Vec<(&str, &str)> = out[0].dropped.iter().map(|d| (d.id.as_str(), d.code)).collect();
        assert_eq!(dropped, [("w", "retargeted"), ("v", "gone")]);
        // The stale `down` is settled at once, never sent.
        let pending = lock_of(&d.state).pending.clone();
        assert_eq!(pending.iter().map(|p| p.kind.as_str()).collect::<Vec<_>>(), ["auth"]);
        let n = lock_of(&d.notice).clone().unwrap();
        assert_eq!((n.kind.as_str(), n.ok, n.channels[0].code), ("down", false, "stale"));
        assert_ne!(n.message, "已发送");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_outbox_is_bounded() {
        let root = temp_root("outbox");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("w", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = daemon(&root, cfg.clone());
        let send = |title: &str| d.send_note(&cfg, "r", &["w".into()], Outgoing::new("auth", message(title)));
        for _ in 0..OUTBOX_MAX {
            send("t").unwrap();
        }
        assert_eq!(send("t").unwrap_err(), "outbox_full");
        let n = lock_of(&d.notice).clone().unwrap();
        assert_eq!((n.ok, n.channels[0].code), (false, "outbox_full"));
        // The oldest note runs out of time: there is room again.
        lock_of(&d.state).pending[0].time = time::now() - OUTBOX_TTL;
        send("t").unwrap();
        assert_eq!(lock_of(&d.state).pending.len(), OUTBOX_MAX);
        assert_eq!(lock_of(&d.notice).clone().unwrap().channels[0].code, "expired");
        // Too much text in all.
        lock_of(&d.state).pending.clear();
        assert_eq!(send(&"x".repeat(OUTBOX_BYTES)).unwrap_err(), "outbox_full");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_up_goes_only_to_channels_that_accepted_the_down() {
        let root = temp_root("incident");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["a", "b"], "down_after": 60},
            "channels": [hook("a", 9), hook("b", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.record_mapping(a, 100);
            rs.completed_gen = rs.mapping_gen;
            rs.record_event(done(a, 110));
        }
        let fail = || {
            lock_of(&d.live).insert(
                "r".into(),
                LiveRule {
                    phase: "failing",
                    down_since: time::now() - 600,
                    epoch: 7,
                    ..LiveRule::default()
                },
            );
            d.check_down(&cfg);
            rx.try_recv().unwrap()
        };
        // As a run of the new mapping would: it carries a ready `up`.
        let back = || {
            let r = d.recover("r", time::now());
            if let Some((_, _, id)) = &r {
                lock_of(&d.claimed).insert(*id);
            }
            r.map(|(down_for, to, _)| (down_for, to))
        };
        let open = || lock_of(&d.state).rules["r"].down.clone();
        let settling = || lock_of(&d.state).rules["r"].settling.clone();

        // Both sends are on their way when the rule maps again; both fail.
        let down = fail();
        assert_eq!((down.kind.as_str(), ids(&down)), ("down", vec!["a", "b"]));
        assert_eq!(back(), None, "the up waits for the receipts");
        assert!(open().is_none() && settling()[0].recovered.is_some());
        d.note_done(&down, vec![sent_err("x", 1), sent_err("y", 1)]);
        assert!(rx.try_recv().is_err(), "nobody heard of the outage: no up");
        assert!(settling().is_empty());

        // A accepts, B refuses: the up goes to A alone.
        let down = fail();
        assert_eq!(back(), None);
        d.note_done(&down, vec![sent_ok(1), sent_err("y", 1)]);
        let up = rx.try_recv().unwrap();
        assert_eq!((up.kind.as_str(), ids(&up)), ("up", vec!["a"]));
        assert!(open().is_none() && settling().is_empty());

        // Receipts before the recovery: the up goes with it.
        let down = fail();
        d.note_done(&down, vec![sent_ok(1), sent_ok(1)]);
        let (down_for, to) = back().unwrap();
        assert!(down_for >= 600);
        assert_eq!(to, ["a", "b"]);

        // Every channel refused while still down: tried again later.
        let down = fail();
        d.note_done(&down, vec![sent_err("x", 1), sent_err("y", 1)]);
        assert!(open().unwrap().next_try > time::now());
        d.check_down(&cfg);
        assert!(rx.try_recv().is_err(), "not before its time");
        lock_of(&d.state).rule_mut("r").down.as_mut().unwrap().next_try = 1;
        d.check_down(&cfg);
        let again = rx.try_recv().unwrap();
        assert_eq!((again.kind.as_str(), again.incident), ("down", down.incident));
        assert_eq!(open().unwrap().attempts, 2);
        // The incident is in the state file, so a restart keeps it.
        let on_disk = State::load(&d.paths.state()).unwrap();
        assert_eq!(on_disk.rules["r"].down.as_ref().map(|i| i.id), Some(down.incident));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_notify_step_reads_the_recovery_only_where_the_failure_went() {
        let root = temp_root("wording");
        let (pa, seen_a) = answer_log();
        let (pc, seen_c) = answer_log();
        let channels = serde_json::json!([hook("a", pa), hook("c", pc)]);
        let d = recovering(
            &root,
            &channels,
            serde_json::json!({"id": "n", "type": "notify", "stage": "notify", "retries": 0}),
        );
        failed_to(&d, "failure|x", &["a"]);
        recover(&d, &["a"]);
        let a = lock_of(&seen_a).join("");
        let c = lock_of(&seen_c).join("");
        assert!(a.contains(notice::RECOVERED), "{a}");
        assert!(
            !c.contains(notice::RECOVERED) && c.contains(notice::headline("retry")),
            "{c}"
        );
        assert!(a.contains("10 分钟") && !c.contains("10 分钟"), "only A took the down");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_saves_hold_back_what_would_go_out() {
        let root = temp_root("faults");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("w", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                       "dnat": {"mode": "follow", "host": "127.0.0.1"}}]
        }));
        let d = daemon_on(&root, cfg.clone(), Arc::new(Table::default()));
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(1);
        // The mapping: a run waits until it is on disk.
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        assert!(d.note_mapping("r", a, 100, false).0.is_some());
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        d.run_event("r", &w);
        assert_eq!(lock_of(&d.live)["r"].trigger, "blocked:persist");
        // The switch: the table changed, the state did not reach the disk.
        d.fail_saves.store(1, Ordering::SeqCst);
        let e = d.switch("r", 40001, &w).unwrap_err();
        assert_eq!(e.reason, "persist_failed");
        assert!(e.message.starts_with(PERSIST_FAILED), "{}", e.message);
        // An event's note: held until the state is saved.
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        d.send_note(&cfg, "r", &["w".into()], Outgoing::new("auth", message("t")))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(d.snapshot().persist.held, 1);
        d.release_held();
        assert!(rx.try_recv().is_err(), "still not saved");
        d.fail_saves.store(0, Ordering::SeqCst);
        d.release_held();
        let note = rx.try_recv().unwrap();
        assert_eq!(d.snapshot().persist.held, 0);
        // A receipt that cannot be saved says so.
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        d.note_done(&note, vec![sent_ok(1)]);
        let n = lock_of(&d.notice).clone().unwrap();
        assert!(n.message.contains("发送结果没有保存下来"), "{}", n.message);
        d.fail_saves.store(0, Ordering::SeqCst);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn two_rules_switching_at_once_keep_both_forwards() {
        let root = temp_root("barrier");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "a", "enabled": true, "proto": "udp", "local_port": 41000,
                 "dnat": {"mode": "follow", "host": "127.0.0.1"}},
                {"id": "b", "enabled": true, "proto": "udp", "local_port": 41001,
                 "dnat": {"mode": "follow", "host": "127.0.0.2"}}
            ]
        }));
        let table = Arc::new(Table::default());
        let d = daemon_on(&root, cfg, Arc::clone(&table) as Arc<dyn Runner>);
        for (id, port) in [("a", 1), ("b", 2)] {
            lock_of(&d.state).rule_mut(id).record_mapping(addr(port), 100);
        }
        let wa = hold(&d, "a", addr(1), Work::new("mapped", addr(1), None));
        let wb = hold(&d, "b", addr(2), Work::new("mapped", addr(2), None));
        let (da, db) = (Arc::clone(&d), Arc::clone(&d));
        let wa2 = wa.clone();
        let ta = thread::spawn(move || da.switch("a", 40001, &wa2));
        let tb = thread::spawn(move || db.switch("b", 40002, &wb));
        ta.join().unwrap().unwrap();
        tb.join().unwrap().unwrap();
        let mut targets: Vec<String> = lock_of(&d.applied)
            .clone()
            .unwrap()
            .forwards
            .iter()
            .map(|f| f.target.to_string())
            .collect();
        targets.sort();
        assert_eq!(targets, ["127.0.0.1:40001", "127.0.0.2:40002"]);
        assert_eq!(lock_of(&table.chain).clone().unwrap().len(), 2, "both in the table");
        let on_disk = State::load(&d.paths.state()).unwrap();
        assert_eq!(
            (on_disk.rules["a"].confirmed_port, on_disk.rules["b"].confirmed_port),
            (Some(40001), Some(40002))
        );
        // A failed write whose rollback fails too: the table is unknown.
        table.broken.store(true, Ordering::SeqCst);
        let e = d.switch("a", 40003, &wa).unwrap_err();
        assert_eq!(e.reason, "apply_failed");
        assert!(lock_of(&d.applied).is_none(), "nothing is known to be in effect");
        assert!(!lock_of(&d.fw).ok);
        assert!(lock_of(&d.fw).message.contains("恢复原来的转发规则也失败"));
        assert_eq!(lock_of(&d.state).rules["a"].confirmed_port, Some(40001));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_rule_above_the_jump_fails_the_fixed_check() {
        let root = temp_root("shadow");
        let (port, hits) = answer_all(200);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("a", port)],
            "rules": [{
                "id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                "alerts": {"mode": "off"},
                "dnat": {"mode": "fixed", "host": "127.0.0.1", "port": 80},
                "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]
            }]
        }));
        let table = Table {
            above: vec!["-A PREROUTING -i ppp0 -j RETURN".into()],
            ..Table::default()
        };
        let d = daemon_on(&root, cfg, Arc::new(table));
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        d.run_event("r", &w);
        let st = lock_of(&d.state).clone();
        let ev = &st.rules["r"].events[0];
        let dnat = ev.steps.iter().find(|s| s.kind == "dnat").unwrap();
        assert_eq!((dnat.status.as_str(), dnat.reason.as_str()), ("failed", "shadowed"));
        assert!(!ev.ok);
        assert_eq!(hits.load(Ordering::Relaxed), 0, "no success notification");
        // The upkeep says the forward does not work, and does not rewrite.
        d.check_fw(false);
        let fs = lock_of(&d.fw).clone();
        assert!(!fs.ok && fs.message.contains("RETURN"), "{fs:?}");
        settle_down(&d);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_target_edited_while_stopped_voids_the_confirmation() {
        let root = temp_root("offline-edit");
        let mut old = crate::config::tests::sample();
        follow(&mut old);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        config::write_config(&paths, &old, config::Write::default()).unwrap();
        let sha = read_config(&paths).unwrap().1;
        let gens = Gens::next(&Gens::default(), None, &old, &paths, &sha);
        let mut st = State::default();
        {
            let rs = st.rule_mut("plex");
            rs.record_mapping(addr(1), 100);
            rs.completed_gen = rs.mapping_gen;
            rs.confirmed_port = Some(40001);
            rs.confirmed_for = confirm_key(&old, &old.rules[0], &gens);
        }
        st.save(&paths.state()).unwrap();
        // Unchanged: the confirmation holds.
        let d = saved_daemon(&root, old.clone());
        assert_eq!(lock_of(&d.state).rules["plex"].confirmed_port, Some(40001));
        drop(d);
        // Edited while the daemon was off: void, and the pipeline runs again.
        let mut new = old.clone();
        new.rules[0].dnat.host = "192.168.77.9".into();
        let d = saved_daemon(&root, new);
        let rs = lock_of(&d.state).rules["plex"].clone();
        assert_eq!((rs.confirmed_port, rs.confirmed_for.as_str()), (None, ""));
        assert!(rs.unfinished(addr(1)));
        drop(d);
        // A confirmation that does not say what it was for never counts.
        st.rule_mut("plex").confirmed_for.clear();
        st.save(&paths.state()).unwrap();
        let d = saved_daemon(&root, old);
        assert_eq!(lock_of(&d.state).rules["plex"].confirmed_port, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_broken_state_that_cannot_be_kept_aside_is_never_written() {
        let root = temp_root("frozen");
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.state(), b"{").unwrap();
        // Every name a copy could take, until seconds after the last is
        // made: however long making them takes.
        let mut t = time::now();
        while t <= time::now() + 4 {
            for n in 0..100u32 {
                let suffix = if n == 0 { String::new() } else { format!(".{n}") };
                std::fs::write(paths.config_dir.join(format!("state.json.bad-{t}{suffix}")), b"x").unwrap();
            }
            t += 1;
        }
        let d = daemon(&root, Config::default());
        let p = d.snapshot().persist;
        assert!(p.quarantine_failed && !p.ok && !p.degraded.is_empty(), "{p:?}");
        lock_of(&d.state).rule_mut("r").record_mapping(addr(1), 100);
        assert!(!d.save_state());
        assert_eq!(std::fs::read(paths.state()).unwrap(), b"{", "the only copy stays");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn offline_apply_leaves_out_what_a_start_would() {
        let root = temp_root("offline");
        let taken = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "a", "enabled": true, "proto": "udp", "local_port": port,
                 "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 80}},
                {"id": "b", "enabled": true, "proto": "udp", "local_port": 47011,
                 "dnat": {"mode": "fixed", "host": "192.168.77.11", "port": 80}},
                {"id": "c", "enabled": true, "proto": "udp", "local_port": 47012,
                 "dnat": {"mode": "follow", "host": "192.168.77.12"}}
            ]
        }));
        let paths = Paths::under(&root);
        for d in [&paths.config_dir, &paths.run_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        cfg.save(&paths.config()).unwrap();
        // `c` was confirmed for another target.
        let mut st = State::default();
        st.rule_mut("c").confirmed_port = Some(40001);
        st.rule_mut("c").confirmed_for = "udp|47012|192.168.77.99|".into();
        st.save(&paths.state()).unwrap();
        let mut fake = bare_router();
        fake.nvram.insert("wan0_ifname".into(), "ppp0".into());
        fake.nvram.insert("vts_enable_x".into(), "1".into());
        fake.nvram
            .insert("vts_rulelist".into(), "<nas>47011>192.168.77.2>47011>UDP>".into());
        let (written, skipped) = apply_offline(&fake, &paths).unwrap();
        assert_eq!(written, 0);
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(skipped[0].starts_with("a：") && skipped[0].contains("已被占用"));
        assert!(skipped[1].starts_with("b：") && skipped[1].contains("nas"));
        drop(taken);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_check_of_a_changed_connection_is_not_recorded() {
        let root = temp_root("check-changed");
        let app = |url: &str| {
            json_cfg(serde_json::json!({
                "schema": 2,
                "apps": [{"id": "qb", "type": "qbittorrent", "url": url, "interval": 60}],
                "rules": [{
                    "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                    "steps": [{"id": "q", "type": "app", "app": "qb", "stage": "sync"}]
                }]
            }))
        };
        let d = daemon(&root, app("http://127.0.0.1:1"));
        let a = addr(1);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(
            &d,
            "r",
            a,
            Work {
                apps: vec![job(&d, "qb")],
                ..Work::new("check", a, None)
            },
        );
        // The connection's URL changes after the check was queued.
        put(&d, app("http://127.0.0.1:2"));
        assert!(!d.is_current("r", &w), "runs of the rule are stale too");
        d.reconcile_rule("r", &w);
        let l = lock_of(&d.app_live)["qb"].clone();
        assert_eq!((l.checked, l.error.as_str()), (0, ""), "not recorded");
        assert!(l.next_due > 0, "checked again soon");
        // A newer request for the connection: the older one never counts.
        put(&d, app("http://127.0.0.1:1"));
        let old = w.apps[0].clone();
        let _newer = job(&d, "qb");
        let w = hold(&d, "r", a, Work::new("check", a, None));
        let check = || Check {
            read: Err("401".into()),
            source: "api",
            tcp: None,
            want: a.port(),
        };
        assert!(d.commit_check(("r", &w), &old, check(), Some("401")).is_none());
        assert!(lock_of(&d.state).paused().is_empty(), "the newer request decides");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pause_generations_never_repeat() {
        let mut st = State::default();
        assert!(pause_in(&mut st, "qb", "401"));
        assert!(!pause_in(&mut st, "qb", "401"), "once");
        assert_eq!(st.pause_gen("qb"), Some(1));
        // Deleted and made again under the same ID.
        st.retain_apps(&[]);
        assert!(pause_in(&mut st, "qb", "401"));
        assert_eq!(st.pause_gen("qb"), Some(2));
    }

    #[test]
    fn an_old_session_that_holds_the_port_delays_the_new_one() {
        let root = temp_root("takeover");
        let port = std::net::UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [{"id": "a", "enabled": true, "proto": "udp", "local_port": port,
                       "stun_servers": ["127.0.0.1:9"], "timeout": 1}]
        }));
        let d = daemon(&root, cfg);
        let (tx, rx) = mpsc::channel::<()>();
        let old = thread::spawn(move || {
            let _ = rx.recv();
        });
        lock_of(&d.ending).push(((Proto::Udp, port), old));
        d.reconcile();
        assert!(lock_of(&d.tasks).is_empty(), "no second session beside the old one");
        let l = lock_of(&d.live)["a"].clone();
        assert_eq!((l.phase, l.conflict), ("conflict", "self"));
        assert!(!lock_of(&d.blocked).contains_key("a"), "its DNAT stays");
        drop(tx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock_of(&d.ending).iter().any(|(_, h)| !h.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        d.reconcile();
        assert!(lock_of(&d.tasks).contains_key("a"));
        assert_eq!(lock_of(&d.live)["a"].conflict, "");
        for t in lock_of(&d.tasks).values() {
            let _ = t.ctl.send(Ctl::Stop);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_saved_note_never_follows_a_changed_path_or_device_key() {
        let root = temp_root("route");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [
                {"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/old?team=1", "method": "POST"},
                {"id": "b", "type": "bark", "server": "http://127.0.0.1:9", "key": "device1"}
            ],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let all = ["w".to_owned(), "b".to_owned()];
        d.send_note(&cfg, "r", &all, Outgoing::new("auth", message("t")))
            .unwrap();
        drop(d);
        // Same origins, same IDs; only the path and the device key moved.
        let mut new = cfg.clone();
        if let config::ChannelKind::Webhook { url, .. } = &mut new.channels[0].kind {
            *url = "http://127.0.0.1:9/new?team=1".into();
        }
        if let config::ChannelKind::Bark { key, .. } = &mut new.channels[1].kind {
            *key = "device2".into();
        }
        let d = saved_daemon(&root, new);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        assert!(rx.try_recv().is_err(), "nothing goes to the new recipients");
        let n = lock_of(&d.notice).clone().unwrap();
        let codes: Vec<(&str, &str)> = n.channels.iter().map(|c| (c.id.as_str(), c.code)).collect();
        assert_eq!(codes, [("w", "retargeted"), ("b", "retargeted")]);
        assert!(lock_of(&d.state).pending.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_note_from_before_target_generations_is_dropped_with_its_reason() {
        let root = temp_root("legacy-note");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("w", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg);
        lock_of(&d.state).pending.push(PendingNote {
            id: 4,
            rule: "r".into(),
            kind: "auth".into(),
            channels: vec!["w".into()],
            targets: [("w".to_owned(), "0123456789abcdef0123456789abcdef".to_owned())].into(),
            time: time::now(),
            ..PendingNote::default()
        });
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        assert!(rx.try_recv().is_err());
        let n = lock_of(&d.notice).clone().unwrap();
        assert_eq!(n.channels[0].code, "retargeted");
        assert!(n.channels[0].error.contains("旧版本"), "{}", n.channels[0].error);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn work_revisions_follow_every_secret_a_run_uses() {
        let base = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["b"]},
            "apps": [{"id": "qb", "type": "qbittorrent", "url": "http://127.0.0.1:9", "api_key": "key1"}],
            "channels": [
                {"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/a", "method": "POST",
                 "headers": [{"name": "X-Key", "value": "s1", "secret": true}]},
                {"id": "b", "type": "bark", "server": "http://127.0.0.1:9", "key": "device1"}
            ],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "steps": [
                {"id": "q", "type": "app", "stage": "sync", "app": "qb"},
                {"id": "n", "type": "notify", "stage": "notify", "channel": "w"}
            ]}]
        }));
        type Edit = fn(&mut Config);
        let edits: [(&str, Edit); 4] = [
            ("the Webhook path", |c| {
                if let config::ChannelKind::Webhook { url, .. } = &mut c.channels[0].kind {
                    *url = "http://127.0.0.1:9/b".into();
                }
            }),
            ("a secret header", |c| {
                if let config::ChannelKind::Webhook { headers, .. } = &mut c.channels[0].kind {
                    headers[0].value = "s2".into();
                }
            }),
            ("an app token", |c| {
                if let config::AppKind::Qbittorrent { api_key, .. } = &mut c.apps[0].kind {
                    *api_key = "key2".into();
                }
            }),
            ("the Bark device key", |c| {
                if let config::ChannelKind::Bark { key, .. } = &mut c.channels[1].kind {
                    *key = "device2".into();
                }
            }),
        ];
        for (what, edit) in edits {
            let mut changed = base.clone();
            edit(&mut changed);
            assert_ne!(
                revs_of(&base)["r"],
                revs_of(&changed)["r"],
                "{what}: a queued run goes stale"
            );
            assert_eq!(
                saved_revs(&base)["r"],
                saved_revs(&changed)["r"],
                "{what}: the saved revision tells nothing"
            );
        }
    }

    #[test]
    fn a_retry_in_its_backoff_stops_when_the_path_changes() {
        let root = temp_root("backoff");
        let (port, hits) = answer_all(500);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [{"id": "w", "type": "webhook", "url": format!("http://127.0.0.1:{port}/old"), "method": "POST"}],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "alerts": {"mode": "off"},
                       "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "w", "retries": 1}]}]
        }));
        let d = daemon(&root, cfg.clone());
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        let me = Arc::clone(&d);
        let run = thread::spawn(move || me.run_event("r", &w));
        let deadline = Instant::now() + Duration::from_secs(5);
        while hits.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the first attempt never came");
            thread::sleep(Duration::from_millis(20));
        }
        // In the backoff: only the path changes, as a reload would apply it.
        let mut moved = cfg;
        if let config::ChannelKind::Webhook { url, .. } = &mut moved.channels[0].kind {
            *url = format!("http://127.0.0.1:{port}/new");
        }
        let old = d.config();
        d.forget_changed(&old, &moved, &d.gens_for(&moved, ""));
        put(&d, moved);
        run.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "no retry to the old path");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_new_note_never_takes_the_id_of_an_expired_one() {
        let root = temp_root("note-ids");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("w", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let send = |t: &str| d.send_note(&cfg, "r", &["w".into()], Outgoing::new("auth", message(t)));
        let old = send("old").unwrap();
        let old_note = rx.try_recv().unwrap();
        lock_of(&d.state).pending[0].time = time::now() - OUTBOX_TTL;
        let new = send("new").unwrap();
        assert!(new > old, "{new} after {old}");
        let kept = |st: &State| st.pending.iter().map(|p| (p.id, p.title.clone())).collect::<Vec<_>>();
        assert_eq!(kept(&lock_of(&d.state)), [(new, "new".to_owned())]);
        // A late receipt of the expired note leaves the new one alone.
        d.note_done(&old_note, vec![sent_ok(1)]);
        assert_eq!(kept(&lock_of(&d.state)), [(new, "new".to_owned())]);
        assert_eq!(kept(&State::load(&d.paths.state()).unwrap()), [(new, "new".to_owned())]);
        // Settled to the last note: the next ID still moves on.
        let new_note = rx.try_recv().unwrap();
        d.note_done(&new_note, vec![sent_ok(1)]);
        assert!(send("next").unwrap() > new);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_second_outage_keeps_the_receipts_of_the_first() {
        let root = temp_root("two-outages");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["a", "b"], "down_after": 60},
            "channels": [hook("a", 9), hook("b", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let fail = |d: &Shared| {
            lock_of(&d.live).insert(
                "r".into(),
                LiveRule {
                    phase: "failing",
                    down_since: time::now() - 600,
                    epoch: 7,
                    ..LiveRule::default()
                },
            );
            d.check_down(&cfg);
        };
        fail(&d);
        let first = rx.try_recv().unwrap();
        assert!(d.recover("r", time::now()).is_none(), "the up waits for the receipts");
        // The second outage begins before the first's receipts are back.
        fail(&d);
        let second = rx.try_recv().unwrap();
        assert_ne!(first.incident, second.incident);
        // The first's receipts arrive late: A has it.
        d.note_done(&first, vec![sent_ok(1), sent_err("x", 1)]);
        let up = rx.try_recv().unwrap();
        assert_eq!((up.kind.as_str(), ids(&up)), ("up", vec!["a"]));
        // A duplicate receipt sends nothing more.
        d.note_done(&first, vec![sent_ok(1), sent_ok(1)]);
        assert!(rx.try_recv().is_err());
        // The second outage survives a restart with its `down` on its way.
        let open = lock_of(&d.state).rules["r"].down.clone().unwrap();
        assert_eq!(open.id, second.incident);
        drop(d);
        let d = saved_daemon(&root, cfg);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        let mut out: Vec<Note> = rx.try_iter().collect();
        out.sort_by_key(|n| n.kind.clone());
        assert_eq!(out.len(), 2);
        let (again, late_up) = (out.remove(0), out.remove(0));
        assert_eq!((again.kind.as_str(), again.incident), ("down", second.incident));
        // The first's `up` had no receipt yet: it goes again (in flight).
        assert_eq!((late_up.kind.as_str(), ids(&late_up)), ("up", vec!["a"]));
        d.note_done(&late_up, vec![sent_ok(1)]);
        assert!(d.recover("r", time::now()).is_none());
        d.note_done(&again, vec![sent_err("x", 1), sent_ok(1)]);
        let up = rx.try_recv().unwrap();
        assert_eq!((up.kind.as_str(), ids(&up)), ("up", vec!["b"]));
        assert!(lock_of(&d.state).rules["r"].settling.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_notify_step_waits_until_its_event_is_on_disk() {
        let root = temp_root("persist-step");
        let (port, hits) = answer_all(200);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("a", port)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "alerts": {"mode": "off"},
                       "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let a = addr(2);
        assert!(d.note_mapping("r", a, 100, false).0.is_some());
        assert!(d.save_state(), "the mapping is on disk");
        // Every save fails from here: the run stops before its notify stage.
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        d.run_event("r", &w);
        assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing was sent");
        assert!(lock_of(&d.state).rules["r"].events.is_empty(), "nothing recorded");
        assert!(lock_of(&d.state).pending.is_empty());
        assert_eq!(lock_of(&d.live)["r"].trigger, "blocked:persist");
        drop(d);
        // After a restart the run comes again and sends once.
        let d = saved_daemon(&root, cfg);
        let (w, _) = d.note_mapping("r", a, 200, false);
        let w = hold(&d, "r", a, w.unwrap());
        d.run_event("r", &w);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let on_disk = State::load(&d.paths.state()).unwrap();
        let rs = &on_disk.rules["r"];
        assert_eq!(rs.completed_gen, rs.mapping_gen);
        assert_eq!(rs.events[0].steps.iter().find(|s| s.id == "n").unwrap().status, "ok");
        assert!(on_disk.pending.is_empty(), "the step's notes are gone once it ran");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_notify_step_cut_short_is_sent_by_the_next_start() {
        let root = temp_root("persist-cut");
        let (port, hits) = answer_all(200);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [hook("a", port)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "alerts": {"mode": "off"},
                       "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let a = addr(2);
        assert!(d.note_mapping("r", a, 100, false).0.is_some());
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        // The daemon stops right after the event reached the disk.
        let rule = d.config().rules[0].clone();
        let (ev, _) = d.event_for(&rule, &w);
        let gens = d.gens();
        let cfg_now = d.config();
        let msg = notice::message_with(&cfg_now, Kind::Success, &ev, ev.vars(), ("", ""));
        let seq = d
            .commit(|st| {
                let x = notice::Extra::default();
                let record = EventRecord {
                    ok: true,
                    steps: vec![StepResult {
                        id: "n".into(),
                        kind: "notify".into(),
                        stage: "notify".into(),
                        status: "pending".into(),
                        reason: "sending".into(),
                        ..StepResult::default()
                    }],
                    ..done(a, 1)
                };
                let (seq, _, _) = d.stage_event(
                    st,
                    (&cfg_now, &gens, &rule),
                    &w,
                    Recorded::new(&ev, &x, record, &[], true),
                );
                let mut note = Outgoing::new("step", msg);
                note.event_seq = seq;
                note.step = "n".into();
                note.inline = true;
                d.stage(st, (&cfg_now, &gens), ("r", &["a".into()]), note);
                seq
            })
            .unwrap();
        drop(d);
        let d = saved_daemon(&root, cfg);
        d.start_outbox().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !lock_of(&d.state).pending.is_empty() {
            assert!(Instant::now() < deadline, "the step's note did not go out");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let st = lock_of(&d.state).clone();
        let step = st.rules["r"]
            .events
            .iter()
            .find(|e| e.seq == seq)
            .unwrap()
            .steps
            .iter()
            .find(|s| s.id == "n")
            .cloned();
        assert_eq!(step.map(|s| s.status), Some("ok".to_owned()));
        let (no_work, _) = d.note_mapping("r", a, 300, false);
        assert!(no_work.is_none(), "the run is done: nothing runs twice");
        // The outbox thread still saves after its last note: let it end.
        lock_of(&d.outbox).take();
        let outbox = lock_of(&d.outbox_thread).take();
        outbox.unwrap().join().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_event_and_its_notes_reach_the_disk_together() {
        let root = temp_root("persist-event");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["a"]},
            "channels": [hook("a", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        let a = addr(2);
        assert!(d.note_mapping("r", a, 100, false).0.is_some());
        assert!(d.save_state());
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        // The save fails: nothing goes out until a save succeeds.
        d.fail_saves.store(1, Ordering::SeqCst);
        record_failed(&d, &w, sync_failed(a, "x"));
        assert!(rx.try_recv().is_err(), "held while the event is not on disk");
        let on_disk = State::load(&d.paths.state()).unwrap();
        assert!(on_disk.rules["r"].events.is_empty() && on_disk.pending.is_empty());
        d.release_held();
        let n = rx.try_recv().unwrap();
        assert_eq!(n.kind, "failure");
        // Saved as one: the event, its completion and its note.
        let on_disk = State::load(&d.paths.state()).unwrap();
        let rs = &on_disk.rules["r"];
        assert_eq!(rs.completed_gen, rs.mapping_gen);
        assert_eq!(on_disk.pending.len(), 1);
        assert_eq!(on_disk.pending[0].event_seq, rs.events[0].seq);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_outage_and_its_down_reach_the_disk_together() {
        let root = temp_root("persist-down");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["a"], "down_after": 60},
            "channels": [hook("a", 9)],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        lock_of(&d.live).insert(
            "r".into(),
            LiveRule {
                phase: "failing",
                down_since: time::now() - 600,
                epoch: 7,
                ..LiveRule::default()
            },
        );
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        d.check_down(&cfg);
        assert!(rx.try_recv().is_err(), "no `down` before its outage is on disk");
        drop(d);
        // A restart without the outage on disk: the next check sends one.
        let d = saved_daemon(&root, cfg.clone());
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        lock_of(&d.live).insert(
            "r".into(),
            LiveRule {
                phase: "failing",
                down_since: time::now() - 600,
                epoch: 7,
                ..LiveRule::default()
            },
        );
        d.check_down(&cfg);
        let down = rx.try_recv().unwrap();
        let on_disk = State::load(&d.paths.state()).unwrap();
        assert_eq!(on_disk.rules["r"].down.as_ref().map(|i| i.id), Some(down.incident));
        assert_eq!(on_disk.pending[0].incident, down.incident);
        d.note_done(&down, vec![sent_ok(1)]);
        // It ends; the `up` cannot be saved, then a restart sends it once.
        assert!(d.recover("r", time::now()).is_some());
        d.fail_saves.store(u32::MAX, Ordering::SeqCst);
        d.settle_all();
        assert!(rx.try_recv().is_err(), "no `up` before it is on disk");
        drop(d);
        let d = saved_daemon(&root, cfg);
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        d.replay(None, true);
        d.settle_all();
        let up = rx.try_recv().unwrap();
        assert_eq!((up.kind.as_str(), ids(&up)), ("up", vec!["a"]));
        d.settle_all();
        assert!(rx.try_recv().is_err(), "once");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_confirmation_holds_for_the_sync_request_it_was_made_for() {
        let root = temp_root("confirm");
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let base = json_cfg(serde_json::json!({
            "schema": 2,
            "apps": [{"id": "ds", "type": "downloadstation", "url": "http://127.0.0.1:9", "username": "u1", "password": "p1"}],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                       "dnat": {"mode": "follow", "host": "127.0.0.1"}, "steps": [
                {"id": "h", "type": "http", "stage": "sync", "method": "POST", "url": "http://127.0.0.1:9/port",
                 "headers": [{"name": "X-Tenant", "value": "blue"}, {"name": "X-Key", "value": "k1", "secret": true}]},
                {"id": "q", "type": "app", "stage": "sync", "app": "ds"}
            ]}]
        }));
        let key = |cfg: &Config| {
            config::write_config(&paths, cfg, config::Write::default()).unwrap();
            let sha = read_config(&paths).unwrap().1;
            let gens = Gens::next(&Gens::default(), None, cfg, &paths, &sha);
            confirm_key(cfg, &cfg.rules[0], &gens)
        };
        let first = key(&base);
        assert_eq!(key(&base), first);
        let header = |c: &mut Config, i: usize, v: &str| {
            if let StepKind::Http { headers, .. } = &mut c.rules[0].steps[0].kind {
                headers[i].value = v.into();
            }
        };
        let mut tenant = base.clone();
        header(&mut tenant, 0, "green");
        assert_ne!(key(&tenant), first, "a plain header picks another tenant");
        assert_ne!(key(&base), first, "and back is another request than the one confirmed");
        let mut secret = base.clone();
        header(&mut secret, 1, "k2");
        let k = key(&secret);
        assert_ne!(k, first, "a new secret header");
        assert!(!k.contains("k2") && !k.contains("k1"));
        let mut account = secret.clone();
        if let config::AppKind::Downloadstation { username, .. } = &mut account.apps[0].kind {
            *username = "u2".into();
        }
        let before = key(&secret);
        assert_ne!(key(&account), before, "another account");
        let mut note = account.clone();
        let before = key(&account);
        note.rules[0].note = "just a reminder".into();
        assert_eq!(key(&note), before, "a note changes nothing");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_tenant_header_edited_while_stopped_voids_the_confirmation() {
        let root = temp_root("confirm-offline");
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                       "dnat": {"mode": "follow", "host": "127.0.0.1"}, "steps": [
                {"id": "h", "type": "http", "stage": "sync", "method": "POST", "url": "http://127.0.0.1:9/port",
                 "headers": [{"name": "X-Tenant", "value": "blue"}]}
            ]}]
        }));
        let d = saved_daemon(&root, cfg.clone());
        let a = addr(1);
        {
            let gens = d.gens();
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.record_mapping(a, 100);
            rs.completed_gen = rs.mapping_gen;
            rs.confirmed_port = Some(40001);
            rs.confirmed_for = confirm_key(&cfg, &cfg.rules[0], &gens);
        }
        assert!(d.save_state());
        drop(d);
        let d = saved_daemon(&root, cfg.clone());
        assert_eq!(
            lock_of(&d.state).rules["r"].confirmed_port,
            Some(40001),
            "unchanged: it holds"
        );
        drop(d);
        let mut edited = cfg;
        if let StepKind::Http { headers, .. } = &mut edited.rules[0].steps[0].kind {
            headers[0].value = "green".into();
        }
        let d = saved_daemon(&root, edited);
        let rs = lock_of(&d.state).rules["r"].clone();
        assert_eq!((rs.confirmed_port, rs.unfinished(a)), (None, true));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_queued_run_never_reaches_a_secret_changed_before_it_starts() {
        let root = temp_root("dequeue");
        let (port, hits) = answer_all(200);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "channels": [
                {"id": "w", "type": "webhook", "url": format!("http://127.0.0.1:{port}/a"), "method": "POST",
                 "headers": [{"name": "X-Key", "value": "s1", "secret": true}]},
                {"id": "b", "type": "bark", "server": format!("http://127.0.0.1:{port}"), "key": "device1"}
            ],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "alerts": {"mode": "off"},
                       "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "w", "retries": 0},
                                 {"id": "m", "type": "notify", "stage": "notify", "channel": "b", "retries": 0}]}]
        }));
        let edits: [fn(&mut Config); 3] = [
            |c| {
                if let config::ChannelKind::Webhook { url, .. } = &mut c.channels[0].kind {
                    url.push_str("/moved");
                }
            },
            |c| {
                if let config::ChannelKind::Webhook { headers, .. } = &mut c.channels[0].kind {
                    headers[0].value = "s2".into();
                }
            },
            |c| {
                if let config::ChannelKind::Bark { key, .. } = &mut c.channels[1].kind {
                    *key = "device2".into();
                }
            },
        ];
        for edit in edits {
            let d = daemon(&root, cfg.clone());
            let a = addr(2);
            lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
            // Queued for the old target; the edit lands before it starts.
            let w = hold(&d, "r", a, Work::new("mapped", a, None));
            let mut moved = cfg.clone();
            edit(&mut moved);
            put(&d, moved);
            d.run_event("r", &w);
            assert_eq!(hits.load(Ordering::SeqCst), 0);
            assert!(lock_of(&d.state).rules["r"].events.is_empty());
            drop(d);
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn a_step_test_runs_only_the_file_it_was_confirmed_for() {
        let root = temp_root("test-pin");
        let (port, hits) = answer_all(200);
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                       "steps": [{"id": "h", "type": "http", "stage": "publish", "method": "POST",
                                  "url": format!("http://127.0.0.1:{port}/old")}]}]
        }));
        let mut other = cfg.clone();
        if let StepKind::Http { url, .. } = &mut other.rules[0].steps[0].kind {
            *url = format!("http://127.0.0.1:{port}/new");
        }
        let paths = Paths::under(&root);
        // Saved while queued (`true`: and loaded) or before it was queued.
        for (loaded, queued) in [(false, true), (true, true), (false, false)] {
            let d = saved_daemon(&root, cfg.clone());
            let sha = disk_sha(&paths);
            let a = addr(2);
            lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
            hold(&d, "r", a, Work::new("mapped", a, None));
            let save = || {
                config::write_config(&paths, &other, config::Write::default()).unwrap();
                if loaded {
                    let (c, sha) = read_config(&paths).unwrap();
                    let gens = d.gens_for(&c, &sha);
                    d.set_config(c, sha, gens);
                }
            };
            if !queued {
                save();
                assert_eq!(d.queue_test("r", "h", &sha).code, "config_conflict");
            } else {
                let rx = idle_worker(&d, "r");
                let me = Arc::clone(&d);
                let pin = sha.clone();
                let waiting = thread::spawn(move || me.queue_test("r", "h", &pin));
                let w = rx.recv_timeout(Duration::from_secs(5)).unwrap();
                save();
                d.run_test("r", &w);
                let r = waiting.join().unwrap();
                assert_eq!(r.code, "config_conflict", "loaded: {loaded}");
                lock_of(&d.workers).clear();
            }
            assert_eq!(hits.load(Ordering::SeqCst), 0, "loaded: {loaded}, queued: {queued}");
            drop(d);
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    /// Answers HTTP requests with `status`; runs `first` before the first
    /// answer (a barrier between a check's request and its record).
    fn answer_after(status: u16, first: Box<dyn FnOnce() + Send>) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut first = Some(first);
            for mut s in listener.incoming().flatten() {
                let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
                let mut buf = [0u8; 8192];
                let _ = s.read(&mut buf);
                if let Some(f) = first.take() {
                    f();
                }
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(reply.as_bytes());
            }
        });
        port
    }

    /// Rule `r` syncing qBittorrent connection `qb` (on `port`, as
    /// `user`); alerts go to Webhook `w`.
    fn qb_cfg(port: u16, user: &str) -> Config {
        json_cfg(serde_json::json!({
            "schema": 2,
            "notify": {"channels": ["w"], "failure": true},
            "channels": [{"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/", "method": "POST"}],
            "apps": [{"id": "qb", "type": "qbittorrent", "url": format!("http://127.0.0.1:{port}"),
                      "username": user, "password": "p", "interval": 60}],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "dnat": {"mode": "fixed", "host": "127.0.0.1", "port": 1},
                "steps": [{"id": "q", "type": "app", "app": "qb", "stage": "sync"}]
            }]
        }))
    }

    #[test]
    fn a_check_overtaken_by_its_connection_pauses_and_alerts_nothing() {
        let root = temp_root("overtaken");
        let paths = Paths::under(&root);
        let cfg = qb_cfg;
        // What happens while the old check waits for its answer.
        type Change = fn(&Arc<Shared>, &Paths, &Config);
        let cases: [(&str, Change); 3] = [
            ("another account", |d, _, c| {
                let mut new = c.clone();
                if let config::AppKind::Qbittorrent { username, .. } = &mut new.apps[0].kind {
                    *username = "other".into();
                }
                let old = d.config();
                d.forget_changed(&old, &new, &d.gens_for(&new, ""));
                put(d, new);
            }),
            ("deleted and made again", |d, paths, c| {
                let fresh = ["apps/qb".to_owned()];
                let how = config::Write {
                    by: "save",
                    fresh: &fresh,
                };
                config::write_config(paths, c, how).unwrap();
                let (new, sha) = read_config(paths).unwrap();
                assert_eq!(&new, c, "the same settings");
                let gens = d.gens_for(&new, &sha);
                let old = d.config();
                d.forget_changed(&old, &new, &gens);
                d.set_config(new, sha, gens);
            }),
            ("a newer check", |d, _, _| {
                job(d, "qb");
            }),
        ];
        for (what, change) in cases {
            let slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::default();
            let (held, at) = (Arc::clone(&slot), paths.clone());
            let port = answer_after(
                401,
                Box::new(move || {
                    let d = lock_of(&held).take().unwrap();
                    let c = d.config();
                    change(&d, &at, &c);
                }),
            );
            let d = saved_daemon(&root, cfg(port, "u"));
            *lock_of(&slot) = Some(Arc::clone(&d));
            let (tx, notes) = mpsc::channel();
            *lock_of(&d.outbox) = Some(tx);
            let a = addr(1);
            lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
            let w = hold(
                &d,
                "r",
                a,
                Work {
                    apps: vec![job(&d, "qb")],
                    ..Work::new("check", a, None)
                },
            );
            d.reconcile_rule("r", &w);
            assert!(lock_of(&slot).is_none(), "{what}: the barrier ran");
            assert!(lock_of(&d.state).paused().is_empty(), "{what}: nothing paused");
            assert_eq!(notes.try_iter().count(), 0, "{what}: no alert");
            assert_eq!(lock_of(&d.app_live)["qb"].checked, 0, "{what}: not recorded");
            drop(d);
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn a_connection_changed_after_its_check_starts_unpaused() {
        // The check recorded first; a check queued before the change
        // cannot record after it.
        let root = temp_root("after-check");
        let cfg = qb_cfg;
        let d = saved_daemon(&root, cfg(9, "u"));
        let a = addr(1);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("check", a, None));
        let check = || Check {
            read: Err("401".into()),
            source: "api",
            tcp: None,
            want: a.port(),
        };
        let (first, second) = (job(&d, "qb"), job(&d, "qb"));
        assert!(
            d.commit_check(("r", &w), &first, check(), Some("401")).is_none(),
            "the newer request decides"
        );
        assert_eq!(
            d.commit_check(("r", &w), &second, check(), Some("401")),
            Some((false, true))
        );
        let queued = job(&d, "qb");
        let mut new = cfg(9, "other");
        new.apps[0].name = d.config().apps[0].name.clone();
        let old = d.config();
        d.forget_changed(&old, &new, &d.gens_for(&new, ""));
        put(&d, new);
        assert!(lock_of(&d.state).paused().is_empty());
        let w = hold(&d, "r", a, Work::new("check", a, None));
        assert!(d.commit_check(("r", &w), &queued, check(), Some("401")).is_none());
        assert!(lock_of(&d.state).paused().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn follow_rules(above: &[&str]) -> (Config, Arc<Table>) {
        let cfg = json_cfg(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "r", "enabled": true, "proto": "udp", "local_port": 41000, "alerts": {"mode": "off"},
                 "dnat": {"mode": "follow", "host": "127.0.0.1"}},
                {"id": "s", "enabled": true, "proto": "udp", "local_port": 41001, "alerts": {"mode": "off"},
                 "interface": "eth9", "dnat": {"mode": "fixed", "host": "127.0.0.1", "port": 80}}
            ]
        }));
        let table = Table {
            above: above.iter().map(|l| (*l).to_owned()).collect(),
            ..Table::default()
        };
        (cfg, Arc::new(table))
    }

    #[test]
    fn a_follow_switch_is_signed_only_when_its_traffic_gets_through() {
        // (rule above the jump, shadowed?)
        let cases = [
            ("-A PREROUTING -i ppp0 -j RETURN", true),
            ("-A PREROUTING -j RETURN", true),
            // Another interface; only some of the traffic: warnings.
            ("-A PREROUTING -i eth9 -j RETURN", false),
            ("-A PREROUTING -i ppp0 -s 10.0.0.0/8 -j RETURN", false),
        ];
        for (above, shadowed) in cases {
            let root = temp_root("follow-shadow");
            let (port, hits) = answer_all(200);
            let (mut cfg, table) = follow_rules(&[above]);
            cfg.channels = json_cfg(serde_json::json!({"schema": 2, "channels": [hook("a", port)]})).channels;
            cfg.rules[0].steps = json_cfg(
                serde_json::json!({"schema": 2, "rules": [{"id": "x", "proto": "udp", "local_port": 1,
                    "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]}]}),
            )
            .rules[0]
                .steps
                .clone();
            let d = daemon_on(&root, cfg, table.clone());
            let a = addr(2);
            lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
            let w = hold(&d, "r", a, Work::new("mapped", a, None));
            d.run_event("r", &w);
            let st = lock_of(&d.state).clone();
            let ev = &st.rules["r"].events[0];
            let dnat = ev.steps.iter().find(|s| s.kind == "dnat").unwrap();
            let fs = lock_of(&d.fw).clone();
            if shadowed {
                assert_eq!(
                    (dnat.status.as_str(), dnat.reason.as_str()),
                    ("failed", "shadowed"),
                    "{above}"
                );
                assert!(!ev.ok, "{above}");
                assert_eq!(hits.load(Ordering::SeqCst), 0, "{above}: no success notification");
                assert!(!fs.ok && fs.message.contains("RETURN"), "{above}: {fs:?}");
                assert_eq!(st.rules["r"].confirmed_port, None, "{above}: not signed");
                assert_eq!(d.applied_target("r"), None, "{above}");
                assert_eq!(
                    table.forwards(),
                    ["eth9 41001 127.0.0.1:80"],
                    "{above}: back without it"
                );
            } else {
                assert_eq!(dnat.status, "ok", "{above}: {dnat:?}");
                assert!(ev.ok, "{above}");
                assert_eq!(hits.load(Ordering::SeqCst), 1, "{above}");
                assert!(fs.ok, "{above}: {fs:?}");
                assert_eq!(st.rules["r"].confirmed_port, Some(a.port()), "{above}");
                if above.contains("-s ") {
                    assert!(fs.warnings.iter().any(|w| w.contains("10.0.0.0/8")), "{above}: {fs:?}");
                }
            }
            settle_down(&d);
            drop(d);
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn a_dnat_write_overtaken_by_its_inputs_is_never_signed() {
        type Change = fn(&Arc<Shared>, &Table);
        let cases: [(&str, Change); 6] = [
            ("external port owner", |d, _| {
                d.block("r", "端口占用".into(), "external")
            }),
            ("another interface", |d, _| *lock_of(&d.wan) = "eth5".into()),
            ("target moved", |d, _| {
                let mut c = (*d.config()).clone();
                c.rules[0].dnat.host = "127.0.0.2".into();
                put(d, c);
            }),
            ("disabled", |d, _| {
                let mut c = (*d.config()).clone();
                c.rules[0].enabled = false;
                put(d, c);
            }),
            ("the session fails", |d, _| {
                lock_of(&d.live).get_mut("r").unwrap().phase = "failing";
            }),
            ("the mapping changes", |d, _| {
                lock_of(&d.state).rule_mut("r").record_mapping(addr(3), 200);
            }),
        ];
        for (what, change) in cases {
            let root = temp_root("fw-bound");
            let (cfg, table) = follow_rules(&[]);
            let d = daemon_on(&root, cfg, table.clone());
            d.apply_fw().unwrap();
            let a = addr(2);
            lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
            let w = hold(&d, "r", a, Work::new("mapped", a, None));
            let (me, t) = (Arc::clone(&d), Arc::clone(&table));
            *lock_of(&table.hook) = Some(Box::new(move || change(&me, &t)));
            let e = d.switch("r", a.port(), &w).unwrap_err();
            assert_eq!(e.reason, "stale", "{what}");
            assert_eq!(lock_of(&d.state).rules["r"].confirmed_port, None, "{what}: not signed");
            assert_eq!(d.applied_target("r"), None, "{what}");
            assert_eq!(
                table.forwards(),
                ["eth9 41001 127.0.0.1:80"],
                "{what}: the table went back"
            );
            assert!(lock_of(&d.fw).ok, "{what}: the table is right");
            settle_down(&d);
            drop(d);
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn a_dnat_write_follows_another_rule_changed_while_it_wrote() {
        let root = temp_root("fw-other");
        let (cfg, table) = follow_rules(&[]);
        let d = daemon_on(&root, cfg.clone(), table.clone());
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        let me = Arc::clone(&d);
        *lock_of(&table.hook) = Some(Box::new(move || {
            let mut new = me.config().as_ref().clone();
            new.rules[1].dnat.port = 81;
            let old = me.config();
            me.forget_changed(&old, &new, &me.gens_for(&new, ""));
            put(&me, new);
        }));
        let to = format!("127.0.0.1:{}", a.port());
        assert_eq!(d.switch("r", a.port(), &w).unwrap(), to);
        assert_eq!(lock_of(&d.state).rules["r"].confirmed_port, Some(a.port()));
        let mut got = table.forwards();
        got.sort();
        assert_eq!(got, ["eth9 41001 127.0.0.1:81".to_owned(), format!("ppp0 41000 {to}")]);
        assert_eq!(d.applied_target("s").map(|t| t.port()), Some(81));
        settle_down(&d);
        drop(d);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_rollback_leaves_the_table_unknown_and_nothing_signed() {
        let root = temp_root("fw-rollback");
        let (cfg, table) = follow_rules(&[]);
        let d = daemon_on(&root, cfg, table.clone());
        d.apply_fw().unwrap();
        let a = addr(2);
        lock_of(&d.state).rule_mut("r").record_mapping(a, 100);
        let w = hold(&d, "r", a, Work::new("mapped", a, None));
        let (me, t) = (Arc::clone(&d), Arc::clone(&table));
        *lock_of(&table.hook) = Some(Box::new(move || {
            lock_of(&me.live).get_mut("r").unwrap().phase = "failing";
            t.broken.store(true, Ordering::SeqCst);
        }));
        let e = d.switch("r", a.port(), &w).unwrap_err();
        assert_eq!(e.reason, "apply_failed", "{e:?}");
        assert!(e.message.contains("恢复原来的转发规则也失败"), "{}", e.message);
        assert_eq!(lock_of(&d.state).rules["r"].confirmed_port, None);
        assert!(lock_of(&d.applied).is_none(), "the table is unknown");
        assert_eq!(d.applied_target("r"), None);
        assert!(!lock_of(&d.fw).ok);
        settle_down(&d);
        drop(d);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn capture_notes(d: &Shared) -> Receiver<Note> {
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);
        rx
    }

    fn notice_config(port: u16) -> Config {
        json_cfg(serde_json::json!({
            "schema":2,"channels":[hook("a",port)],"notify":{"channels":["a"],"down_after":60,"failure":true,"success":true,"up":true},
            "rules":[{"id":"r","proto":"udp","enabled":true,"local_port":41000}]
        }))
    }

    fn test_mapping(d: &Shared) -> Work {
        let a = addr(2);
        d.note_mapping("r", a, time::now(), false);
        hold(d, "r", a, Work::new("mapped", a, None))
    }

    fn await_condition(f: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < deadline, "condition timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn swap_config(d: &Shared, new: &Config) {
        config::write_config(&d.paths, new, config::Write::default()).unwrap();
        let (cfg, sha) = read_config(&d.paths).unwrap();
        let gens = d.gens_for(&cfg, &sha);
        let _guard = lock_of(&d.changing);
        d.forget_changed(&d.config(), &cfg, &gens);
        d.set_config(cfg, sha, gens);
    }

    #[test]
    fn terminal_events_survive_an_empty_outbox_and_a_failed_save() {
        for mode in ["none", "disabled", "duplicate", "write-error"] {
            let root = temp_root(mode);
            let (port, hits) = answer_all(if matches!(mode, "disabled" | "duplicate") {
                500
            } else {
                200
            });
            let mut cfg = notice_config(9);
            if matches!(mode, "disabled" | "none") {
                cfg.rules[0].alerts.mode = config::AlertMode::Off;
            }
            cfg.rules[0].steps=serde_json::from_value(serde_json::json!([{
                "type":"http","method":"POST","id":"p","stage":"publish","url":format!("http://127.0.0.1:{port}/"),"retries":0
            }])).unwrap();
            let d = saved_daemon(&root, cfg.clone());
            let rx = capture_notes(&d);
            let w = test_mapping(&d);
            if mode == "write-error" {
                d.fail_saves.store(u32::MAX, Ordering::SeqCst);
            }
            d.run_event("r", &w);
            if mode == "duplicate" {
                let n = rx.try_recv().unwrap();
                d.note_done(&n, vec![sent_ok(1)]);
                d.run_event("r", &w);
            }
            if mode == "write-error" {
                assert!(!lock_of(&d.persist).ok);
                assert_eq!(lock_of(&d.live)["r"].trigger, "blocked:persist");
                d.fail_saves.store(0, Ordering::SeqCst);
                d.release_held();
                assert!(lock_of(&d.persist).ok);
            }
            let disk = State::load(&d.paths.state()).unwrap();
            assert!(disk.pending.is_empty() && rx.try_recv().is_err(), "{mode}");
            let rs = &disk.rules["r"];
            assert_eq!(rs.completed_gen, rs.mapping_gen);
            let n = if mode == "duplicate" { 2 } else { 1 };
            assert_eq!(rs.events.len(), n, "{mode}");
            drop(d);
            let d = saved_daemon(&root, cfg);
            assert!(d.note_mapping("r", w.addr, time::now(), false).0.is_none());
            assert_eq!(hits.load(Ordering::SeqCst), n as u64);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_switch_losing_its_entry_or_sync_generation_cannot_publish() {
        let (sync, synced) = answer_all(200);
        let (publish, published) = answer_all(200);
        let (channel, notified) = answer_all(200);
        for change in ["conflict", "fresh"] {
            let root = temp_root(&format!("switch-loss-{change}"));
            let (mut cfg, table) = follow_rules(&[]);
            for r in &mut cfg.rules {
                r.dnat.host = "192.168.77.10".into();
            }
            cfg.channels.push(serde_json::from_value(hook("a", channel)).unwrap());
            cfg.rules[0].steps=serde_json::from_value(serde_json::json!([
                {"id":"s","type":"http","method":"POST","stage":"sync","retries":0,"url":format!("http://127.0.0.1:{sync}/")},
                {"id":"p","type":"http","method":"POST","stage":"publish","retries":0,"url":format!("http://127.0.0.1:{publish}/")},
                {"id":"n","type":"notify","stage":"notify","channel":"a","retries":0}
            ])).unwrap();
            assert!(config::validate(&cfg).is_empty(), "{:?}", config::validate(&cfg));
            let d = daemon_on(&root, cfg.clone(), table.clone());
            swap_config(&d, &cfg);
            d.apply_fw().unwrap();
            let w = test_mapping(&d);
            let me = d.clone();
            *lock_of(&table.hook) = Some(Box::new(move || {
                if change == "conflict" {
                    me.block("r", "端口占用".into(), "external");
                } else {
                    let key = "rules/r/steps/s";
                    let before = me.gens().of(key);
                    config::write_config(
                        &me.paths,
                        &cfg,
                        config::Write {
                            by: "save",
                            fresh: &[key.to_owned()],
                        },
                    )
                    .unwrap();
                    swap_config(&me, &cfg);
                    assert_ne!(me.gens().of(key), before);
                }
            }));
            d.run_event("r", &w);
            assert_eq!(d.applied_target("r"), None);
            assert!(lock_of(&d.state).rules["r"].confirmed_port.is_none());
            assert_eq!(table.forwards(), ["eth9 41001 192.168.77.10:80"]);
            settle_down(&d);
            std::fs::remove_dir_all(root).unwrap();
        }
        assert_eq!(
            (
                synced.load(Ordering::Relaxed),
                published.load(Ordering::Relaxed),
                notified.load(Ordering::Relaxed)
            ),
            (2, 0, 0)
        );
    }

    #[test]
    fn a_shadow_revokes_a_previous_port_even_offline_until_a_fresh_switch() {
        let root = temp_root("revoke");
        let (cfg, table) = follow_rules(&["-A PREROUTING -i ppp0 -p udp -m udp --dport 41000 -j RETURN"]);
        let d = daemon_on(&root, cfg.clone(), table.clone());
        let w = test_mapping(&d);
        {
            let mut st = lock_of(&d.state);
            let rs = st.rule_mut("r");
            rs.confirmed_port = Some(40001);
            rs.confirmed_for = confirm_key(&cfg, &cfg.rules[0], &d.gens());
        }
        assert!(d.save_state());
        d.apply_fw().unwrap();
        assert_eq!(d.applied_target("r").unwrap().port(), 40001);
        assert_eq!(d.switch("r", 40002, &w).unwrap_err().reason, "shadowed");
        d.check_fw(false);
        assert_eq!(d.applied_target("r"), None);
        let disk = State::load(&d.paths.state()).unwrap();
        assert!(disk.rules["r"].confirmed_for.is_empty() && disk.rules["r"].confirmed_port.is_none());
        assert_eq!(plan(&cfg, &disk, "ppp0", &d.gens()).forwards.len(), 1);
        settle_down(&d);
        drop(d);
        let (_, clean) = follow_rules(&[]);
        let d = daemon_on(&root, cfg, clean);
        d.apply_fw().unwrap();
        assert_eq!(d.applied_target("r"), None);
        let w = test_mapping(&d);
        d.switch("r", w.addr.port(), &w).unwrap();
        assert_eq!(d.applied_target("r").unwrap().port(), w.addr.port());
        settle_down(&d);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_fixed_repair_is_bound_to_every_original_target() {
        let (a, one) = answer_all(200);
        let (b, two) = answer_all(200);
        for edit in ["url", "path", "header", "secret", "script", "recreate"] {
            let root = temp_root(edit);
            let (d, flip, mut cfg) = wiped_fixed_rule(&root, a);
            let config::ChannelKind::Webhook { headers, .. } = &mut cfg.channels[0].kind else {
                unreachable!()
            };
            headers.push(config::Header {
                name: "X-Custom".into(),
                value: "private-marker".into(),
                secret: true,
            });
            swap_config(&d, &cfg);
            let rx = idle_worker(&d, "r");
            let w = test_mapping(&d);
            d.run_event("r", &w);
            let disk = State::load(&d.paths.state()).unwrap();
            assert!(disk.rules["r"].pending_fixed.is_some());
            let text = std::fs::read_to_string(d.paths.state()).unwrap();
            for private in ["private-marker", "echo published"] {
                assert!(!text.contains(private) && !text.contains(&config::sha256_hex(private.as_bytes())[..16]));
            }
            let config::ChannelKind::Webhook { url, headers, .. } = &mut cfg.channels[0].kind else {
                unreachable!()
            };
            match edit {
                "url" => *url = format!("http://127.0.0.1:{b}/"),
                "path" => url.push_str("moved"),
                "header" => headers[0].name = "X-Other".into(),
                "secret" => headers[0].value = "new-marker".into(),
                "script" => {
                    if let StepKind::Script { script } = &mut cfg.rules[0].steps[0].kind {
                        script.push_str(" again");
                    }
                }
                _ => {
                    config::write_config(
                        &d.paths,
                        &cfg,
                        config::Write {
                            by: "save",
                            fresh: &["channels/a".into()],
                        },
                    )
                    .unwrap();
                }
            }
            swap_config(&d, &cfg);
            flip.flipped.store(true, Ordering::Relaxed);
            d.repair_fixed(&cfg);
            assert!(rx.try_recv().is_err(), "{edit}");
            let disk = State::load(&d.paths.state()).unwrap();
            assert!(disk.rules["r"].pending_fixed.is_none(), "{edit}");
            assert!(disk.rules["r"].events[0].notice.contains("不再"), "{edit}");
            assert!(d.note_mapping("r", w.addr, time::now() + 10000, false).0.is_none());
            std::fs::remove_dir_all(root).unwrap();
        }
        assert_eq!((one.load(Ordering::Relaxed), two.load(Ordering::Relaxed)), (0, 0));
    }

    #[test]
    fn rebuilding_generations_revokes_replay_recovery_and_secret_header_confirmations() {
        for loss in ["missing", "corrupt", "incomplete", "evicted"] {
            let root = temp_root(loss);
            let mut cfg = notice_config(9);
            cfg.rules[0].dnat.mode = DnatMode::Follow;
            cfg.rules[0].dnat.host = "127.0.0.1".into();
            cfg.rules[0].steps = serde_json::from_value(serde_json::json!([{
                "id":"s","type":"http","stage":"sync","url":"http://127.0.0.1:9/","method":"POST",
                "headers":[{"name":"X-Sync","secret":true,"value":"old-marker"}]
            }]))
            .unwrap();
            let paths = Paths::under(&root);
            std::fs::create_dir_all(&paths.config_dir).unwrap();
            std::fs::write(paths.config(), serde_json::to_vec(&cfg).unwrap()).unwrap();
            config::version(&paths).unwrap();
            let d = saved_daemon(&root, cfg.clone());
            let w = test_mapping(&d);
            let key = confirm_key(&cfg, &cfg.rules[0], &d.gens());
            {
                let mut st = lock_of(&d.state);
                let rs = st.rule_mut("r");
                rs.confirmed_for = key.clone();
                rs.confirmed_port = Some(w.addr.port());
            }
            failed_to(&d, "x", &["a"]);
            d.send_note(&cfg, "r", &["a".into()], Outgoing::new("auth", message("pending")))
                .unwrap();
            drop(d);
            if loss == "evicted" {
                let mut other = notice_config(9);
                other.channels = (0..1050)
                    .map(|i| serde_json::from_value(hook(&format!("c{i}"), 9)).unwrap())
                    .collect();
                config::write_config(&paths, &other, config::Write::default()).unwrap();
                config::write_config(&paths, &cfg, config::Write::default()).unwrap();
            } else {
                if let StepKind::Http { headers, .. } = &mut cfg.rules[0].steps[0].kind {
                    headers[0].value = "different".into();
                }
                if let config::ChannelKind::Webhook { url, .. } = &mut cfg.channels[0].kind {
                    url.push_str("different");
                }
                std::fs::write(paths.config(), serde_json::to_vec(&cfg).unwrap()).unwrap();
                match loss {
                    "missing" => std::fs::remove_file(paths.config_rev()).unwrap(),
                    "incomplete" => {
                        let mut rev = config::read_rev(&paths);
                        rev.targets.clear();
                        rev.sha256 = disk_sha(&paths);
                        std::fs::write(paths.config_rev(), serde_json::to_vec(&rev).unwrap()).unwrap();
                    }
                    _ => std::fs::write(paths.config_rev(), b"{").unwrap(),
                }
                config::version(&paths).unwrap();
            }
            let d = saved_daemon(&root, cfg.clone());
            assert_ne!(confirm_key(&cfg, &cfg.rules[0], &d.gens()), key, "{loss}");
            assert_eq!(lock_of(&d.state).rules["r"].confirmed_port, None);
            let rx = capture_notes(&d);
            d.replay(None, true);
            assert_eq!(lock_of(&d.notice).as_ref().unwrap().channels[0].code, "retargeted");
            record_failed(&d, &w, done(w.addr, 130));
            assert!(rx.try_recv().is_err(), "{loss}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn overlapping_failures_settle_by_attempt_target_and_incident() {
        for case in ["retarget", "accepted", "resync", "second"] {
            for reverse in [false, true] {
                for restart in [false, true] {
                    let root = temp_root("receipts");
                    let mut cfg = notice_config(9);
                    let mut d = saved_daemon(&root, cfg.clone());
                    let mut rx = capture_notes(&d);
                    let w = test_mapping(&d);
                    let fail = || sync_failed(w.addr, "p");
                    record_failed(&d, &w, fail());
                    let one = rx.try_recv().unwrap();
                    match case {
                        "retarget" => {
                            cfg = notice_config(8);
                            swap_config(&d, &cfg);
                        }
                        "accepted" => d.note_done(&one, vec![sent_ok(1)]),
                        "second" => {
                            record_failed(&d, &w, done(w.addr, 130));
                            assert!(rx.try_recv().is_err());
                        }
                        _ => {}
                    }
                    let mut next = fail();
                    if matches!(case, "accepted" | "resync") {
                        next.kind = "resync".into();
                    }
                    record_failed(&d, &w, next);
                    let two = rx.try_recv().unwrap();
                    assert_ne!(one.id, two.id);
                    assert_eq!(one.incident == two.incident, case != "second");
                    if restart {
                        drop(d);
                        d = saved_daemon(&root, cfg.clone());
                        rx = capture_notes(&d);
                        d.replay(None, true);
                        assert!(rx.try_iter().all(|n| n.kind == "failure"));
                    }
                    let first = || {
                        if case != "accepted" {
                            d.note_done(&one, vec![if case == "resync" { sent_err("x", 1) } else { sent_ok(1) }]);
                        }
                    };
                    let second =
                        || d.note_done(&two, vec![if case == "resync" { sent_ok(2) } else { sent_err("x", 1) }]);
                    if reverse {
                        second();
                        first();
                    } else {
                        first();
                        second();
                    }
                    record_failed(&d, &w, done(w.addr, 150));
                    let got: Vec<_> = rx.try_iter().map(|n| (n.kind, n.incident)).collect();
                    let want = if case == "retarget" {
                        vec![]
                    } else {
                        vec![("success".to_owned(), one.incident)]
                    };
                    assert_eq!(got, want, "{case} reverse={reverse} restart={restart}");
                    std::fs::remove_dir_all(root).unwrap();
                }
            }
        }
    }

    #[test]
    fn nine_outages_keep_their_own_receipts_across_restart() {
        let root = temp_root("nine-outages");
        let cfg = notice_config(9);
        let mut d = saved_daemon(&root, cfg.clone());
        let mut rx = capture_notes(&d);
        test_mapping(&d);
        for count in 1..=9 {
            lock_of(&d.live).insert(
                "r".into(),
                LiveRule {
                    phase: "failing",
                    down_since: time::now() - 600,
                    epoch: 7,
                    ..LiveRule::default()
                },
            );
            d.check_down(&cfg);
            assert!(d.recover("r", time::now()).is_none());
            assert_eq!(lock_of(&d.state).rules["r"].settling.len(), count);
            if count == 8 {
                drop(d);
                d = saved_daemon(&root, cfg.clone());
                rx = capture_notes(&d);
                d.replay(None, true);
                d.settle_all();
            }
        }
        let mut downs: Vec<_> = rx.try_iter().collect();
        assert_eq!(downs.len(), 9);
        while let Some(n) = downs.pop() {
            d.note_done(&n, vec![sent_ok(1)]);
            let up = rx.try_recv().unwrap();
            assert_eq!((up.kind.as_str(), up.incident, ids(&up)), ("up", n.incident, vec!["a"]));
            d.note_done(&up, vec![sent_ok(1)]);
        }
        assert!(lock_of(&d.state).rules["r"].settling.is_empty());
        assert!(rx.try_recv().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn timed_daemon(root: &std::path::Path, cfg: &Config, when: &str) -> Arc<Shared> {
        let d = saved_daemon(root, cfg.clone());
        if when != "clock" {
            return d;
        }
        let mut fake = bare_router();
        fake.nvram.insert("ntp_ready".into(), "0".into());
        let paths = Paths::under(root);
        let snapshot = read_config(&paths).unwrap();
        Shared::new(paths, Arc::new(fake), snapshot, Arc::new(AtomicBool::new(false)))
    }

    fn queue_blocker(cfg: &mut Config) -> (Receiver<()>, mpsc::Sender<()>) {
        let (started, waiting) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let slow = answer_after(
            200,
            Box::new(move || {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }),
        );
        cfg.channels.push(serde_json::from_value(hook("slow", slow)).unwrap());
        (waiting, release)
    }

    #[test]
    fn the_outbox_revalidates_on_dequeue_clock_wait_and_retry() {
        for when in ["before", "gone", "clock", "backoff", "queued", "stale"] {
            let root = temp_root(when);
            let (a, one) = answer_all(500);
            let (b, two) = answer_all(200);
            let mut cfg = notice_config(a);
            if when == "clock"
                && let config::ChannelKind::Webhook { url, .. } = &mut cfg.channels[0].kind
            {
                *url = format!("https://127.0.0.1:{a}/");
            }
            let barrier = (when == "queued").then(|| queue_blocker(&mut cfg));
            let d = timed_daemon(&root, &cfg, when);
            let rx = capture_notes(&d);
            if when == "queued" {
                d.send_note(&cfg, "r", &["slow".into()], Outgoing::new("auth", message("first")))
                    .unwrap();
            }
            if when == "stale" {
                let w = test_mapping(&d);
                record_failed(&d, &w, sync_failed(w.addr, "q"));
                lock_of(&d.state).rule_mut("r").failure = None;
            } else {
                d.send_note(&cfg, "r", &["a".into()], Outgoing::new("auth", message("test")))
                    .unwrap();
            }
            let mut next = notice_config(b);
            if when == "gone" {
                next.channels.clear();
                next.notify.channels.clear();
            }
            let later = matches!(when, "backoff" | "queued" | "clock");
            if !later && when != "stale" {
                swap_config(&d, &next);
            }
            let me = Arc::clone(&d);
            let worker = thread::spawn(move || me.outbox(&rx));
            if later {
                match when {
                    "queued" => barrier
                        .as_ref()
                        .unwrap()
                        .0
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap(),
                    "backoff" => {
                        await_condition(|| one.load(Ordering::Relaxed) == 1);
                        thread::sleep(Duration::from_millis(80));
                    }
                    _ => {
                        assert!(!d.clock_ready());
                        thread::sleep(Duration::from_millis(250));
                    }
                }
                swap_config(&d, &next);
                if let Some((_, release)) = barrier {
                    release.send(()).unwrap();
                }
            }
            lock_of(&d.outbox).take();
            worker.join().unwrap();
            let expected = match when {
                "gone" => "gone",
                "stale" => "stale",
                _ => "retargeted",
            };
            let notice = lock_of(&d.notice).clone().unwrap();
            assert_eq!(notice.channels[0].code, expected, "{when}");
            assert_eq!(notice.channels[0].attempts, u32::from(when == "backoff"));
            assert_eq!(
                (one.load(Ordering::Relaxed), two.load(Ordering::Relaxed)),
                (u64::from(when == "backoff"), 0),
                "{when}"
            );
            assert!(State::load(&d.paths.state()).unwrap().pending.is_empty());
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn ordinary_app_auth_cannot_cross_a_reload() {
        for when in ["before", "between", "after", "current"] {
            let root = temp_root("ordinary-auth");
            let (tx, request) = mpsc::channel();
            let (release, rx) = mpsc::channel();
            let port = answer_after(
                401,
                Box::new(move || {
                    tx.send(()).unwrap();
                    rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }),
            );
            let old = qb_cfg(port, "first");
            let d = saved_daemon(&root, old.clone());
            let notes = capture_notes(&d);
            let w = test_mapping(&d);
            let me = Arc::clone(&d);
            let worker = thread::spawn(move || me.run_event("r", &w));
            request.recv_timeout(Duration::from_secs(5)).unwrap();
            if when == "current" {
                release.send(()).unwrap();
                worker.join().unwrap();
                assert_eq!(State::load(&d.paths.state()).unwrap().paused(), ["qb"]);
                assert_eq!(notes.try_recv().unwrap().kind, "failure");
            } else {
                config::write_config(&d.paths, &qb_cfg(port, "other"), config::Write::default()).unwrap();
                let (new, sha) = read_config(&d.paths).unwrap();
                let gens = d.gens_for(&new, &sha);
                if when == "before" {
                    release.send(()).unwrap();
                    await_condition(|| worker.is_finished());
                }
                let guard = lock_of(&d.changing);
                d.forget_changed(&old, &new, &gens);
                if when == "between" {
                    release.send(()).unwrap();
                    thread::sleep(Duration::from_millis(100));
                    assert!(!worker.is_finished());
                }
                d.set_config(new, sha, gens);
                drop(guard);
                if when == "after" {
                    release.send(()).unwrap();
                }
                worker.join().unwrap();
                let st = lock_of(&d.state);
                assert!(
                    st.paused().is_empty() && st.pending.is_empty() && st.rules["r"].events.is_empty(),
                    "{when}"
                );
                assert!(notes.try_recv().is_err());
            }
            settle_down(&d);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    fn two_channel_run(a: u16, b: u16, publish: u16, retries: u32) -> Config {
        json_cfg(serde_json::json!({
            "schema":2,"channels":[hook("a",a),hook("b",b)],"notify":{"channels":["a","b"]},
            "rules":[{"id":"r","enabled":true,"proto":"udp","local_port":41000,"alerts":{"mode":"off"},
                "steps":[{"id":"p","type":"http","method":"POST","url":format!("http://127.0.0.1:{publish}/"),"stage":"publish","retries":0},
                {"id":"n","type":"notify","stage":"notify","retries":retries}]}]
        }))
    }

    fn saved_step(d: &Shared) -> StepResult {
        State::load(&d.paths.state()).unwrap().rules["r"].events[0]
            .steps
            .iter()
            .find(|r| r.id == "n")
            .unwrap()
            .clone()
    }

    #[test]
    fn zero_retries_on_replay_settles_each_channel_once() {
        let (a, one) = answer_all(200);
        let (b, two) = answer_all(500);
        let (p, published) = answer_all(200);
        for terminal in ["send_failed", "expired", "retargeted", "gone"] {
            let root = temp_root(terminal);
            let mut cfg = two_channel_run(a, b, p, 0);
            let d = saved_daemon(&root, cfg.clone());
            let w = test_mapping(&d);
            d.interrupt_after_commit.store(true, Ordering::SeqCst);
            d.run_event("r", &w);
            let step = saved_step(&d);
            assert_eq!(
                (step.status.as_str(), step.reason.as_str(), step.attempts),
                ("pending", "interrupted", 0)
            );
            let mut st = State::load(&d.paths.state()).unwrap();
            assert_eq!(st.pending.len(), 2);
            assert!(
                st.pending
                    .iter()
                    .all(|p| p.policy.is_some_and(|x| x.retries == 0 && x.total == 2))
            );
            if terminal == "expired" {
                st.pending[1].time = 1;
                st.save(&d.paths.state()).unwrap();
            }
            if terminal == "gone" {
                cfg.channels.pop();
                cfg.notify.channels.pop();
            }
            if terminal == "retargeted"
                && let config::ChannelKind::Webhook { url, .. } = &mut cfg.channels[1].kind
            {
                url.push_str("changed");
            }
            drop(d);
            let d = saved_daemon(&root, cfg.clone());
            let first = st.pending.remove(0);
            let n = d.note_of(&cfg, &d.gens(), first, time::now());
            let sent = d.deliver(&d.http, &n.channels[0], &n);
            d.note_done(&n, vec![sent]);
            let step = saved_step(&d);
            assert_eq!(step.status, "pending");
            assert_eq!(step.params["sent"], serde_json::json!(["a"]));
            assert_eq!(step.params["pending"], serde_json::json!(["b"]));
            let n = d.note_of(&cfg, &d.gens(), st.pending.remove(0), time::now());
            let results = n.channels.iter().map(|ch| d.deliver(&d.http, ch, &n)).collect();
            d.note_done(&n, results);
            let step = saved_step(&d);
            assert_eq!((step.status.as_str(), step.reason.as_str()), ("failed", "partial"));
            assert_eq!(step.params["failed"][0]["code"], terminal);
            assert_eq!(step.params["attempts"]["b"], u32::from(terminal == "send_failed"));
            assert!(State::load(&d.paths.state()).unwrap().pending.is_empty());
            assert!(d.note_mapping("r", w.addr, time::now(), false).0.is_none());
            std::fs::remove_dir_all(root).unwrap();
        }
        assert_eq!(
            (
                published.load(Ordering::Relaxed),
                one.load(Ordering::Relaxed),
                two.load(Ordering::Relaxed)
            ),
            (4, 4, 1)
        );
    }

    #[test]
    fn notify_shutdown_keeps_the_unfinished_channel_and_remaining_budget() {
        for when in ["clock", "backoff", "partial"] {
            let root = temp_root("interrupt");
            let (a, one) = answer_all(200);
            let (p, published) = answer_all(200);
            let (b, two) = answer_sequence(500, if when == "partial" { 200 } else { 500 });
            let mut cfg = two_channel_run(a, b, p, 3);
            if when != "partial" {
                cfg.notify.channels.remove(0);
            }
            if when == "clock"
                && let config::ChannelKind::Webhook { url, .. } = &mut cfg.channels[1].kind
            {
                *url = format!("https://127.0.0.1:{b}/");
            }
            let d = timed_daemon(&root, &cfg, when);
            let w = test_mapping(&d);
            let me = Arc::clone(&d);
            let worker = thread::spawn(move || me.run_event("r", &w));
            if when == "clock" {
                await_condition(|| !lock_of(&d.state).pending.is_empty());
            } else {
                await_condition(|| {
                    two.load(Ordering::Relaxed) == 1 && (when != "partial" || one.load(Ordering::Relaxed) == 1)
                });
            }
            thread::sleep(Duration::from_millis(100));
            d.stop.store(true, Ordering::Relaxed);
            worker.join().unwrap();
            let after = State::load(&d.paths.state()).unwrap();
            assert_eq!(after.pending.len(), 1, "{when}");
            assert_eq!(after.pending[0].channels, ["b"]);
            let budget = after.pending[0].policy.unwrap();
            assert_eq!((budget.retries, budget.attempts), (3, u32::from(when != "clock")));
            assert_eq!(saved_step(&d).reason, "interrupted");
            drop(d);
            let d = saved_daemon(&root, cfg);
            let rx = capture_notes(&d);
            d.replay(None, true);
            let n = rx.try_recv().unwrap();
            assert_eq!(ids(&n), ["b"]);
            assert!(rx.try_recv().is_err() && d.note_mapping("r", addr(2), time::now(), false).0.is_none());
            if when == "partial" {
                let sent = d.deliver(&d.http, &n.channels[0], &n);
                assert!(sent.result.is_ok());
                d.note_done(&n, vec![sent]);
                let row = saved_step(&d);
                assert_eq!(row.status, "ok");
                assert_eq!(row.params["sent"], serde_json::json!(["a", "b"]));
                assert_eq!(row.params["attempts"], serde_json::json!({"a":1,"b":2}));
                assert!(State::load(&d.paths.state()).unwrap().pending.is_empty());
            } else if when != "clock" {
                let me = Arc::clone(&d);
                let worker = thread::spawn(move || {
                    let sent = me.deliver(&me.http, &n.channels[0], &n);
                    me.note_done(&n, vec![sent]);
                });
                await_condition(|| two.load(Ordering::Relaxed) == 2);
                d.stop.store(true, Ordering::Relaxed);
                worker.join().unwrap();
                assert_eq!(
                    State::load(&d.paths.state()).unwrap().pending[0]
                        .policy
                        .unwrap()
                        .attempts,
                    2
                );
            }
            assert_eq!(
                (published.load(Ordering::Relaxed), one.load(Ordering::Relaxed)),
                (1, u64::from(when == "partial"))
            );
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
