//! plex.tv sign-in for the router as its own device, by the JWT flow in
//! Plex's API documentation ("Authenticating with Plex"):
//!
//! 1. The router makes an Ed25519 key and a 4-character PIN that carries
//!    the public key; the user enters the PIN at plex.tv/link.
//! 2. To get a token, the router signs a nonce and receives a JWT valid for
//!    7 days.
//! 3. The local server does not take that JWT: plex.tv `resources` gives the
//!    server's own access token for this device, which the server takes.
//!
//! Deleting the device under the account's authorized devices revokes both
//! tokens. Tokens are kept in memory only; the key is the stored secret.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

use super::{Class, Failure};
use crate::actions::{Http, Reply, Req};

const API: &str = "https://clients.plex.tv/api/v2";

/// The router's plex.tv device.
pub struct Device {
    pair: Ed25519KeyPair,
    /// RFC 7638 thumbprint of the public key.
    kid: String,
}

impl Device {
    /// A new device key, and its PKCS#8 document in base64 for the config.
    ///
    /// # Errors
    /// The system random source failed.
    pub fn generate() -> Result<(String, Self), String> {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "生成设备密钥失败")?;
        let stored = STANDARD.encode(doc.as_ref());
        Self::from_key(&stored).map(|d| (stored, d))
    }

    /// The device from a stored key.
    ///
    /// # Errors
    /// Not base64, or not an Ed25519 PKCS#8 key.
    pub fn from_key(stored: &str) -> Result<Self, String> {
        let der = STANDARD.decode(stored).map_err(|_| "设备密钥不是 base64")?;
        let pair = Ed25519KeyPair::from_pkcs8(&der).map_err(|_| "设备密钥无效")?;
        let x = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
        let jwk = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x}"}}"#);
        let kid = URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, jwk.as_bytes()));
        Ok(Self { pair, kid })
    }

    /// Stable for the key, so plex.tv lists one device per key.
    #[must_use]
    pub fn client_id(&self) -> String {
        let hash = ring::digest::digest(&ring::digest::SHA256, self.pair.public_key().as_ref());
        let hex: String = hash.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
        format!("ratatoskr-{hex}")
    }

    fn jwk(&self) -> Value {
        json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "x": URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref()),
            "kid": self.kid,
            "alg": "EdDSA",
        })
    }

    /// A device JWT for plex.tv, valid for five minutes.
    fn jwt(&self, nonce: Option<&str>) -> String {
        let now = crate::time::now();
        let mut claims = json!({"aud": "plex.tv", "iss": self.client_id(), "iat": now, "exp": now + 300});
        if let Some(n) = nonce {
            claims["nonce"] = json!(n);
            claims["scope"] = json!("username");
        }
        let head = json!({"kid": self.kid, "alg": "EdDSA", "typ": "JWT"});
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(head.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let sig = URL_SAFE_NO_PAD.encode(self.pair.sign(input.as_bytes()).as_ref());
        format!("{input}.{sig}")
    }

    fn headers(&self) -> Vec<(String, String)> {
        vec![
            ("X-Plex-Client-Identifier".into(), self.client_id()),
            ("X-Plex-Product".into(), "Ratatoskr".into()),
            ("X-Plex-Version".into(), crate::VERSION.into()),
            ("X-Plex-Platform".into(), "Linux".into()),
            ("X-Plex-Device-Name".into(), "Ratatoskr".into()),
            ("Accept".into(), "application/json".into()),
        ]
    }

    fn send(&self, http: &Http, mut req: Req<'_>, token: Option<&str>) -> Result<Reply, Failure> {
        req.headers.extend(self.headers());
        if let Some(t) = token {
            req.headers.push(("X-Plex-Token".into(), t.into()));
        }
        let r = http
            .send(&req)
            .map_err(|e| Failure::new(Class::Offline, format!("无法连接 plex.tv：{e}")).code("plextv_offline"))?;
        match r.status {
            200..=299 => Ok(r),
            401 | 403 | 422 => Err(unlinked()),
            404 => Err(Failure::from("plex.tv：HTTP 404").code("not_found")),
            429 => Err(Failure::new(Class::Offline, "plex.tv 限制了请求频率，稍后会重试").code("plextv_offline")),
            500.. => Err(Failure::new(Class::Offline, format!("plex.tv：HTTP {}", r.status)).code("plextv_offline")),
            s => Err(Failure::from(format!("plex.tv：HTTP {s}"))),
        }
    }
}

/// A PIN waiting for the user at plex.tv/link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub id: u64,
    pub code: String,
    pub expires_in: u64,
}

/// Asks plex.tv for a PIN that registers the device's key once entered.
///
/// # Errors
/// plex.tv unreachable or refusing.
pub fn create_pin(http: &Http, dev: &Device, timeout: Duration) -> Result<Pin, Failure> {
    let url = format!("{API}/pins");
    let req = Req::new("POST", &url, timeout).json(&json!({"jwk": dev.jwk(), "strong": false}));
    let v = body(&dev.send(http, req, None)?)?;
    match (v["id"].as_u64(), v["code"].as_str()) {
        (Some(id), Some(code)) => Ok(Pin {
            id,
            code: code.to_owned(),
            expires_in: v["expiresIn"].as_u64().unwrap_or(900),
        }),
        _ => Err("plex.tv 没有返回 PIN".into()),
    }
}

