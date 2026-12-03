//! `ui-rpc`: requests from the page. The plugin script passes the input on
//! stdin; the result goes whole into `ratatoskr_rpc_<rid>.json` in the
//! upload directory, which the page reads as `/_temp/`. No result carries a
//! stored secret.

use std::io::Read;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use ratatoskr_core::actions::{self, Http, Message};
use ratatoskr_core::apps::{self, plextv};
use ratatoskr_core::config::{self, Config};
use ratatoskr_core::ctl::{self, Request};
use ratatoskr_core::notice;
use ratatoskr_core::paths::Paths;
use ratatoskr_core::state::State;
use ratatoskr_core::template::{self, Context};
use ratatoskr_core::{diag, router};
use ratatoskr_sys::{Cmd, Runner, SystemRunner, fsx, lock};

const INPUT_LIMIT: u64 = 1024 * 1024;

fn valid(s: &str, min: usize, max: usize, extra: &[u8]) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || extra.contains(&b))
}

pub fn run(paths: &Paths, args: &[String]) -> Result<(), String> {
    let mut target = String::new();
    let mut rid = String::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = it.next().cloned().unwrap_or_default();
        match a.as_str() {
            "--target" => target = value,
            "--rid" => rid = value,
            "--lang" => {}
            other => return Err(format!("未知参数 {other}")),
        }
    }
    if !valid(&rid, 10, 16, b"") || !valid(&target, 1, 32, b"_") {
        return Err("rid 或 target 无效".into());
    }
    let mut body = String::new();
    std::io::stdin()
        .take(INPUT_LIMIT)
        .read_to_string(&mut body)
        .map_err(|e| format!("读取输入：{e}"))?;
    let out = paths.upload_dir.join(format!("ratatoskr_rpc_{rid}.json"));
    // A long call shows what it has so far; the start matches the bridge's
    // `running` envelope, so a crash is still reported.
    let progress = |data: Value| {
        let env = format!(r#"{{"v":1,"rid":"{rid}","target":"{target}","state":"running","data":{data}}}"#);
        let _ = fsx::write_atomic(&out, env.as_bytes(), 0o644);
    };
    let result = if body.trim().is_empty() {
        handle(paths, &target, &Value::Null, &progress)
    } else {
        serde_json::from_str(&body)
            .map_err(|e| format!("输入不是 JSON：{e}"))
            .and_then(|input| handle(paths, &target, &input, &progress))
    };
    let envelope = match result {
        Ok(data) => json!({"v": 1, "rid": rid, "target": target, "state": "done", "data": data}),
        Err(message) => json!({"v": 1, "rid": rid, "target": target, "state": "error", "error": {"message": message}}),
    };
    fsx::write_atomic(&out, envelope.to_string().as_bytes(), 0o644).map_err(|e| format!("写入结果：{e}"))?;
    sweep(paths, &out);
    Ok(())
}

/// Removes request and result files older than ten minutes: a page that
/// closed early never reads its result.
fn sweep(paths: &Paths, keep: &std::path::Path) {
    let Ok(dir) = std::fs::read_dir(&paths.upload_dir) else {
        return;
    };
    for entry in dir.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = name.starts_with("ratatoskr_rpc_") && (name.ends_with(".json") || name.ends_with(".req"));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(600)));
        if ours && old && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn text<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("缺少 {key}"))
}

fn daemon(paths: &Paths, req: Request) -> Result<Value, String> {
    ctl::call(paths, &req, Duration::from_secs(30)).map(|d| d.unwrap_or(Value::Null))
}

