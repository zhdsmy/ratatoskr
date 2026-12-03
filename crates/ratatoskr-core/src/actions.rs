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
use crate::state::StepResult;
use crate::template::{self, Context, Vars};

const BODY_LIMIT: u64 = 64 * 1024;
/// Gist replies carry every file of the gist and its revision history.
const GIST_LIMIT: u64 = 1024 * 1024;
const BACKOFF: [u64; 5] = [3, 10, 30, 60, 120];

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
    pub timeout: Duration,
    /// Longest reply body read; a longer one reads as empty.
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

impl Http {
    #[must_use]
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .max_redirects(3)
            .user_agent(format!("ratatoskr/{}", crate::VERSION))
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        Self { agent }
    }

    /// Sends one request.
    ///
    /// # Errors
    /// Transport failure (DNS, connect, TLS, timeout). HTTP error statuses
    /// are returned as a [`Reply`].
    pub fn send(&self, req: &Req<'_>) -> Result<Reply, String> {
        let mut builder = ureq::http::Request::builder().method(req.method).uri(req.url);
        for (k, v) in &req.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let request = builder
            .body(req.body.clone().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(req.timeout))
            .build();
        let response = self.agent.run(request).map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let cookies = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| v.split(';').next())
            .map(|v| v.trim().to_owned())
            .filter(|v| v.contains('='))
            .collect();
        let body = response
            .into_body()
            .with_config()
            .limit(req.limit)
            .read_to_string()
            .unwrap_or_default();
        Ok(Reply { status, body, cookies })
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

impl Exec<'_> {
    /// Does this step reach an HTTPS endpoint (and so need a set clock)?
    #[must_use]
    pub fn needs_clock(&self, step: &Step) -> bool {
        match &step.kind {
            StepKind::Gist { .. } => true,
            StepKind::Http { url, .. } => url.starts_with("https://"),
            StepKind::Notify { .. } => step.channels(self.cfg).iter().any(|id| {
                self.cfg.channel(id).is_some_and(|c| match &c.kind {
                    ChannelKind::Bark { server, .. } => server.starts_with("https://"),
                    ChannelKind::Telegram { api, .. } => api.starts_with("https://"),
                    ChannelKind::Webhook { url, .. } => url.starts_with("https://"),
                })
            }),
            StepKind::App { app } => self.cfg.app(app).is_some_and(|a| a.kind.needs_clock()),
            StepKind::Ssh { .. } | StepKind::Script { .. } => false,
        }
    }

    /// Runs `step` with its retries. `vars` are the notification variables
    /// for a notify step (default: the event's). `stop` ends the retry
    /// waits early.
    pub fn run(&self, step: &Step, ev: &Event, vars: Option<&Vars>, stop: &dyn Fn() -> bool) -> StepResult {
        let started = Instant::now();
        let mut result = StepResult {
            id: step.id.clone(),
            name: step.name.clone(),
            kind: step.kind.type_name().to_owned(),
            stage: step.stage.as_str().to_owned(),
            ..StepResult::default()
        };
        let done = if let StepKind::Notify { title, body, .. } = &step.kind {
            let vars = vars.cloned().unwrap_or_else(|| ev.vars());
            let msg = notice::message_with(self.cfg, Kind::Success, ev, vars, (title, body));
            self.notify(step, &msg, stop, &mut result)
        } else {
            retry(step.retries.min(5) + 1, stop, &mut result.attempts, || {
                self.once(step, ev)
            })
        };
        match done {
            Ok(msg) => {
                result.status = "ok".into();
                result.message = crate::config::scrub(&msg, &self.secrets);
            }
            Err(f) => {
                result.status = "failed".into();
                result.class = f.class.as_str().to_owned();
                result.message = crate::config::scrub(&f.message, &self.secrets);
            }
        }
        finish(result, started)
    }

    /// Sends a notify step to each of its channels, each with its own
    /// retries, so a retry never repeats a message a channel accepted.
    /// Records the attempts and the channels reached in `result`.
    fn notify(
        &self,
        step: &Step,
        msg: &Message,
        stop: &dyn Fn() -> bool,
        result: &mut StepResult,
    ) -> Result<String, Failure> {
        let tries = step.retries.min(5) + 1;
        let timeout = Duration::from_secs(u64::from(step.timeout.clamp(1, 300)));
        let ids = step.channels(self.cfg);
        if ids.is_empty() {
            return Err("没有可用的通知渠道".into());
        }
        let (mut sent, mut failed) = (Vec::new(), Vec::new());
        for id in ids {
            let Some(ch) = self.cfg.channel(id) else {
                failed.push(format!("{id}：渠道不存在"));
                continue;
            };
            let name = if ch.name.is_empty() { &ch.id } else { &ch.name };
            match retry(tries, stop, &mut result.attempts, || {
                send(self.http, &ch.kind, msg, timeout).map_err(Failure::from)
            }) {
                Ok(_) => {
                    sent.push(name.as_str());
                    result.reached.push(ch.id.clone());
                }
                Err(f) => failed.push(format!("{name}：{}", f.message)),
            }
        }
        if failed.is_empty() {
            Ok(format!("已发送到 {}", sent.join("、")))
        } else if !sent.is_empty() {
            Err(format!("已发送到 {}；{}", sent.join("、"), failed.join("；")).into())
        } else {
            Err(failed.join("；").into())
        }
    }

    /// One attempt of a step that is not a notification.
    ///
    /// # Errors
    /// A short reason, possibly containing secrets: callers scrub it.
    pub fn once(&self, step: &Step, ev: &Event) -> Result<String, Failure> {
        let timeout = Duration::from_secs(u64::from(step.timeout.clamp(1, 300)));
        let at = Attempt {
            exec: self,
            ev,
            vars: ev.vars(),
            timeout,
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
            } => Ok(at.gist(gist_id, token, file, &at.render_gist(content, secret))?),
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
                    return Err("还没有公网映射，不能同步端口".into());
                }
                if self.paused.contains(app) {
                    return Err(Failure::new(
                        Class::Auth,
                        format!("连接「{}」已暂停（认证失败），请在「应用」页检查连接", conn.name),
                    ));
                }
                crate::apps::sync(self.http, conn, ev.addr.port(), timeout)
            }
        }
    }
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
}

