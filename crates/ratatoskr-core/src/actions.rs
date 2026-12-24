//! The steps a mapping event runs: notifications, HTTP calls, gist updates,
//! SSH commands, local scripts and app port syncs. Each attempt returns a
//! short message; every message is scrubbed of stored secrets before it is
//! kept.

use std::net::SocketAddrV4;
use std::time::{Duration, Instant};

use serde_json::json;

use ratatoskr_sys::{Cmd, Runner};

use crate::apps::{Class, Failure};
use crate::config::{ChannelKind, Config, Header, Proto, Step, StepKind};
use crate::notice::{self, Kind};
use crate::paths::Paths;
use crate::state::{Reached, StepResult};
use crate::template::{self, Context, Vars};

const BODY_LIMIT: u64 = 64 * 1024;
/// Gist replies carry every file of the gist and its revision history.
const GIST_LIMIT: u64 = 1024 * 1024;
pub(crate) const BACKOFF: [u64; 5] = [3, 10, 30, 60, 120];

/// What happened, for templates and notifications.
#[derive(Debug, Clone)]
pub struct Event {
    pub rule: String,
    pub name: String,
    pub proto: Proto,
    pub local_port: u16,
    /// `mapped`, `changed`, `resync`, `retry`, `drift`, `test`.
    pub kind: String,
    pub addr: SocketAddrV4,
    pub old: Option<SocketAddrV4>,
    pub target: Option<SocketAddrV4>,
    pub time: u64,
}

impl Event {
    #[must_use]
    pub fn vars(&self) -> Vars {
        let mut v = Vars::default();
        v.set("rule", self.rule.clone())
            .set("name", self.name.clone())
            .set("proto", self.proto.as_str())
            .set("local_port", self.local_port.to_string())
            .set("event", self.kind.clone())
            .set("ip", self.addr.ip().to_string())
            .set("port", self.addr.port().to_string())
            .set("addr", self.addr.to_string())
            .set("time", crate::time::rfc3339(self.time));
        if let Some(old) = self.old {
            v.set("old_ip", old.ip().to_string())
                .set("old_port", old.port().to_string())
                .set("old_addr", old.to_string());
        }
        if let Some(t) = self.target {
            v.set("target", t.to_string()).set("target_port", t.port().to_string());
        }
        v
    }
}

/// The outcome so far, for notifications.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub ok: bool,
    pub lines: Vec<String>,
}

/// HTTP client: rustls with bundled roots, no proxy from the environment.
pub struct Http {
    agent: ureq::Agent,
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

/// An HTTP answer: status, the first 64 KiB of the body and the
/// `name=value` part of each `Set-Cookie`.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub cookies: Vec<String>,
}

/// One HTTP request.
#[derive(Debug, Clone)]
pub struct Req<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// Bounds the whole request, redirects included.
    pub timeout: Duration,
    /// Longest reply body read; a longer one is an error.
    pub limit: u64,
}

impl<'a> Req<'a> {
    #[must_use]
    pub fn new(method: &'a str, url: &'a str, timeout: Duration) -> Self {
        Self {
            method,
            url,
            headers: Vec::new(),
            body: None,
            timeout,
            limit: BODY_LIMIT,
        }
    }

    #[must_use]
    pub fn limit(mut self, limit: u64) -> Self {
        self.limit = limit;
        self
    }

    #[must_use]
    pub fn headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }

    /// A JSON body, with a content type unless one is set.
    #[must_use]
    pub fn json(mut self, value: &serde_json::Value) -> Self {
        if !self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            self.headers
                .push(("Content-Type".into(), "application/json; charset=utf-8".into()));
        }
        self.body = Some(value.to_string());
        self
    }
}

/// Redirects followed at most, all within the first URL's origin.
const MAX_HOPS: usize = 3;

impl Http {
    #[must_use]
    pub fn new() -> Self {
        // No automatic redirects: ureq would resend our headers (tokens,
        // cookies, secret headers) to whatever host a server names. `send`
        // follows same-origin redirects itself.
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .max_redirects(0)
            .user_agent(format!("ratatoskr/{}", crate::VERSION))
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        Self { agent }
    }

    /// Sends one request. `req.timeout` bounds the whole exchange,
    /// redirects included. A redirect is followed only within the same
    /// scheme, host and port: 307/308 for any method, 301/302/303 for GET
    /// and HEAD. Any other redirect comes back as the 3xx reply.
    ///
    /// # Errors
    /// An invalid URL, a transport failure (DNS, connect, TLS, timeout), or
    /// a reply body that could not be read whole (too large, cut, timed
    /// out). HTTP error statuses are returned as a [`Reply`].
    pub fn send(&self, req: &Req<'_>) -> Result<Reply, String> {
        let deadline = Instant::now() + req.timeout;
        let mut url = crate::url::parse(req.url).map_err(|e| format!("URL 无效：{e}"))?;
        let mut at = req.url.to_owned();
        for hop in 0..=MAX_HOPS {
            let (reply, location) = self.once(req, &at, deadline)?;
            let follow = match reply.status {
                307 | 308 => true,
                301..=303 => matches!(req.method, "GET" | "HEAD"),
                _ => false,
            };
            let Some(location) = location.filter(|_| follow && hop < MAX_HOPS) else {
                return Ok(reply);
            };
            let next = match crate::url::join(&url, &location) {
                Ok(n) if n.same_origin(&url) => n,
                _ => return Ok(reply),
            };
            at = next.to_string();
            url = next;
        }
        Err("重定向次数过多".into())
    }

    fn once(&self, req: &Req<'_>, url: &str, deadline: Instant) -> Result<(Reply, Option<String>), String> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("超时".into());
        }
        let mut builder = ureq::http::Request::builder().method(req.method).uri(url);
        for (k, v) in &req.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let request = builder
            .body(req.body.clone().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let request = self.agent.configure_request(request).timeout_global(Some(left)).build();
        let response = self.agent.run(request).map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let header = |name: &str| response.headers().get_all(name).iter().filter_map(|v| v.to_str().ok());
        let cookies = header("set-cookie")
            .filter_map(|v| v.split(';').next())
            .map(|v| v.trim().to_owned())
            .filter(|v| v.contains('='))
            .collect();
        let location = header("location").next().map(str::to_owned);
        let body = response
            .into_body()
            .with_config()
            .limit(req.limit)
            .read_to_string()
            .map_err(|e| body_error(&e, req.limit))?;
        Ok((Reply { status, body, cookies }, location))
    }
}