fn handle(paths: &Paths, target: &str, input: &Value, progress: &dyn Fn(Value)) -> Result<Value, String> {
    match target {
        "load" => load(paths),
        "status" => match ctl::call(paths, &Request::Status, Duration::from_secs(5)) {
            Ok(v) => Ok(json!({"running": true, "status": v})),
            Err(e) if e == "守护进程未运行" => Ok(json!({"running": false})),
            Err(e) => Err(e),
        },
        "save" => save(paths, input),
        "probe" => daemon(
            paths,
            Request::Probe {
                rule: text(input, "rule")?.into(),
            },
        ),
        "resync" => daemon(
            paths,
            Request::Resync {
                rule: text(input, "rule")?.into(),
            },
        ),
        "fw_apply" => daemon(paths, Request::FwApply),
        "test_step" => {
            let r = crate::run_test_step(paths, text(input, "rule")?, text(input, "step")?)?;
            serde_json::to_value(r).map_err(|e| e.to_string())
        }
        "doctor" => {
            let running = ctl::call(paths, &Request::Status, Duration::from_secs(5)).is_ok();
            serde_json::to_value(diag::doctor(&SystemRunner, paths, running)).map_err(|e| e.to_string())
        }
        "nat_check" => nat_check(paths, input),
        "logs" => {
            let n = input["lines"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(200)
                .min(2000);
            Ok(json!({"lines": ratatoskr_core::log::tail(&paths.log(), n)}))
        }
        "events" => {
            let st = State::load(&paths.state());
            let rule = text(input, "rule")?;
            Ok(json!({"events": st.rules.get(rule).map(|r| r.events.clone()).unwrap_or_default()}))
        }
        "ssh_keygen" => crate::ssh::keygen(paths, input["force"].as_bool() == Some(true)).map(|k| json!({"pubkey": k})),
        "ssh_import" => crate::ssh::import(paths, text(input, "key")?.as_bytes()).map(|k| json!({"pubkey": k})),
        "ssh_trust" => {
            let port = input["port"].as_u64().map(|p| p.to_string());
            crate::ssh::trust(paths, text(input, "target")?, port.as_deref()).map(|l| json!({"lines": l}))
        }
        "import_lucky" => crate::lucky::import(paths, input),
        "test_channel" => test_channel(paths, text(input, "channel")?),
        "app_check" => app_check(paths, text(input, "app")?),
        "plex_link" => plex_link(paths, text(input, "app")?, progress),
        "ui" => set_ui(input),
        _ => Err(format!("未知请求 {target}")),
    }
}

fn dbus_get(runner: &SystemRunner, key: &str) -> String {
    runner
        .run(&Cmd::new("dbus", &["get", key]).timeout(Duration::from_secs(5)))
        .map(|o| o.stdout.trim().to_owned())
        .unwrap_or_default()
}

/// The page's language and appearance, kept in dbus (not secret).
fn set_ui(input: &Value) -> Result<Value, String> {
    let lang = text(input, "lang")?;
    let mode = text(input, "mode")?;
    if !["zh-CN", "en"].contains(&lang) || !["dark", "light", "system"].contains(&mode) {
        return Err("语言或外观无效".into());
    }
    for (key, value) in [("ratatoskr_ui_lang", lang), ("ratatoskr_ui_mode", mode)] {
        let out = SystemRunner
            .run(&Cmd::new("dbus", &["set", &format!("{key}={value}")]).timeout(Duration::from_secs(5)))
            .map_err(|e| format!("dbus：{e}"))?;
        if !out.success() {
            return Err(format!("dbus：{}", out.summary()));
        }
    }
    Ok(json!({"lang": lang, "mode": mode}))
}

fn load(paths: &Paths) -> Result<Value, String> {
    let cfg = Config::load(&paths.config())?;
    let (ui, secrets) = config::for_ui(&cfg);
    let runner = SystemRunner;
    let enabled = dbus_get(&runner, "ratatoskr_enable") == "1";
    let pubkey = paths
        .ssh_key()
        .exists()
        .then(|| crate::ssh::public_key(paths).ok())
        .flatten();
    let vars = |c| template::names(c);
    Ok(json!({
        "config": ui,
        "secrets": secrets,
        "enabled": enabled,
        "running": ctl::call(paths, &Request::Status, Duration::from_secs(3)).is_ok(),
        "version": ratatoskr_core::VERSION,
        "wan": router::wan_interface(&runner, &cfg.general.wan_interface),
        "ssh_pubkey": pubkey,
        "ui": {"lang": dbus_get(&runner, "ratatoskr_ui_lang"), "mode": dbus_get(&runner, "ratatoskr_ui_mode")},
        "lan_ip": router::nvram(&runner, "lan_ipaddr"),
        "defaults": {
            "stun_servers": config::DEFAULT_STUN_SERVERS,
            "keepalive_hosts": config::DEFAULT_KEEPALIVE_HOSTS,
            "templates": notice::KINDS.iter().map(|k| {
                let (title, body) = notice::default_template(*k);
                (k.as_str().to_owned(), json!({"title": title, "body": body}))
            }).collect::<serde_json::Map<String, Value>>(),
            "app_interval": {
                "qbittorrent": config::AppKind::default_interval("qbittorrent"),
                "plex": config::AppKind::default_interval("plex"),
                "downloadstation": config::AppKind::default_interval("downloadstation"),
            },
        },
        "template_vars": {
            "notify": vars(Context::Notify),
            "url": vars(Context::Url),
            "text": vars(Context::Text),
            "gist": vars(Context::Gist),
            "shell": vars(Context::Shell),
        },
    }))
}

fn save(paths: &Paths, input: &Value) -> Result<Value, String> {
    let mut new: Config = serde_json::from_value(input["config"].clone()).map_err(|e| format!("配置格式不对：{e}"))?;
    let clear: Vec<String> = serde_json::from_value(input["clear"].clone()).unwrap_or_default();
    {
        fsx::ensure_dir(&paths.config_dir, 0o700).map_err(|e| format!("创建配置目录：{e}"))?;
        let _guard =
            lock::acquire(&paths.config_lock(), Duration::from_secs(10)).map_err(|e| format!("配置锁：{e}"))?;
        config::upgrade_config(paths)?;
        let old = Config::load(&paths.config())?;
        config::merge_secrets(&mut new, &old, &clear);
        // A page from an older version sends its own schema and is refused.
        let issues = config::validate(&new);
        if !issues.is_empty() {
            return Ok(json!({"saved": false, "issues": issues}));
        }
        new.save(&paths.config()).map_err(|e| format!("写入配置：{e}"))?;
    }
    // `restarted`: the sessions the reload started, for the page to follow.
    let (reloaded, restarted) = match ctl::call(paths, &Request::Reload, Duration::from_secs(30)) {
        Ok(data) => (json!(true), data.map_or_else(|| json!([]), |d| d["restarted"].clone())),
        Err(e) if e == "守护进程未运行" => (json!(false), json!([])),
        Err(e) => (json!(e), json!([])),
    };
    Ok(json!({"saved": true, "reloaded": reloaded, "restarted": restarted}))
}

/// Sends a test message through one saved channel.
fn test_channel(paths: &Paths, id: &str) -> Result<Value, String> {
    let cfg = Config::load(&paths.config())?;
    let ch = cfg.channel(id).ok_or("渠道不存在")?;
    let mut vars = template::Vars::default();
    vars.set("time", ratatoskr_core::time::rfc3339(ratatoskr_core::time::now()));
    let msg = Message {
        title: "Ratatoskr 测试通知".into(),
        body: format!(
            "渠道「{}」可以收到通知。",
            if ch.name.is_empty() { &ch.id } else { &ch.name }
        ),
        data: json!({"event": "test", "time": vars.get("time")}),
        vars,
    };
    let secrets = config::secret_values(&cfg);
    actions::send(&Http::new(), &ch.kind, &msg, Duration::from_secs(20))
        .map(|m| json!({"message": m}))
        .map_err(|e| config::scrub(&e, &secrets))
}

/// Read-only check of one saved app connection. A passing auth step
/// resumes a paused connection.
fn app_check(paths: &Paths, id: &str) -> Result<Value, String> {
    let cfg = Config::load(&paths.config())?;
    let app = cfg.app(id).ok_or("连接不存在")?;
    let mut check = apps::check(&Http::new(), app, Duration::from_secs(10));
    if check.auth_ok() {
        check.resumed = ctl::call(paths, &Request::Resume { app: id.to_owned() }, Duration::from_secs(5))
            .ok()
            .flatten()
            .is_some_and(|v| v["resumed"] == Value::Bool(true));
    }
    // Only messages can carry text from the app or the transport.
    let secrets = config::secret_values(&cfg);
    for v in check.items.iter_mut().flat_map(|i| i.params.values_mut()) {
        if let Value::String(text) = v {
            *text = config::scrub(text, &secrets);
        }
    }
    serde_json::to_value(check).map_err(|e| e.to_string())
}

/// Links a saved Plex connection to plex.tv (async): reports the PIN as
/// progress, waits until the user enters it at plex.tv/link, then stores the
/// device key. A stored key is reused, so plex.tv keeps one device for it.
fn plex_link(paths: &Paths, id: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let cfg = Config::load(&paths.config())?;
    let app = cfg.app(id).ok_or("连接不存在")?;
    let config::AppKind::Plex { device_key, .. } = &app.kind else {
        return Err("这个连接不是 Plex".into());
    };
    let (stored, dev) = if device_key.is_empty() {
        plextv::Device::generate()?
    } else {
        (device_key.clone(), plextv::Device::from_key(device_key)?)
    };
    let http = Http::new();
    let timeout = Duration::from_secs(15);
    let pin = plextv::create_pin(&http, &dev, timeout).map_err(|f| f.message)?;
    let shown = json!({
        "code": pin.code,
        "url": format!("https://plex.tv/link/?pin={}", pin.code),
        "expires_in": pin.expires_in,
    });
    progress(shown.clone());
    let deadline = Instant::now() + Duration::from_secs(pin.expires_in.clamp(60, 1800));
    loop {
        std::thread::sleep(Duration::from_secs(4));
        if Instant::now() >= deadline {
            return Err("关联码已过期，请重新关联".into());
        }
        match plextv::pin_linked(&http, &dev, pin.id, timeout) {
            Ok(true) => break,
            Ok(false) => progress(shown.clone()),
            Err(f) if f.class == apps::Class::Offline => progress(shown.clone()),
            Err(f) if f.code == "not_found" => return Err("关联码已过期，请重新关联".into()),
            Err(f) => return Err(f.message),
        }
    }
    store_device_key(paths, id, &stored)?;
    Ok(json!({"linked": true}))
}

fn store_device_key(paths: &Paths, id: &str, key: &str) -> Result<(), String> {
    {
        let _guard =
            lock::acquire(&paths.config_lock(), Duration::from_secs(10)).map_err(|e| format!("配置锁：{e}"))?;
        config::upgrade_config(paths)?;
        let mut cfg = Config::load(&paths.config())?;
        let app = cfg.apps.iter_mut().find(|a| a.id == id).ok_or("关联期间连接被删除")?;
        let config::AppKind::Plex { device_key, .. } = &mut app.kind else {
            return Err("这个连接不是 Plex".into());
        };
        key.clone_into(device_key);
        if !config::validate(&cfg).is_empty() {
            return Err("配置校验未通过，设备密钥没有保存".into());
        }
        cfg.save(&paths.config()).map_err(|e| format!("写入配置：{e}"))?;
    }
    let _ = ctl::call(paths, &Request::Reload, Duration::from_secs(30));
    Ok(())
}

fn nat_check(paths: &Paths, input: &Value) -> Result<Value, String> {
    let proto = if input["proto"].as_str() == Some("tcp") {
        config::Proto::Tcp
    } else {
        config::Proto::Udp
    };
    let port = input["port"].as_u64().and_then(|p| u16::try_from(p).ok()).unwrap_or(0);
    let cfg = Config::load(&paths.config())?;
    let wan = router::wan_interface(&SystemRunner, &cfg.general.wan_interface);
    let rep = diag::nat_check(
        proto,
        (!wan.is_empty()).then_some(wan),
        port,
        &cfg.general.stun_servers,
        Duration::from_secs(3),
    );
    serde_json::to_value(rep).map_err(|e| e.to_string())
}
