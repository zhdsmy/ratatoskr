//! Plex Media Server: `ManualPortMappingPort` in `/:/prefs`. Access is a
//! token from plex.tv for the linked router (see [`super::plextv`]), a
//! token entered by hand, or the server's `allowedNetworks`.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::plextv::{self, Device};
use super::{Check, Class, Failure, Session, base, left, offline, status_failure};
use crate::actions::{Http, Reply, Req};
use crate::config::AppKind;

pub(super) struct Plex<'a> {
    http: &'a Http,
    base: String,
    token: String,
    /// Linked through plex.tv: `token` comes from there.
    device: Option<Device>,
    /// The token was fetched again after a 401 during this session.
    refreshed: bool,
    /// Every call of one attempt (server ID, plex.tv, reads, the write)
    /// shares one deadline.
    deadline: Instant,
}

pub(super) fn open<'a>(http: &'a Http, kind: &AppKind, timeout: Duration) -> Result<Plex<'a>, Failure> {
    let AppKind::Plex {
        url, token, device_key, ..
    } = kind
    else {
        return Err("连接类型不符".into());
    };
    let mut p = Plex {
        http,
        base: base(url).to_owned(),
        token: token.clone(),
        device: None,
        refreshed: false,
        deadline: Instant::now() + timeout,
    };
    if !device_key.is_empty() {
        let dev = Device::from_key(device_key)?;
        p.token = plextv::access_token(http, &dev, &p.base, p.deadline, false)?;
        p.device = Some(dev);
    }
    Ok(p)
}

impl Plex<'_> {
    fn req<'u>(&self, method: &'u str, url: &'u str) -> Result<Req<'u>, Failure> {
        let mut h = vec![("Accept".to_owned(), "application/json".to_owned())];
        if !self.token.is_empty() {
            h.push(("X-Plex-Token".to_owned(), self.token.clone()));
        }
        Ok(Req::new(method, url, left(self.deadline)?).headers(h))
    }

    /// Sends; a 401 with a plex.tv token fetches a new one and tries once more.
    fn send(&mut self, method: &str, url: &str) -> Result<Reply, Failure> {
        let r = self.http.send(&self.req(method, url)?).map_err(offline)?;
        if r.status != 401 || self.refreshed {
            return Ok(r);
        }
        let Some(dev) = &self.device else {
            return Ok(r);
        };
        self.refreshed = true;
        self.token = plextv::access_token(self.http, dev, &self.base, self.deadline, true)?;
        self.http.send(&self.req(method, url)?).map_err(offline)
    }

    /// The two settings the adapter needs: manual mode and the port.
    fn settings(&mut self) -> Result<(bool, u16), Failure> {
        let url = format!("{}/:/prefs", self.base);
        let r = self.send("GET", &url)?;
        if r.status != 200 {
            return Err(auth_or(&r));
        }
        let v: Value =
            serde_json::from_str(&r.body).map_err(|_| Failure::from("看不懂 Plex 返回的内容，检查地址和端口"))?;
        parse(&v)
    }
}

fn auth_or(r: &crate::actions::Reply) -> Failure {
    if r.status == 401 {
        Failure::new(
            Class::Auth,
            "Plex 拒绝访问（HTTP 401）：路由器 IP 不在「无需授权的 IP 地址和网络」里，或令牌无效",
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
        let r = self.send("PUT", &url)?;
        if r.status == 200 { Ok(()) } else { Err(auth_or(&r)) }
    }
}

const KEYS: &[&str] = &["reach", "auth", "manual_port", "port"];

pub(super) fn check(http: &Http, kind: &AppKind, timeout: Duration, c: &mut Check) {
    let (manual, port, method) = match open(http, kind, timeout).and_then(|mut p| {
        let (manual, port) = p.settings()?;
        let method = match (&p.device, p.token.is_empty()) {
            (Some(_), _) => "plex_tv",
            (None, false) => "token",
            (None, true) => "allowed_network",
        };
        Ok((manual, port, method))
    }) {
        Ok(s) => s,
        Err(f) => return c.fail_at(&f, KEYS),
    };
    c.ok("reach", "ok");
    c.ok("auth", method);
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
