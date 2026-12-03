//! The daemon: one STUN session and one action worker per enabled rule,
//! DNAT upkeep, global notifications (sent from an outbox thread), app
//! reconciliation, the control socket and the status file.
//!
//! Lock order: `status` before all others, `live` before `state`; no other
//! lock is held while taking another.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;

use ratatoskr_sys::{Runner, fsx, lock};

use crate::actions::{Event, Exec, Http, Message};
use crate::config::{self, Channel, Config, DnatMode, Proto, Rule, StepKind};
use crate::ctl::{self, Request, Response};
use crate::fw;
use crate::notice::{self, Decision, Kind};
use crate::paths::Paths;
use crate::pipeline::{self, Hooks};
use crate::session::{self, Ctl, Report, Timing};
use crate::state::{AppState, EventRecord, Mapping, RuleState, State};
use crate::{error, info, router, time, warn};

const TICK: Duration = Duration::from_secs(1);
const CHECK_EVERY: Duration = Duration::from_secs(30);
const SESSION_STOP_WAIT: Duration = Duration::from_secs(10);
const RETRY_FIRST: u64 = 300;
const RETRY_MAX: u64 = 6 * 3600;
/// Send attempts for one notification: now, then after these waits.
const NOTE_RETRY: [u64; 2] = [10, 60];
const NOTE_TIMEOUT: Duration = Duration::from_secs(20);

fn lock_of<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a rule's session is doing, for the status file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LiveRule {
    /// `starting`, `mapped`, `failing`.
    pub phase: &'static str,
    pub mapped: Option<SocketAddrV4>,
    pub servers: Vec<String>,
    pub last_probe: u64,
    pub error: String,
    /// Empty while the keepalive works.
    pub keepalive: String,
    pub busy: bool,
    /// TCP DNAT targets: did a connection from the router succeed?
    pub target_ok: Option<bool>,
    /// Start of the current run of failed probes; 0 when mapped.
    pub down_since: u64,
    #[serde(skip)]
    down_sent: bool,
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
}

/// An app connection, for the status file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AppStatus {
    pub id: String,
    pub paused: bool,
    pub reason: String,
    pub since: u64,
    /// Last reconciliation: time, the port read, and an error.
    pub checked: u64,
    pub port: Option<u16>,
    pub error: String,
}

/// The last global notification.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NoticeStatus {
    pub time: u64,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
struct AppLive {
    checked: u64,
    port: Option<u16>,
    error: String,
}

