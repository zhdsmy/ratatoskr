//! `import-lucky`: turns Lucky STUN rules into disabled Ratatoskr rules.
//! Input is Lucky's open API (`openToken`) or any JSON export that holds
//! rule objects; rules are found by their `StunType` and `ListenPort`
//! fields. Lucky's callback script becomes a `script` action marked for
//! review, so nothing runs until a person has read it.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

use ratatoskr_core::actions::{Http, Req};
use ratatoskr_core::config::{self, Config, Dnat, DnatMode, Proto, Rule, Stage, Step, StepKind};
use ratatoskr_core::paths::Paths;
use ratatoskr_sys::{fsx, lock};

const MAX_RULES: usize = 64;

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
        other => return Err(format!("不支持的类型 {other}")),
    };
    let port = v["ListenPort"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or("没有本地端口")?;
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

/// Adds the rules found in `source` to `cfg`. Returns (imported ids,
/// skipped name and reason).
pub fn merge(cfg: &mut Config, source: &Value) -> (Vec<String>, Vec<(String, String)>) {
    let mut found = Vec::new();
    find_rules(source, &mut found);
    let mut imported = Vec::new();
    let mut skipped = Vec::new();
    for v in found.into_iter().take(MAX_RULES) {
        let label = v["Name"].as_str().unwrap_or("?").to_owned();
        let taken: HashSet<String> = cfg.rules.iter().map(|r| r.id.clone()).collect();
        let rule = match convert(v, &taken) {
            Ok(r) => r,
            Err(e) => {
                skipped.push((label, e));
                continue;
            }
        };
        if cfg
            .rules
            .iter()
            .any(|r| r.proto == rule.proto && r.local_port == rule.local_port)
        {
            skipped.push((
                label,
                format!("已有规则使用 {} {}", rule.proto.as_str(), rule.local_port),
            ));
            continue;
        }
        cfg.rules.push(rule);
        let issues = config::validate(cfg);
        let prefix = format!("rules.{}.", cfg.rules.len() - 1);
        if let Some(i) = issues.iter().find(|i| i.path.starts_with(&prefix)) {
            cfg.rules.pop();
            skipped.push((label, format!("{} {}", i.path.trim_start_matches(&prefix), i.code)));
            continue;
        }
        imported.push(cfg.rules[cfg.rules.len() - 1].id.clone());
    }
    (imported, skipped)
}

/// Fetches every STUN rule from Lucky's open API.
fn fetch(url: &str, token: &str) -> Result<Value, String> {
    let http = Http::new();
    let base = url.trim_end_matches('/');
    let get = |path: &str| -> Result<Value, String> {
        let full = format!("{base}{path}");
        let req = Req::new("GET", &full, Duration::from_secs(10)).headers(vec![("openToken".into(), token.into())]);
        let reply = http.send(&req)?;
        if reply.status != 200 {
            return Err(format!("Lucky {path} HTTP {}", reply.status));
        }
        let v: Value = serde_json::from_str(&reply.body).map_err(|_| format!("Lucky {path} 返回的不是 JSON"))?;
        if v["ret"].as_i64().is_some_and(|r| r != 0) {
            return Err(format!("Lucky {path}：{}", v["msg"].as_str().unwrap_or("请求被拒绝")));
        }
        Ok(v)
    };
    let list = get("/api/stunrulelist")?;
    let mut rules = Vec::new();
    for item in list["list"].as_array().into_iter().flatten().take(MAX_RULES) {
        let key = item["Key"]
            .as_str()
            .filter(|k| k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        match key {
            Some(k) => rules.push(get(&format!("/api/stun/{k}"))?["rule"].clone()),
            None => rules.push(item.clone()),
        }
    }
    Ok(Value::Array(rules))
}

/// `ui-rpc import_lucky`: `{"url", "token"}` or `{"json"}`.
pub fn import(paths: &Paths, input: &Value) -> Result<Value, String> {
    let source = match (input["json"].as_str(), input["url"].as_str()) {
        (Some(text), _) => serde_json::from_str(text).map_err(|e| format!("导入内容不是 JSON：{e}"))?,
        (None, Some(url)) if url.starts_with("http://") || url.starts_with("https://") => {
            fetch(url, input["token"].as_str().unwrap_or(""))?
        }
        _ => return Err("需要 Lucky 地址和 OpenToken，或导出的 JSON".into()),
    };
    fsx::ensure_dir(&paths.config_dir, 0o700).map_err(|e| format!("创建配置目录：{e}"))?;
    let _guard = lock::acquire(&paths.config_lock(), Duration::from_secs(10)).map_err(|e| format!("配置锁：{e}"))?;
    config::upgrade_config(paths)?;
    let mut cfg = Config::load(&paths.config())?;
    let (imported, skipped) = merge(&mut cfg, &source);
    if !imported.is_empty() {
        cfg.save(&paths.config()).map_err(|e| format!("写入配置：{e}"))?;
    }
    let skipped: Vec<Value> = skipped
        .into_iter()
        .map(|(name, reason)| json!({"name": name, "reason": reason}))
        .collect();
    Ok(json!({"imported": imported, "skipped": skipped}))
}

/// `import-lucky --url <url>` (token on stdin) or `import-lucky --file <json>`.
pub fn cli(paths: &Paths, args: &[String]) -> Result<(), String> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let input = if let Some(file) = flag("--file") {
        json!({"json": std::fs::read_to_string(&file).map_err(|e| format!("读取 {file}：{e}"))?})
    } else if let Some(url) = flag("--url") {
        let mut token = String::new();
        std::io::stdin()
            .read_line(&mut token)
            .map_err(|e| format!("读取 OpenToken：{e}"))?;
        json!({"url": url, "token": token.trim()})
    } else {
        return Err("用法：import-lucky --url <地址>（OpenToken 从标准输入读取）| --file <导出 JSON>".into());
    };
    let result = import(paths, &input)?;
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
        let (imported, skipped) = merge(&mut cfg, &src);
        assert_eq!(imported, ["qb-tcp", "ponte"]);
        assert!(skipped.is_empty());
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
        let (again, skipped) = merge(&mut cfg, &src);
        assert!(again.is_empty());
        assert_eq!(skipped.len(), 2, "same ports");
    }
}