/// A reply body that could not be read is an error of its own kind, never
/// an empty body: an empty body may mean something to the caller.
fn body_error(e: &ureq::Error, limit: u64) -> String {
    match e {
        ureq::Error::BodyExceedsLimit(_) => format!("响应过大（超过 {} KiB）", limit / 1024),
        ureq::Error::Timeout(_) => "读取响应超时".to_owned(),
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => "读取响应超时".to_owned(),
        other => format!("读取响应失败：{other}"),
    }
}

/// How long an HTTPS step waits for the clock before it fails.
pub const CLOCK_WAIT: Duration = Duration::from_secs(120);

/// What a step may wait on.
#[derive(Clone, Copy)]
pub struct Gate<'a> {
    /// Is the daemon stopping? Ends waits and retries early.
    pub stop: &'a (dyn Fn() -> bool + Sync),
    /// Is the system clock set (HTTPS needs it)?
    pub clock: &'a (dyn Fn() -> bool + Sync),
    /// Is the run still about the mapping, session and settings it began
    /// with? Asked before every attempt (after a clock wait and after each
    /// backoff) and before a write that follows a read; a no ends the step
    /// as `stale`.
    pub current: &'a (dyn Fn() -> bool + Sync),
}

impl Gate<'static> {
    /// Never stops; the clock counts as set; always current.
    #[must_use]
    pub fn open() -> Self {
        Gate {
            stop: &|| false,
            clock: &|| true,
            current: &|| true,
        }
    }
}

/// The message of a step cut short because its run went stale.
pub const STALE_STEP: &str = "地址或规则变了，这一步没有继续";

/// A step cut short because its run went stale (code `stale`).
#[must_use]
pub fn stale_failure() -> Failure {
    Failure::new(Class::Error, STALE_STEP).code("stale")
}

