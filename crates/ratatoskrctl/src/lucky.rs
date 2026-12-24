//! `import-lucky`: turns Lucky STUN rules into disabled Ratatoskr rules.
//! Input is Lucky's open API (`openToken`) or any JSON export that holds
//! rule objects; rules are found by their `StunType` and `ListenPort`
//! fields. Lucky's callback script comes over only when asked
//! (`include_scripts`), as a `script` step marked for review, so nothing
//! runs until a person has read it; otherwise it is listed as skipped.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use ratatoskr_core::actions::{Http, Req};
use ratatoskr_core::config::{self, Config, Dnat, DnatMode, Proto, Rule, Stage, Step, StepKind};
use ratatoskr_core::paths::Paths;
use ratatoskr_sys::{fsx, lock};

use crate::rpc::{Fail, LuckyArg};

/// Rules converted per import; the rest are listed as skipped.
const MAX_RULES: usize = 64;
/// One deadline for every request to Lucky.
const FETCH_WAIT: Duration = Duration::from_secs(60);
const OVER_LIMIT: &str = "超过单次导入上限（64 条），请分批导入";

/// Collects rule objects anywhere in `v`.
fn find_rules<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            if map.contains_key("StunType") && map.contains_key("ListenPort") {
                out.push(v);
                return;
            }
            map.values().for_each(|c| find_rules(c, out));
        }
        Value::Array(items) => items.iter().for_each(|c| find_rules(c, out)),
        _ => {}
    }
}

