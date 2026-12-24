//! Built-in adapters that set a downstream app's port to the public port:
//! qBittorrent and Plex over their HTTP APIs, Download Station over DSM
//! WebAPI. Each sync reads the port, writes only when it differs, and reads
//! it back. Failures carry a class that decides retries and notifications.
//!
//! A check is read-only and reports one item per step as codes the page
//! translates.

mod dsm;
mod plex;
pub mod plextv;
mod qbit;

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::actions::{Http, Reply};
use crate::config::{App, AppKind};

/// How a failure is handled (PLAN §4.6 「错误分类」).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Class {
    #[default]
    Error,
    /// Unreachable: retried quietly; notified only if it persists.
    Offline,
    /// Credentials or access: no retry, notify now, pause the connection.
    Auth,
    /// Written but read back different.
    Mismatch,
    /// A required setting in the app is off.
    Setup,
}

impl Class {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "",
            Self::Offline => "offline",
            Self::Auth => "auth",
            Self::Mismatch => "mismatch",
            Self::Setup => "setup",
        }
    }

    /// Retrying cannot help, and may lock the account.
    #[must_use]
    pub const fn final_now(self) -> bool {
        matches!(self, Self::Auth | Self::Mismatch | Self::Setup)
    }
}

/// A failed attempt: a short Chinese message and its class, plus the code
/// and parameter a check reports for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub class: Class,
    pub message: String,
    pub code: &'static str,
    pub param: Option<(&'static str, Value)>,
}

impl Failure {
    #[must_use]
    pub fn new(class: Class, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
            code: "",
            param: None,
        }
    }

    #[must_use]
    pub fn code(mut self, code: &'static str) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn param(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        self.param = Some((name, value.into()));
        self
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::new(Class::Error, message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::new(Class::Error, message)
    }
}

/// One step of a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub key: &'static str,
    /// `ok`, `warn`, `fail`, `skip`.
    pub status: &'static str,
    pub code: &'static str,
    pub params: Map<String, Value>,
}

/// The result of a read-only check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Check {
    pub items: Vec<Item>,
    /// The port the app's API reported; `None` when it was not read.
    pub port: Option<u16>,
    pub resumed: bool,
}

impl Check {
    fn push(&mut self, key: &'static str, status: &'static str, code: &'static str) -> &mut Map<String, Value> {
        self.items.push(Item {
            key,
            status,
            code,
            params: Map::new(),
        });
        let last = self.items.len() - 1;
        &mut self.items[last].params
    }

    fn ok(&mut self, key: &'static str, code: &'static str) {
        self.push(key, "ok", code);
    }