/// Has the user entered the PIN? The token it returns is not kept.
///
/// # Errors
/// plex.tv unreachable, or the PIN is gone (expired).
pub fn pin_linked(http: &Http, dev: &Device, pin: u64, timeout: Duration) -> Result<bool, Failure> {
    let url = format!("{API}/pins/{pin}?deviceJWT={}", dev.jwt(None));
    let v = body(&dev.send(http, Req::new("GET", &url, timeout), None)?)?;
    Ok(v["authToken"].as_str().is_some_and(|t| !t.is_empty()))
}

/// A fresh plex.tv JWT for the device. plex.tv allows ten nonces per five
/// minutes, so callers cache the result.
fn refresh(http: &Http, dev: &Device, deadline: Instant) -> Result<(String, u64), Failure> {
    let url = format!("{API}/auth/nonce");
    let v = body(&dev.send(http, Req::new("GET", &url, super::left(deadline)?), None)?)?;
    let nonce = v["nonce"].as_str().ok_or("plex.tv 没有返回 nonce")?;
    let url = format!("{API}/auth/token");
    let req = Req::new("POST", &url, super::left(deadline)?).json(&json!({"jwt": dev.jwt(Some(nonce))}));
    let v = body(&dev.send(http, req, None)?)?;
    let jwt = v["auth_token"].as_str().ok_or("plex.tv 没有返回令牌")?;
    Ok((
        jwt.to_owned(),
        expiry(jwt).unwrap_or_else(|| crate::time::now() + 86_400),
    ))
}

fn unlinked() -> Failure {
    Failure::new(
        Class::Auth,
        "plex.tv 拒绝了这台路由器：还没完成关联、已在 Plex「已授权设备」里删除，或路由器时间不对",
    )
    .code("unlinked")
}

/// `exp` of a JWT, unverified: only to know when to refresh.
fn expiry(jwt: &str) -> Option<u64> {
    let claims = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?;
    serde_json::from_slice::<Value>(&claims).ok()?["exp"].as_u64()
}

/// The server's access token for this device from plex.tv `resources`.
fn server_token(http: &Http, dev: &Device, jwt: &str, machine: &str, deadline: Instant) -> Result<String, Failure> {
    let url = format!("{API}/resources?includeHttps=1");
    let r = dev.send(http, Req::new("GET", &url, super::left(deadline)?), Some(jwt))?;
    let list: Vec<Value> =
        serde_json::from_str(&r.body).map_err(|_| Failure::from("看不懂 plex.tv 返回的服务器列表"))?;
    pick_server(&list, machine)
}