impl Gate<'_> {
    /// [`Gate::current`] as a step result.
    ///
    /// # Errors
    /// The run went stale.
    pub fn still(&self) -> Result<(), Failure> {
        if (self.current)() { Ok(()) } else { Err(stale_failure()) }
    }

    /// Waits up to [`CLOCK_WAIT`] for the clock; false on timeout or stop.
    #[must_use]
    pub fn wait_clock(&self) -> bool {
        let deadline = Instant::now() + CLOCK_WAIT;
        loop {
            if (self.clock)() {
                return true;
            }
            if (self.stop)() || Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// Runs the steps of one rule.
pub struct Exec<'a> {
    pub http: &'a Http,
    pub runner: &'a dyn Runner,
    pub paths: &'a Paths,
    pub cfg: &'a Config,
    pub secrets: Vec<String>,
    /// App connections paused after an auth failure.
    pub paused: Vec<String>,
}

/// Does this channel reach an HTTPS endpoint (and so need a set clock)?
pub fn channel_needs_clock(kind: &ChannelKind) -> bool {
    match kind {
        ChannelKind::Bark { server, .. } => server.starts_with("https://"),
        ChannelKind::Telegram { api, .. } => api.starts_with("https://"),
        ChannelKind::Webhook { url, .. } => url.starts_with("https://"),
    }
}

impl Exec<'_> {
    /// Does this step reach an HTTPS endpoint (and so need a set clock)?
    /// A notify step waits per channel instead: plain HTTP channels do
    /// not wait for the clock.
    #[must_use]
    pub fn needs_clock(&self, step: &Step) -> bool {
        match &step.kind {
            StepKind::Gist { .. } => true,
            StepKind::Http { url, .. } => url.starts_with("https://"),
            StepKind::App { app } => self.cfg.app(app).is_some_and(|a| a.kind.needs_clock()),
            StepKind::Notify { .. } | StepKind::Ssh { .. } | StepKind::Script { .. } => false,
        }
    }

    /// The message a notify step sends to each of its channels that
    /// exists, in the order it sends them (see [`Self::run`]).
    #[must_use]
    pub fn notify_messages(&self, step: &Step, ev: &Event, vars: Option<VarsFor<'_>>) -> Vec<(String, Message)> {
        let StepKind::Notify { title, body, .. } = &step.kind else {
            return Vec::new();
        };
        let mut ids: Vec<&String> = Vec::new();
        for id in step.channels(self.cfg) {
            if !ids.contains(&id) && self.cfg.channel(id).is_some() {
                ids.push(id);
            }
        }
        ids.sort_by_key(|id| self.cfg.channel(id).is_some_and(|c| channel_needs_clock(&c.kind)));
        ids.into_iter()
            .map(|c| (c.clone(), self.notify_message(ev, vars, (title, body), c)))
            .collect()
    }

    fn notify_message(&self, ev: &Event, vars: Option<VarsFor<'_>>, text: (&str, &str), channel: &str) -> Message {
        let vars = vars.map_or_else(|| ev.vars(), |f| f(channel));
        let mut msg = notice::message_with(self.cfg, Kind::Success, ev, vars, text);
        if ev.kind == "test" {
            mark_test(&mut msg);
        }
        msg
    }

    /// Runs `step` with its retries. `vars` gives the notification
    /// variables of a notify step for each channel (default: the event's).
    pub fn run(&self, step: &Step, ev: &Event, vars: Option<VarsFor<'_>>, gate: &Gate<'_>) -> StepResult {
        let started = Instant::now();
        let mut result = StepResult {
            id: step.id.clone(),
            name: step.name.clone(),
            kind: step.kind.type_name().to_owned(),
            stage: step.stage.as_str().to_owned(),
            ..StepResult::default()
        };
        let done = if let StepKind::Notify { title, body, .. } = &step.kind {
            let msg = |channel: &str| self.notify_message(ev, vars, (title, body), channel);
            self.notify(step, &msg, gate, &mut result)
        } else {
            retry(step.retries.min(5) + 1, gate, &mut result.attempts, || {
                self.once(step, ev, gate)
            })
        };
        match done {
            Ok(msg) => {
                result.status = "ok".into();
                result.message = crate::config::scrub(&msg, &self.secrets);
            }
            Err(f) if f.code == "interrupted" && result.kind == "notify" => {
                result.status = "pending".into();
                result.reason = "interrupted".into();
                result.message = "发送中断，未完成的渠道待重启后补发".into();
            }
            Err(f) if f.code == "stale" => {
                result.status = "skipped".into();
                result.reason = "stale".into();
                result.message = f.message;
            }
            Err(f) => {
                result.status = "failed".into();
                result.class = f.class.as_str().to_owned();
                result.message = crate::config::scrub(&f.message, &self.secrets);
            }
        }
        finish(result, started)
    }

    fn notify_targets<'s>(&'s self, step: &'s Step) -> Vec<&'s String> {
        let mut ids = Vec::new();
        for id in step.channels(self.cfg) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        // Local channels must not wait for HTTPS clock checks.
        ids.sort_by_key(|id| self.cfg.channel(id).is_some_and(|c| channel_needs_clock(&c.kind)));
        ids
    }

    /// Sends a notify step to its channels, at most [`SEND_THREADS`] at
    /// once, each with its own clock wait and retries: a slow or failing
    /// channel neither delays nor repeats the others. `msg` renders the
    /// message for one channel. Records the attempts, the channels reached
    /// and a summary (`reason` `sent`, `partial` or `failed`; `params` with
    /// the channels) in `result`.
    fn notify(
        &self,
        step: &Step,
        msg: &(dyn Fn(&str) -> Message + Sync),
        gate: &Gate<'_>,
        result: &mut StepResult,
    ) -> Result<String, Failure> {
        let tries = step.retries.min(5) + 1;
        let timeout = Duration::from_secs(u64::from(step.timeout.clamp(1, 300)));
        let ids = self.notify_targets(step);
        if ids.is_empty() {
            result.reason = "failed".into();
            return Err("没有可用的通知渠道".into());
        }
        let job = |i: usize| {
            let ch = self.cfg.channel(ids[i]);
            let mut attempts = 0;
            let r = match ch {
                None => Err(Failure::from("通知方式不存在，可能已经删除")),
                Some(c) if channel_needs_clock(&c.kind) && !gate.wait_clock() => Err(if (gate.stop)() {
                    interrupted()
                } else {
                    Failure::from("系统时间尚未同步").code("clock")
                }),
                Some(c) => {
                    let m = msg(&c.id);
                    let r = retry(tries, gate, &mut attempts, || {
                        send(self.http, &c.kind, &m, timeout).map_err(Failure::from)
                    });
                    r.map(|_| carried_by(&c.kind, &m))
                }
            };
            (attempts, r)
        };
        let lost = |_: usize, e: String| (0, Err(Failure::from(format!("没能开始发送：{e}"))));
        let outcomes = fan_out(ids.len(), SEND_THREADS, &job, &lost);
        let (mut sent, mut failed) = (Vec::new(), Vec::new());
        let (mut sent_ids, mut failed_ids) = (Vec::new(), Vec::new());
        let mut stale = false;
        let mut pending = Vec::new();
        let mut counts = serde_json::Map::new();
        for (id, (attempts, r)) in ids.iter().zip(outcomes) {
            result.attempts += attempts;
            counts.insert((*id).clone(), json!(attempts));
            let ch = self.cfg.channel(id);
            let name = ch.map_or(id.as_str(), |c| if c.name.is_empty() { &c.id } else { &c.name });
            match r {
                Ok(carried) => {
                    sent.push(name);
                    sent_ids.push(id.as_str());
                    result.reached.push(Reached {
                        channel: (*id).clone(),
                        carried_recovery_headline: carried.recovery_headline,
                        carried_down_for: carried.down_for,
                    });
                }
                Err(f) if f.code == "interrupted" => pending.push(id.as_str()),
                Err(f) => {
                    stale |= f.code == "stale";
                    failed.push(format!("{name}：{}", f.message));
                    failed_ids.push(json!({"id": id,"code":if f.code.is_empty(){"send_failed"}else{&f.code}, "error": crate::config::scrub(&f.message, &self.secrets)}));
                }
            }
        }
        result.reason = match (sent.is_empty(), failed.is_empty()) {
            (_, true) => "sent",
            (false, false) => "partial",
            (true, false) => "failed",
        }
        .into();
        result.params.insert("sent".into(), json!(sent_ids));
        result.params.insert("failed".into(), json!(failed_ids));
        result.params.insert("total".into(), json!(ids.len()));
        result.params.insert("attempts".into(), counts.into());
        result.params.insert("pending".into(), json!(pending));
        if !pending.is_empty() {
            return Err(interrupted());
        }
        if failed.is_empty() {
            Ok(format!("已发送到 {}", sent.join("、")))
        } else if stale && sent.is_empty() {
            Err(stale_failure())
        } else if !sent.is_empty() {
            Err(format!("已发送到 {}；{}", sent.join("、"), failed.join("；")).into())
        } else {
            Err(failed.join("；").into())
        }
    }

    /// One attempt of a step that is not a notification. `gate` is asked
    /// again before a write that follows a read (gist, app sync).
    ///
    /// # Errors
    /// A short reason, possibly containing secrets: callers scrub it.
    pub fn once(&self, step: &Step, ev: &Event, gate: &Gate<'_>) -> Result<String, Failure> {
        let timeout = Duration::from_secs(u64::from(step.timeout.clamp(1, 300)));
        let at = Attempt {
            exec: self,
            ev,
            vars: ev.vars(),
            timeout,
            gate: *gate,
        };
        match &step.kind {
            StepKind::Notify { .. } => Err("通知步骤不单独执行".into()),
            StepKind::Http {
                method,
                url,
                headers,
                body,
                expect,
            } => {
                let url = at.render(url, Context::Url);
                crate::url::parse(&url)
                    .map_err(|e| Failure::new(Class::Setup, format!("填入变量后的网址无效：{e}")))?;
                let body = at.render(body, Context::Text);
                let mut req = Req::new(method, &url, timeout).headers(render_headers(headers, &at.vars));
                req.body = (!body.is_empty()).then_some(body);
                Ok(check_reply(&self.http.send(&req)?, expect)?)
            }
            StepKind::Gist {
                gist_id,
                token,
                file,
                content,
                secret,
            } => at.gist(gist_id, token, file, &at.render_gist(content, secret)),
            StepKind::Ssh {
                host,
                port,
                user,
                command,
            } => Ok(at.ssh(host, *port, user, &at.render(command, Context::Shell))?),
            StepKind::Script { script } => Ok(at.script(script)?),
            StepKind::App { app } => {
                let conn = self.cfg.app(app).ok_or("应用连接不存在")?;
                if ev.addr.port() == 0 {
                    return Err("还没有公网地址，不能同步端口".into());
                }
                if self.paused.contains(app) {
                    return Err(Failure::new(
                        Class::Auth,
                        format!("「{}」因为登录失败已暂停，到「应用」页检查连接", conn.name),
                    ));
                }
                crate::apps::sync(self.http, conn, ev.addr.port(), timeout, &|| gate.still())
            }
        }
    }
}

