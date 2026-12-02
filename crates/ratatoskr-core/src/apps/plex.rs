//! Plex Media Server: `ManualPortMappingPort` in `/:/prefs`.

use std::time::Duration;

use serde_json::Value;

use super::{Check, Class, Failure, Session, base, offline, status_failure};
use crate::actions::{Http, Req};
use crate::config::AppKind;

pub(super) struct Plex<'a> {
    http: &'a Http,
    base: String,
    token: String,
    timeout: Duration,
}

pub(super) fn open<'a>(http: &'a Http, kind: &AppKind, timeout: Duration) -> Plex<'a> {
    let (url, token) = match kind {
        AppKind::Plex { url, token, .. } => (url.as_str(), token.clone()),
        _ => ("", String::new()),
    };
    Plex {
        http,
        base: base(url).to_owned(),
        token,
        timeout,
    }
}

impl Plex<'_> {
    fn req<'u>(&self, method: &'u str, url: &'u str) -> Req<'u> {
        let mut h = vec![("Accept".to_owned(), "application/json".to_owned())];
        if !self.token.is_empty() {
            h.push(("X-Plex-Token".to_owned(), self.token.clone()));
        }
        Req::new(method, url, self.timeout).headers(h)
    }

    /// The two settings the adapter needs: manual mode and the port.
    fn settings(&self) -> Result<(bool, u16), Failure> {
        let url = format!("{}/:/prefs", self.base);
        let r = self.http.send(&self.req("GET", &url)).map_err(offline)?;
        if r.status != 200 {
            return Err(auth_or(&r));
        }
        let v: Value = serde_json::from_str(&r.body).map_err(|_| Failure::from("设置不是 JSON"))?;
        parse(&v)
    }
}

fn auth_or(r: &crate::actions::Reply) -> Failure {
    if r.status == 401 {
        Failure::new(
            Class::Auth,
            "Plex 拒绝访问（HTTP 401）：路由器 IP 不在「无需授权的网络」里，或令牌无效",
        )
        .code("unauthorized")
        .param("status", 401)
    } else {
        status_failure("Plex", r)
    }
}

fn parse(v: &Value) -> Result<(bool, u16), Failure> {
    let settings = v["MediaContainer"]["Setting"]
        .as_array()
        .ok_or_else(|| Failure::from("设置格式不对"))?;
    let get = |id: &str| settings.iter().find(|s| s["id"] == id).map(|s| &s["value"]);
    let manual = match get("ManualPortMappingMode") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "1" || s == "true",
        Some(Value::Number(n)) => n.as_u64() == Some(1),
        _ => false,
    };
    let port = get("ManualPortMappingPort")
        .and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|s| s.parse().ok())))
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| Failure::from("设置里没有 ManualPortMappingPort"))?;
    Ok((manual, port))
}

fn manual_off() -> Failure {
    Failure::new(Class::Setup, "Plex 没有打开「手动指定公开端口」").code("off")
}

impl Session for Plex<'_> {
    fn read(&mut self) -> Result<u16, Failure> {
        let (manual, port) = self.settings()?;
        if manual { Ok(port) } else { Err(manual_off()) }
    }

    fn write(&mut self, port: u16) -> Result<(), Failure> {
        let url = format!("{}/:/prefs?ManualPortMappingPort={port}", self.base);
        let r = self.http.send(&self.req("PUT", &url)).map_err(offline)?;
        if r.status == 200 { Ok(()) } else { Err(auth_or(&r)) }
    }
}

const KEYS: &[&str] = &["reach", "auth", "manual_port", "port"];

pub(super) fn check(http: &Http, kind: &AppKind, timeout: Duration, c: &mut Check) {
    let p = open(http, kind, timeout);
    let (manual, port) = match p.settings() {
        Ok(s) => s,
        Err(f) => return c.fail_at(&f, KEYS),
    };
    c.ok("reach", "ok");
    c.ok("auth", if p.token.is_empty() { "allowed_network" } else { "token" });
    if manual {
        c.ok("manual_port", "ok");
    } else {
        c.push("manual_port", "fail", "off");
    }
    c.port = Some(port);
    c.push("port", "ok", "ok").insert("port".into(), port.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_typed_and_string_values() {
        let v = json!({"MediaContainer": {"Setting": [
            {"id": "ManualPortMappingMode", "value": true},
            {"id": "ManualPortMappingPort", "value": 40002}
        ]}});
        assert_eq!(parse(&v), Ok((true, 40002)));
        let v = json!({"MediaContainer": {"Setting": [
            {"id": "ManualPortMappingMode", "value": "0"},
            {"id": "ManualPortMappingPort", "value": "32400"}
        ]}});
        assert_eq!(parse(&v), Ok((false, 32400)));
    }
}