    fn skip(&mut self, keys: &[&'static str]) {
        for k in keys {
            self.push(k, "skip", "skipped");
        }
    }

    /// Did authentication pass (so a paused connection may resume)? Not
    /// when a later call failed: authentication, the connection or its
    /// certificate may then be wrong after all.
    #[must_use]
    pub fn auth_ok(&self) -> bool {
        let auth = || self.items.iter().filter(|i| i.key == "auth");
        let before = ["reach", "tls", "auth"];
        auth().any(|i| i.status == "ok") && !self.items.iter().any(|i| before.contains(&i.key) && i.status == "fail")
    }

    /// Records a failure as the item it belongs to; an item already
    /// recorded for that key turns into the failure.
    fn fail(&mut self, key: &'static str, f: &Failure) {
        let code = match (f.code, key) {
            ("", "reach") => reach_code(&f.message),
            ("", _) => "error",
            (code, _) => code,
        };
        let params = match self.items.iter().position(|i| i.key == key) {
            Some(i) => {
                let item = &mut self.items[i];
                item.status = "fail";
                item.code = code;
                item.params.clear();
                &mut item.params
            }
            None => self.push(key, "fail", code),
        };
        params.insert("message".into(), Value::from(f.message.clone()));
        if let Some((name, value)) = &f.param {
            params.insert((*name).into(), value.clone());
        }
    }

    /// Records a failure where it belongs: unreachable, TLS, auth or
    /// permission; the remaining `keys` are skipped. A failure of a step
    /// that already passed (the connection, the certificate or auth after
    /// login) turns that item; any other failure outside `keys` lands on
    /// the first of them.
    fn fail_at(&mut self, f: &Failure, keys: &[&'static str]) {
        // A failure that names its item may turn one recorded earlier (a
        // login that passed, then a TLS or auth failure after it); any
        // other stays within `keys`.
        let named = match (f.class, f.code) {
            (_, "untrusted" | "pin_mismatch") => Some("tls"),
            (_, "plextv_offline") => Some("auth"),
            (Class::Offline, _) => Some("reach"),
            (Class::Auth, _) => Some("auth"),
            (_, "not_admin" | "forbidden") => Some("permission"),
            _ => None,
        };
        let key = named
            .filter(|k| keys.contains(k) || self.items.iter().any(|i| i.key == *k))
            .or_else(|| keys.first().copied())
            .unwrap_or("reach");
        let pos = keys.iter().position(|k| *k == key);
        for k in &keys[..pos.unwrap_or(0)] {
            if !self.items.iter().any(|i| i.key == *k) {
                self.ok(k, if *k == "tls" { "public" } else { "ok" });
            }
        }
        self.fail(key, f);
        self.skip(&keys[pos.map_or(0, |p| p + 1)..]);
    }
}

/// A session with an app; dropping it logs out.
trait Session {
    fn read(&mut self) -> Result<u16, Failure>;
    fn write(&mut self, port: u16) -> Result<(), Failure>;
}

/// Sets the app's port to `port`: read, write if different, read back,
/// every call within `timeout` in all. `still` is asked between the read
/// and the write: a run that went stale writes nothing.
///
/// # Errors
/// A classified failure; the message never holds credentials or session IDs.
pub fn sync(
    http: &Http,
    app: &App,
    port: u16,
    timeout: Duration,
    still: &dyn Fn() -> Result<(), Failure>,
) -> Result<String, Failure> {
    let mut s = open(http, &app.kind, timeout)?;
    let before = s.read()?;
    if before == port {
        return Ok(format!("端口已是 {port}"));
    }
    still()?;
    s.write(port)?;
    let after = s.read()?;
    if after == port {
        Ok(format!("端口已从 {before} 改成 {port}"))
    } else {
        Err(Failure::new(
            Class::Mismatch,
            format!("已把端口改成 {port}，但读回来是 {after}"),
        ))
    }
}

/// Reads the app's current port.
///
/// # Errors
/// As [`sync`].
pub fn read(http: &Http, app: &App, timeout: Duration) -> Result<u16, Failure> {
    open(http, &app.kind, timeout)?.read()
}

/// Read-only check of reachability, TLS, auth, permission and settings.
#[must_use]
pub fn check(http: &Http, app: &App, timeout: Duration) -> Check {
    let mut c = Check::default();
    match &app.kind {
        AppKind::Qbittorrent { .. } => qbit::check(http, &app.kind, timeout, &mut c),
        AppKind::Plex { .. } => plex::check(http, &app.kind, timeout, &mut c),
        AppKind::Downloadstation { .. } => dsm::check(&app.kind, timeout, &mut c),
    }
    c
}

fn open<'a>(http: &'a Http, kind: &'a AppKind, timeout: Duration) -> Result<Box<dyn Session + 'a>, Failure> {
    match kind {
        AppKind::Qbittorrent { .. } => Ok(Box::new(qbit::open(http, kind, timeout)?)),
        AppKind::Plex { .. } => Ok(Box::new(plex::open(http, kind, timeout)?)),
        AppKind::Downloadstation { .. } => Ok(Box::new(dsm::open(kind, timeout)?)),
    }
}

/// A transport error from [`Http::send`]: the app is unreachable.
fn offline(e: String) -> Failure {
    Failure::new(Class::Offline, format!("无法连接：{e}"))
}

/// The time left until `deadline`, for the next call of one attempt.
///
/// # Errors
/// None is left.
fn left(deadline: Instant) -> Result<Duration, Failure> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(Failure::new(Class::Offline, "超出步骤时限").code("timeout"))
    } else {
        Ok(left)
    }
}

/// Classifies an HTTP status that is not success.
fn status_failure(what: &str, r: &Reply) -> Failure {
    match r.status {
        401 | 403 => Failure::new(Class::Auth, format!("{what}被拒绝（HTTP {}）", r.status)),
        500.. => Failure::new(Class::Offline, format!("{what}：HTTP {}", r.status)),
        s => Failure::new(Class::Error, format!("{what}：HTTP {s}")),
    }
}

