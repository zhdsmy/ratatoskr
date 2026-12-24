//! qBittorrent WebUI API v2: `listen_port` in the preferences. Auth is an
//! API key (5.2 and later), a login, or the WebUI's IP whitelist.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Check, Class, Failure, Session, base, left, offline, status_failure};
use crate::actions::{Http, Req};
use crate::config::AppKind;
use crate::template::encode;

pub(super) struct Qbit<'a> {
    http: &'a Http,
    base: String,
    /// `Authorization: Bearer <key>`: no login, no session cookie.
    key: Option<String>,
    cookie: Option<String>,
    /// Login, reads, the write and logout share one deadline.
    deadline: Instant,
}

pub(super) fn open<'a>(http: &'a Http, kind: &AppKind, timeout: Duration) -> Result<Qbit<'a>, Failure> {
    let AppKind::Qbittorrent {
        url,
        api_key,
        username,
        password,
        ..
    } = kind
    else {
        return Err("连接类型不符".into());
    };
    let mut q = Qbit {
        http,
        base: base(url).to_owned(),
        key: (!api_key.is_empty()).then(|| api_key.clone()),
        cookie: None,
        deadline: Instant::now() + timeout,
    };
    if q.key.is_none() && !username.is_empty() {
        q.login(username, password)?;
    }
    Ok(q)
}

impl Qbit<'_> {
    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![
            ("Referer".to_owned(), format!("{}/", self.base)),
            ("Origin".to_owned(), self.base.clone()),
        ];
        if let Some(k) = &self.key {
            h.push(("Authorization".to_owned(), format!("Bearer {k}")));
        }
        if let Some(c) = &self.cookie {
            h.push(("Cookie".to_owned(), c.clone()));
        }
        h
    }

    fn post(&self, path: &str, form: String) -> Result<crate::actions::Reply, Failure> {
        let url = format!("{}{path}", self.base);
        let mut headers = self.headers();
        headers.push((
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
        ));
        let mut req = Req::new("POST", &url, left(self.deadline)?).headers(headers);
        req.body = Some(form);
        self.http.send(&req).map_err(offline)
    }

    fn login(&mut self, user: &str, pass: &str) -> Result<(), Failure> {
        let r = self.post(
            "/api/v2/auth/login",
            format!("username={}&password={}", encode(user), encode(pass)),
        )?;
        match r.status {
            200 if r.body.trim() == "Ok." => {
                if r.cookies.is_empty() {
                    return Err("登录成功，但没有返回登录 Cookie".into());
                }
                self.cookie = Some(r.cookies.join("; "));
                Ok(())
            }
            200 | 401 => Err(Failure::new(Class::Auth, "qBittorrent 账号或密码错误").code("bad_credentials")),
            403 => Err(Failure::new(Class::Auth, "qBittorrent 已封锁路由器 IP（登录失败次数过多）").code("banned")),
            _ => Err(status_failure("登录", &r)),
        }
    }

    pub(super) fn prefs(&self) -> Result<Value, Failure> {
        let url = format!("{}/api/v2/app/preferences", self.base);
        let r = self
            .http
            .send(&Req::new("GET", &url, left(self.deadline)?).headers(self.headers()))
            .map_err(offline)?;
        match r.status {
            200 => serde_json::from_str(&r.body)
                .map_err(|_| Failure::from("看不懂 qBittorrent 返回的内容，检查地址和端口")),
            // 5.2 and 5.3 answer a wrong key with 403, later versions with 401.
            401 | 403 if self.key.is_some() => Err(Failure::new(
                Class::Auth,
                format!(
                    "qBittorrent 拒绝了 API 密钥（HTTP {}）：密钥不对、已重新生成，或 qBittorrent 低于 5.2",
                    r.status
                ),
            )
            .code("bad_key")
            .param("status", r.status)),
            403 => Err(Failure::new(
                Class::Auth,
                if self.cookie.is_some() {
                    "qBittorrent 的登录已失效（HTTP 403）"
                } else {
                    "qBittorrent 要求登录：路由器 IP 不在免登录的白名单里（HTTP 403）"
                },
            )
            .code("unauthorized")
            .param("status", 403)),
            _ => Err(status_failure("读取设置", &r)),
        }
    }
}

fn port_of(prefs: &Value) -> Result<u16, Failure> {
    prefs["listen_port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| Failure::from("设置里没有 listen_port"))
}

impl Session for Qbit<'_> {
    fn read(&mut self) -> Result<u16, Failure> {
        port_of(&self.prefs()?)
    }

    fn write(&mut self, port: u16) -> Result<(), Failure> {
        let body = json!({"listen_port": port}).to_string();
        let r = self.post("/api/v2/app/setPreferences", format!("json={}", encode(&body)))?;
        if r.status == 200 {
            Ok(())
        } else {
            Err(status_failure("写入端口", &r))
        }
    }
}

impl Drop for Qbit<'_> {
    fn drop(&mut self) {
        if self.cookie.is_some() {
            let _ = self.post("/api/v2/auth/logout", String::new());
        }
    }
}

const KEYS: &[&str] = &["reach", "auth", "port", "random_port", "upnp"];

pub(super) fn check(http: &Http, kind: &AppKind, timeout: Duration, c: &mut Check) {
    let AppKind::Qbittorrent { api_key, username, .. } = kind else {
        return;
    };
    let prefs = open(http, kind, timeout).and_then(|q| q.prefs());
    let prefs = match prefs {
        Ok(p) => p,
        Err(f) => return c.fail_at(&f, KEYS),
    };
    c.ok("reach", "ok");
    c.ok(
        "auth",
        match (api_key.is_empty(), username.is_empty()) {
            (false, _) => "api_key",
            (true, false) => "login",
            (true, true) => "whitelist",
        },
    );
    match port_of(&prefs) {
        Ok(port) => {
            c.port = Some(port);
            c.push("port", "ok", "ok").insert("port".into(), port.into());
        }
        Err(f) => c.fail("port", &f),
    }
    flags(&prefs, c);
}

/// Random port and UPnP fight the synced port. A version that does not
/// report them gets a warning: they may be on.
fn flags(prefs: &Value, c: &mut Check) {
    for key in ["random_port", "upnp"] {
        match prefs[key].as_bool() {
            Some(true) => {
                c.push(key, "warn", "on");
            }
            Some(false) => c.ok(key, "ok"),
            None => {
                c.push(key, "warn", "unknown");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_flags_are_unknown() {
        let mut c = Check::default();
        flags(&json!({"random_port": false, "upnp": "yes"}), &mut c);
        let got: Vec<(&str, &str, &str)> = c.items.iter().map(|i| (i.key, i.status, i.code)).collect();
        assert_eq!(got, [("random_port", "ok", "ok"), ("upnp", "warn", "unknown")]);
        let mut c = Check::default();
        flags(&json!({}), &mut c);
        assert!(c.items.iter().all(|i| i.code == "unknown"));
    }

    #[test]
    fn reads_listen_port() {
        assert_eq!(port_of(&json!({"listen_port": 40001})), Ok(40001));
        assert!(port_of(&json!({"listen_port": 70000})).is_err());
    }
}