/// The event as JSON for webhooks.
#[must_use]
pub fn event_json(ev: &Event, ok: bool) -> serde_json::Value {
    json!({
        "rule": ev.rule, "name": ev.name, "event": ev.kind, "proto": ev.proto.as_str(),
        "ip": ev.addr.ip().to_string(), "port": ev.addr.port(), "addr": ev.addr.to_string(),
        "old_addr": ev.old.map(|o| o.to_string()), "target": ev.target.map(|t| t.to_string()),
        "ok": ok, "time": crate::time::rfc3339(ev.time),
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
            let code = serde_json::from_str::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|v| v["code"].as_i64());
            if code == Some(200) {
                Ok("Bark 已接受".into())
            } else {
                Err(format!("Bark HTTP {} code {:?}", reply.status, code))
            }
        }
        ChannelKind::Telegram { api, token, chat_id } => {
            let url = format!("{}/bot{}/sendMessage", api.trim_end_matches('/'), token);
            let payload = json!({"chat_id": chat_id, "text": format!("{title}\n{body}")});
            let reply = http.send(&Req::new("POST", &url, timeout).json(&payload))?;
            let ok = serde_json::from_str::<serde_json::Value>(&reply.body)
                .ok()
                .and_then(|v| v["ok"].as_bool());
            if ok == Some(true) {
                Ok("Telegram 已接受".into())
            } else {
                Err(format!("Telegram HTTP {}", reply.status))
            }
        }
        ChannelKind::Webhook {
            url,
            method,
            headers,
            body: template_body,
        } => {
            let req = Req::new(method, url, timeout).headers(render_headers(headers, &msg.vars));
            let req = if template_body.is_empty() {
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

    fn gist(&self, id: &str, token: &str, file: &str, content: &str) -> Result<String, String> {
        let http = self.exec.http;
        let url = format!("https://api.github.com/gists/{id}");
        let headers = vec![
            ("Authorization".to_owned(), format!("Bearer {token}")),
            ("Accept".to_owned(), "application/vnd.github+json".to_owned()),
            ("X-GitHub-Api-Version".to_owned(), "2022-11-28".to_owned()),
        ];
        let current = |when: &str| -> Result<Option<String>, String> {
            let reply = http.send(
                &Req::new("GET", &url, self.timeout)
                    .headers(headers.clone())
                    .limit(GIST_LIMIT),
            )?;
            if reply.status != 200 {
                return Err(format!("{when}读取 gist HTTP {}", reply.status));
            }
            let v: serde_json::Value =
                serde_json::from_str(&reply.body).map_err(|_| "gist 响应不是 JSON".to_owned())?;
            Ok(v["files"][file]["content"].as_str().map(str::to_owned))
        };
        if current("")?.as_deref() == Some(content) {
            return Ok("内容未变".into());
        }
        let body = json!({"files": {file: {"content": content}}});
        let reply = http.send(
            &Req::new("PATCH", &url, self.timeout)
                .headers(headers.clone())
                .json(&body),
        )?;
        if reply.status != 200 {
            return Err(format!("更新 gist HTTP {}", reply.status));
        }
        if current("回读时")?.as_deref() == Some(content) {
            Ok("已更新并回读一致".into())
        } else {
            Err("回读内容不一致".into())
        }
    }

    fn ssh(&self, host: &str, port: u16, user: &str, command: &str) -> Result<String, String> {
        let paths = self.exec.paths;
        let key = paths.ssh_key();
        if !key.exists() {
            return Err("还没有 SSH 密钥".into());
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
        let out = self.exec.runner.run(&cmd).map_err(|e| format!("dbclient: {e}"))?;
        done(&out)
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
        let out = self.exec.runner.run(&cmd).map_err(|e| format!("sh: {e}"))?;
        done(&out)
    }
}

/// Success reports the last line of stdout; failure the exit and last line.
fn done(out: &ratatoskr_sys::Output) -> Result<String, String> {
    if !out.success() {
        return Err(out.summary());
    }
    let line = out
        .stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("退出码 0");
    Ok(line.to_owned())
}

/// Runs `f` up to `tries` times with backoff between attempts; a failure
/// whose class is final ends early. `stop` aborts a wait. Adds the attempts
/// made to `attempts`.
fn retry(
    tries: u32,
    stop: &dyn Fn() -> bool,
    attempts: &mut u32,
    mut f: impl FnMut() -> Result<String, Failure>,
) -> Result<String, Failure> {
    let mut last = Err(Failure::from("没有执行"));
    for attempt in 0..tries {
        if attempt > 0 {
            let wait = Duration::from_secs(BACKOFF[usize::try_from(attempt - 1).unwrap_or(0).min(BACKOFF.len() - 1)]);
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if stop() {
                    return last.map_err(|f| Failure::new(f.class, format!("{}（已中止）", f.message)));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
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
    result.message = result.message.chars().take(300).collect();
    result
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
        return Err(format!("HTTP {}，响应中没有预期内容", reply.status));
    }
    Ok(format!("HTTP {}", reply.status))
}

#[cfg(test)]
mod tests {
    use super::*;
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
            &|| false,
        );
        assert_eq!(ok.status, "ok");
        assert_eq!(ok.message, "203.0.113.5:40001 39000 qb /");
        let bad = exec.run(
            &action(StepKind::Script {
                script: "echo s3cr3t >&2; exit 4".into(),
            }),
            &event(),
            None,
            &|| false,
        );
        assert_eq!(
            (bad.status.as_str(), bad.message.as_str(), bad.attempts),
            ("failed", "exit 4: ***", 1)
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
        let r = exec.run(&action(kind), &event(), None, &|| false);
        assert_eq!(r.message, "synced");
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
        let r = retry(3, &|| false, &mut attempts, || {
            calls += 1;
            Err(Failure::new(Class::Auth, "401"))
        });
        assert_eq!((r.is_err(), calls, attempts), (true, 1, 1));
        let r = retry(3, &|| true, &mut attempts, || Err("down".into()));
        assert_eq!(r.err().map(|f| f.message), Some("down（已中止）".into()));
        assert_eq!(attempts, 2);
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
        let r = exec.run(&action(kind), &event(), None, &|| false);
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
        assert_eq!(http.send(&Req::new("GET", &url, timeout)).unwrap().body, "");
        let long = http.send(&Req::new("GET", &url, timeout).limit(GIST_LIMIT)).unwrap();
        assert_eq!(long.body.len(), 100 * 1024);
        handle.join().unwrap();
    }
}