/// One global notification on its way out.
struct Note {
    rule: String,
    channels: Vec<Channel>,
    msg: Message,
    secrets: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FwStatus {
    pub ok: bool,
    pub message: String,
    pub checked: u64,
    pub forwards: usize,
    pub forward_dnat: Option<bool>,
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
    pub since: u64,
    pub dnat: Option<SocketAddrV4>,
    pub history: Vec<Mapping>,
    pub last_event: Option<EventRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub version: &'static str,
    pub commit: &'static str,
    pub pid: u32,
    pub started: u64,
    pub now: u64,
    pub wan: String,
    pub clock: bool,
    pub fw: FwStatus,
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
    /// `check`: the app connections that are due.
    apps: Vec<String>,
}

impl Work {
    const fn new(kind: &'static str, addr: SocketAddrV4, old: Option<SocketAddrV4>) -> Self {
        Self {
            kind,
            addr,
            old,
            down_for: 0,
            apps: Vec::new(),
        }
    }
}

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

pub struct Shared {
    paths: Paths,
    runner: Arc<dyn Runner>,
    http: Http,
    cfg: Mutex<Arc<Config>>,
    state: Mutex<State>,
    live: Mutex<BTreeMap<String, LiveRule>>,
    tasks: Mutex<BTreeMap<String, Task>>,
    workers: Mutex<BTreeMap<String, Sender<Work>>>,
    reconcile: Mutex<()>,
    wan: Mutex<String>,
    fw: Mutex<FwStatus>,
    targets: Mutex<BTreeMap<String, (SocketAddrV4, bool)>>,
    outbox: Mutex<Option<Sender<Note>>>,
    notice: Mutex<Option<NoticeStatus>>,
    app_live: Mutex<BTreeMap<String, AppLive>>,
    /// Serializes status writes; holds the last write error.
    status: Mutex<String>,
    clock: AtomicBool,
    stop: Arc<AtomicBool>,
    epoch: AtomicU64,
    started: u64,
}

/// The DNAT target of a rule, from its mode and the confirmed port.
#[must_use]
pub fn target_of(rule: &Rule, rs: Option<&RuleState>) -> Option<SocketAddrV4> {
    let host: Ipv4Addr = rule.dnat.host.parse().ok()?;
    match rule.dnat.mode {
        DnatMode::None => None,
        DnatMode::Fixed => Some(SocketAddrV4::new(host, rule.dnat.port)),
        DnatMode::Follow => rs.and_then(|s| s.confirmed_port).map(|p| SocketAddrV4::new(host, p)),
    }
}

/// The DNAT plan for the enabled rules.
#[must_use]
pub fn plan(cfg: &Config, st: &State, wan: &str) -> fw::Plan {
    let mut plan = fw::Plan::default();
    for rule in cfg.rules.iter().filter(|r| r.enabled) {
        if let Some(target) = target_of(rule, st.rules.get(&rule.id)) {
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

/// Applies `plan` under the firewall lock; an empty plan removes the chain.
///
/// # Errors
/// The lock, `iptables` or the read-back failed.
pub fn apply_plan(runner: &dyn Runner, paths: &Paths, plan: &fw::Plan) -> Result<(), String> {
    let _guard = lock::acquire(&paths.fw_lock(), Duration::from_secs(10)).map_err(|e| format!("防火墙锁：{e}"))?;
    if plan.forwards.is_empty() {
        let live = fw::read_live(runner)?;
        return if live.chain_exists || !live.jumps.is_empty() {
            fw::clear(runner)
        } else {
            Ok(())
        };
    }
    fw::apply(runner, plan)
}

/// Connects to each TCP target in `plan` that is new, changed, or failed
/// last time, and records the result per rule. Logs only when a result
/// changes.
fn probe_targets(seen: &mut BTreeMap<String, (SocketAddrV4, bool)>, plan: &fw::Plan) {
    seen.retain(|id, _| plan.forwards.iter().any(|f| &f.rule == id));
    for f in plan.forwards.iter().filter(|f| f.proto == Proto::Tcp) {
        let before = seen.get(&f.rule).filter(|(t, _)| *t == f.target).map(|(_, ok)| *ok);
        if before == Some(true) {
            continue;
        }
        let ok = std::net::TcpStream::connect_timeout(&f.target.into(), Duration::from_secs(3)).is_ok();
        match (before, ok) {
            (None, false) => warn!(&f.rule, "DNAT 目标 {} 没有响应 TCP 连接", f.target),
            (Some(false), true) => info!(&f.rule, "DNAT 目标 {} 已响应", f.target),
            _ => {}
        }
        seen.insert(f.rule.clone(), (f.target, ok));
    }
}

fn actions_send(http: &Http, ch: &Channel, msg: &Message) -> Result<String, String> {
    crate::actions::send(http, &ch.kind, msg, NOTE_TIMEOUT)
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
    let shift = u32::try_from(failed - 1).unwrap_or(u32::MAX).min(16);
    let delay = RETRY_FIRST.saturating_mul(1 << shift).min(RETRY_MAX);
    now >= last.finished.saturating_add(delay)
}

/// The mapping was saved but no event for it was: the daemon stopped
/// before its actions finished.
fn unfinished(rs: &RuleState, addr: SocketAddrV4) -> bool {
    rs.events.first().is_none_or(|e| e.addr != Some(addr))
}

/// Coalesces queued work: the newest address, the oldest previous address.
/// A reconciliation check yields to any real work.
fn merge(mut w: Work, next: Work) -> Work {
    if next.kind == "check" {
        if w.kind == "check" {
            w.addr = next.addr;
            for app in next.apps {
                if !w.apps.contains(&app) {
                    w.apps.push(app);
                }
            }
        }
        return w;
    }
    if w.kind == "check" {
        return next;
    }
    let real = |k: &str| matches!(k, "mapped" | "changed");
    if !(real(w.kind) && !real(next.kind)) {
        w.kind = next.kind;
    }
    w.addr = next.addr;
    w.down_for = w.down_for.max(next.down_for);
    w
}

impl Shared {
    fn config(&self) -> Arc<Config> {
        Arc::clone(&lock_of(&self.cfg))
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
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
        for (_, t) in &stopping {
            let _ = t.ctl.send(Ctl::Stop);
        }
        let deadline = Instant::now() + SESSION_STOP_WAIT;
        for (id, t) in stopping {
            while !t.handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            if !t.handle.is_finished() {
                warn!(&id, "旧会话未在 10 秒内结束");
            }
        }
        lock_of(&self.workers).retain(|id, _| wanted.contains_key(id));
        lock_of(&self.live).retain(|id, _| wanted.contains_key(id));
        let ids: Vec<&str> = cfg.rules.iter().map(|r| r.id.as_str()).collect();
        lock_of(&self.state).retain(&ids);
        for (id, key) in wanted {
            if lock_of(&self.tasks).contains_key(&id) {
                continue;
            }
            if let Some(rule) = cfg.rule(&id) {
                self.start(&cfg, rule, key);
            }
        }
    }

    fn start(self: &Arc<Self>, cfg: &Config, rule: &Rule, key: SessionKey) {
        let id = rule.id.clone();
        // The worker comes first, so the session's first mapping has
        // somewhere to go.
        if !lock_of(&self.workers).contains_key(&id) {
            let (wtx, wrx) = mpsc::channel();
            let me = Arc::clone(self);
            let wid = id.clone();
            match thread::Builder::new()
                .name(format!("w-{id}"))
                .spawn(move || me.worker(&wid, &wrx))
            {
                Ok(_) => {
                    lock_of(&self.workers).insert(id.clone(), wtx);
                }
                Err(e) => error!(&id, "无法启动流程线程：{e}"),
            }
        }
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut live = lock_of(&self.live);
            let l = live.entry(id.clone()).or_default();
            *l = LiveRule {
                phase: "starting",
                busy: l.busy,
                target_ok: l.target_ok,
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
            }
            Err(e) => error!(&id, "无法启动会话线程：{e}"),
        }
    }

    fn on_report(self: &Arc<Self>, id: &str, epoch: u64, report: Report) {
        let now = time::now();
        let mut up = 0;
        let work = {
            let mut live = lock_of(&self.live);
            let Some(l) = live.get_mut(id).filter(|l| l.epoch == epoch) else {
                return;
            };
            match report {
                Report::Mapped(m) => {
                    l.last_probe = now;
                    l.error.clear();
                    l.phase = "mapped";
                    l.servers = m.servers;
                    l.mapped = Some(m.addr);
                    let (work, down_for) = self.on_mapped(id, l, m.addr, now);
                    up = down_for;
                    work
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
        if up > 0 {
            self.notify_bare(id, Kind::Up, up, &[]);
        }
        self.write_status();
    }

    /// Ends an outage and records the mapping. Returns the work to run and,
    /// when a `down` was sent but no work will carry the recovery, how long
    /// STUN was down (for an `up` notification now).
    fn on_mapped(&self, id: &str, l: &mut LiveRule, addr: SocketAddrV4, now: u64) -> (Option<Work>, u64) {
        let down_for = if l.down_sent {
            now.saturating_sub(l.down_since)
        } else {
            0
        };
        if l.down_since > 0 {
            info!(
                id,
                "STUN 已恢复（中断 {}）",
                notice::duration_text(now.saturating_sub(l.down_since))
            );
        }
        l.down_since = 0;
        l.down_sent = false;
        match self.note_mapping(id, addr, now, l.busy) {
            // The event's notify steps carry the outage; the `up` goes after
            // it to the channels they did not reach.
            Some(mut w) => {
                w.down_for = down_for;
                (Some(w), 0)
            }
            None => (None, down_for),
        }
    }

    /// Queues a STUN notification (down, up) for the saved mapping to the
    /// rule's alert channels except `reached`. `down_for` is how long STUN
    /// was down. Returns whether the rule wants it.
    fn notify_bare(&self, id: &str, kind: Kind, down_for: u64, reached: &[String]) -> bool {
        let cfg = self.config();
        let Some(rule) = cfg.rule(id) else {
            return false;
        };
        if !notice::active(&cfg, rule) || !kind.enabled(&cfg) {
            return false;
        }
        let addr = lock_of(&self.state).rules.get(id).and_then(|s| s.mapped);
        let error = if kind == Kind::Down {
            lock_of(&self.live).get(id).map(|l| l.error.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let ev = notice::bare_event(rule, kind.as_str(), addr);
        let x = notice::Extra {
            down_for,
            error: &error,
            ..notice::Extra::default()
        };
        let vars = notice::vars(&ev, rule, &x);
        let channels = except(rule.alert_channels(&cfg), reached);
        self.send_note(&cfg, id, &channels, notice::message(&cfg, kind, &ev, vars));
        true
    }

    fn send_note(&self, cfg: &Config, rule: &str, channels: &[String], msg: Message) {
        if channels.is_empty() {
            return;
        }
        let channels = channels.iter().filter_map(|c| cfg.channel(c).cloned()).collect();
        let note = Note {
            rule: rule.to_owned(),
            channels,
            msg,
            secrets: config::secret_values(cfg),
        };
        if let Some(tx) = lock_of(&self.outbox).as_ref() {
            let _ = tx.send(note);
        }
    }

    /// The outbox thread: sends each note to each channel with retries.
    fn outbox(self: &Arc<Self>, rx: &Receiver<Note>) {
        let http = Http::new();
        while let Ok(note) = rx.recv() {
            for ch in &note.channels {
                if self.stopping() {
                    return;
                }
                let deadline = Instant::now() + Duration::from_secs(600);
                while !self.clock_ready() && Instant::now() < deadline && !self.stopping() {
                    thread::sleep(Duration::from_secs(2));
                }
                let name = if ch.name.is_empty() { &ch.id } else { &ch.name };
                let mut result = actions_send(&http, ch, &note.msg);
                for wait in NOTE_RETRY {
                    if result.is_ok() || self.stopping() {
                        break;
                    }
                    let until = Instant::now() + Duration::from_secs(wait);
                    while Instant::now() < until && !self.stopping() {
                        thread::sleep(Duration::from_millis(500));
                    }
                    result = actions_send(&http, ch, &note.msg);
                }
                let (ok, message) = match result {
                    Ok(m) => {
                        info!(&note.rule, "通知「{}」已发送到 {name}", note.msg.title);
                        (true, m)
                    }
                    Err(e) => {
                        let e = config::scrub(&e, &note.secrets);
                        warn!(&note.rule, "通知「{}」发送到 {name} 失败：{e}", note.msg.title);
                        (false, e)
                    }
                };
                *lock_of(&self.notice) = Some(NoticeStatus {
                    time: time::now(),
                    ok,
                    message,
                });
                self.write_status();
            }
        }
    }

    fn start_outbox(self: &Arc<Self>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let me = Arc::clone(self);
        thread::Builder::new()
            .name("outbox".into())
            .spawn(move || me.outbox(&rx))
            .map_err(|e| format!("通知线程：{e}"))?;
        *lock_of(&self.outbox) = Some(tx);
        Ok(())
    }

    fn clock_ready(&self) -> bool {
        self.clock.load(Ordering::Relaxed) || router::ntp_ready(self.runner.as_ref())
    }

    /// Records an accepted mapping; returns work when actions must run.
    fn note_mapping(&self, id: &str, addr: SocketAddrV4, now: u64, busy: bool) -> Option<Work> {
        let mut st = lock_of(&self.state);
        let rs = st.rule_mut(id);
        if rs.mapped == Some(addr) {
            if busy {
                return None;
            }
            if unfinished(rs, addr) {
                let old = rs.events.first().and_then(|e| e.addr);
                info!(id, "公网映射 {addr} 的流程还没有完成，重新执行");
                return Some(Work::new(if old.is_some() { "changed" } else { "mapped" }, addr, old));
            }
            return retry_due(rs, addr, now).then_some(Work::new("retry", addr, None));
        }
        let old = rs.record_mapping(addr, now);
        match old {
            Some(o) => info!(id, "公网映射变化：{o} → {addr}"),
            None => info!(id, "公网映射：{addr}"),
        }
        if let Err(e) = st.save(&self.paths.state()) {
            error!(id, "保存状态失败：{e}");
        }
        Some(Work::new(if old.is_some() { "changed" } else { "mapped" }, addr, old))
    }

    fn enqueue(&self, id: &str, w: Work) {
        if let Some(tx) = lock_of(&self.workers).get(id) {
            let _ = tx.send(w);
        }
    }

    fn worker(self: &Arc<Self>, id: &str, rx: &Receiver<Work>) {
        while let Ok(first) = rx.recv() {
            let mut w = first;
            while let Ok(next) = rx.try_recv() {
                w = merge(w, next);
            }
            if self.stopping() {
                return;
            }
            if w.kind == "check" {
                self.reconcile_rule(id, w.addr, &w.apps);
            } else {
                self.run_event(id, &w);
            }
        }
    }

    fn set_busy(&self, id: &str, busy: bool) {
        if let Some(l) = lock_of(&self.live).get_mut(id) {
            l.busy = busy;
        }
        self.write_status();
    }

    fn run_event(self: &Arc<Self>, id: &str, w: &Work) {
        let cfg = self.config();
        let Some(rule) = cfg.rule(id).filter(|r| r.enabled) else {
            return;
        };
        self.set_busy(id, true);
        let (headline, old) = {
            let st = lock_of(&self.state);
            let rs = st.rules.get(id);
            // A retry reruns the event that failed first for this mapping.
            let first = rs
                .filter(|_| w.kind == "retry")
                .and_then(|s| s.events.iter().take_while(|e| e.addr == Some(w.addr) && !e.ok).last());
            let headline = if notice::failure_notified(rs) {
                notice::RECOVERED
            } else {
                notice::headline(first.map_or(w.kind, |e| &e.kind))
            };
            (headline, first.map_or(w.old, |e| e.old))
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
            old,
            target,
            time: time::now(),
        };
        let exec = Exec {
            http: &self.http,
            runner: self.runner.as_ref(),
            paths: &self.paths,
            cfg: &cfg,
            secrets: config::secret_values(&cfg),
            paused: lock_of(&self.state).paused(),
        };
        let switch = |port: u16| self.switch(id, port);
        let clock = || self.clock_ready();
        let stop = || self.stopping();
        let done = pipeline::run(
            &exec,
            &Hooks {
                switch: &switch,
                clock: &clock,
                stop: &stop,
            },
            rule,
            &ev,
            &notice::Extra {
                headline,
                down_for: w.down_for,
                ..notice::Extra::default()
            },
        );
        if self.stopping() {
            // Unrecorded, a new mapping counts as unfinished at the next start.
            info!(id, "守护进程正在停止，本次 {} 不记录结果", w.kind);
            return;
        }
        log_result(id, &done.record);
        if let Some((kind, channels)) = self.record_event(&cfg, rule, done.record, &done.delivered) {
            let x = notice::Extra {
                headline,
                down_for: w.down_for,
                outcome: Some(&done.outcome),
                ..notice::Extra::default()
            };
            let vars = notice::vars(&ev, rule, &x);
            self.send_note(&cfg, id, &channels, notice::message(&cfg, kind, &ev, vars));
        }
        if w.down_for > 0 {
            self.notify_bare(id, Kind::Up, w.down_for, &done.delivered);
        }
        self.set_busy(id, false);
    }

    /// Saves `record` with its notification decision and pauses the app
    /// connections that failed authentication. Returns the system
    /// notification to send and the alert channels the notify steps did not
    /// already reach.
    fn record_event(
        &self,
        cfg: &Config,
        rule: &Rule,
        mut record: EventRecord,
        reached: &[String],
    ) -> Option<(Kind, Vec<String>)> {
        let mut st = lock_of(&self.state);
        let (decision, key) = notice::for_event(cfg, rule, st.rules.get(&rule.id), &record);
        let channels = except(rule.alert_channels(cfg), reached);
        record.notice = match decision {
            Decision::None => String::new(),
            Decision::Send(_) if channels.is_empty() => "已并入通知步骤".into(),
            Decision::Send(_) => "已通知".into(),
            Decision::Skip(why) => why.into(),
        };
        self.pause_failed_apps(&mut st, rule, &record);
        let rs = st.rule_mut(&rule.id);
        if let Some(k) = key {
            rs.notified = k;
        }
        rs.record_event(record);
        if let Err(e) = st.save(&self.paths.state()) {
            error!(&rule.id, "保存状态失败：{e}");
        }
        match decision {
            Decision::Send(kind) if !channels.is_empty() => Some((kind, channels)),
            _ => None,
        }
    }

    /// Pauses each app connection whose action failed authentication.
    fn pause_failed_apps(&self, st: &mut State, rule: &Rule, record: &EventRecord) {
        for r in record.steps.iter().filter(|r| r.class == "auth") {
            let Some(app) = app_of(rule, &r.id) else {
                continue;
            };
            let a = st.apps.entry(app.to_owned()).or_default();
            if a.paused.is_empty() {
                warn!(&rule.id, "连接 {app} 已暂停：{}", r.message);
                *a = AppState {
                    paused: r.message.clone(),
                    since: time::now(),
                };
            }
        }
    }

    /// Reconciles the due app connections of one rule against the public
    /// port; on a mismatch runs the whole pipeline as a `drift` event.
    fn reconcile_rule(self: &Arc<Self>, id: &str, addr: SocketAddrV4, due: &[String]) {
        let cfg = self.config();
        let Some(rule) = cfg.rule(id).filter(|r| r.enabled) else {
            return;
        };
        if lock_of(&self.state).rules.get(id).and_then(|s| s.mapped) != Some(addr) {
            return;
        }
        let paused = lock_of(&self.state).paused();
        let secrets = config::secret_values(&cfg);
        let want = addr.port();
        let mut drift = false;
        for (timeout, app) in app_steps(rule) {
            if !due.iter().any(|d| d == app) {
                continue;
            }
            let Some(conn) = cfg.app(app).filter(|_| !paused.iter().any(|p| p == app)) else {
                continue;
            };
            let listening = conn.kind.listens()
                && rule.dnat.mode == DnatMode::Follow
                && rule.dnat.host.parse::<Ipv4Addr>().is_ok_and(|h| {
                    std::net::TcpStream::connect_timeout(&SocketAddrV4::new(h, want).into(), Duration::from_secs(3))
                        .is_ok()
                });
            let read = if listening {
                Ok(want)
            } else {
                crate::apps::read(&self.http, conn, Duration::from_secs(u64::from(timeout.clamp(1, 300))))
            };
            let mut live = lock_of(&self.app_live);
            let l = live.entry(app.to_owned()).or_default();
            l.checked = time::now();
            match read {
                Ok(p) => {
                    l.port = Some(p);
                    l.error.clear();
                    if p != want {
                        info!(id, "对账：{} 的端口是 {p}，应为 {want}", conn.name);
                        drift = true;
                    }
                }
                Err(f) => {
                    let e = config::scrub(&f.message, &secrets);
                    if l.error != e {
                        warn!(id, "对账：读取 {} 失败：{e}", conn.name);
                    }
                    l.port = None;
                    l.error = e;
                }
            }
        }
        if drift {
            self.run_event(id, &Work::new("drift", addr, None));
        } else {
            self.write_status();
        }
    }

    /// Queues reconciliation for rules whose app connections are due.
    fn schedule_checks(&self, cfg: &Config) {
        let now = time::now();
        let st = lock_of(&self.state).clone();
        let paused = st.paused();
        for rule in cfg.rules.iter().filter(|r| r.enabled) {
            let Some(rs) = st.rules.get(&rule.id) else {
                continue;
            };
            let Some(addr) = rs.mapped else {
                continue;
            };
            // A failed event for this mapping is the retry's job.
            if !rs.events.first().is_some_and(|e| e.ok && e.addr == Some(addr)) {
                continue;
            }
            let idle = lock_of(&self.live)
                .get(&rule.id)
                .is_some_and(|l| l.phase == "mapped" && !l.busy && l.mapped == Some(addr));
            if !idle {
                continue;
            }
            let mut due = Vec::new();
            {
                let mut live = lock_of(&self.app_live);
                for (_, app) in app_steps(rule) {
                    let Some(conn) = cfg.app(app) else {
                        continue;
                    };
                    let interval = u64::from(conn.kind.interval());
                    let l = live.entry(app.to_owned()).or_default();
                    // The first check waits one interval after start.
                    if l.checked == 0 {
                        l.checked = now;
                    }
                    if interval > 0 && !paused.iter().any(|p| p == app) && now >= l.checked.saturating_add(interval) {
                        l.checked = now;
                        due.push(app.to_owned());
                    }
                }
            }
            if !due.is_empty() {
                self.enqueue(
                    &rule.id,
                    Work {
                        apps: due,
                        ..Work::new("check", addr, None)
                    },
                );
            }
        }
    }

    /// Sends a `down` notification once per outage.
    fn check_down(&self, cfg: &Config) {
        let now = time::now();
        let after = u64::from(cfg.notify.down_after);
        let due: Vec<(String, u64)> = lock_of(&self.live)
            .iter()
            .filter(|(_, l)| l.down_since > 0 && !l.down_sent && now.saturating_sub(l.down_since) >= after)
            .map(|(id, l)| (id.clone(), now.saturating_sub(l.down_since)))
            .collect();
        for (id, down_for) in due {
            if self.notify_bare(&id, Kind::Down, down_for, &[])
                && let Some(l) = lock_of(&self.live).get_mut(&id)
            {
                l.down_sent = true;
            }
        }
    }

    /// Points a `follow` rule's DNAT at `port`.
    fn switch(&self, id: &str, port: u16) -> Result<String, String> {
        let cfg = self.config();
        let rule = cfg.rule(id).ok_or("规则已删除")?;
        let host: Ipv4Addr = rule.dnat.host.parse().map_err(|_| "DNAT 目标地址无效".to_owned())?;
        let prev = lock_of(&self.state).rule_mut(id).confirmed_port.replace(port);
        if let Err(e) = self.apply_fw(&cfg) {
            lock_of(&self.state).rule_mut(id).confirmed_port = prev;
            return Err(e);
        }
        if let Err(e) = lock_of(&self.state).save(&self.paths.state()) {
            error!(id, "保存状态失败：{e}");
        }
        if prev != Some(port) {
            let _ = fw::flush_conntrack(self.runner.as_ref(), rule.proto, rule.local_port);
        }
        let target = SocketAddrV4::new(host, port);
        info!(id, "DNAT → {target}");
        Ok(target.to_string())
    }

    /// Applies the DNAT plan and checks TCP targets that changed.
    fn apply_fw(&self, cfg: &Config) -> Result<(), String> {
        let wan = lock_of(&self.wan).clone();
        let plan = plan(cfg, &lock_of(&self.state), &wan);
        let result = apply_plan(self.runner.as_ref(), &self.paths, &plan);
        {
            let mut fs = lock_of(&self.fw);
            fs.ok = result.is_ok();
            fs.message = result.as_ref().err().cloned().unwrap_or_default();
            fs.checked = time::now();
            fs.forwards = plan.forwards.len();
        }
        if result.is_ok() {
            self.check_targets(&plan);
        }
        result
    }

    /// Probes TCP targets that are new, changed, or failed last time.
    fn check_targets(&self, plan: &fw::Plan) {
        let mut seen = lock_of(&self.targets);
        probe_targets(&mut seen, plan);
        let mut live = lock_of(&self.live);
        for (id, l) in live.iter_mut() {
            l.target_ok = seen.get(id).map(|(_, ok)| *ok);
        }
    }

    /// Reads the WAN interface again; true when it changed.
    fn refresh_wan(&self, cfg: &Config) -> bool {
        let wan = router::wan_interface(self.runner.as_ref(), &cfg.general.wan_interface);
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

    /// Periodic upkeep: WAN interface, clock, DNAT chain.
    fn check(self: &Arc<Self>) {
        let cfg = self.config();
        let changed = self.refresh_wan(&cfg);
        let wan = lock_of(&self.wan).clone();
        self.clock
            .store(router::ntp_ready(self.runner.as_ref()), Ordering::Relaxed);
        if changed {
            self.reconcile();
        }
        let plan = plan(&cfg, &lock_of(&self.state), &wan);
        let drifted = match fw::read_live(self.runner.as_ref()) {
            Ok(live) if plan.forwards.is_empty() => live.chain_exists || !live.jumps.is_empty(),
            Ok(live) => !fw::matches(&plan, &live),
            Err(e) => {
                lock_of(&self.fw).message = e;
                false
            }
        };
        if changed || drifted {
            if drifted && !changed {
                warn!("daemon", "DNAT 链与配置不一致，重新应用");
            }
            if let Err(e) = self.apply_fw(&cfg) {
                error!("daemon", "应用 DNAT 失败：{e}");
            }
        } else {
            {
                let mut fs = lock_of(&self.fw);
                fs.checked = time::now();
                fs.forwards = plan.forwards.len();
            }
            // An app that moved to a synced port may listen a few seconds
            // after the DNAT switch.
            self.check_targets(&plan);
        }
        lock_of(&self.fw).forward_dnat = fw::forward_accepts_dnat(self.runner.as_ref());
        self.check_down(&cfg);
        self.schedule_checks(&cfg);
        self.write_status();
    }

    #[must_use]
    pub fn snapshot(&self) -> Status {
        let cfg = self.config();
        let live = lock_of(&self.live).clone();
        let st = lock_of(&self.state).clone();
        let rules = cfg
            .rules
            .iter()
            .map(|r| {
                let rs = st.rules.get(&r.id);
                RuleStatus {
                    id: r.id.clone(),
                    name: r.display_name().to_owned(),
                    enabled: r.enabled,
                    proto: r.proto,
                    local_port: r.local_port,
                    live: live.get(&r.id).cloned().unwrap_or_default(),
                    since: rs.map_or(0, |s| s.since),
                    dnat: if r.enabled { target_of(r, rs) } else { None },
                    history: rs
                        .map(|s| s.history.iter().take(5).cloned().collect())
                        .unwrap_or_default(),
                    last_event: rs.and_then(|s| s.events.first().cloned()),
                }
            })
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
                    checked: l.checked,
                    port: l.port,
                    error: l.error,
                }
            })
            .collect();
        Status {
            version: crate::VERSION,
            commit: crate::COMMIT,
            pid: std::process::id(),
            started: self.started,
            now: time::now(),
            wan: lock_of(&self.wan).clone(),
            clock: self.clock.load(Ordering::Relaxed),
            fw: lock_of(&self.fw).clone(),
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

    /// The current session of each rule.
    fn sessions(&self) -> BTreeMap<String, u64> {
        lock_of(&self.live)
            .iter()
            .map(|(id, l)| (id.clone(), l.epoch))
            .collect()
    }

    /// Applies the saved config; returns the sessions it started.
    fn reload(self: &Arc<Self>) -> Result<Vec<Started>, String> {
        let cfg = Config::load(&self.paths.config())?;
        let issues = config::validate(&cfg);
        if let Some(i) = issues.first() {
            return Err(format!("配置无效：{} {}（共 {} 处）", i.path, i.code, issues.len()));
        }
        let old = self.config();
        {
            let mut st = lock_of(&self.state);
            let ids: Vec<&str> = cfg.apps.iter().map(|a| a.id.as_str()).collect();
            st.retain_apps(&ids);
            // A changed connection gets another chance.
            for a in &cfg.apps {
                if old.app(&a.id) != Some(a)
                    && let Some(s) = st.apps.get_mut(&a.id)
                    && !s.paused.is_empty()
                {
                    info!("daemon", "连接 {} 已修改，恢复使用", a.id);
                    *s = AppState::default();
                }
            }
            let _ = st.save(&self.paths.state());
        }
        lock_of(&self.app_live).retain(|id, _| cfg.app(id).is_some());
        let before = self.sessions();
        // Read before a new session can store its first mapping.
        let saved: BTreeMap<String, SocketAddrV4> = lock_of(&self.state)
            .rules
            .iter()
            .filter_map(|(id, r)| r.mapped.map(|m| (id.clone(), m)))
            .collect();
        // A new WAN setting applies now, not at the next check.
        self.refresh_wan(&cfg);
        *lock_of(&self.cfg) = Arc::new(cfg);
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
            })
            .collect();
        let result = self.apply_fw(&self.config());
        self.write_status();
        result.map(|()| started).map_err(|e| format!("DNAT：{e}"))
    }

    fn handle(self: &Arc<Self>, stream: &UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let resp =
            match ctl::read_line(stream).and_then(|l| serde_json::from_str::<Request>(&l).map_err(|e| e.to_string())) {
                Err(e) => Response::err(e),
                Ok(req) => self.dispatch(req),
            };
        if let Ok(mut line) = serde_json::to_string(&resp) {
            line.push('\n');
            let _ = std::io::Write::write_all(&mut &*stream, line.as_bytes());
        }
    }

    fn dispatch(self: &Arc<Self>, req: Request) -> Response {
        match req {
            Request::Status => Response::ok(serde_json::to_value(self.snapshot()).ok()),
            Request::Reload => match self.reload() {
                Ok(started) => Response::ok(Some(serde_json::json!({ "restarted": started }))),
                Err(e) => Response::err(e),
            },
            Request::Probe { rule } => match lock_of(&self.tasks).get(&rule) {
                Some(t) => {
                    let _ = t.ctl.send(Ctl::Probe);
                    Response::ok(None)
                }
                None => Response::err("规则不存在或未启用"),
            },
            Request::Resync { rule } => {
                let mapped = lock_of(&self.state).rules.get(&rule).and_then(|s| s.mapped);
                match (lock_of(&self.workers).get(&rule), mapped) {
                    (None, _) => Response::err("规则不存在或未启用"),
                    (_, None) => Response::err("还没有公网映射"),
                    (Some(tx), Some(addr)) => {
                        let _ = tx.send(Work::new("resync", addr, None));
                        Response::ok(None)
                    }
                }
            }
            Request::FwApply => match self.apply_fw(&self.config()) {
                Ok(()) => Response::ok(None),
                Err(e) => Response::err(e),
            },
            Request::Resume { app } => {
                let mut st = lock_of(&self.state);
                let resumed = st.apps.get_mut(&app).is_some_and(|s| {
                    let was = !s.paused.is_empty();
                    *s = AppState::default();
                    was
                });
                if resumed {
                    info!("daemon", "连接 {app} 检查通过，恢复使用");
                    let _ = st.save(&self.paths.state());
                }
                drop(st);
                self.write_status();
                Response::ok(Some(serde_json::json!({ "resumed": resumed })))
            }
            Request::Stop => {
                self.stop.store(true, Ordering::Relaxed);
                Response::ok(None)
            }
        }
    }
}

/// Converts an older config file in place, keeping the old file next to it.
fn upgrade_config(paths: &Paths) -> Result<(), String> {
    let _guard = lock::acquire(&paths.config_lock(), Duration::from_secs(10)).map_err(|e| format!("配置锁：{e}"))?;
    config::upgrade_config(paths)
}

/// `channels` without `reached`.
fn except(channels: &[String], reached: &[String]) -> Vec<String> {
    channels.iter().filter(|c| !reached.contains(c)).cloned().collect()
}

/// Runs the daemon until `stop` is set (by a signal or a `stop` request).
///
/// # Errors
/// Another daemon runs, or the configuration or socket cannot be set up.
pub fn run(paths: Paths, runner: Arc<dyn Runner>, stop: Arc<AtomicBool>) -> Result<(), String> {
    fsx::ensure_dir(&paths.run_dir, 0o700).map_err(|e| format!("创建运行目录：{e}"))?;
    let _ = fsx::ensure_dir(&paths.upload_dir, 0o755);
    crate::log::init(&paths.log());
    let _instance = lock::acquire(&paths.run_dir.join("ratatoskrd.lock"), Duration::ZERO)
        .map_err(|_| "守护进程已在运行".to_owned())?;
    upgrade_config(&paths)?;
    let cfg = Config::load(&paths.config())?;
    if let Some(i) = config::validate(&cfg).first() {
        return Err(format!("配置无效：{} {}", i.path, i.code));
    }
    let _ = fsx::write_atomic(&paths.pid(), format!("{}\n", std::process::id()).as_bytes(), 0o644);
    let sock = paths.socket();
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| format!("控制套接字：{e}"))?;
    let _ = std::fs::set_permissions(&sock, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    let shared = Arc::new(Shared {
        state: Mutex::new(State::load(&paths.state())),
        paths,
        runner,
        http: Http::new(),
        cfg: Mutex::new(Arc::new(cfg)),
        live: Mutex::default(),
        tasks: Mutex::default(),
        workers: Mutex::default(),
        reconcile: Mutex::default(),
        wan: Mutex::default(),
        fw: Mutex::default(),
        targets: Mutex::default(),
        outbox: Mutex::default(),
        notice: Mutex::default(),
        app_live: Mutex::default(),
        status: Mutex::default(),
        clock: AtomicBool::new(false),
        stop,
        epoch: AtomicU64::new(0),
        started: time::now(),
    });
    info!("daemon", "启动 {} ({})", crate::VERSION, crate::COMMIT);
    {
        let cfg = shared.config();
        let wan = router::wan_interface(shared.runner.as_ref(), &cfg.general.wan_interface);
        *lock_of(&shared.wan) = wan;
        shared
            .clock
            .store(router::ntp_ready(shared.runner.as_ref()), Ordering::Relaxed);
        if let Err(e) = shared.apply_fw(&cfg) {
            error!("daemon", "应用 DNAT 失败：{e}");
        }
    }
    shared.start_outbox()?;
    shared.reconcile();
    shared.write_status();
    let server = Arc::clone(&shared);
    thread::Builder::new()
        .name("ctl".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let me = Arc::clone(&server);
                let _ = thread::Builder::new()
                    .name("ctl-conn".into())
                    .spawn(move || me.handle(&stream));
            }
        })
        .map_err(|e| format!("控制线程：{e}"))?;
    let mut next_check = Instant::now() + CHECK_EVERY;
    while !shared.stopping() {
        thread::sleep(TICK);
        if Instant::now() >= next_check {
            shared.check();
            next_check = Instant::now() + CHECK_EVERY;
        }
    }
    info!("daemon", "停止");
    for t in lock_of(&shared.tasks).values() {
        let _ = t.ctl.send(Ctl::Stop);
    }
    let _ = std::fs::remove_file(shared.paths.socket());
    let _ = std::fs::remove_file(shared.paths.pid());
    let _ = std::fs::remove_file(shared.paths.status());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::EventRecord;

    fn addr(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new([203, 0, 113, 5].into(), port)
    }

    /// A daemon without threads, keeping its files under `root`. The router
    /// has no DNAT chain yet.
    fn daemon(root: &std::path::Path, cfg: Config) -> Arc<Shared> {
        let paths = Paths::under(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.upload_dir).unwrap();
        let mut fake = crate::router::fake::FakeRunner::default();
        let no_chain = ratatoskr_sys::Output {
            code: Some(1),
            ..ratatoskr_sys::Output::default()
        };
        fake.replies
            .push(("iptables -t nat -S RATATOSKR_DNAT".into(), no_chain));
        Arc::new(Shared {
            state: Mutex::new(State::load(&paths.state())),
            paths,
            runner: Arc::new(fake),
            http: Http::new(),
            cfg: Mutex::new(Arc::new(cfg)),
            live: Mutex::default(),
            tasks: Mutex::default(),
            workers: Mutex::default(),
            reconcile: Mutex::default(),
            wan: Mutex::default(),
            fw: Mutex::default(),
            targets: Mutex::default(),
            outbox: Mutex::default(),
            notice: Mutex::default(),
            app_live: Mutex::default(),
            status: Mutex::default(),
            clock: AtomicBool::new(false),
            stop: Arc::new(AtomicBool::new(false)),
            epoch: AtomicU64::new(0),
            started: 0,
        })
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("ratatoskr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn done(a: SocketAddrV4, finished: u64) -> EventRecord {
        EventRecord {
            addr: Some(a),
            ok: true,
            finished,
            ..EventRecord::default()
        }
    }

    #[test]
    fn restart_runs_the_actions_of_an_unfinished_mapping() {
        let root = temp_root("unfinished");
        let (a, b) = (addr(1), addr(2));
        {
            let d = daemon(&root, Config::default());
            assert_eq!(d.note_mapping("r", a, 100, false), Some(Work::new("mapped", a, None)));
        }
        // Stopped before the first event: the next start runs it.
        let d = daemon(&root, Config::default());
        assert_eq!(d.note_mapping("r", a, 150, false), Some(Work::new("mapped", a, None)));
        lock_of(&d.state).rule_mut("r").record_event(done(a, 160));
        assert_eq!(d.note_mapping("r", a, 170, false), None, "finished");
        // The mapping changes and is saved; the daemon stops before the event.
        assert_eq!(
            d.note_mapping("r", b, 200, false),
            Some(Work::new("changed", b, Some(a)))
        );
        drop(d);

        let d = daemon(&root, Config::default());
        assert_eq!(d.note_mapping("r", b, 300, true), None, "not while busy");
        assert_eq!(
            d.note_mapping("r", b, 300, false),
            Some(Work::new("changed", b, Some(a)))
        );
        lock_of(&d.state).rule_mut("r").record_event(done(b, 310));
        assert_eq!(d.note_mapping("r", b, 400, false), None);
        // A failed event is the retry's job, with its backoff.
        lock_of(&d.state).rule_mut("r").record_event(EventRecord {
            ok: false,
            ..done(b, 500)
        });
        assert_eq!(d.note_mapping("r", b, 501, false), None);
        assert_eq!(
            d.note_mapping("r", b, 500 + RETRY_FIRST, false),
            Some(Work::new("retry", b, None))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_event_cut_short_by_stop_is_not_recorded() {
        let root = temp_root("stopping");
        let d = daemon(&root, crate::config::tests::sample());
        let a = addr(1);
        let w = d.note_mapping("plex", a, 100, false).unwrap();
        d.stop.store(true, Ordering::Relaxed);
        d.run_event("plex", &w);
        assert!(lock_of(&d.state).rules["plex"].events.is_empty());
        d.stop.store(false, Ordering::Relaxed);
        assert_eq!(d.note_mapping("plex", a, 200, false), Some(w), "runs again");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn checks_only_the_connections_that_are_due() {
        let root = temp_root("checks");
        let cfg: Config = serde_json::from_value(serde_json::json!({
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
        }))
        .unwrap();
        let d = daemon(&root, cfg);
        let a = addr(1);
        {
            let mut st = lock_of(&d.state);
            st.rule_mut("r").record_mapping(a, 100);
            st.rule_mut("r").record_event(done(a, 110));
        }
        lock_of(&d.live).insert(
            "r".into(),
            LiveRule {
                phase: "mapped",
                mapped: Some(a),
                ..LiveRule::default()
            },
        );
        let (tx, rx) = mpsc::channel();
        lock_of(&d.workers).insert("r".into(), tx);

        let cfg = d.config();
        d.schedule_checks(&cfg);
        assert!(rx.try_recv().is_err(), "the first check waits one interval");
        lock_of(&d.app_live).get_mut("qb").unwrap().checked -= 61;
        d.schedule_checks(&cfg);
        let w = rx.try_recv().unwrap();
        assert_eq!((w.kind, w.apps.as_slice()), ("check", ["qb".to_owned()].as_slice()));

        let ds_before = lock_of(&d.app_live)["ds"].clone();
        d.reconcile_rule("r", a, &w.apps);
        let live = lock_of(&d.app_live).clone();
        assert!(!live["qb"].error.is_empty(), "qb was read");
        assert_eq!(
            (live["ds"].checked, &live["ds"].error),
            (ds_before.checked, &ds_before.error),
            "ds (interval 0) was not read"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_targets_are_probed_again() {
        let local = |l: &std::net::TcpListener| match l.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            std::net::SocketAddr::V6(_) => panic!("bound to IPv4"),
        };
        // A free port: bind, note it, release it.
        let target = local(&std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let plan = fw::Plan {
            forwards: vec![fw::Forward {
                rule: "r".into(),
                iface: "ppp0".into(),
                proto: Proto::Tcp,
                port: 41000,
                target,
            }],
        };
        let mut seen = BTreeMap::new();
        probe_targets(&mut seen, &plan);
        assert_eq!(seen["r"], (target, false));

        // The app starts listening after the DNAT switch.
        let app = std::net::TcpListener::bind(target).unwrap();
        probe_targets(&mut seen, &plan);
        assert_eq!(seen["r"], (target, true));

        // A good result is kept; the target is not probed again.
        drop(app);
        probe_targets(&mut seen, &plan);
        assert_eq!(seen["r"], (target, true));

        probe_targets(&mut seen, &fw::Plan::default());
        assert!(seen.is_empty(), "removed rules are forgotten");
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
            apps: apps.iter().map(|&a| a.to_owned()).collect(),
            ..Work::new("check", addr(4), None)
        };
        assert_eq!(merge(check(&["qb"]), check(&["ds", "qb"])), check(&["qb", "ds"]));
    }

    #[test]
    fn plan_uses_confirmed_ports() {
        let mut cfg = crate::config::tests::sample();
        cfg.rules[0].dnat = crate::config::Dnat {
            mode: DnatMode::Follow,
            host: "192.168.77.8".into(),
            port: 0,
        };
        let mut st = State::default();
        assert!(
            plan(&cfg, &st, "ppp0").forwards.is_empty(),
            "follow without a confirmed port"
        );
        st.rule_mut(&cfg.rules[0].id).confirmed_port = Some(40001);
        let p = plan(&cfg, &st, "ppp0");
        assert_eq!(p.forwards[0].iface, "ppp0");
        assert_eq!(p.forwards[0].target, "192.168.77.8:40001".parse().unwrap());
        cfg.rules[0].interface = "wan1".into();
        assert_eq!(
            plan(&cfg, &st, "ppp0").forwards[0].iface,
            "wan1",
            "a rule's own interface"
        );
        cfg.rules[0].enabled = false;
        assert!(plan(&cfg, &st, "ppp0").forwards.is_empty());
    }

    #[test]
    fn reload_reports_the_sessions_it_starts() {
        let root = temp_root("reload");
        // Unreachable servers: the sessions start and fail, nothing leaves the host.
        let mut cfg: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "rules": [
                {"id": "a", "enabled": true, "proto": "udp", "local_port": 47001, "stun_servers": ["127.0.0.1:9"], "timeout": 1},
                {"id": "b", "enabled": true, "proto": "udp", "local_port": 47002, "stun_servers": ["127.0.0.1:9"], "timeout": 1}
            ]
        }))
        .unwrap();
        let d = daemon(&root, Config::default());
        std::fs::create_dir_all(&d.paths.run_dir).unwrap();
        lock_of(&d.state).rule_mut("a").record_mapping(addr(1), 100);
        let reload = |cfg: &Config| {
            cfg.save(&d.paths.config()).unwrap();
            d.reload()
                .unwrap()
                .into_iter()
                .map(|s| (s.id, s.session, s.saved))
                .collect::<Vec<_>>()
        };

        let first = reload(&cfg);
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].0.as_str(), first[0].2), ("a", Some(addr(1))));
        assert_eq!((first[1].0.as_str(), first[1].2), ("b", None));
        assert_eq!(reload(&cfg), vec![], "nothing changed");

        cfg.rules[1].local_port = 47003;
        let next = reload(&cfg);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].0, "b");
        assert!(next[0].1 > first[1].1, "a new session");
        let status = serde_json::to_value(d.snapshot()).unwrap();
        assert_eq!(status["rules"][1]["session"], next[0].1);

        for t in lock_of(&d.tasks).values() {
            let _ = t.ctl.send(Ctl::Stop);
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
        let cfg: Config = serde_json::from_value(serde_json::json!({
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
        }))
        .unwrap();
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
            rs.notified = format!("failure|{a}|sync");
        }
        let (tx, rx) = mpsc::channel();
        *lock_of(&d.outbox) = Some(tx);

        d.run_event(
            "r",
            &Work {
                down_for: 600,
                ..Work::new("retry", a, None)
            },
        );
        let step = server.join().unwrap();
        assert!(step.contains("联动已恢复") && step.contains("10 分钟"), "{step}");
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
        assert!(notes[0].msg.title.contains("联动已恢复"), "{}", notes[0].msg.title);
        assert!(
            notes[0].msg.body.contains(&old.to_string()),
            "the retried event's old address"
        );
        let st = lock_of(&d.state);
        let rs = &st.rules["r"];
        assert!(rs.events[0].ok, "a failed notification does not fail the event");
        assert_eq!(rs.events[0].steps[0].status, "failed");
        assert_eq!(rs.events[0].notice, "已通知");
        assert!(rs.notified.is_empty());
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_retry_keeps_the_headline_of_the_event_it_retries() {
        let root = temp_root("headline");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = accept_one(listener);
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "channels": [{"id": "a", "type": "webhook", "url": format!("http://127.0.0.1:{port}/"), "method": "POST"}],
            "rules": [{
                "id": "r", "enabled": true, "proto": "tcp", "local_port": 41000,
                "alerts": {"mode": "off"},
                "steps": [{"id": "n", "type": "notify", "stage": "notify", "channel": "a", "retries": 0}]
            }]
        }))
        .unwrap();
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
        d.run_event("r", &Work::new("retry", a, None));
        let step = server.join().unwrap();
        assert!(step.contains("已获得公网地址"), "{step}");
        let st = lock_of(&d.state);
        assert_eq!(st.rules["r"].events[0].notice, "");
        drop(st);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn daemon_answers_on_its_socket() {
        let root = std::env::temp_dir().join(format!("ratatoskr-daemon-{}", std::process::id()));
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        Config::default().save(&paths.config()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut fake = crate::router::fake::FakeRunner::default();
        let no_chain = ratatoskr_sys::Output {
            code: Some(1),
            ..ratatoskr_sys::Output::default()
        };
        fake.replies
            .push(("iptables -t nat -S RATATOSKR_DNAT".into(), no_chain));
        let runner: Arc<dyn Runner> = Arc::new(fake);
        let (p, s) = (paths.clone(), Arc::clone(&stop));
        let daemon = thread::spawn(move || run(p, runner, s));
        // The socket file appears at bind, a moment before the daemon
        // listens: retry until a call gets through.
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match ctl::call(&paths, &Request::Status, Duration::from_secs(5)) {
                Err(e) if e == "守护进程未运行" && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20))
                }
                r => break r.unwrap().unwrap(),
            }
        };
        assert_eq!(status["rules"], serde_json::json!([]));
        assert!(paths.status().exists());
        assert_eq!(
            ctl::call(&paths, &Request::Probe { rule: "x".into() }, Duration::from_secs(5)).unwrap_err(),
            "规则不存在或未启用"
        );
        ctl::call(&paths, &Request::Reload, Duration::from_secs(5)).unwrap();
        ctl::call(&paths, &Request::Stop, Duration::from_secs(5)).unwrap();
        daemon.join().unwrap().unwrap();
        assert!(!paths.socket().exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