/// The marker a test notification's title carries once.
pub const TEST_MARKER: &str = "【测试】";

/// Marks a test message: the title starts with [`TEST_MARKER`] once, the
/// JSON payload says `is_test`, `{{is_test}}` renders `true`, and a webhook
/// sends the header `X-Ratatoskr-Test: 1`.
pub fn mark_test(msg: &mut Message) {
    if !msg.title.contains(TEST_MARKER) {
        msg.title = format!("{TEST_MARKER}{}", msg.title);
    }
    msg.data["is_test"] = true.into();
    msg.vars.set("is_test", "true");
}

/// The header every webhook test carries.
pub const TEST_HEADER: &str = "X-Ratatoskr-Test";

/// Threads that send one notification at once.
pub const SEND_THREADS: usize = 4;

/// A notify step's variables for one channel.
pub type VarsFor<'a> = &'a (dyn Fn(&str) -> Vars + Sync);

#[cfg(test)]
thread_local! {
    /// Thread starts [`fan_out`] refuses on this thread, for tests.
    pub(crate) static FAIL_SPAWNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Runs `job(0..n)` on at most `workers` scoped threads, each taking the
/// next index; returns the results in order. A job whose thread could not
/// start or died gets `lost(index, why)`.
pub fn fan_out<T: Send>(
    n: usize,
    workers: usize,
    job: &(dyn Fn(usize) -> T + Sync),
    lost: &(dyn Fn(usize, String) -> T + Sync),
) -> Vec<T> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let mut why = String::from("发送线程异常");
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers.min(n) {
            #[cfg(test)]
            let refused = FAIL_SPAWNS.with(|k| k.get().checked_sub(1).map(|left| k.set(left)).is_some());
            #[cfg(not(test))]
            let refused = false;
            let spawned = if refused {
                Err(std::io::Error::other("refused for a test"))
            } else {
                std::thread::Builder::new().name("send".into()).spawn_scoped(scope, || {
                    loop {
                        let i = next.fetch_add(1, Ordering::SeqCst);
                        if i >= n {
                            break;
                        }
                        let v = job(i);
                        if let Ok(mut slot) = slots[i].lock() {
                            *slot = Some(v);
                        }
                    }
                })
            };
            match spawned {
                Ok(h) => handles.push(h),
                Err(e) => why = e.to_string(),
            }
        }
        for h in handles {
            let _ = h.join();
        }
    });
    slots
        .into_iter()
        .enumerate()
        .map(|(i, m)| m.into_inner().ok().flatten().unwrap_or_else(|| lost(i, why.clone())))
        .collect()
}

/// One notification, ready for any channel.
#[derive(Debug, Clone)]
pub struct Message {
    pub title: String,
    pub body: String,
    /// The event as JSON, for a webhook without a body template.
    pub data: serde_json::Value,
    /// Variables for Bark `copy`, webhook headers and body.
    pub vars: Vars,
    /// What the rendered title and body say beyond the event.
    pub carried: Carried,
}

/// Recovery information a rendered message carries, known from the
/// template variables it showed, never from its text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Carried {
    /// It showed `{{headline}}` and that was [`notice::RECOVERED`].
    pub recovery_headline: bool,
    /// It showed `{{down_for}}` with a value.
    pub down_for: bool,
}

impl Carried {
    /// From the variables a render showed.
    #[must_use]
    pub fn of(used: &[&str], vars: &Vars) -> Self {
        Self {
            recovery_headline: used.contains(&"headline") && vars.get("headline") == Some(notice::RECOVERED),
            down_for: used.contains(&"down_for"),
        }
    }
}

/// What `msg` carries on channel `kind`: a webhook with its own body
/// template sends only what that template shows.
#[must_use]
pub fn carried_by(kind: &ChannelKind, msg: &Message) -> Carried {
    match kind {
        ChannelKind::Webhook { body, .. } if !body.trim().is_empty() => {
            let (_, used) = template::render_tracked(body, &msg.vars, Context::Json);
            Carried::of(&used, &msg.vars)
        }
        _ => msg.carried,
    }
}

/// The event as JSON for webhooks.
#[must_use]
pub fn event_json(ev: &Event, ok: bool) -> serde_json::Value {
    json!({
        "rule": ev.rule, "name": ev.name, "event": ev.kind, "proto": ev.proto.as_str(),
        "ip": ev.addr.ip().to_string(), "port": ev.addr.port(), "addr": ev.addr.to_string(),
        "old_addr": ev.old.map(|o| o.to_string()), "target": ev.target.map(|t| t.to_string()),
        "ok": ok, "time": crate::time::rfc3339(ev.time), "is_test": ev.kind == "test",
    })
}

/// Sends `msg` through one channel.
///
/// # Errors
/// Transport failure or the service did not accept it. May contain
/// secrets (a webhook URL): callers scrub it.
pub fn send(http: &Http, kind: &ChannelKind, msg: &Message, timeout: Duration) -> Result<String, String> {
    let (title, body) = (&msg.title, &msg.body);
    match kind {
        ChannelKind::Bark {
            server,
            key,
            group,
            sound,
            level,
            copy,
            icon,
        } => {
            let copy = if copy.is_empty() {
                msg.vars.get("addr").unwrap_or_default().to_owned()
            } else {
                template::render(copy, &msg.vars, Context::Notify)
            };
            let mut payload = json!({"device_key": key, "title": title, "body": body});
            for (k, v) in [
                ("group", group),
                ("sound", sound),
                ("level", level),
                ("icon", icon),
                ("copy", &copy),
            ] {
                if !v.is_empty() {
                    payload[k] = json!(v);
                }
            }
            let url = format!("{}/push", server.trim_end_matches('/'));
            let reply = http.send(&Req::new("POST", &url, timeout).json(&payload))?;
            let status = reply.status;
            let code = serde_json::from_str::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|v| v["code"].as_i64());
            if (200..300).contains(&status) && code == Some(200) {
                Ok("Bark 已接受".into())
            } else {
                let code = code.map_or_else(String::new, |c| format!("，返回码 {c}"));
                Err(format!("Bark 没有收下，检查设备密钥和服务器（HTTP {status}{code}）"))
            }
        }
        ChannelKind::Telegram { api, token, chat_id } => {
            let url = format!("{}/bot{}/sendMessage", api.trim_end_matches('/'), token);
            let payload = json!({"chat_id": chat_id, "text": format!("{title}\n{body}")});
            let reply = http.send(&Req::new("POST", &url, timeout).json(&payload))?;
            let status = reply.status;
            let ok = serde_json::from_str::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|v| v["ok"].as_bool());
            if (200..300).contains(&status) && ok == Some(true) {
                Ok("Telegram 已接受".into())
            } else {
                Err(format!("Telegram 没有收下，检查机器人令牌和 Chat ID（HTTP {status}）"))
            }
        }
        ChannelKind::Webhook {
            url,
            method,
            headers,
            body: template_body,
        } => {
            let req = Req::new(method, url, timeout).headers(webhook_headers(headers, msg));
            let req = if template_body.trim().is_empty() {
                let mut data = msg.data.clone();
                data["title"] = json!(title);
                data["body"] = json!(body);
                req.json(&data)
            } else {
                let mut req = req;
                if !req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                    req.headers
                        .push(("Content-Type".into(), "application/json; charset=utf-8".into()));
                }
                req.body = Some(template::render(template_body, &msg.vars, Context::Json));
                req
            };
            check_reply(&http.send(&req)?, "")
        }
    }
}