/// The access token of server `machine` in a `resources` list.
fn pick_server(list: &[Value], machine: &str) -> Result<String, Failure> {
    let server = list.iter().find(|s| s["clientIdentifier"] == machine).ok_or_else(|| {
        Failure::new(
            Class::Auth,
            "关联的 Plex 账号看不到这台服务器：请用服务器所有者的账号关联",
        )
        .code("no_server")
    })?;
    if server["owned"] != Value::Bool(true) {
        return Err(
            Failure::new(Class::Auth, "关联的 Plex 账号不是这台服务器的所有者，不能改它的设置").code("not_owner"),
        );
    }
    server["accessToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Failure::from("plex.tv 没有返回服务器令牌"))
}

/// The local server's ID from its unauthenticated `/identity`.
fn machine_id(http: &Http, base: &str, deadline: Instant) -> Result<String, Failure> {
    let url = format!("{base}/identity");
    let req = Req::new("GET", &url, super::left(deadline)?).headers(vec![("Accept".into(), "application/json".into())]);
    let r = http.send(&req).map_err(super::offline)?;
    if r.status != 200 {
        return Err(super::status_failure("读取服务器 ID", &r));
    }
    let v: Value =
        serde_json::from_str(&r.body).map_err(|_| Failure::from("看不懂 Plex 返回的内容，检查地址和端口"))?;
    v["MediaContainer"]["machineIdentifier"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Plex 没有返回服务器 ID".into())
}

/// How long a server token is used before plex.tv is asked again.
const SERVER_TTL: u64 = 6 * 3600;
/// Entries kept per map; the oldest go first.
const CACHE_MAX: usize = 16;

#[derive(Default)]
struct Cache {
    /// By key thumbprint: the plex.tv JWT and its expiry.
    jwt: HashMap<String, (String, u64)>,
    /// By thumbprint, server URL and server ID: the server's access token
    /// and when it was fetched. A token is never sent to another server
    /// that answers at the same URL.
    server: HashMap<String, (String, u64)>,
}

impl Cache {
    fn token(&self, key: &str, now: u64) -> Option<String> {
        self.server
            .get(key)
            .filter(|(_, at)| now < at.saturating_add(SERVER_TTL))
            .map(|(t, _)| t.clone())
    }

    fn put_token(&mut self, key: String, token: String, now: u64) {
        self.server.retain(|_, (_, at)| now < at.saturating_add(SERVER_TTL));
        evict(&mut self.server, |(_, at)| *at);
        self.server.insert(key, (token, now));
    }

    fn put_jwt(&mut self, kid: String, jwt: String, exp: u64, now: u64) {
        self.jwt.retain(|_, (_, e)| *e > now);
        evict(&mut self.jwt, |(_, e)| *e);
        self.jwt.insert(kid, (jwt, exp));
    }
}

/// Makes room for one more entry: drops the entries with the lowest `age`.
fn evict<V>(map: &mut HashMap<String, V>, age: impl Fn(&V) -> u64) {
    while map.len() >= CACHE_MAX {
        let Some(oldest) = map.iter().min_by_key(|(_, v)| age(v)).map(|(k, _)| k.clone()) else {
            return;
        };
        map.remove(&oldest);
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The token for the server at `base`: from memory unless `fresh` (the
/// server refused the last one), else through plex.tv. The server's ID is
/// read first each time, so a token stays with the server it is for. Every
/// call ends by `deadline`.
///
/// # Errors
/// The server or plex.tv unreachable, the device not (or no longer) linked,
/// or the account does not own the server.
pub fn access_token(http: &Http, dev: &Device, base: &str, deadline: Instant, fresh: bool) -> Result<String, Failure> {
    let machine = machine_id(http, base, deadline)?;
    let key = format!("{}|{base}|{machine}", dev.kid);
    let now = crate::time::now();
    if !fresh && let Some(t) = cache().token(&key, now) {
        return Ok(t);
    }
    let cached = cache().jwt.get(&dev.kid).cloned();
    let jwt = match cached {
        Some((jwt, exp)) if !fresh && exp > now + 3600 => jwt,
        _ => {
            let (jwt, exp) = refresh(http, dev, deadline)?;
            cache().put_jwt(dev.kid.clone(), jwt.clone(), exp, now);
            jwt
        }
    };
    let token = server_token(http, dev, &jwt, &machine, deadline)?;
    cache().put_token(key, token.clone(), now);
    Ok(token)
}

fn body(r: &Reply) -> Result<Value, Failure> {
    serde_json::from_str(&r.body).map_err(|_| Failure::from("看不懂 plex.tv 返回的内容"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_key_round_trips_and_signs() {
        let (stored, dev) = Device::generate().unwrap();
        let again = Device::from_key(&stored).unwrap();
        assert_eq!(dev.kid, again.kid);
        assert_eq!(dev.client_id(), again.client_id());
        assert!(dev.client_id().starts_with("ratatoskr-") && dev.client_id().len() == 26);
        let jwt = dev.jwt(Some("n1"));
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["nonce"], "n1");
        assert_eq!(claims["aud"], "plex.tv");
        assert_eq!(claims["iss"], dev.client_id());
        let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, dev.pair.public_key().as_ref());
        let sig = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        public
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .unwrap();
        assert!(Device::from_key("bm90IGEga2V5").is_err());
    }

    #[test]
    fn picks_the_owned_server() {
        let list = vec![
            json!({"clientIdentifier": "other", "owned": true, "accessToken": "t0"}),
            json!({"clientIdentifier": "m1", "owned": true, "accessToken": "t1"}),
            json!({"clientIdentifier": "m2", "owned": false, "accessToken": "t2"}),
        ];
        assert_eq!(pick_server(&list, "m1"), Ok("t1".into()));
        assert_eq!(pick_server(&list, "m2").unwrap_err().code, "not_owner");
        assert_eq!(pick_server(&list, "m3").unwrap_err().code, "no_server");
        assert_eq!(pick_server(&list, "m3").unwrap_err().class, Class::Auth);
    }

    #[test]
    fn tokens_expire_and_the_cache_stays_small() {
        let mut c = Cache::default();
        c.put_token("k|http://a|m1".into(), "t1".into(), 1000);
        assert_eq!(c.token("k|http://a|m1", 1000 + SERVER_TTL - 1), Some("t1".into()));
        assert_eq!(c.token("k|http://a|m1", 1000 + SERVER_TTL), None);
        assert_eq!(c.token("k|http://a|m2", 1000), None, "another server at that URL");
        for i in 0..40 {
            c.put_token(format!("k{i}"), "t".into(), 2000 + i);
            c.put_jwt(format!("kid{i}"), "j".into(), 10_000 + i, 2000);
        }
        assert_eq!((c.server.len(), c.jwt.len()), (CACHE_MAX, CACHE_MAX));
        assert!(c.server.contains_key("k39") && !c.server.contains_key("k0"));
        assert!(c.jwt.contains_key("kid39") && !c.jwt.contains_key("kid0"));
        c.put_jwt("new".into(), "j".into(), 20_000, 15_000);
        assert_eq!(c.jwt.len(), 1, "expired JWTs go");
    }

    #[test]
    fn reads_jwt_expiry() {
        let claims = URL_SAFE_NO_PAD.encode(r#"{"exp":1796867504}"#);
        assert_eq!(expiry(&format!("e30.{claims}.sig")), Some(1_796_867_504));
        assert_eq!(expiry("garbage"), None);
    }
}