fn reach_code(message: &str) -> &'static str {
    let m = message.to_ascii_lowercase();
    if m.contains("refused") {
        "refused"
    } else if m.contains("timed out") || m.contains("timeout") {
        "timeout"
    } else if m.contains("dns") || m.contains("resolve") || m.contains("lookup") || m.contains("解析") {
        "dns"
    } else {
        "error"
    }
}

/// Is `stored` a usable plex.tv device key?
#[must_use]
pub fn valid_device_key(stored: &str) -> bool {
    stored.len() <= 256 && plextv::Device::from_key(stored).is_ok()
}

/// The base URL without a trailing slash.
fn base(url: &str) -> &str {
    url.trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::App;

    type Handler = Box<dyn FnMut(&str, &str) -> (u16, &'static str, String) + Send>;

    /// A local HTTP server for `n` requests. The handler maps the request
    /// line and body to a status, extra header lines and a body. Returns the
    /// base URL and, on join, each request's head and body.
    fn serve(n: usize, mut reply: Handler) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..n {
                let (s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s);
                let mut head = String::new();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let first = head.lines().next().unwrap_or_default().to_owned();
                let (status, extra, text) = reply(&first, &body);
                write!(
                    r.get_mut(),
                    "HTTP/1.1 {status} X\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
                seen.push(format!("{head}\n{body}"));
            }
            seen
        });
        (url, h)
    }

    fn app(json: serde_json::Value) -> App {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn qbittorrent_logs_in_writes_reads_back_and_logs_out() {
        let mut port = 1000;
        let (url, h) = serve(
            5,
            Box::new(move |line, body| match line.split(' ').nth(1).unwrap_or_default() {
                "/api/v2/auth/login" => {
                    assert_eq!(body, "username=admin&password=p%26ss");
                    (200, "Set-Cookie: SID=abc; HttpOnly; path=/\r\n", "Ok.".into())
                }
                "/api/v2/app/preferences" => (200, "", format!("{{\"listen_port\":{port}}}")),
                "/api/v2/app/setPreferences" => {
                    assert_eq!(body, "json=%7B%22listen_port%22%3A40001%7D");
                    port = 40001;
                    (200, "", String::new())
                }
                _ => (200, "", String::new()),
            }),
        );
        let a = app(serde_json::json!({
            "id": "qb", "type": "qbittorrent", "url": format!("{url}/"),
            "username": "admin", "password": "p&ss"
        }));
        let got = sync(&Http::new(), &a, 40001, Duration::from_secs(5), &|| Ok(()));
        let seen = h.join().unwrap();
        assert_eq!(got, Ok("端口已从 1000 改成 40001".into()));
        assert!(seen[4].starts_with("POST /api/v2/auth/logout"), "{}", seen[4]);
        for req in &seen[1..] {
            assert!(req.to_ascii_lowercase().contains("cookie: sid=abc"), "{req}");
        }
        assert!(
            seen.iter()
                .all(|r| !r.contains("p&ss") && !r.contains("p%26ss") || r.contains("/login"))
        );
    }

    #[test]
    fn qbittorrent_api_key_is_a_bearer_token_without_login() {
        let mut port = 1000;
        let (url, h) = serve(
            3,
            Box::new(move |line, body| match line.split(' ').nth(1).unwrap_or_default() {
                "/api/v2/app/preferences" => (200, "", format!("{{\"listen_port\":{port}}}")),
                "/api/v2/app/setPreferences" => {
                    assert_eq!(body, "json=%7B%22listen_port%22%3A40001%7D");
                    port = 40001;
                    (200, "", String::new())
                }
                other => panic!("unexpected {other}"),
            }),
        );
        let a = app(serde_json::json!({
            "id": "qb", "type": "qbittorrent", "url": url,
            "api_key": "qbt_abcdefghijklmnopqrstuvwxyz12", "username": "admin", "password": "unused"
        }));
        let got = sync(&Http::new(), &a, 40001, Duration::from_secs(5), &|| Ok(()));
        let seen = h.join().unwrap();
        assert_eq!(got, Ok("端口已从 1000 改成 40001".into()));
        for req in &seen {
            let lower = req.to_ascii_lowercase();
            assert!(
                lower.contains("authorization: bearer qbt_abcdefghijklmnopqrstuvwxyz12"),
                "{req}"
            );
            assert!(!lower.contains("cookie:") && !req.contains("unused"), "{req}");
        }
    }

    #[test]
    fn a_failure_after_login_turns_the_item_it_belongs_to() {
        let logged_in = || {
            let mut c = Check::default();
            c.ok("reach", "ok");
            c.ok("tls", "public");
            c.ok("auth", "login");
            c
        };
        for (f, key) in [
            (Failure::from("证书不同").code("pin_mismatch"), "tls"),
            (Failure::from("不受信任").code("untrusted"), "tls"),
            (Failure::new(Class::Offline, "连接中断"), "reach"),
        ] {
            let mut c = logged_in();
            c.fail_at(&f, &["permission", "port"]);
            let failed: Vec<&str> = c.items.iter().filter(|i| i.status == "fail").map(|i| i.key).collect();
            assert_eq!(failed, [key], "{f:?}");
            assert!(!c.auth_ok(), "{f:?}: no resume");
            assert!(
                c.items
                    .iter()
                    .filter(|i| i.key == "permission")
                    .all(|i| i.status == "skip")
            );
        }
    }

    #[test]
    fn a_sync_that_goes_stale_writes_nothing() {
        let (url, h) = serve(
            1,
            Box::new(|line, _| match line.split(' ').nth(1).unwrap_or_default() {
                "/api/v2/app/preferences" => (200, "", "{\"listen_port\":1000}".into()),
                other => panic!("unexpected {other}"),
            }),
        );
        let a = app(serde_json::json!({"id": "qb", "type": "qbittorrent", "url": url}));
        let stale = || Err(crate::actions::stale_failure());
        let got = sync(&Http::new(), &a, 40001, Duration::from_secs(5), &stale);
        assert_eq!(got.unwrap_err().code, "stale");
        assert_eq!(h.join().unwrap().len(), 1, "only the read");
    }

    #[test]
    fn one_deadline_covers_every_call_of_a_sync() {
        // Each reply takes 400 ms; a 1 s attempt cannot do read, write and
        // read back (1.2 s), though each call alone would fit.
        let mut port = 1000;
        let (url, h) = serve(
            2,
            Box::new(move |line, _| {
                std::thread::sleep(Duration::from_millis(400));
                match line.split(' ').nth(1).unwrap_or_default() {
                    "/api/v2/app/preferences" => (200, "", format!("{{\"listen_port\":{port}}}")),
                    _ => {
                        port = 40001;
                        (200, "", String::new())
                    }
                }
            }),
        );
        let a = app(serde_json::json!({"id": "qb", "type": "qbittorrent", "url": url}));
        let start = Instant::now();
        let got = sync(&Http::new(), &a, 40001, Duration::from_secs(1), &|| Ok(()));
        assert!(got.is_err(), "{got:?}");
        assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
        drop(h);
    }

    #[test]
    fn an_auth_failure_after_login_is_not_a_passed_auth() {
        // DSM: the login passed, then the session was refused.
        let mut c = Check::default();
        c.ok("reach", "ok");
        c.ok("tls", "public");
        c.ok("auth", "login");
        assert!(c.auth_ok());
        c.fail_at(&Failure::new(Class::Auth, "DSM 会话无效"), &["permission", "port"]);
        assert!(!c.auth_ok());
        let got: Vec<(&str, &str)> = c.items.iter().map(|i| (i.key, i.status)).collect();
        assert_eq!(
            got,
            [
                ("reach", "ok"),
                ("tls", "ok"),
                ("auth", "fail"),
                ("permission", "skip"),
                ("port", "skip")
            ]
        );
        // Any other failure stays within the keys it was given.
        let mut c = Check::default();
        c.ok("reach", "ok");
        c.ok("auth", "login");
        c.fail_at(&Failure::from("HTTP 400"), &["permission", "port"]);
        let got: Vec<(&str, &str)> = c.items.iter().map(|i| (i.key, i.status)).collect();
        assert_eq!(
            got,
            [
                ("reach", "ok"),
                ("auth", "ok"),
                ("permission", "fail"),
                ("port", "skip")
            ]
        );
        assert!(c.auth_ok());
    }

    #[test]
    fn qbittorrent_rejected_api_key_is_an_auth_failure() {
        let (url, h) = serve(1, Box::new(|_, _| (403, "", "Forbidden".into())));
        let a = app(serde_json::json!({
            "id": "qb", "type": "qbittorrent", "url": url, "api_key": "qbt_wrong"
        }));
        let c = check(&Http::new(), &a, Duration::from_secs(5));
        h.join().unwrap();
        let got: Vec<(&str, &str, &str)> = c.items.iter().map(|i| (i.key, i.status, i.code)).collect();
        assert_eq!(got[..2], [("reach", "ok", "ok"), ("auth", "fail", "bad_key")]);
        assert_eq!(c.items[1].params["status"], 403);
        assert!(!c.auth_ok());
    }

    #[test]
    fn qbittorrent_bad_password_is_an_auth_failure() {
        let (url, h) = serve(1, Box::new(|_, _| (200, "", "Fails.".into())));
        let a = app(serde_json::json!({
            "id": "qb", "type": "qbittorrent", "url": url, "username": "admin", "password": "x"
        }));
        let c = check(&Http::new(), &a, Duration::from_secs(5));
        h.join().unwrap();
        let got: Vec<(&str, &str, &str)> = c.items.iter().map(|i| (i.key, i.status, i.code)).collect();
        assert_eq!(got[..2], [("reach", "ok", "ok"), ("auth", "fail", "bad_credentials")]);
        assert!(!c.auth_ok());
    }

    #[test]
    fn plex_reads_back_and_reports_manual_mode_off() {
        let mut port = 32400;
        let mut manual = true;
        let (url, h) = serve(
            5,
            Box::new(move |line, _| {
                if line.starts_with("PUT /:/prefs?ManualPortMappingPort=41002 ") {
                    port = 41002;
                    manual = false;
                    return (200, "", String::new());
                }
                let body = serde_json::json!({"MediaContainer": {"Setting": [
                    {"id": "ManualPortMappingMode", "value": manual},
                    {"id": "ManualPortMappingPort", "value": port}
                ]}});
                (200, "", body.to_string())
            }),
        );
        let a = app(serde_json::json!({"id": "plex", "type": "plex", "url": url, "token": "tok"}));
        let http = Http::new();
        assert_eq!(read(&http, &a, Duration::from_secs(5)), Ok(32400));
        // Written, then the read-back finds manual mode off.
        let err = sync(&http, &a, 41002, Duration::from_secs(5), &|| Ok(())).unwrap_err();
        assert_eq!((err.class, err.code), (Class::Setup, "off"));
        let c = check(&http, &a, Duration::from_secs(5));
        let seen = h.join().unwrap();
        assert!(
            seen.iter()
                .all(|r| r.to_ascii_lowercase().contains("x-plex-token: tok"))
        );
        let got: Vec<(&str, &str)> = c.items.iter().map(|i| (i.key, i.status)).collect();
        assert_eq!(
            got,
            [("reach", "ok"), ("auth", "ok"), ("manual_port", "fail"), ("port", "ok")]
        );
        assert_eq!(c.port, Some(41002));
    }

    #[test]
    fn classes_and_codes() {
        assert!(Class::Auth.final_now());
        assert!(!Class::Offline.final_now());
        assert_eq!(reach_code("Connection refused (os error 111)"), "refused");
        assert_eq!(reach_code("timed out"), "timeout");
        assert_eq!(reach_code("解析 nas：没有地址"), "dns");
        let r = Reply {
            status: 503,
            body: String::new(),
            cookies: vec![],
        };
        let mut c = Check::default();
        c.fail_at(
            &Failure::new(Class::Auth, "x").code("bad_credentials"),
            &["reach", "auth", "port"],
        );
        let got: Vec<(&str, &str, &str)> = c.items.iter().map(|i| (i.key, i.status, i.code)).collect();
        assert_eq!(
            got,
            [
                ("reach", "ok", "ok"),
                ("auth", "fail", "bad_credentials"),
                ("port", "skip", "skipped")
            ]
        );
        assert_eq!(status_failure("读取", &r).class, Class::Offline);
    }
}