/// One attempt of one action.
struct Attempt<'e, 'a> {
    exec: &'e Exec<'a>,
    ev: &'e Event,
    vars: Vars,
    timeout: Duration,
    gate: Gate<'e>,
}

impl Attempt<'_, '_> {
    fn render(&self, text: &str, ctx: Context) -> String {
        template::render(text, &self.vars, ctx)
    }

    /// Gist content, with the action's own `{{secret}}`.
    fn render_gist(&self, content: &str, secret: &str) -> String {
        let mut vars = self.vars.clone();
        vars.set("secret", secret);
        template::render(content, &vars, Context::Gist)
    }

    /// Reads, updates and reads back a gist, all three calls within one
    /// step timeout. The update goes out only while the run is current.
    fn gist(&self, id: &str, token: &str, file: &str, content: &str) -> Result<String, Failure> {
        let http = self.exec.http;
        let deadline = Instant::now() + self.timeout;
        let left = || deadline.saturating_duration_since(Instant::now());
        let url = format!("https://api.github.com/gists/{id}");
        let headers = vec![
            ("Authorization".to_owned(), format!("Bearer {token}")),
            ("Accept".to_owned(), "application/vnd.github+json".to_owned()),
            ("X-GitHub-Api-Version".to_owned(), "2022-11-28".to_owned()),
        ];
        let current = |when: &str| -> Result<Option<String>, String> {
            let reply = http.send(&Req::new("GET", &url, left()).headers(headers.clone()).limit(GIST_LIMIT))?;
            if reply.status != 200 {
                return Err(format!("{when}读取 Gist 失败（HTTP {}）", reply.status));
            }
            let v: serde_json::Value =
                serde_json::from_str(&reply.body).map_err(|_| "看不懂 GitHub 返回的内容".to_owned())?;
            Ok(v["files"][file]["content"].as_str().map(str::to_owned))
        };
        if current("")?.as_deref() == Some(content) {
            return Ok("内容未变".into());
        }
        self.gate.still()?;
        let body = json!({"files": {file: {"content": content}}});
        let reply = http.send(&Req::new("PATCH", &url, left()).headers(headers.clone()).json(&body))?;
        if reply.status != 200 {
            return Err(format!("更新 Gist 失败（HTTP {}）", reply.status).into());
        }
        if current("更新后")?.as_deref() == Some(content) {
            Ok("已更新，读回来的内容一致".into())
        } else {
            Err("更新后读回来的内容不一致".into())
        }
    }

    fn ssh(&self, host: &str, port: u16, user: &str, command: &str) -> Result<String, String> {
        let paths = self.exec.paths;
        let key = paths.ssh_key();
        if !key.exists() {
            return Err("还没有 SSH 密钥，到「设置」里生成或导入".into());
        }
        let secs = self.timeout.as_secs().max(1).to_string();
        let port = port.to_string();
        let target = format!("{user}@{host}");
        let key = key.to_string_lossy().into_owned();
        let args = [
            "-T", "-i", &key, "-p", &port, "-K", "10", "-I", &secs, "-M", &secs, &target, command,
        ];
        let cmd = Cmd::new("dbclient", &args)
            .timeout(self.timeout + Duration::from_secs(5))
            .env("HOME", &paths.ssh_home().to_string_lossy());
        let out = self
            .exec
            .runner
            .run(&cmd)
            .map_err(|e| format!("没能启动 SSH 客户端（dbclient）：{}", e.kind()))?;
        done(&out, true)
    }

    fn script(&self, script: &str) -> Result<String, String> {
        let ev = self.ev;
        let mut cmd = Cmd::new("/bin/sh", &["-c", script]).timeout(self.timeout);
        let old = ev
            .old
            .map(|o| (o.ip().to_string(), o.port().to_string()))
            .unwrap_or_default();
        for (k, v) in [
            ("PUBLIC_IP", ev.addr.ip().to_string()),
            ("PUBLIC_PORT", ev.addr.port().to_string()),
            ("PUBLIC_ADDR", ev.addr.to_string()),
            ("OLD_IP", old.0),
            ("OLD_PORT", old.1),
            ("RULE", ev.rule.clone()),
            ("RULE_NAME", ev.name.clone()),
            ("PROTO", ev.proto.as_str().to_owned()),
            ("LOCAL_PORT", ev.local_port.to_string()),
            ("EVENT", ev.kind.clone()),
            ("TARGET", ev.target.map(|t| t.to_string()).unwrap_or_default()),
        ] {
            cmd = cmd.env(k, &v);
        }
        let out = self
            .exec
            .runner
            .run(&cmd)
            .map_err(|e| format!("无法启动脚本：{}", e.kind()))?;
        done(&out, false)
    }
}

/// A command's result as a controlled summary. Never its output: a script
/// or a remote shell may print anything, secrets included, and the result
/// goes to the state file, the page and notifications.
fn done(out: &ratatoskr_sys::Output, ssh: bool) -> Result<String, String> {
    if out.success() {
        return Ok("完成（退出码 0）".into());
    }
    let exit = if out.timed_out {
        "超时".to_owned()
    } else {
        out.code
            .map_or_else(|| "被信号终止".to_owned(), |c| format!("退出码 {c}"))
    };
    match ssh_hint(&out.stderr).filter(|_| ssh) {
        Some(hint) => Err(format!("{exit}：{hint}")),
        None => Err(exit),
    }
}

