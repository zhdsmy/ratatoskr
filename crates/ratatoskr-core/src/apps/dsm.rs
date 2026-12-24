//! Download Station through DSM WebAPI: the BT `tcp_port`. Every use logs
//! in, works and logs out; the session ID goes only into POST bodies and
//! never into messages.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Check, Class, Failure, Session};
use crate::config::{AppKind, parse_base_url};
use crate::template::encode;
use crate::tlsx::{self, Target, Trust};

const ENTRY: &str = "/webapi/entry.cgi";
const BT: &str = "api=SYNO.DownloadStation2.Settings.BT&version=1";
/// The logout gets its own short time: a step near its end still logs out.
const LOGOUT: Duration = Duration::from_secs(3);

pub(super) struct Dsm {
    to: Target,
    sid: Option<String>,
    /// Login, work and logout share one deadline.
    deadline: Instant,
}

pub(super) fn open(kind: &AppKind, timeout: Duration) -> Result<Dsm, Failure> {
    let AppKind::Downloadstation {
        url,
        username,
        password,
        tls_name,
        fingerprint,
        ..
    } = kind
    else {
        return Err("连接类型不符".into());
    };
    let (https, host, port) = parse_base_url(url).ok_or("DSM 地址无效")?;
    let mut d = Dsm {
        to: Target {
            host,
            port,
            trust: https.then(|| Trust {
                name: tls_name.clone(),
                pin: fingerprint.clone(),
            }),
        },
        sid: None,
        deadline: Instant::now() + timeout,
    };
    let data = d.call(&format!(
        "api=SYNO.API.Auth&version=6&method=login&account={}&passwd={}&session=DownloadStation&format=sid",
        encode(username),
        encode(password)
    ))?;
    let sid = data["sid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("DSM 登录成功，但没有返回登录凭据")?;
    d.sid = Some(sid.to_owned());
    Ok(d)
}

impl Dsm {
    fn call(&self, form: &str) -> Result<Value, Failure> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Failure::new(Class::Offline, "DSM：超出步骤时限").code("timeout"));
        }
        self.call_within(form, left)
    }

    fn call_within(&self, form: &str, timeout: Duration) -> Result<Value, Failure> {
        let r = tlsx::post_form(&self.to, ENTRY, form, timeout).map_err(tls_failure)?;
        if let Some(f) = outer_failure(r.status) {
            return Err(f);
        }
        let v: Value =
            serde_json::from_str(&r.body).map_err(|_| Failure::from("看不懂 DSM 返回的内容，检查地址和端口"))?;
        if v["success"] == Value::Bool(true) {
            Ok(v["data"].clone())
        } else {
            Err(api_error(v["error"]["code"].as_i64().unwrap_or(0)))
        }
    }

    fn with_sid(&self, form: &str) -> String {
        format!("{form}&_sid={}", encode(self.sid.as_deref().unwrap_or_default()))
    }
}

/// The HTTP status around the WebAPI answer: a refusal is an auth
/// failure (no retries, the connection pauses); a server error means DSM
/// is not available now.
fn outer_failure(status: u16) -> Option<Failure> {
    match status {
        200 => None,
        401 | 403 => Some(
            Failure::new(Class::Auth, format!("DSM 拒绝了请求（HTTP {status}）"))
                .code("http_auth")
                .param("status", status),
        ),
        500.. => Some(Failure::new(Class::Offline, format!("DSM：HTTP {status}"))),
        _ => Some(format!("DSM：HTTP {status}").into()),
    }
}

fn tls_failure(e: tlsx::Error) -> Failure {
    match e {
        tlsx::Error::Net(code, m) => Failure::new(Class::Offline, format!("无法连接：{m}")).code(code),
        tlsx::Error::Untrusted(spki) => Failure::new(
            Class::Setup,
            "DSM 证书不受信任：请在「应用」页检查连接，确认公钥指纹或填写证书域名",
        )
        .code("untrusted")
        .param("spki", spki),
        tlsx::Error::PinMismatch(spki) => Failure::new(
            Class::Setup,
            "DSM 公钥与已确认的指纹不一致，已停止写入：请在「应用」页重新检查连接",
        )
        .code("pin_mismatch")
        .param("spki", spki),
        e => Failure::new(Class::Error, format!("DSM：{e}")),
    }
}

