//! `ui-rpc`: requests from the page. The plugin script passes the input on
//! stdin; the result goes whole into `ratatoskr_rpc_<rid>.json` in the
//! upload directory, which the page reads as `/_temp/`. No result carries a
//! stored secret.
//!
//! Each target takes a typed input: unknown fields, wrong types and an
//! input over 1 MiB are refused with code `bad_request` / `too_large`. An
//! error envelope carries `error.message` and, when known, `error.code`.

use std::io::Read;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use ratatoskr_core::actions::{self, Http, Message};
use ratatoskr_core::apps::{self, plextv};
use ratatoskr_core::config::{self, Config};
use ratatoskr_core::ctl::{self, CallError, Request};
use ratatoskr_core::notice;
use ratatoskr_core::paths::Paths;
use ratatoskr_core::state::State;
use ratatoskr_core::template::{self, Context};
use ratatoskr_core::{diag, router};
use ratatoskr_sys::{Cmd, Runner, SystemRunner, fsx, lock};

const INPUT_LIMIT: usize = 1024 * 1024;

/// A failed request: a stable code for the page (empty when there is
/// none) and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fail {
    pub code: String,
    pub message: String,
}

impl Fail {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

impl From<String> for Fail {
    fn from(message: String) -> Self {
        Self::new("", message)
    }
}

impl From<&str> for Fail {
    fn from(message: &str) -> Self {
        Self::new("", message)
    }
}

impl From<CallError> for Fail {
    fn from(e: CallError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}

type Res = Result<Value, Fail>;

fn valid(s: &str, min: usize, max: usize, extra: &[u8]) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || extra.contains(&b))
}