/// A fixed description of a known `dbclient` connection failure.
pub fn ssh_hint(stderr: &str) -> Option<&'static str> {
    const HINTS: [(&str, &str); 8] = [
        (
            "remote host identification has changed",
            "主机的指纹和以前信任的不一样，到「设置」里重新核对",
        ),
        (
            "host key mismatch",
            "主机的指纹和以前信任的不一样，到「设置」里重新核对",
        ),
        ("not in the trusted hosts", "还没有信任这台主机，到「设置」里信任它"),
        ("no auth methods could be used", "认证失败：对方没有接受密钥"),
        ("connection refused", "连接被拒绝"),
        ("timed out", "连接超时"),
        ("no route to host", "无法到达主机"),
        ("error resolving", "找不到这个主机名，检查有没有写错"),
    ];
    let lower = stderr.to_ascii_lowercase();
    HINTS.iter().find(|(k, _)| lower.contains(k)).map(|(_, v)| *v)
}

fn interrupted() -> Failure {
    Failure::from("后台服务正在停止").code("interrupted")
}

/// Runs `f` up to `tries` times with backoff between attempts; a failure
/// whose class is final ends early. The gate's `stop` aborts a wait; before
/// every attempt the run must still be current (else the step ends as
/// `stale`). Adds the attempts made to `attempts`.
fn retry<T>(
    tries: u32,
    gate: &Gate<'_>,
    attempts: &mut u32,
    mut f: impl FnMut() -> Result<T, Failure>,
) -> Result<T, Failure> {
    let mut last = Err(Failure::from("没有执行"));
    for attempt in 0..tries {
        if attempt > 0 {
            let wait = Duration::from_secs(BACKOFF[usize::try_from(attempt - 1).unwrap_or(0).min(BACKOFF.len() - 1)]);
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if (gate.stop)() {
                    return Err(interrupted());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        gate.still()?;
        if (gate.stop)() {
            return Err(interrupted());
        }
        *attempts += 1;
        last = f();
        match &last {
            Err(e) if !e.class.final_now() => {}
            _ => return last,
        }
    }
    last
}

fn finish(mut result: StepResult, started: Instant) -> StepResult {
    result.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.timed = true;
    result.message = result.message.chars().take(300).collect();
    result
}

/// The headers of a webhook; a test always says so in `X-Ratatoskr-Test`.
fn webhook_headers(headers: &[Header], msg: &Message) -> Vec<(String, String)> {
    let mut sent = render_headers(headers, &msg.vars);
    if msg.data["is_test"] == true {
        sent.retain(|(k, _)| !k.eq_ignore_ascii_case(TEST_HEADER));
        sent.push((TEST_HEADER.into(), "1".into()));
    }
    sent
}

fn render_headers(headers: &[Header], vars: &Vars) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|h| (h.name.clone(), template::render(&h.value, vars, Context::Text)))
        .collect()
}