/// Synology WebAPI error codes (common and `SYNO.API.Auth`).
fn api_error(code: i64) -> Failure {
    let auth = |m: &str| Failure::new(Class::Auth, m).code("dsm").param("code", code);
    match code {
        400 => Failure::new(Class::Auth, "DSM 账号或密码错误").code("bad_credentials"),
        401 => auth("DSM 账号已停用"),
        402 => auth("DSM 拒绝了这个账号的登录"),
        403 | 404 | 406 => auth("DSM 要求两步验证：专用账号不能开两步验证"),
        407 => Failure::new(Class::Auth, "DSM 已封锁路由器 IP（登录失败次数过多）").code("banned"),
        408..=410 => auth("DSM 账号的密码已过期或必须修改"),
        106 | 107 | 119 => auth("DSM 的登录已失效"),
        105 => Failure::new(Class::Setup, "DSM 账号权限不足：需要管理员").code("not_admin"),
        102..=104 => Failure::new(
            Class::Setup,
            format!("DSM 不支持这个接口（错误 {code}）：Download Station 是否已安装"),
        ),
        _ => Failure::new(Class::Error, format!("DSM 错误 {code}")),
    }
}

impl Session for Dsm {
    fn read(&mut self) -> Result<u16, Failure> {
        let data = self.call(&self.with_sid(&format!("{BT}&method=get")))?;
        data["tcp_port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| Failure::from("BT 设置里没有 tcp_port"))
    }

    fn write(&mut self, port: u16) -> Result<(), Failure> {
        self.call(&self.with_sid(&format!("{BT}&method=set&tcp_port={port}")))
            .map(|_| ())
    }
}

impl Drop for Dsm {
    fn drop(&mut self) {
        if self.sid.is_some() {
            let form = self.with_sid("api=SYNO.API.Auth&version=6&method=logout&session=DownloadStation");
            let _ = self.call_within(&form, LOGOUT);
        }
    }
}

const KEYS: &[&str] = &["reach", "tls", "auth", "permission", "port"];

pub(super) fn check(kind: &AppKind, timeout: Duration, c: &mut Check) {
    match open(kind, timeout) {
        Err(f) => c.fail_at(&f, KEYS),
        Ok(mut d) => {
            c.ok("reach", "ok");
            c.ok("tls", "public");
            c.ok("auth", "login");
            match d.read() {
                Ok(port) => {
                    c.ok("permission", "ok");
                    c.port = Some(port);
                    c.push("port", "ok", "ok").insert("port".into(), port.into());
                }
                Err(f) => c.fail_at(&f, &KEYS[3..]),
            }
        }
    }
    tls_item(kind, c);
}

/// Says how the TLS step passed: plain HTTP, a pin, or a public certificate.
fn tls_item(kind: &AppKind, c: &mut Check) {
    let AppKind::Downloadstation {
        url,
        tls_name,
        fingerprint,
        ..
    } = kind
    else {
        return;
    };
    let Some((https, host, _)) = parse_base_url(url) else {
        return;
    };
    let Some(item) = c.items.iter_mut().find(|i| i.key == "tls" && i.status == "ok") else {
        return;
    };
    if !https {
        item.status = "warn";
        item.code = "plain_http";
    } else if !fingerprint.is_empty() {
        item.code = "pinned";
    } else {
        let name = if tls_name.is_empty() { host } else { tls_name.clone() };
        item.params.insert("name".into(), name.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classes() {
        assert_eq!(api_error(400).class, Class::Auth);
        assert_eq!(api_error(407).code, "banned");
        assert_eq!(api_error(105).code, "not_admin");
        assert_eq!(api_error(105).class, Class::Setup);
        assert_eq!(api_error(119).class, Class::Auth);
        assert_eq!(api_error(999).class, Class::Error);
    }

    #[test]
    fn outer_statuses() {
        assert!(outer_failure(200).is_none());
        for s in [401, 403] {
            let f = outer_failure(s).unwrap();
            assert_eq!((f.class, f.code), (Class::Auth, "http_auth"));
        }
        assert_eq!(outer_failure(502).unwrap().class, Class::Offline);
        assert_eq!(outer_failure(404).unwrap().class, Class::Error);
    }

    #[test]
    fn work_after_the_deadline_is_not_sent() {
        let d = Dsm {
            to: Target {
                host: "192.0.2.1".into(),
                port: 5000,
                trust: None,
            },
            sid: None,
            deadline: Instant::now(),
        };
        let f = d.call("api=x").unwrap_err();
        assert_eq!((f.class, f.code), (Class::Offline, "timeout"));
    }

    #[test]
    fn plain_http_is_a_warning() {
        let kind = AppKind::Downloadstation {
            url: "http://192.168.77.8:5000".into(),
            username: "u".into(),
            password: "p".into(),
            tls_name: String::new(),
            fingerprint: String::new(),
            interval: 1800,
        };
        let mut c = Check::default();
        c.ok("tls", "public");
        tls_item(&kind, &mut c);
        assert_eq!((c.items[0].status, c.items[0].code), ("warn", "plain_http"));
    }
}