/// Reads the request body: at most [`INPUT_LIMIT`] bytes of UTF-8.
fn read_input() -> Result<String, Fail> {
    let mut body = Vec::new();
    let limit = u64::try_from(INPUT_LIMIT).unwrap_or(u64::MAX).saturating_add(1);
    std::io::stdin()
        .take(limit)
        .read_to_end(&mut body)
        .map_err(|e| format!("读取输入：{e}"))?;
    if body.len() > INPUT_LIMIT {
        return Err(Fail::new("too_large", "输入超过 1 MiB"));
    }
    String::from_utf8(body).map_err(|_| Fail::new("bad_request", "输入不是 UTF-8"))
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
    let out = paths.upload_dir.join(format!("ratatoskr_rpc_{rid}.json"));
    // A long call shows what it has so far; the start matches the bridge's
    // `running` envelope, so a crash is still reported.
    let progress = |data: Value| {
        let env = format!(r#"{{"v":1,"rid":"{rid}","target":"{target}","state":"running","data":{data}}}"#);
        let _ = fsx::write_atomic(&out, env.as_bytes(), 0o644);
    };
    let result = read_input().and_then(|body| {
        if body.trim().is_empty() {
            handle(paths, &target, &Value::Null, &progress)
        } else {
            serde_json::from_str(&body)
                .map_err(|e| Fail::new("bad_request", format!("输入不是 JSON：{e}")))
                .and_then(|input| handle(paths, &target, &input, &progress))
        }
    });
    let envelope = match result {
        Ok(data) => json!({"v": 1, "rid": rid, "target": target, "state": "done", "data": data}),
        Err(f) => {
            let mut error = json!({"message": f.message});
            if !f.code.is_empty() {
                error["code"] = f.code.into();
            }
            json!({"v": 1, "rid": rid, "target": target, "state": "error", "error": error})
        }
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

/// The typed input of a target; no input reads as `{}`.
fn args<T: DeserializeOwned>(input: &Value) -> Result<T, Fail> {
    let v = if input.is_null() { json!({}) } else { input.clone() };
    serde_json::from_value(v).map_err(|e| Fail::new("bad_request", format!("请求参数不对：{e}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleArg {
    rule: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepArg {
    rule: String,
    step: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppArg {
    app: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestStepArg {
    rule: String,
    step: String,
    /// The `config_version` the page showed the step at (see
    /// [`confirmed`]).
    #[serde(default)]
    config_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelArg {
    channel: String,
    /// The `config_version` the page showed the channel at (see
    /// [`confirmed`]).
    #[serde(default)]
    config_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinesArg {
    #[serde(default)]
    lines: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeygenArg {
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportArg {
    /// The key file as base64.
    #[serde(default)]
    key_b64: Option<String>,
    /// The key as text (older pages).
    #[serde(default)]
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustArg {
    target: String,
    #[serde(default)]
    port: Option<u16>,
    /// Set: record the host keys if they still have this fingerprint.
    #[serde(default)]
    fingerprint: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NatArg {
    #[serde(default)]
    proto: Option<config::Proto>,
    /// 0 or none: any free port.
    #[serde(default)]
    port: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UiArg {
    lang: String,
    mode: String,
}

/// `import_lucky`: Lucky's address and OpenToken, or an exported JSON.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct LuckyArg {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub json: Option<String>,
    /// Bring Lucky's callback scripts along (marked for review).
    #[serde(default)]
    pub include_scripts: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArg {
    config: Value,
    /// Secret paths the user emptied on purpose.
    #[serde(default)]
    clear: Vec<String>,
    /// Entities and secret header rows created in this edit: they inherit
    /// no stored secret.
    #[serde(default)]
    fresh: Vec<String>,
    /// Secret header rows loaded with a stored value and sent blank to keep
    /// it (see `config::Merge::keep`).
    #[serde(default)]
    keep: Vec<String>,
    #[serde(default)]
    renamed: Vec<String>,
    /// The `config_version` the page loaded. Required: without it, or
    /// over a newer file, the save is refused (`version_required`,
    /// `config_conflict`).
    #[serde(default)]
    base_version: Option<String>,
}

fn daemon(paths: &Paths, req: Request) -> Res {
    Ok(ctl::call(paths, &req, Duration::from_secs(30))?.unwrap_or(Value::Null))
}

/// Is the daemon answering?
pub(crate) fn running(paths: &Paths) -> bool {
    ctl::call(paths, &Request::Ping, Duration::from_secs(3)).is_ok()
}

fn handle(paths: &Paths, target: &str, input: &Value, progress: &dyn Fn(Value)) -> Res {
    match target {
        "load" => args::<NoArgs>(input).and_then(|_| load(paths)),
        "status" => {
            args::<NoArgs>(input)?;
            match ctl::call(paths, &Request::Status, Duration::from_secs(5)) {
                Ok(v) => Ok(json!({"running": true, "status": v})),
                Err(e) if e.not_running() => Ok(json!({"running": false})),
                Err(e) => Err(e.into()),
            }
        }
        "save" => save(paths, args(input)?),
        "probe" => daemon(
            paths,
            Request::Probe {
                rule: args::<RuleArg>(input)?.rule,
            },
        ),
        "resync" => daemon(
            paths,
            Request::Resync {
                rule: args::<RuleArg>(input)?.rule,
            },
        ),
        "fw_apply" => args::<NoArgs>(input).and_then(|_| daemon(paths, Request::FwApply)),
        "test_step" => test_step(paths, args(input)?),
        "inspect_step" => inspect_step(paths, &args(input)?),
        "doctor" => {
            args::<NoArgs>(input)?;
            serde_json::to_value(diag::doctor(&SystemRunner, paths, running(paths))).map_err(|e| e.to_string().into())
        }
        "nat_check" => nat_check(paths, args(input)?),
        "lan_hosts" => {
            args::<NoArgs>(input)?;
            Ok(json!({"hosts": ratatoskr_core::lan::hosts(&SystemRunner)}))
        }
        "logs" => {
            let n = args::<LinesArg>(input)?.lines.unwrap_or(200).min(2000);
            Ok(json!({"lines": ratatoskr_core::log::tail(&paths.log(), n)}))
        }
        "events" => {
            let rule = args::<RuleArg>(input)?.rule;
            let st = State::load(&paths.state()).map_err(|e| Fail::new("state_unreadable", e))?;
            Ok(json!({"events": st.rules.get(&rule).map(|r| r.events.clone()).unwrap_or_default()}))
        }
        "ssh_keygen" => {
            let force = args::<KeygenArg>(input)?.force;
            Ok(json!({"pubkey": crate::ssh::keygen(&SystemRunner, paths, force)?}))
        }
        "ssh_import" => ssh_import(paths, args(input)?),
        "ssh_trust" => ssh_trust(paths, args(input)?),
        "import_lucky" => crate::lucky::import(paths, &args(input)?),
        "test_channel" => test_channel(paths, args(input)?),
        "app_check" => app_check(paths, &args::<AppArg>(input)?.app),
        "plex_link" => plex_link(paths, &args::<AppArg>(input)?.app, progress),
        "ui" => set_ui(args(input)?),
        _ => Err(Fail::new("bad_request", format!("未知请求 {target}"))),
    }
}

fn ssh_import(paths: &Paths, a: ImportArg) -> Res {
    let key = match (a.key_b64, a.key) {
        (Some(b64), None) => crate::ssh::import_b64(&SystemRunner, paths, &b64)?,
        (None, Some(text)) => crate::ssh::import(&SystemRunner, paths, text.as_bytes())?,
        _ => return Err(Fail::new("bad_request", "需要 key_b64（或 key）之一")),
    };
    Ok(json!({"pubkey": key}))
}

/// Without `fingerprint`: the host keys, nothing recorded. With it: the
/// keys recorded if they still match, and the login check.
fn ssh_trust(paths: &Paths, a: TrustArg) -> Res {
    let port = a.port.unwrap_or(22);
    let (stage, v) = match a.fingerprint {
        None => (
            "probe",
            serde_json::to_value(crate::ssh::probe(&SystemRunner, paths, &a.target, port)?),
        ),
        Some(fp) => (
            "trusted",
            serde_json::to_value(crate::ssh::confirm(&SystemRunner, paths, &a.target, port, &fp)?),
        ),
    };
    let mut v = v.map_err(|e| Fail::from(e.to_string()))?;
    v["stage"] = stage.into();
    Ok(v)
}

fn dbus_get(runner: &SystemRunner, key: &str) -> String {
    runner
        .run(&Cmd::new("dbus", &["get", key]).timeout(Duration::from_secs(5)))
        .map(|o| o.stdout.trim().to_owned())
        .unwrap_or_default()
}

/// The page's language and appearance, kept in dbus (not secret).
fn set_ui(a: UiArg) -> Res {
    if !["zh-CN", "en"].contains(&a.lang.as_str()) || !["dark", "light", "system"].contains(&a.mode.as_str()) {
        return Err(Fail::new("bad_request", "语言或外观无效"));
    }
    for (key, value) in [("ratatoskr_ui_lang", &a.lang), ("ratatoskr_ui_mode", &a.mode)] {
        let out = SystemRunner
            .run(&Cmd::new("dbus", &["set", &format!("{key}={value}")]).timeout(Duration::from_secs(5)))
            .map_err(|e| format!("dbus：{e}"))?;
        if !out.success() {
            return Err(format!("dbus：{}", out.summary()).into());
        }
    }
    Ok(json!({"lang": a.lang, "mode": a.mode}))
}

fn config_lock(paths: &Paths) -> Result<lock::Lock, Fail> {
    fsx::ensure_dir(&paths.config_dir, 0o700).map_err(|e| format!("创建配置目录：{e}"))?;
    Ok(lock::acquire(&paths.config_lock(), Duration::from_secs(10))
        .map_err(|e| format!("配置正被别的操作占用，稍后再试：{e}"))?)
}

/// Refuses a write while an install or uninstall runs (call it under the
/// config lock).
fn not_in_maintenance(paths: &Paths) -> Result<(), Fail> {
    if ratatoskr_core::maint::active(paths) {
        return Err(Fail::new(ratatoskr_core::maint::CODE, ratatoskr_core::maint::MESSAGE));
    }
    Ok(())
}

/// The config file and its version, read together under the config lock.
fn load_versioned(paths: &Paths) -> Result<(Config, String), Fail> {
    let _guard = config_lock(paths)?;
    read_versioned(paths)
}

/// [`load_versioned`] for a caller that holds the config lock.
fn read_versioned(paths: &Paths) -> Result<(Config, String), Fail> {
    let version = config::version(paths)?;
    let bytes = fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?;
    let cfg = match &bytes {
        None => Config::default(),
        Some(b) => Config::parse(b)?.0,
    };
    Ok((cfg, version))
}

fn load(paths: &Paths) -> Res {
    let (cfg, version) = load_versioned(paths)?;
    let (ui, secrets) = config::for_ui(&cfg);
    let runner = SystemRunner;
    let enabled = dbus_get(&runner, "ratatoskr_enable") == "1";
    let pubkey = paths
        .ssh_key()
        .exists()
        .then(|| crate::ssh::public_key(&runner, paths).ok())
        .flatten();
    let vars = |c| template::names(c);
    Ok(json!({
        "config": ui,
        "config_version": version,
        "secrets": secrets,
        "redacted": config::redacted(&cfg),
        "scripts": config::scripts(&cfg),
        "enabled": enabled,
        "running": running(paths),
        "version": ratatoskr_core::VERSION,
        "wan": router::wan_interface(&runner, &cfg.general.wan_interface).unwrap_or_default(),
        "auto_wan": router::wan_interface(&runner, "").unwrap_or_default(),
        "ssh_pubkey": pubkey,
        "ui": {"lang": dbus_get(&runner, "ratatoskr_ui_lang"), "mode": dbus_get(&runner, "ratatoskr_ui_mode")},
        "lan_ip": router::nvram(&runner, "lan_ipaddr").unwrap_or_default(),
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

/// Asks the daemon to reload. `reloaded`: `true`, `false` (not running)
/// or the error text; `restarted`: the sessions it started; the error code.
fn reload_full(paths: &Paths) -> (Value, Value, String) {
    match ctl::call(paths, &Request::Reload, Duration::from_secs(30)) {
        Ok(data) => (
            json!(true),
            data.map_or_else(|| json!([]), |d| d["restarted"].clone()),
            String::new(),
        ),
        Err(e) if e.not_running() => (json!(false), json!([]), String::new()),
        Err(e) => (json!(e.to_string()), json!([]), e.code().to_owned()),
    }
}

/// [`reload_full`] as a `reloaded` value (and `reload_code` when it failed).
pub(crate) fn reload(paths: &Paths) -> Value {
    let (reloaded, _, code) = reload_full(paths);
    if code.is_empty() {
        reloaded
    } else {
        json!({"error": reloaded, "code": code})
    }
}

/// The device keys a page sent: only `plex_link` stores one.
fn device_key_issues(cfg: &Config) -> Vec<config::Issue> {
    let linked = config::plex_device_keys(cfg);
    cfg.apps
        .iter()
        .enumerate()
        .filter(|(_, a)| linked.contains(&a.id))
        .map(|(i, _)| config::Issue {
            path: format!("apps.{i}.device_key"),
            code: "read_only",
            line: None,
        })
        .collect()
}

fn save(paths: &Paths, a: SaveArg) -> Res {
    let mut new: Config =
        serde_json::from_value(a.config).map_err(|e| Fail::new("bad_request", format!("配置格式不对：{e}")))?;
    let version = {
        let _guard = config_lock(paths)?;
        not_in_maintenance(paths)?;
        // The version the page saw: before a pending conversion.
        let current = config::version(paths)?;
        let refused = |code: &str| json!({"saved": false, "conflict": true, "code": code, "config_version": current});
        match a.base_version.as_deref() {
            None => return Ok(refused("version_required")),
            Some(base) if base != current => return Ok(refused("config_conflict")),
            Some(_) => {}
        }
        let issues = device_key_issues(&new);
        if !issues.is_empty() {
            return Ok(json!({"saved": false, "issues": issues, "config_version": current}));
        }
        config::upgrade_config(paths, "")?;
        let old = Config::load(&paths.config())?;
        let how = config::Merge {
            clear: &a.clear,
            fresh: &a.fresh,
            keep: &a.keep,
            renamed: &a.renamed,
        };
        // A stored secret whose target changed is entered again, never
        // carried; a page from an older version sends its own schema.
        let mut issues = config::merge_secrets(&mut new, &old, how);
        issues.extend(config::validate(&new));
        if !issues.is_empty() {
            return Ok(json!({"saved": false, "issues": issues, "config_version": config::version(paths)?}));
        }
        let how = config::Write {
            by: "save",
            fresh: &a.fresh,
        };
        config::write_config(paths, &new, how)?
    };
    // `restarted`: the sessions the reload started, for the page to follow.
    let (reloaded, restarted, code) = reload_full(paths);
    let mut out = json!({"saved": true, "config_version": version, "reloaded": reloaded, "restarted": restarted});
    if !code.is_empty() {
        out["reload_code"] = code.into();
    }
    Ok(out)
}

/// Why a test did not run: `version_required` or `config_conflict`, and
/// the version saved now.
type Refusal = (&'static str, String);

/// The config file as the page showed it: read under the config lock
/// while its version is still `seen`. `Err(refusal)`: the page sent no
/// version (`version_required`) or another file is saved now
/// (`config_conflict`); nothing ran.
fn confirmed(paths: &Paths, seen: Option<&str>) -> Result<Result<Option<Vec<u8>>, Refusal>, Fail> {
    let _guard = config_lock(paths)?;
    let current = config::version(paths)?;
    match seen {
        None => return Ok(Err(("version_required", current))),
        Some(v) if v != current => return Ok(Err(("config_conflict", current))),
        Some(_) => {}
    }
    Ok(Ok(
        fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?
    ))
}

/// Runs one saved step once, as the page confirmed it: the daemon runs it
/// only while it and the file still hold that config (see
/// [`Request::TestStep`]). A changed config answers
/// `{"tested": false, "conflict": true, "code", "config_version"}`.
fn test_step(paths: &Paths, a: TestStepArg) -> Res {
    let refused = |code: &str, version: String| json!({"tested": false, "conflict": true, "code": code, "config_version": version});
    let sha = match confirmed(paths, a.config_version.as_deref())? {
        Ok(data) => data.as_deref().map(config::sha256_hex).unwrap_or_default(),
        Err((code, version)) => return Ok(refused(code, version)),
    };
    match crate::run_test_step(paths, &a.rule, &a.step, sha) {
        Ok(r) => serde_json::to_value(r).map_err(|e| Fail::from(e.to_string())),
        Err(f) if f.code == "config_conflict" => {
            let version = {
                let _guard = config_lock(paths)?;
                config::version(paths)?
            };
            Ok(refused("config_conflict", version))
        }
        Err(f) => Err(f),
    }
}

/// Sends a test message through one saved channel, marked as a test, as
/// the page confirmed it. A changed config answers
/// `{"sent": false, "conflict": true, "code", "config_version"}`.
fn test_channel(paths: &Paths, a: ChannelArg) -> Res {
    let cfg = match confirmed(paths, a.config_version.as_deref())? {
        Ok(None) => Config::default(),
        Ok(Some(data)) => Config::parse(&data)?.0,
        Err((code, version)) => {
            return Ok(json!({"sent": false, "conflict": true, "code": code, "config_version": version}));
        }
    };
    let id = a.channel.as_str();
    let ch = cfg
        .channel(id)
        .ok_or_else(|| Fail::new("no_channel", "通知方式不存在，可能已经删除"))?;
    let mut vars = template::Vars::default();
    vars.set("time", ratatoskr_core::time::rfc3339(ratatoskr_core::time::now()));
    let mut msg = Message {
        title: "Ratatoskr 测试通知".into(),
        body: format!(
            "收到这条，说明「{}」可以用了。",
            if ch.name.is_empty() { &ch.id } else { &ch.name }
        ),
        data: json!({"event": "test", "time": vars.get("time")}),
        vars,
        carried: actions::Carried::default(),
    };
    actions::mark_test(&mut msg);
    let secrets = config::secret_values(&cfg);
    actions::send(&Http::new(), &ch.kind, &msg, Duration::from_secs(20))
        .map(|m| json!({"sent": true, "message": m}))
        .map_err(|e| config::scrub(&e, &secrets).into())
}

/// The pause generation of a paused connection, from the daemon.
fn pause_gen(paths: &Paths, id: &str) -> Option<u64> {
    let st = ctl::call(paths, &Request::Status, Duration::from_secs(5))
        .ok()
        .flatten()?;
    st["apps"]
        .as_array()?
        .iter()
        .find(|a| a["id"] == id && a["paused"] == true)?["pause_gen"]
        .as_u64()
}

/// Read-only check of one saved app connection. A passing auth step
/// resumes a paused connection: the pause seen before the check, never a
/// newer one, and only while the connection is still the one checked (same
/// settings, not deleted and made again).
fn app_check(paths: &Paths, id: &str) -> Res {
    let (cfg, app_gen) = (
        Config::load(&paths.config())?,
        config::app_gen(&config::read_rev(paths), id),
    );
    let app = cfg
        .app(id)
        .ok_or_else(|| Fail::new("no_app", "应用连接不存在，可能已经删除"))?;
    let paused = pause_gen(paths, id);
    let mut check = apps::check(&Http::new(), app, Duration::from_secs(10));
    let unchanged = || {
        let now = load_versioned(paths).ok();
        now.is_some_and(|(c, _)| c.app(id) == Some(app)) && config::app_gen(&config::read_rev(paths), id) == app_gen
    };
    if check.auth_ok()
        && let Some(gen_seen) = paused
        && unchanged()
    {
        let req = Request::Resume {
            app: id.to_owned(),
            pause_gen: Some(gen_seen),
        };
        check.resumed = ctl::call(paths, &req, Duration::from_secs(5))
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
    serde_json::to_value(check).map_err(|e| e.to_string().into())
}

/// What a Plex link is for: the connection (its ID and generation, so a
/// connection made again under the ID is another one), its URL, device key
/// and manual token when it began, and the link's own token (a newer link
/// of the same connection replaces it).
struct LinkJob {
    app: String,
    app_gen: u64,
    url: String,
    had_key: String,
    had_token: String,
    token: String,
}

fn link_file(paths: &Paths, app: &str) -> std::path::PathBuf {
    paths.run_dir.join(format!("plex-link-{app}"))
}

/// Registers a link under the config lock: what it is for, and its token
/// in the run directory (the newest link of a connection holds).
fn start_link(paths: &Paths, id: &str) -> Result<LinkJob, Fail> {
    let _guard = config_lock(paths)?;
    let (cfg, _) = read_versioned(paths)?;
    let app = cfg
        .app(id)
        .ok_or_else(|| Fail::new("no_app", "应用连接不存在，可能已经删除"))?;
    let config::AppKind::Plex {
        url,
        device_key,
        token: manual,
        ..
    } = &app.kind
    else {
        return Err(Fail::new("bad_request", "这个连接不是 Plex"));
    };
    let id_bytes = ratatoskr_stun::probe::transaction_id().map_err(|e| format!("随机数：{e}"))?;
    let token: String = id_bytes.iter().map(|b| format!("{b:02x}")).collect();
    fsx::ensure_dir(&paths.run_dir, 0o700).map_err(|e| format!("创建运行目录：{e}"))?;
    fsx::write_atomic(&link_file(paths, id), token.as_bytes(), 0o600).map_err(|e| format!("记录关联：{e}"))?;
    Ok(LinkJob {
        app: id.to_owned(),
        app_gen: config::app_gen(&config::read_rev(paths), id),
        url: url.clone(),
        had_key: device_key.clone(),
        had_token: manual.clone(),
        token,
    })
}

/// Links a saved Plex connection to plex.tv (async): reports the PIN as
/// progress, waits until the user enters it at plex.tv/link, then stores the
/// device key. A stored key is reused, so plex.tv keeps one device for it.
fn plex_link(paths: &Paths, id: &str, progress: &dyn Fn(Value)) -> Res {
    let job = start_link(paths, id)?;
    let (stored, dev) = if job.had_key.is_empty() {
        plextv::Device::generate()?
    } else {
        (job.had_key.clone(), plextv::Device::from_key(&job.had_key)?)
    };
    let http = Http::new();
    let timeout = Duration::from_secs(15);
    let pin = plextv::create_pin(&http, &dev, timeout).map_err(|f| Fail::new(f.code, f.message))?;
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
            return Err(Fail::new("link_expired", "关联码已过期，请重新关联"));
        }
        match plextv::pin_linked(&http, &dev, pin.id, timeout) {
            Ok(true) => break,
            Ok(false) => progress(shown.clone()),
            Err(f) if f.class == apps::Class::Offline => progress(shown.clone()),
            Err(f) if f.code == "not_found" => return Err(Fail::new("link_expired", "关联码已过期，请重新关联")),
            Err(f) => return Err(Fail::new(f.code, f.message)),
        }
    }
    let version = store_device_key(paths, &job, &stored)?;
    Ok(json!({"linked": true, "config_version": version, "reloaded": reload(paths)}))
}

/// Stores the device key under the config lock if the link still holds:
/// no newer link of the connection began, and the connection is the same
/// one (not deleted and made again) with the URL, device key and manual
/// token it had when the link began. The key replaces the manual token in
/// the same write. Returns the new version.
fn store_device_key(paths: &Paths, job: &LinkJob, key: &str) -> Result<String, Fail> {
    let _guard = config_lock(paths)?;
    let mine = fsx::read_optional(&link_file(paths, &job.app))
        .ok()
        .flatten()
        .is_some_and(|t| t == job.token.as_bytes());
    if !mine {
        return Err(Fail::new("link_superseded", "这个连接已开始新的关联，本次结果作废"));
    }
    not_in_maintenance(paths)?;
    config::upgrade_config(paths, "")?;
    let (mut cfg, _) = read_versioned(paths)?;
    let conflict = |why: &str| Fail::new("link_conflict", format!("{why}，本次关联结果没有保存"));
    if config::app_gen(&config::read_rev(paths), &job.app) != job.app_gen {
        return Err(conflict("关联期间连接被删除后重建"));
    }
    let app = cfg
        .apps
        .iter_mut()
        .find(|a| a.id == job.app)
        .ok_or_else(|| conflict("关联期间连接被删除"))?;
    let config::AppKind::Plex {
        url,
        device_key,
        token: manual,
        ..
    } = &mut app.kind
    else {
        return Err(conflict("关联期间连接类型被修改"));
    };
    if *url != job.url || *device_key != job.had_key {
        return Err(conflict("关联期间连接的地址或设备密钥被修改"));
    }
    if *manual != job.had_token {
        return Err(conflict("关联期间手动令牌被修改"));
    }
    key.clone_into(device_key);
    manual.clear();
    if !config::validate(&cfg).is_empty() {
        return Err(Fail::new("invalid_config", "配置校验未通过，设备密钥没有保存"));
    }
    let how = config::Write {
        by: "plex_link",
        fresh: &[],
    };
    let version = config::write_config(paths, &cfg, how)?;
    let _ = std::fs::remove_file(link_file(paths, &job.app));
    Ok(version)
}

/// The text of one saved script step, on request: the page gets every
/// script blank (see `config::redacted`). Stored secrets of other fields
/// are masked.
fn inspect_step(paths: &Paths, a: &StepArg) -> Res {
    let (cfg, version) = load_versioned(paths)?;
    let step = cfg
        .rule(&a.rule)
        .and_then(|r| r.steps.iter().find(|s| s.id == a.step))
        .ok_or_else(|| Fail::new("no_step", "步骤不存在"))?;
    let config::StepKind::Script { script } = &step.kind else {
        return Err(Fail::new("bad_request", "只能查看脚本步骤"));
    };
    let secrets = config::secret_values(&cfg);
    Ok(json!({"script": config::scrub(script, &secrets), "review": step.review, "config_version":version}))
}

fn nat_check(paths: &Paths, a: NatArg) -> Res {
    let cfg = Config::load(&paths.config())?;
    let wan = router::wan_interface(&SystemRunner, &cfg.general.wan_interface)
        .map_err(|e| format!("读不出外网接口，到「设置」里填写：{e}"))?;
    let rep = diag::nat_check(
        a.proto.unwrap_or(config::Proto::Udp),
        (!wan.is_empty()).then_some(wan),
        a.port,
        &cfg.general.stun_servers,
        Duration::from_secs(3),
    );
    serde_json::to_value(rep).map_err(|e| e.to_string().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(name: &str) -> Paths {
        let root = std::path::PathBuf::from(format!("/tmp/rtk-rpc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Paths::under(&root);
        for d in [&p.config_dir, &p.run_dir, &p.upload_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        p
    }

    fn sample() -> Value {
        json!({
            "schema": 2,
            "channels": [{"id": "w", "type": "webhook", "url": "http://127.0.0.1:9/", "method": "POST",
                          "headers": [{"name": "X-Key", "value": "s3cret-value", "secret": true}]}],
            "apps": [{"id": "px", "type": "plex", "url": "http://127.0.0.1:32400"}]
        })
    }

    #[test]
    fn inputs_are_typed() {
        let p = paths("typed");
        let e = handle(&p, "probe", &json!({"rule": "a", "extra": 1}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        let e = handle(&p, "nat_check", &json!({"proto": "sctp"}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        let e = handle(&p, "nat_check", &json!({"port": 70000}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        let e = handle(&p, "save", &json!({"config": {}, "clear": "x"}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        let e = handle(&p, "nope", &Value::Null, &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        let e = handle(&p, "lan_hosts", &json!({"subnet": "x"}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "bad_request");
        // Whatever this machine has, the reply is a list.
        let out = handle(&p, "lan_hosts", &Value::Null, &|_| {}).unwrap();
        assert!(out["hosts"].is_array(), "{out}");
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    /// The sample's secret header row, kept blank by the page.
    const KEEP: [&str; 1] = ["channels/w/headers/X-Key"];

    fn put(p: &Paths, cfg: &Config) -> String {
        let how = config::Write { by: "save", fresh: &[] };
        config::write_config(p, cfg, how).unwrap()
    }

    #[test]
    fn a_save_over_a_newer_file_is_a_conflict() {
        let p = paths("conflict");
        let cfg: Config = serde_json::from_value(sample()).unwrap();
        cfg.save(&p.config()).unwrap();
        let (_, v1) = load_versioned(&p).unwrap();
        let (ui, _) = config::for_ui(&cfg);
        let mut page = serde_json::to_value(&ui).unwrap();
        page["channels"][0]["name"] = "Hook".into();
        let out = save(
            &p,
            args(&json!({"config": page, "base_version": v1, "keep": KEEP})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["saved"], true);
        let v2 = out["config_version"].as_str().unwrap().to_owned();
        assert_ne!(v1, v2);
        // The secret came back from the stored file.
        assert!(std::fs::read_to_string(p.config()).unwrap().contains("s3cret-value"));
        // A page still holding v1 is refused, and the file stays.
        let before = std::fs::read(p.config()).unwrap();
        let out = save(
            &p,
            args(&json!({"config": page, "base_version": v1, "keep": KEEP})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            (&out["saved"], &out["conflict"], &out["code"]),
            (&json!(false), &json!(true), &json!("config_conflict"))
        );
        assert_eq!(out["config_version"], v2);
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        // So is a save without a base version.
        let out = save(&p, args(&json!({"config": page})).unwrap()).unwrap();
        assert_eq!(
            (&out["saved"], &out["code"]),
            (&json!(false), &json!("version_required"))
        );
        assert_eq!(out["config_version"], v2);
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        // Saving the same content again gives a new version.
        let out = save(
            &p,
            args(&json!({"config": page, "base_version": v2, "keep": KEEP})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["saved"], true);
        assert_ne!(out["config_version"], v2);
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_secret_for_another_target_is_entered_again() {
        let p = paths("reenter");
        let cfg: Config = serde_json::from_value(sample()).unwrap();
        let v = put(&p, &cfg);
        let (ui, _) = config::for_ui(&cfg);
        let mut page = serde_json::to_value(&ui).unwrap();
        // The page enters a new webhook URL on another host and leaves
        // the secret header blank.
        page["channels"][0]["url"] = "http://127.0.0.2:9/".into();
        let before = std::fs::read(p.config()).unwrap();
        let out = save(
            &p,
            args(&json!({"config": page, "base_version": v, "keep": KEEP})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["saved"], false);
        assert_eq!(out["issues"][0]["code"], "secret_reenter");
        assert_eq!(out["issues"][0]["path"], "channels.0.headers.0.value");
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn writers_wait_out_an_install() {
        let p = paths("maint");
        let cfg: Config = serde_json::from_value(sample()).unwrap();
        let v = put(&p, &cfg);
        let (ui, _) = config::for_ui(&cfg);
        let page = serde_json::to_value(&ui).unwrap();
        // An install holds the lock (its owner file is not written yet).
        std::fs::create_dir_all(p.run_dir.join("install.lock")).unwrap();
        let e = save(&p, args(&json!({"config": page, "base_version": v})).unwrap()).unwrap_err();
        assert_eq!(e.code, "bridge_maintenance");
        let job = LinkJob {
            app: "px".into(),
            app_gen: 1,
            url: "http://127.0.0.1:32400".into(),
            had_key: String::new(),
            had_token: String::new(),
            token: "t".into(),
        };
        std::fs::write(link_file(&p, "px"), "t").unwrap();
        let (key, _) = plextv::Device::generate().unwrap();
        assert_eq!(store_device_key(&p, &job, &key).unwrap_err().code, "bridge_maintenance");
        std::fs::remove_dir_all(p.run_dir.join("install.lock")).unwrap();
        let out = save(
            &p,
            args(&json!({"config": page, "base_version": v, "keep": KEEP})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["saved"], true);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_page_cannot_set_a_device_key() {
        let p = paths("devkey");
        let cfg: Config = serde_json::from_value(sample()).unwrap();
        let v = put(&p, &cfg);
        let before = std::fs::read(p.config()).unwrap();
        let mut page = sample();
        page["apps"][0]["device_key"] = "forged".into();
        let out = save(&p, args(&json!({"config": page, "base_version": v})).unwrap()).unwrap();
        assert_eq!(out["saved"], false);
        assert_eq!(out["issues"][0]["path"], "apps.0.device_key");
        assert_eq!(out["issues"][0]["code"], "read_only");
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    fn plex(cfg: &mut Config) -> (&mut String, &mut String) {
        let config::AppKind::Plex { url, token, .. } = &mut cfg.apps[0].kind else {
            panic!()
        };
        (url, token)
    }

    #[test]
    fn a_plex_link_stores_its_key_only_while_it_holds() {
        let p = paths("link");
        let mut cfg: Config = serde_json::from_value(sample()).unwrap();
        *plex(&mut cfg).1 = "manual-token".into();
        put(&p, &cfg);
        let (key, _) = plextv::Device::generate().unwrap();
        let job = start_link(&p, "px").unwrap();
        // A newer link of the same connection takes over.
        let newer = start_link(&p, "px").unwrap();
        assert_eq!(store_device_key(&p, &job, &key).unwrap_err().code, "link_superseded");
        // A new URL while linking: refused.
        let mut moved = cfg.clone();
        *plex(&mut moved).0 = "http://127.0.0.1:32401".into();
        put(&p, &moved);
        assert_eq!(store_device_key(&p, &newer, &key).unwrap_err().code, "link_conflict");
        // A manual token entered while linking: refused, and kept.
        put(&p, &cfg);
        let job = start_link(&p, "px").unwrap();
        let mut typed = cfg.clone();
        *plex(&mut typed).1 = "typed-later".into();
        put(&p, &typed);
        assert_eq!(store_device_key(&p, &job, &key).unwrap_err().code, "link_conflict");
        assert!(std::fs::read_to_string(p.config()).unwrap().contains("typed-later"));
        // Deleted and made again with the same settings: another connection.
        put(&p, &cfg);
        let job = start_link(&p, "px").unwrap();
        let mut gone = cfg.clone();
        gone.apps.clear();
        put(&p, &gone);
        put(&p, &cfg);
        assert_eq!(store_device_key(&p, &job, &key).unwrap_err().code, "link_conflict");
        // Other edits are fine; the key replaces the manual token.
        let again = start_link(&p, "px").unwrap();
        let mut renamed = cfg.clone();
        renamed.channels[0].name = "again".into();
        put(&p, &renamed);
        let v = store_device_key(&p, &again, &key).unwrap();
        let (stored, now) = load_versioned(&p).unwrap();
        assert_eq!(v, now);
        assert!(matches!(&stored.apps[0].kind,
            config::AppKind::Plex { device_key, token, .. } if *device_key == key && token.is_empty()));
        assert_eq!(stored.channels[0].name, "again");
        assert!(!link_file(&p, "px").exists());
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_script_for_review_is_shown_on_request_only() {
        let p = paths("inspect");
        let mut v = sample();
        v["rules"] = json!([{"id": "r", "proto": "tcp", "local_port": 41001,
            "steps": [{"id": "lucky-script", "type": "script", "stage": "sync", "enabled": false,
                       "review": true, "script": "curl -H 'X-Key: s3cret-value' http://x/{{port}}"}]}]);
        let cfg: Config = serde_json::from_value(v).unwrap();
        put(&p, &cfg);
        let loaded = handle(&p, "load", &Value::Null, &|_| {}).unwrap();
        assert_eq!(loaded["redacted"], json!(["rules/r/steps/lucky-script/script"]));
        assert_eq!(loaded["config"]["rules"][0]["steps"][0]["script"], "");
        let out = handle(
            &p,
            "inspect_step",
            &json!({"rule": "r", "step": "lucky-script"}),
            &|_| {},
        )
        .unwrap();
        assert_eq!(out["review"], true);
        assert_eq!(out["script"], "curl -H 'X-Key: ***' http://x/{{port}}");
        let e = handle(&p, "inspect_step", &json!({"rule": "r", "step": "x"}), &|_| {}).unwrap_err();
        assert_eq!(e.code, "no_step");
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    /// Once confirmed (`review` false), a script still never comes back
    /// in a load; `inspect_step` shows it, and a save that leaves it blank
    /// keeps it.
    #[test]
    fn a_confirmed_script_stays_off_the_page() {
        let p = paths("confirmed");
        let mut v = sample();
        v["rules"] = json!([{"id": "r", "proto": "tcp", "local_port": 41001,
            "steps": [{"id": "s", "type": "script", "stage": "sync", "review": true,
                       "script": "curl -H 'X-Pass: inline-pass-1' http://x/{{port}}"}]}]);
        let cfg: Config = serde_json::from_value(v).unwrap();
        let mut version = put(&p, &cfg);
        // The page confirms the script, then saves something unrelated.
        for edit in ["confirm", "rename"] {
            let loaded = handle(&p, "load", &Value::Null, &|_| {}).unwrap();
            assert!(!loaded.to_string().contains("inline-pass-1"), "{edit}: {loaded}");
            assert_eq!(loaded["redacted"], json!(["rules/r/steps/s/script"]));
            let script = &loaded["scripts"][0];
            assert_eq!(script["path"], "rules/r/steps/s/script");
            assert_eq!(
                script["size"],
                "curl -H 'X-Pass: inline-pass-1' http://x/{{port}}".len()
            );
            let mut page = loaded["config"].clone();
            if edit == "confirm" {
                page["rules"][0]["steps"][0]["review"] = false.into();
            } else {
                assert_eq!(script["review"], false);
                page["rules"][0]["name"] = "R".into();
            }
            let out = save(
                &p,
                args(&json!({"config": page, "base_version": version, "keep": KEEP})).unwrap(),
            )
            .unwrap();
            assert_eq!(out["saved"], true, "{edit}: {out}");
            version = out["config_version"].as_str().unwrap().to_owned();
            assert!(
                std::fs::read_to_string(p.config()).unwrap().contains("inline-pass-1"),
                "{edit}"
            );
        }
        let out = handle(&p, "inspect_step", &json!({"rule": "r", "step": "s"}), &|_| {}).unwrap();
        assert_eq!(
            (&out["script"], &out["review"]),
            (
                &json!("curl -H 'X-Pass: inline-pass-1' http://x/{{port}}"),
                &json!(false)
            )
        );
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn inspect_masks_short_and_overlapping_secrets() {
        let p = paths("short-inspect");
        let mut v = sample();
        v["channels"] = json!([{"id":"hook","type":"webhook","url":"https://example.test","headers":[
          {"name":"X-A","secret":true,"value":"abc"},{"name":"X-B","secret":true,"value":"abcXYZ"},
          {"name":"X-C","secret":true,"value":"字"},{"name":"X-D","secret":true,"value":"!"},{"name":"X-E","secret":true,"value":"é"}]}]);
        v["rules"] = json!([{"id":"r","proto":"tcp","local_port":41001,"steps":[{"id":"s","type":"script","stage":"sync","script":"abcXYZ abc 字 ! é"}]}]);
        let version = put(&p, &serde_json::from_value(v).unwrap());
        let out = handle(&p, "inspect_step", &json!({"rule":"r","step":"s"}), &|_| {}).unwrap();
        assert_eq!(out["script"], "*** *** *** *** ***");
        assert_eq!(out["config_version"], version);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    /// A blank secret header row needs the page's word: kept, new or
    /// cleared. A row deleted and made again under the same name is new
    /// and inherits nothing.
    #[test]
    fn secret_header_rows_need_a_word_from_the_page() {
        let p = paths("rows");
        let cfg: Config = serde_json::from_value(sample()).unwrap();
        let v = put(&p, &cfg);
        let (ui, _) = config::for_ui(&cfg);
        let page = serde_json::to_value(&ui).unwrap();
        let before = std::fs::read(p.config()).unwrap();
        let out = save(&p, args(&json!({"config": page, "base_version": v})).unwrap()).unwrap();
        assert_eq!(out["saved"], false);
        assert_eq!(
            (&out["issues"][0]["code"], &out["issues"][0]["path"]),
            (&json!("secret_ambiguous"), &json!("channels.0.headers.0.value"))
        );
        assert_eq!(std::fs::read(p.config()).unwrap(), before);
        let fresh = json!({"config": page, "base_version": v, "fresh": KEEP});
        let out = save(&p, args(&fresh).unwrap()).unwrap();
        assert_eq!(out["saved"], true, "{out}");
        assert!(!std::fs::read_to_string(p.config()).unwrap().contains("s3cret-value"));
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    /// A router where every command fails: no chain, no NVRAM.
    struct NoRouter;

    impl Runner for NoRouter {
        fn run(&self, _: &Cmd) -> std::io::Result<ratatoskr_sys::Output> {
            Ok(ratatoskr_sys::Output {
                code: Some(1),
                ..ratatoskr_sys::Output::default()
            })
        }
    }

    #[test]
    fn page_and_command_line_test_a_step_through_the_daemon() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let p = paths("teststep");
        let ask = |p: &Paths| {
            let (_, v) = load_versioned(p).unwrap();
            handle(
                p,
                "test_step",
                &json!({"rule": "r", "step": "s", "config_version": v}),
                &|_| {},
            )
            .unwrap_err()
        };
        assert_eq!(ask(&p).code, "not_running");
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg: Config = serde_json::from_value(json!({
            "schema": 2,
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": port,
                       "stun_servers": ["127.0.0.1:9"],
                       "steps": [{"id": "s", "type": "script", "stage": "publish", "script": "true"}]}]
        }))
        .unwrap();
        put(&p, &cfg);
        let stop = Arc::new(AtomicBool::new(false));
        let (dp, ds) = (p.clone(), Arc::clone(&stop));
        let daemon = std::thread::spawn(move || ratatoskr_core::daemon::run(dp, Arc::new(NoRouter), ds));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(ctl::call(&p, &Request::Ping, Duration::from_secs(5)), Ok(Some(d)) if d["phase"] == "running") {
            assert!(Instant::now() < deadline, "the daemon did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        // The session has no mapping: both ways meet the daemon's gate.
        assert_eq!(ask(&p).code, "no_mapping");
        let sha = config::sha256_hex(&std::fs::read(p.config()).unwrap());
        assert_eq!(
            crate::run_test_step(&p, "r", "s", sha.clone()).unwrap_err().code,
            "no_mapping"
        );
        // A saved file the daemon has not loaded: not tested on old settings.
        let mut text = std::fs::read(p.config()).unwrap();
        text.push(b'\n');
        std::fs::write(p.config(), text).unwrap();
        assert_eq!(ask(&p).code, "config_stale");
        // The file changed after the caller confirmed it.
        assert_eq!(
            crate::run_test_step(&p, "r", "s", sha).unwrap_err().code,
            "config_conflict"
        );
        ctl::call(&p, &Request::Stop, Duration::from_secs(5)).unwrap();
        daemon.join().unwrap().unwrap();
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    /// A loopback HTTP server answering 200; counts the requests.
    fn counting_server() -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&hits);
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 8192];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        (port, hits)
    }

    #[test]
    fn a_test_runs_only_the_config_the_page_confirmed() {
        use std::sync::atomic::Ordering;
        let p = paths("pinned");
        let (port, hits) = counting_server();
        let cfg: Config = serde_json::from_value(json!({
            "schema": 2,
            "channels": [{"id": "w", "type": "webhook", "url": format!("http://127.0.0.1:{port}/old"), "method": "POST"}],
            "rules": [{"id": "r", "enabled": true, "proto": "udp", "local_port": 41000,
                       "steps": [{"id": "h", "type": "http", "stage": "publish", "method": "POST",
                                  "url": format!("http://127.0.0.1:{port}/old")}]}]
        }))
        .unwrap();
        let seen = put(&p, &cfg);
        // Another page saves the same IDs with a new target.
        let mut other = cfg.clone();
        if let config::ChannelKind::Webhook { url, .. } = &mut other.channels[0].kind {
            *url = format!("http://127.0.0.1:{port}/new");
        }
        let now = put(&p, &other);
        assert_ne!(now, seen);
        let call = |target: &str, args: Value| handle(&p, target, &args, &|_| {}).unwrap();
        for (target, args, flag) in [
            ("test_step", json!({"rule": "r", "step": "h"}), "tested"),
            ("test_channel", json!({"channel": "w"}), "sent"),
        ] {
            let out = call(target, args.clone());
            assert_eq!(
                (&out[flag], &out["conflict"], &out["code"], &out["config_version"]),
                (&json!(false), &json!(true), &json!("version_required"), &json!(now)),
                "{target}"
            );
            let mut stale = args;
            stale["config_version"] = json!(seen);
            let out = call(target, stale);
            assert_eq!(
                (&out[flag], &out["code"], &out["config_version"]),
                (&json!(false), &json!("config_conflict"), &json!(now)),
                "{target}"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing went out");
        // The version the page has now sends to what it shows.
        let out = call("test_channel", json!({"channel": "w", "config_version": now}));
        assert_eq!(out["sent"], true, "{out}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }
}