fn check_reply(reply: &Reply, expect: &str) -> Result<String, String> {
    if !(200..300).contains(&reply.status) {
        return Err(format!("HTTP {}", reply.status));
    }
    if !expect.is_empty() && !reply.body.contains(expect) {
        return Err(format!("HTTP {}，但回应里没有要求的内容", reply.status));
    }
    Ok(format!("HTTP {}", reply.status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Channel;
    use crate::router::fake::FakeRunner;
    use ratatoskr_sys::Output;

    fn event() -> Event {
        Event {
            rule: "qb".into(),
            name: "qBittorrent".into(),
            proto: Proto::Tcp,
            local_port: 41000,
            kind: "changed".into(),
            addr: "203.0.113.5:40001".parse().unwrap(),
            old: Some("203.0.113.5:39000".parse().unwrap()),
            target: Some("192.168.77.8:40001".parse().unwrap()),
            time: 1_767_225_600,
        }
    }

    fn action(kind: StepKind) -> Step {
        Step {
            id: "a".into(),
            name: "A".into(),
            enabled: true,
            stage: crate::config::Stage::Publish,
            stop_on_failure: false,
            retries: 0,
            timeout: 5,
            review: false,
            kind,
        }
    }

    #[test]
    fn script_gets_the_event_in_its_environment() {
        let paths = Paths::under(&std::env::temp_dir());
        let cfg = Config::default();
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &ratatoskr_sys::SystemRunner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec!["s3cr3t".into()],
            paused: vec![],
        };
        let ok = exec.run(
            &action(StepKind::Script {
                script: "echo \"$PUBLIC_ADDR $OLD_PORT $RULE $HOME\"".into(),
            }),
            &event(),
            None,
            &Gate::open(),
        );
        assert_eq!(ok.status, "ok");
        assert_eq!(ok.message, "完成（退出码 0）", "the output never becomes the result");
        let bad = exec.run(
            &action(StepKind::Script {
                script: "echo s3cr3t >&2; exit 4".into(),
            }),
            &event(),
            None,
            &Gate::open(),
        );
        assert_eq!(
            (bad.status.as_str(), bad.message.as_str(), bad.attempts),
            ("failed", "退出码 4", 1)
        );
    }

    #[test]
    fn ssh_command_line() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-ssh-{}", std::process::id()));
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(paths.ssh_dir()).unwrap();
        std::fs::write(paths.ssh_key(), "k").unwrap();
        let mut runner = FakeRunner::default();
        runner.replies.push((
            "dbclient".into(),
            Output {
                code: Some(0),
                stdout: "synced\n".into(),
                ..Output::default()
            },
        ));
        let cfg = Config::default();
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &runner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        let kind = StepKind::Ssh {
            host: "192.168.77.8".into(),
            port: 2222,
            user: "root".into(),
            command: "sync qb {{addr}} {{name}}".into(),
        };
        let r = exec.run(&action(kind), &event(), None, &Gate::open());
        assert_eq!(r.message, "完成（退出码 0）");
        let (cmd, _) = runner.commands().remove(0);
        assert!(
            cmd.ends_with("-p 2222 -K 10 -I 5 -M 5 root@192.168.77.8 sync qb 203.0.113.5:40001 "),
            "{cmd}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retries_stop_at_a_final_failure_and_count_attempts() {
        use crate::apps::Class;
        let mut attempts = 0;
        let mut calls = 0;
        let r: Result<String, Failure> = retry(3, &Gate::open(), &mut attempts, || {
            calls += 1;
            Err(Failure::new(Class::Auth, "401"))
        });
        assert_eq!((r.is_err(), calls, attempts), (true, 1, 1));
        let stopping = Gate {
            stop: &|| true,
            ..Gate::open()
        };
        let r: Result<String, Failure> = retry(3, &stopping, &mut attempts, || Err("down".into()));
        assert_eq!(r.unwrap_err().code, "interrupted");
        assert_eq!(attempts, 1);
    }

    #[test]
    fn a_run_that_goes_stale_during_a_backoff_stops_there() {
        let current = std::sync::atomic::AtomicBool::new(true);
        let gate = Gate {
            current: &|| current.load(std::sync::atomic::Ordering::SeqCst),
            ..Gate::open()
        };
        let mut attempts = 0;
        let r: Result<String, Failure> = retry(3, &gate, &mut attempts, || {
            // The session fails while the step waits for its next try.
            current.store(false, std::sync::atomic::Ordering::SeqCst);
            Err(Failure::new(Class::Offline, "down"))
        });
        assert_eq!(r.unwrap_err().code, "stale");
        assert_eq!(attempts, 1, "no second attempt");
    }

    #[test]
    fn sends_never_exceed_the_thread_bound_and_a_lost_thread_is_a_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let job = |i: usize| {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            running.fetch_sub(1, Ordering::SeqCst);
            Ok::<usize, String>(i)
        };
        let lost = |_: usize, e: String| Err(e);
        let got = fan_out(12, SEND_THREADS, &job, &lost);
        assert_eq!(got.iter().filter(|r| r.is_ok()).count(), 12);
        assert!(most.load(Ordering::SeqCst) <= SEND_THREADS);
        // No thread can start: every job is reported, none is dropped.
        FAIL_SPAWNS.with(|k| k.set(SEND_THREADS));
        let got = fan_out(9, SEND_THREADS, &job, &lost);
        assert_eq!(got.len(), 9);
        assert!(got.iter().all(Result::is_err), "{got:?}");
    }

    #[test]
    fn http_against_local_server() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 2048];
            while !String::from_utf8_lossy(&req).ends_with('}') {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "connection closed early");
                req.extend_from_slice(&buf[..n]);
            }
            let req = String::from_utf8_lossy(&req).into_owned();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nsuccess")
                .unwrap();
            req
        });
        let paths = Paths::under(&std::env::temp_dir());
        let cfg = Config::default();
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &ratatoskr_sys::SystemRunner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        let kind = StepKind::Http {
            method: "POST".into(),
            url: format!("http://127.0.0.1:{port}/set?port={{{{port}}}}&n={{{{name}}}}"),
            headers: vec![Header {
                name: "X-Token".into(),
                value: "t-{{port}}".into(),
                secret: true,
            }],
            body: "{\"port\":{{port}}}".into(),
            expect: "success".into(),
        };
        let r = exec.run(&action(kind), &event(), None, &Gate::open());
        let req = handle.join().unwrap();
        assert_eq!(r.status, "ok", "{}", r.message);
        assert!(req.starts_with("POST /set?port=40001&n=qBittorrent HTTP/1.1"), "{req}");
        assert!(req.to_ascii_lowercase().contains("x-token: t-40001"));
        assert!(req.ends_with("{\"port\":40001}"));
    }

    #[test]
    fn long_replies_need_a_raised_limit() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let body = "x".repeat(100 * 1024);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let _ = s.read(&mut [0u8; 2048]);
                let _ = s.write_all(reply.as_bytes());
            }
        });
        let http = Http::new();
        let timeout = Duration::from_secs(5);
        let err = http.send(&Req::new("GET", &url, timeout)).unwrap_err();
        assert!(err.starts_with("响应过大"), "{err}");
        let long = http.send(&Req::new("GET", &url, timeout).limit(GIST_LIMIT)).unwrap();
        assert_eq!(long.body.len(), 100 * 1024);
        handle.join().unwrap();
    }

    /// A server that answers each connection with one of `replies` and
    /// returns the requests it saw.
    fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut s, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                }
                if let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let len = String::from_utf8_lossy(&req[..end])
                        .lines()
                        .find_map(|line| {
                            line.to_lowercase()
                                .strip_prefix("content-length:")?
                                .trim()
                                .parse::<usize>()
                                .ok()
                        })
                        .unwrap_or_default();
                    while req.len() < end + 4 + len {
                        let n = s.read(&mut buf).unwrap();
                        if n == 0 {
                            break;
                        }
                        req.extend_from_slice(&buf[..n]);
                    }
                }
                seen.push(String::from_utf8_lossy(&req).into_owned());
                s.write_all(reply.as_bytes()).unwrap();
            }
            seen
        });
        (base, handle)
    }

    fn redirect(status: u16, to: &str) -> String {
        format!("HTTP/1.1 {status} R\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

    #[test]
    fn credentials_never_follow_a_redirect_to_another_origin() {
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let elsewhere = format!("http://{}/steal", other.local_addr().unwrap());
        let (base, first) = serve(vec![redirect(307, &elsewhere)]);
        let http = Http::new();
        let req = Req::new("POST", &base, Duration::from_secs(5))
            .headers(vec![("Authorization".into(), "Bearer s3cr3t".into())]);
        let reply = http.send(&req).unwrap();
        assert_eq!(reply.status, 307, "the redirect comes back unfollowed");
        assert!(first.join().unwrap()[0].contains("Bearer s3cr3t"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(other.accept().is_err(), "the other origin got no request");
        assert_eq!(check_reply(&reply, "").unwrap_err(), "HTTP 307");
    }

    #[test]
    fn a_same_origin_redirect_is_followed_with_its_headers() {
        let (base, server) = serve(vec![redirect(308, "/next"), OK.into()]);
        let http = Http::new();
        let req = Req::new("PUT", &base, Duration::from_secs(5)).headers(vec![("X-Key".into(), "k1".into())]);
        let reply = http.send(&req).unwrap();
        assert_eq!((reply.status, reply.body.as_str()), (200, "ok"));
        let seen = server.join().unwrap();
        assert!(seen[1].starts_with("PUT /next HTTP/1.1"), "{}", seen[1]);
        assert!(seen[1].to_ascii_lowercase().contains("x-key: k1"));
    }

    #[test]
    fn a_post_is_not_turned_into_a_get_by_a_302() {
        let (base, server) = serve(vec![redirect(302, "/next")]);
        let reply = Http::new()
            .send(&Req::new("POST", &base, Duration::from_secs(5)))
            .unwrap();
        assert_eq!(reply.status, 302);
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn a_cut_body_is_an_error_not_an_empty_reply() {
        let cut = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort".to_owned();
        let (base, server) = serve(vec![cut]);
        let err = Http::new()
            .send(&Req::new("GET", &base, Duration::from_secs(5)))
            .unwrap_err();
        assert!(err.starts_with("读取响应"), "{err}");
        server.join().unwrap();
    }

    #[test]
    fn bark_needs_a_2xx_status_too() {
        let body = r#"{"code":200}"#;
        let reply = format!(
            "HTTP/1.1 500 E\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (base, server) = serve(vec![reply]);
        let kind = ChannelKind::Bark {
            server: base,
            key: "k".into(),
            group: String::new(),
            sound: String::new(),
            level: String::new(),
            copy: String::new(),
            icon: String::new(),
        };
        let msg = Message {
            title: "t".into(),
            body: "b".into(),
            data: json!({}),
            vars: Vars::default(),
            carried: Carried::default(),
        };
        assert!(send(&Http::new(), &kind, &msg, Duration::from_secs(5)).is_err());
        server.join().unwrap();
    }

    #[test]
    fn a_test_message_is_marked_once() {
        let mut msg = Message {
            title: "公网地址".into(),
            body: String::new(),
            data: json!({}),
            vars: Vars::default(),
            carried: Carried::default(),
        };
        mark_test(&mut msg);
        mark_test(&mut msg);
        assert_eq!(msg.title, "【测试】公网地址");
        assert_eq!(msg.data["is_test"], true);
        assert_eq!(msg.vars.get("is_test"), Some("true"));
        let mut ev = event();
        ev.kind = "test".into();
        assert_eq!(event_json(&ev, true)["is_test"], true);
        assert_eq!(event_json(&event(), true)["is_test"], false);
    }

    #[test]
    fn a_webhook_test_always_says_so() {
        let header = |name: &str, value: &str| Header {
            name: name.into(),
            value: value.into(),
            secret: false,
        };
        let headers = [header("x-ratatoskr-test", "0"), header("X-Kind", "a")];
        let mut msg = Message {
            title: "公网地址".into(),
            body: String::new(),
            data: json!({}),
            vars: Vars::default(),
            carried: Carried::default(),
        };
        let body = |m: &Message| template::render(r#"{"test": "{{is_test}}"}"#, &m.vars, Context::Json);
        assert_eq!(
            webhook_headers(&headers, &msg),
            [("x-ratatoskr-test".into(), "0".into()), ("X-Kind".into(), "a".into())]
        );
        assert_eq!(body(&msg), r#"{"test": ""}"#);
        mark_test(&mut msg);
        let sent = webhook_headers(&headers, &msg);
        let marks: Vec<_> = sent
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(TEST_HEADER))
            .collect();
        assert_eq!(marks, [&(TEST_HEADER.to_owned(), "1".to_owned())], "one mark, ours");
        assert!(sent.contains(&("X-Kind".into(), "a".into())), "{sent:?}");
        assert_eq!(body(&msg), r#"{"test": "true"}"#);
        for text in ["", "   ", "\n\t", "{{is_test}}", "custom"] {
            let (url, worker) = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".into()]);
            let hook: crate::config::Channel =
                serde_json::from_value(json!({"type":"webhook","method":"POST","id":"w","url":url,"body":text}))
                    .unwrap();
            send(&Http::new(), &hook.kind, &msg, Duration::from_secs(2)).unwrap();
            let req = worker.join().unwrap();
            let (_, data) = req[0].split_once("\r\n\r\n").unwrap();
            if text.trim().is_empty() {
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(data).unwrap()["is_test"],
                    true
                );
            } else {
                assert_eq!(data, if text == "custom" { "custom" } else { "true" });
            }
        }
    }

    #[test]
    fn ssh_failures_say_what_failed_without_output() {
        let out = Output {
            code: Some(1),
            stderr: "dbclient: Connection to root@nas:22 exited: No auth methods could be used.\nsecret".into(),
            ..Output::default()
        };
        assert_eq!(done(&out, true).unwrap_err(), "退出码 1：认证失败：对方没有接受密钥");
        assert_eq!(done(&out, false).unwrap_err(), "退出码 1");
        let slow = Output {
            timed_out: true,
            ..Output::default()
        };
        assert_eq!(done(&slow, true).unwrap_err(), "超时");
    }

    #[test]
    fn a_slow_channel_does_not_hold_the_others() {
        let mut cfg = Config::default();
        let slow = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_url = format!("http://{}/", slow.local_addr().unwrap());
        let (fast_url, fast) = serve(vec![OK.into()]);
        for (id, url) in [("slow", slow_url), ("fast", fast_url)] {
            cfg.channels.push(Channel {
                id: id.into(),
                name: id.into(),
                kind: ChannelKind::Webhook {
                    url,
                    method: "POST".into(),
                    headers: vec![],
                    body: String::new(),
                },
            });
        }
        cfg.notify.channels = vec!["slow".into(), "fast".into(), "slow".into()];
        let mut step = action(StepKind::Notify {
            channel: String::new(),
            title: String::new(),
            body: String::new(),
        });
        step.timeout = 1;
        let paths = Paths::under(&std::env::temp_dir());
        let http = Http::new();
        let exec = Exec {
            http: &http,
            runner: &ratatoskr_sys::SystemRunner,
            paths: &paths,
            cfg: &cfg,
            secrets: vec![],
            paused: vec![],
        };
        let start = Instant::now();
        let r = exec.run(&step, &event(), None, &Gate::open());
        assert!(start.elapsed() < Duration::from_millis(1900), "{:?}", start.elapsed());
        let reached: Vec<&str> = r.reached.iter().map(|c| c.channel.as_str()).collect();
        assert_eq!(reached, ["fast"]);
        assert!(r.timed);
        assert_eq!((r.status.as_str(), r.reason.as_str()), ("failed", "partial"));
        assert_eq!(r.params["sent"], json!(["fast"]));
        assert_eq!(r.params["failed"][0]["id"], "slow");
        // Plain HTTP channels never wait for the clock; HTTPS ones do.
        assert!(!exec.needs_clock(&step));
        let https = |url: &str| ChannelKind::Webhook {
            url: url.into(),
            method: "POST".into(),
            headers: vec![],
            body: String::new(),
        };
        assert!(cfg.channels.iter().all(|c| !channel_needs_clock(&c.kind)));
        assert!(channel_needs_clock(&https("https://hooks.example/x")));
        fast.join().unwrap();
        drop(slow);
    }
}