fn secs(ms: &Value, lo: u32, hi: u32, default: u32) -> u32 {
    ms.as_u64()
        .map(|ms| u32::try_from(ms.div_ceil(1000)).unwrap_or(hi))
        .map_or(default, |s| s.clamp(lo, hi))
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Value::String(s) => s
            .split([',', '\n', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !"\"\\{}<>`$".contains(*c))
        .take(64)
        .collect();
    cleaned.trim().to_owned()
}

fn make_id(name: &str, taken: &HashSet<String>) -> String {
    let base: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if base.is_empty() {
        "lucky".to_owned()
    } else {
        base.chars().take(24).collect()
    };
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) || !config::valid_id(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// One Lucky rule as a disabled rule.
///
/// # Errors
/// The rule has no usable protocol or port.
fn convert(v: &Value, taken: &HashSet<String>) -> Result<Rule, String> {
    let proto = match v["StunType"].as_str().unwrap_or("").to_ascii_lowercase().as_str() {
        "tcp" | "tcp4" => Proto::Tcp,
        "udp" | "udp4" => Proto::Udp,
        other => {
            return Err(format!(
                "不支持的类型 {}",
                clean_name(&other.chars().take(16).collect::<String>())
            ));
        }
    };
    let port = v["ListenPort"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or("规则里没有端口")?;
    let name = clean_name(v["Name"].as_str().unwrap_or(""));
    let name = if name.is_empty() {
        format!("Lucky {} {port}", proto.as_str())
    } else {
        name
    };
    let id = make_id(&name, taken);
    let mut rule: Rule = serde_json::from_value(json!({"id": id, "proto": proto.as_str(), "local_port": port}))
        .map_err(|e| e.to_string())?;
    rule.name = name;
    rule.enabled = false;
    // Lucky's SpecifyNetworkInterface is not imported: on PPPoE it names the
    // physical port (eth0) while traffic and the DNAT jump use ppp0. The
    // rule follows the detected WAN; the editor can still set one.
    if v["UseGlobalStunServerList"].as_bool() != Some(true) {
        rule.stun_servers = strings(&v["StunServerList"]);
    }
    if proto == Proto::Tcp {
        rule.keepalive_hosts = strings(&v["TcpKeepAliveServerList"]);
    }
    rule.keepalive_interval = secs(&v["StunHeartbeatInterval"], 1, 3600, rule.keepalive_interval);
    rule.timeout = secs(&v["StunTimeout"], 1, 30, rule.timeout);
    rule.retry_interval = secs(&v["StunRetryInterval"], 1, 3600, rule.retry_interval);
    let target = strings(&v["TargetAddressList"]).into_iter().next();
    if v["DisablePortForward"].as_bool() != Some(true)
        && let Some(host) = target.map(|t| t.split(':').next().unwrap_or("").to_owned())
    {
        let tport = v["TargetPort"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0);
        let mode = if tport == 0 { DnatMode::Follow } else { DnatMode::Fixed };
        rule.dnat = Dnat {
            mode,
            host,
            port: tport,
        };
    }
    if let Some(script) = v["CallScriptContent"].as_str().filter(|s| !s.trim().is_empty()) {
        rule.steps.push(Step {
            id: "lucky-script".into(),
            name: "Lucky 回调脚本".into(),
            enabled: true,
            stage: Stage::Publish,
            stop_on_failure: false,
            retries: 0,
            timeout: 60,
            review: true,
            kind: StepKind::Script {
                // Lucky substitutes `${ipAddr}` / `#{ipAddr}` (ip:port) before
                // running the script; Ratatoskr passes it as $PUBLIC_ADDR.
                script: script
                    .replace("${ipAddr}", "${PUBLIC_ADDR}")
                    .replace("#{ipAddr}", "${PUBLIC_ADDR}"),
            },
        });
    }
    Ok(rule)
}

/// What [`merge`] did.
#[derive(Debug, Default)]
pub struct Merged {
    pub imported: Vec<String>,
    /// Name and reason.
    pub skipped: Vec<(String, String)>,
    /// Rule objects found in the source.
    pub found: usize,
    /// Imported rules that carry Lucky's script (marked for review).
    pub scripts: Vec<String>,
    /// Imported rules whose Lucky script was left out.
    pub scripts_skipped: Vec<String>,
}

/// Adds the rules found in `source` to `cfg`, at most [`MAX_RULES`]; the
/// others are listed as skipped, never dropped silently. Lucky's scripts
/// come along only with `scripts`.
pub fn merge(cfg: &mut Config, source: &Value, scripts: bool) -> Merged {
    let mut found = Vec::new();
    find_rules(source, &mut found);
    let mut m = Merged {
        found: found.len(),
        ..Merged::default()
    };
    for (i, v) in found.into_iter().enumerate() {
        let label = clean_name(v["Name"].as_str().unwrap_or("?"));
        if i >= MAX_RULES {
            m.skipped.push((label, OVER_LIMIT.into()));
            continue;
        }
        let taken: HashSet<String> = cfg.rules.iter().map(|r| r.id.clone()).collect();
        let mut rule = match convert(v, &taken) {
            Ok(r) => r,
            Err(e) => {
                m.skipped.push((label, e));
                continue;
            }
        };
        let had_script = rule.steps.iter().any(|s| s.id == "lucky-script");
        if !scripts {
            rule.steps.retain(|s| s.id != "lucky-script");
        }
        if cfg
            .rules
            .iter()
            .any(|r| r.proto == rule.proto && r.local_port == rule.local_port)
        {
            m.skipped.push((
                label,
                format!("已有规则用了 {} 端口 {}", rule.proto.as_str(), rule.local_port),
            ));
            continue;
        }
        cfg.rules.push(rule);
        let issues = config::validate(cfg);
        let prefix = format!("rules.{}.", cfg.rules.len() - 1);
        if let Some(i) = issues.iter().find(|i| i.path.starts_with(&prefix)) {
            cfg.rules.pop();
            m.skipped
                .push((label, format!("{} {}", i.path.trim_start_matches(&prefix), i.code)));
            continue;
        }
        let added = &cfg.rules[cfg.rules.len() - 1];
        if added.steps.iter().any(|s| s.id == "lucky-script") {
            m.scripts.push(added.id.clone());
        } else if had_script {
            m.scripts_skipped.push(added.id.clone());
        }
        m.imported.push(added.id.clone());
    }
    m
}

/// A failed request to Lucky, as a category: never Lucky's own text, the
/// token or the transport's message.
fn fetch_fail(code: &str) -> Fail {
    let message = match code {
        "timeout" => "Lucky 导入超时",
        "offline" => "无法连接 Lucky",
        "auth" => "Lucky 拒绝了 OpenToken",
        "rejected" => "Lucky 拒绝了请求",
        "http" => "Lucky 返回了错误状态",
        _ => "Lucky 返回的内容无法识别",
    };
    Fail::new(&format!("lucky_{code}"), message)
}

/// One GET to Lucky's open API within `deadline`.
fn get(http: &Http, base: &str, token: &str, path: &str, deadline: Instant) -> Result<Value, Fail> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(fetch_fail("timeout"));
    }
    let full = format!("{base}{path}");
    let req =
        Req::new("GET", &full, left.min(Duration::from_secs(10))).headers(vec![("openToken".into(), token.into())]);
    let reply = http.send(&req).map_err(|e| {
        let e = e.to_ascii_lowercase();
        fetch_fail(
            if e.contains("超时") || e.contains("timeout") || e.contains("timed out") {
                "timeout"
            } else {
                "offline"
            },
        )
    })?;
    match reply.status {
        200 => {}
        401 | 403 => return Err(fetch_fail("auth")),
        _ => return Err(fetch_fail("http")),
    }
    let v: Value = serde_json::from_str(&reply.body).map_err(|_| fetch_fail("format"))?;
    if v["ret"].as_i64().is_some_and(|r| r != 0) {
        return Err(fetch_fail("rejected"));
    }
    Ok(v)
}

/// Fetches the STUN rules from Lucky's open API: the details of the first
/// [`MAX_RULES`], and the names of the rest.
fn fetch(url: &str, token: &str) -> Result<(Value, Vec<String>), Fail> {
    let http = Http::new();
    let base = url.trim_end_matches('/');
    let deadline = Instant::now() + FETCH_WAIT;
    let list = get(&http, base, token, "/api/stunrulelist", deadline)?;
    let items = list["list"].as_array().cloned().unwrap_or_default();
    let mut rules = Vec::new();
    let mut over = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if i >= MAX_RULES {
            over.push(clean_name(item["Name"].as_str().unwrap_or("?")));
            continue;
        }
        let key = item["Key"]
            .as_str()
            .filter(|k| k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        match key {
            Some(k) => rules.push(get(&http, base, token, &format!("/api/stun/{k}"), deadline)?["rule"].clone()),
            None => rules.push(item.clone()),
        }
    }
    Ok((Value::Array(rules), over))
}

/// `ui-rpc import_lucky`: `{"url", "token"}` or `{"json"}`. Saves the
/// imported rules (disabled), then asks the daemon to reload.
pub fn import(paths: &Paths, input: &LuckyArg) -> Result<Value, Fail> {
    let (source, over) = match (input.json.as_deref(), input.url.as_deref()) {
        (Some(text), _) => (
            serde_json::from_str(text).map_err(|_| Fail::new("lucky_format", "导入内容不是 JSON"))?,
            Vec::new(),
        ),
        (None, Some(url)) if ratatoskr_core::url::parse(url).is_ok() => {
            fetch(url, input.token.as_deref().unwrap_or(""))?
        }
        _ => return Err(Fail::new("bad_request", "需要 Lucky 地址和 OpenToken，或导出的 JSON")),
    };
    let m = {
        fsx::ensure_dir(&paths.config_dir, 0o700).map_err(|e| format!("创建配置目录：{e}"))?;
        let _guard = lock::acquire(&paths.config_lock(), Duration::from_secs(10))
            .map_err(|e| format!("配置正被别的操作占用，稍后再试：{e}"))?;
        if ratatoskr_core::maint::active(paths) {
            return Err(Fail::new(ratatoskr_core::maint::CODE, ratatoskr_core::maint::MESSAGE));
        }
        config::upgrade_config(paths, "")?;
        let mut cfg = Config::load(&paths.config())?;
        let m = merge(&mut cfg, &source, input.include_scripts);
        if !m.imported.is_empty() {
            let how = config::Write {
                by: "import_lucky",
                fresh: &[],
            };
            config::write_config(paths, &cfg, how)?;
        }
        m
    };
    let reloaded = if m.imported.is_empty() {
        json!(false)
    } else {
        crate::rpc::reload(paths)
    };
    let mut skipped: Vec<Value> = m
        .skipped
        .into_iter()
        .map(|(name, reason)| json!({"name": name, "reason": reason}))
        .collect();
    skipped.extend(over.iter().map(|name| json!({"name": name, "reason": OVER_LIMIT})));
    // Scripts come over as written and may hold tokens: the page asks the
    // user to read them before the review mark goes.
    // Without `include_scripts` they stay in Lucky: listed, not dropped.
    let review: Vec<Value> = m
        .scripts
        .iter()
        .map(|id| json!({"rule": id, "step": "lucky-script"}))
        .collect();
    let scripts_skipped: Vec<Value> = m
        .scripts_skipped
        .iter()
        .map(|id| json!({"rule": id, "step": "lucky-script"}))
        .collect();
    Ok(json!({
        "imported": m.imported,
        "skipped": skipped,
        "found": m.found + over.len(),
        "over_limit": skipped.iter().filter(|s| s["reason"] == OVER_LIMIT).count(),
        "review": review,
        "scripts_skipped": scripts_skipped,
        "reloaded": reloaded,
    }))
}

/// `import-lucky --url <url>` (token on stdin) or `import-lucky --file <json>`.
pub fn cli(paths: &Paths, args: &[String]) -> Result<(), String> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let include_scripts = args.iter().any(|a| a == "--include-scripts");
    let input = if let Some(file) = flag("--file") {
        LuckyArg {
            json: Some(std::fs::read_to_string(&file).map_err(|e| format!("读取 {file}：{e}"))?),
            include_scripts,
            ..LuckyArg::default()
        }
    } else if let Some(url) = flag("--url") {
        let mut token = String::new();
        std::io::stdin()
            .read_line(&mut token)
            .map_err(|e| format!("读取 OpenToken：{e}"))?;
        LuckyArg {
            url: Some(url),
            token: Some(token.trim().to_owned()),
            json: None,
            include_scripts,
        }
    } else {
        return Err(
            "用法：import-lucky --url <地址>（OpenToken 从标准输入读取）| --file <导出 JSON> [--include-scripts]"
                .into(),
        );
    };
    let result = import(paths, &input).map_err(|f| f.message)?;
    for id in result["imported"].as_array().into_iter().flatten() {
        println!("已导入（停用）：{}", id.as_str().unwrap_or(""));
    }
    for s in result["skipped"].as_array().into_iter().flatten() {
        println!(
            "跳过 {}：{}",
            s["name"].as_str().unwrap_or(""),
            s["reason"].as_str().unwrap_or("")
        );
    }
    for s in result["scripts_skipped"].as_array().into_iter().flatten() {
        println!(
            "未导入 {} 的 Lucky 脚本（需要时加 --include-scripts）",
            s["rule"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lucky_rule() -> Value {
        json!({
            "Name": "qB <TCP>",
            "StunType": "tcp4",
            "ListenPort": 41000,
            "UseGlobalStunServerList": true,
            "StunServerList": ["stun.example.net:3478"],
            "TcpKeepAliveServerList": ["www.example.com"],
            "StunHeartbeatInterval": 2300,
            "StunTimeout": 3000,
            "StunRetryInterval": 3000,
            "DisablePortForward": false,
            "TargetAddressList": ["192.168.77.8"],
            "TargetPort": 0,
            "SpecifyNetworkInterface": "eth0",
            "CallScriptContent": "echo #{ipAddr}; hook qb \"${ipAddr}\""
        })
    }

    #[test]
    fn converts_and_marks_scripts_for_review() {
        let mut cfg = Config::default();
        let src = json!({"ret": 0, "list": [lucky_rule(), {"StunType": "udp4", "ListenPort": 41005, "Name": "Ponte"}]});
        let m = merge(&mut cfg, &src, true);
        assert_eq!(m.imported, ["qb-tcp", "ponte"]);
        assert_eq!(m.scripts, ["qb-tcp"], "flagged for its script");
        assert!(m.skipped.is_empty());
        let r = &cfg.rules[0];
        assert!(!r.enabled);
        assert_eq!(r.name, "qB TCP");
        assert_eq!((r.keepalive_interval, r.timeout, r.retry_interval), (3, 3, 3));
        assert!(r.stun_servers.is_empty(), "global list");
        assert_eq!(r.keepalive_hosts, ["www.example.com"]);
        assert_eq!(r.dnat.mode, DnatMode::Follow);
        assert!(r.interface.is_empty(), "follows the detected WAN");
        assert!(r.steps[0].review);
        let StepKind::Script { script } = &r.steps[0].kind else {
            panic!("script action");
        };
        assert_eq!(script, "echo ${PUBLIC_ADDR}; hook qb \"${PUBLIC_ADDR}\"");
        assert!(config::validate(&cfg).is_empty());
        let again = merge(&mut cfg, &src, true);
        assert!(again.imported.is_empty());
        assert_eq!(again.skipped.len(), 2, "same ports");
    }

    #[test]
    fn scripts_stay_behind_unless_asked() {
        let mut cfg = Config::default();
        let m = merge(&mut cfg, &json!({"list": [lucky_rule()]}), false);
        assert_eq!(m.imported, ["qb-tcp"]);
        assert!(m.scripts.is_empty());
        assert_eq!(m.scripts_skipped, ["qb-tcp"]);
        assert!(cfg.rules[0].steps.iter().all(|s| s.id != "lucky-script"));
    }

    #[test]
    fn rules_over_the_limit_are_listed_not_dropped() {
        let list: Vec<Value> = (0..70)
            .map(|i| json!({"StunType": "udp4", "ListenPort": 20000 + i, "Name": format!("r{i}")}))
            .collect();
        let mut cfg = Config::default();
        let m = merge(&mut cfg, &json!({"list": list}), false);
        assert_eq!((m.found, m.imported.len(), m.skipped.len()), (70, 64, 6));
        assert!(m.skipped.iter().all(|(_, why)| why == OVER_LIMIT));
        assert_eq!(m.skipped[0].0, "r64");
    }

    #[test]
    fn lucky_errors_are_categories() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            for body in [r#"{"ret":1,"msg":"token abc123 is wrong"}"#, "<html>"] {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(reply.as_bytes()).unwrap();
            }
        });
        let url = format!("http://127.0.0.1:{port}");
        let e = fetch(&url, "abc123").unwrap_err();
        assert_eq!(e.code, "lucky_rejected");
        assert!(!e.message.contains("abc123"));
        assert_eq!(fetch(&url, "abc123").unwrap_err().code, "lucky_format");
        server.join().unwrap();
        assert_eq!(fetch("http://127.0.0.1:9", "t").unwrap_err().code, "lucky_offline");
    }
}
