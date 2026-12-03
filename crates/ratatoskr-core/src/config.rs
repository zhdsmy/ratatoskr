//! The configuration file `config.json` (schema 2): global settings,
//! global notifications, notification channels, app connections and rules
//! with their steps. A schema 1 file is converted when it is loaded
//! ([`upgrade`]).
//!
//! Secrets (Bark key, Telegram token, webhook URL, gist token, headers
//! marked secret, app passwords and tokens) live only here. The page gets a copy with every secret
//! blanked plus the list of secret paths that are set; on save, a blank
//! secret keeps the stored value unless its path is in `clear`.

use std::collections::{BTreeMap, HashSet};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::template;

pub const SCHEMA: u32 = 2;

/// Public STUN servers that answer Binding over both TCP and UDP.
pub const DEFAULT_STUN_SERVERS: &[&str] = &[
    "fwa.lifesizecloud.com:3478",
    "global.turn.twilio.com:3478",
    "turn.cloudflare.com:3478",
    "stun.voip.blackberry.com:3478",
    "stun.radiojar.com:3478",
    "stun.isp.net.au:3478",
    "stun.nextcloud.com:3478",
    "stun.freeswitch.org:3478",
];
/// HTTP servers that keep a TCP mapping open (`host[:port]`, port 80).
pub const DEFAULT_KEEPALIVE_HOSTS: &[&str] = &["www.qq.com", "www.baidu.com"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub schema: u32,
    #[serde(default)]
    pub general: General,
    #[serde(default)]
    pub notify: Notify,
    #[serde(default)]
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub apps: Vec<App>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            general: General::default(),
            notify: Notify::default(),
            channels: Vec::new(),
            apps: Vec::new(),
            rules: Vec::new(),
        }
    }
}

/// Global notification settings: the default channels and the system
/// notifications (failure and recovery, STUN down and up).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify {
    /// Default channel IDs: for notify steps without their own channel and
    /// for the alerts of rules that follow the global setting.
    pub channels: Vec<String>,
    /// A step or the DNAT switch failed, and the recovery after it.
    pub failure: bool,
    /// No mapping for `down_after` seconds.
    pub down: bool,
    /// A mapping again after a `down` notification.
    pub up: bool,
    pub down_after: u32,
    pub templates: Templates,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            failure: true,
            down: true,
            up: true,
            down_after: 300,
            templates: Templates::default(),
        }
    }
}

/// One template per message kind; empty fields use the built-in text.
/// `success` is the default of notify steps and of recovery messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Templates {
    pub success: Template,
    pub failure: Template,
    pub down: Template,
    pub up: Template,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Template {
    pub title: String,
    pub body: String,
}

/// A connection to a downstream app whose port follows the mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub kind: AppKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AppKind {
    Qbittorrent {
        /// `http(s)://host:port` of the WebUI.
        url: String,
        /// WebUI API key (qBittorrent 5.2 and later), sent as a bearer
        /// token. Set: `username` and `password` are not used.
        #[serde(default)]
        api_key: String,
        /// Empty (and no key): the router is in the WebUI auth whitelist.
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        #[serde(default = "interval_short")]
        interval: u32,
    },
    Plex {
        url: String,
        /// Optional: the router may be in `allowedNetworks` instead.
        #[serde(default)]
        token: String,
        /// plex.tv device key (Ed25519 PKCS#8, base64), stored once the
        /// device is linked. Set: the token comes from plex.tv and `token`
        /// is not used.
        #[serde(default)]
        device_key: String,
        #[serde(default = "interval_short")]
        interval: u32,
    },
    Downloadstation {
        /// DSM `http(s)://host:port`.
        url: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        /// HTTPS: verify the certificate for this name with the bundled roots.
        #[serde(default)]
        tls_name: String,
        /// HTTPS: accept only this SPKI SHA-256 (64 lowercase hex digits).
        #[serde(default)]
        fingerprint: String,
        #[serde(default = "interval_long")]
        interval: u32,
    },
}

const fn interval_short() -> u32 {
    600
}
const fn interval_long() -> u32 {
    1800
}

impl AppKind {
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Qbittorrent { .. } => "qbittorrent",
            Self::Plex { .. } => "plex",
            Self::Downloadstation { .. } => "downloadstation",
        }
    }

    /// Default reconciliation interval per type, for the page.
    #[must_use]
    pub const fn default_interval(type_name: &str) -> u32 {
        match type_name.as_bytes() {
            b"downloadstation" => interval_long(),
            _ => interval_short(),
        }
    }

    /// Does the app listen on the public port itself (so the rule must
    /// `follow`)? Otherwise it only publishes it (the rule is `fixed`).
    #[must_use]
    pub const fn listens(&self) -> bool {
        !matches!(self, Self::Plex { .. })
    }

    /// Does using the connection need a set clock (TLS, or signed
    /// plex.tv requests)?
    #[must_use]
    pub fn needs_clock(&self) -> bool {
        self.url().starts_with("https://") || matches!(self, Self::Plex { device_key, .. } if !device_key.is_empty())
    }

    #[must_use]
    pub fn url(&self) -> &str {
        match self {
            Self::Qbittorrent { url, .. } | Self::Plex { url, .. } | Self::Downloadstation { url, .. } => url,
        }
    }

    /// Reconciliation interval in seconds; 0 is off.
    #[must_use]
    pub const fn interval(&self) -> u32 {
        match self {
            Self::Qbittorrent { interval, .. }
            | Self::Plex { interval, .. }
            | Self::Downloadstation { interval, .. } => *interval,
        }
    }
}

/// `http(s)://host[:port][/]`, split. The port defaults by scheme.
#[must_use]
pub fn parse_base_url(url: &str) -> Option<(bool, String, u16)> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        (false, url.strip_prefix("http://")?)
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p != 0)?),
        None => (rest, if https { 443 } else { 80 }),
    };
    valid_hostname(host)
        .then(|| (https, host.to_owned(), port))
        .filter(|_| !host.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// WAN interface for every rule without its own; empty: from nvram.
    pub wan_interface: String,
    pub stun_servers: Vec<String>,
    pub keepalive_hosts: Vec<String>,
    /// Accept a mapping only when two servers report it.
    pub validate: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            wan_interface: String::new(),
            stun_servers: DEFAULT_STUN_SERVERS.iter().map(|s| (*s).to_owned()).collect(),
            keepalive_hosts: DEFAULT_KEEPALIVE_HOSTS.iter().map(|s| (*s).to_owned()).collect(),
            validate: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub kind: ChannelKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ChannelKind {
    Bark {
        #[serde(default = "default_bark_server")]
        server: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        group: String,
        #[serde(default)]
        sound: String,
        /// `active`, `timeSensitive`, `passive` or empty.
        #[serde(default)]
        level: String,
        /// Template for the text the push copies; empty: the public address.
        #[serde(default)]
        copy: String,
        /// Icon URL; empty: none.
        #[serde(default)]
        icon: String,
    },
    Telegram {
        #[serde(default = "default_telegram_api")]
        api: String,
        #[serde(default)]
        token: String,
        #[serde(default)]
        chat_id: String,
    },
    Webhook {
        /// Secret: chat webhooks carry their token in the URL.
        #[serde(default)]
        url: String,
        #[serde(default = "default_post")]
        method: String,
        #[serde(default)]
        headers: Vec<Header>,
        /// Template; empty sends the event as JSON.
        #[serde(default)]
        body: String,
    },
}

fn default_bark_server() -> String {
    "https://api.day.app".to_owned()
}
fn default_telegram_api() -> String {
    "https://api.telegram.org".to_owned()
}
fn default_post() -> String {
    "POST".to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DnatMode {
    #[default]
    None,
    /// Router port to `host:port`.
    Fixed,
    /// Router port to `host:<public port>`, switched after port sync succeeds.
    Follow,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Dnat {
    pub mode: DnatMode,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    pub proto: Proto,
    pub local_port: u16,
    /// Empty: the general WAN interface.
    #[serde(default)]
    pub interface: String,
    /// Empty: the general list.
    #[serde(default)]
    pub stun_servers: Vec<String>,
    /// TCP only. Empty: the general list.
    #[serde(default)]
    pub keepalive_hosts: Vec<String>,
    /// Seconds between keepalives (TCP: HTTP request; UDP: Binding).
    #[serde(default = "default_keepalive")]
    pub keepalive_interval: u32,
    /// Seconds between full probe rounds that look for a silent change.
    #[serde(default = "default_probe")]
    pub probe_interval: u32,
    /// Seconds per STUN request.
    #[serde(default = "default_timeout")]
    pub timeout: u32,
    /// Seconds before retrying after a failure; doubles up to 10 minutes.
    #[serde(default = "default_retry")]
    pub retry_interval: u32,
    #[serde(default)]
    pub dnat: Dnat,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// A reminder sent with notifications (`{{note}}`).
    #[serde(default)]
    pub note: String,
    /// Where this rule's failure, recovery and outage notifications go.
    #[serde(default)]
    pub alerts: Alerts,
}

/// The failure branch of a rule: system notifications for it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Alerts {
    pub mode: AlertMode,
    /// `custom`: the channel IDs.
    pub channels: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertMode {
    /// The default channels.
    #[default]
    Global,
    Custom,
    Off,
}

const fn default_keepalive() -> u32 {
    25
}
const fn default_probe() -> u32 {
    300
}
const fn default_timeout() -> u32 {
    3
}
const fn default_retry() -> u32 {
    10
}

/// Where a step runs. A mapping event runs the stages in this order, with
/// the DNAT switch between `sync` and `publish`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Before the DNAT switch: a failure keeps the old DNAT target.
    Sync,
    #[default]
    Publish,
    /// Only after everything else succeeded.
    Notify,
}

impl Stage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Publish => "publish",
            Self::Notify => "notify",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub stage: Stage,
    /// A failure skips every later step that is not a notification.
    #[serde(default)]
    pub stop_on_failure: bool,
    #[serde(default = "default_retries")]
    pub retries: u32,
    /// Seconds for one attempt.
    #[serde(default = "default_action_timeout")]
    pub timeout: u32,
    /// Imported and not yet reviewed: never runs.
    #[serde(default)]
    pub review: bool,
    #[serde(flatten)]
    pub kind: StepKind,
}

const fn yes() -> bool {
    true
}
const fn default_retries() -> u32 {
    2
}
const fn default_action_timeout() -> u32 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum StepKind {
    /// Sent only when the steps before it and the DNAT switch succeeded.
    Notify {
        /// Empty: the default channels.
        #[serde(default)]
        channel: String,
        /// Templates; empty uses the `success` template.
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
    },
    Http {
        #[serde(default = "default_get")]
        method: String,
        url: String,
        #[serde(default)]
        headers: Vec<Header>,
        #[serde(default)]
        body: String,
        /// The response must contain this text; empty: any 2xx.
        #[serde(default)]
        expect: String,
    },
    Gist {
        gist_id: String,
        #[serde(default)]
        token: String,
        file: String,
        content: String,
        /// A value the content refers to as `{{secret}}`, e.g. a proxy
        /// password; stored like the token.
        #[serde(default)]
        secret: String,
    },
    Ssh {
        host: String,
        #[serde(default = "default_ssh_port")]
        port: u16,
        #[serde(default = "default_ssh_user")]
        user: String,
        command: String,
    },
    Script {
        script: String,
    },
    /// Sets an app's port through a connection in `apps`.
    App {
        app: String,
    },
}

fn default_get() -> String {
    "GET".to_owned()
}
const fn default_ssh_port() -> u16 {
    22
}
fn default_ssh_user() -> String {
    "root".to_owned()
}

impl StepKind {
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Notify { .. } => "notify",
            Self::Http { .. } => "http",
            Self::Gist { .. } => "gist",
            Self::Ssh { .. } => "ssh",
            Self::Script { .. } => "script",
            Self::App { .. } => "app",
        }
    }
}

impl Rule {
    /// The STUN server list in effect.
    #[must_use]
    pub fn servers<'a>(&'a self, general: &'a General) -> &'a [String] {
        if self.stun_servers.is_empty() {
            &general.stun_servers
        } else {
            &self.stun_servers
        }
    }

    #[must_use]
    pub fn keepalive<'a>(&'a self, general: &'a General) -> &'a [String] {
        if self.keepalive_hosts.is_empty() {
            &general.keepalive_hosts
        } else {
            &self.keepalive_hosts
        }
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    /// The channel IDs of this rule's system notifications.
    #[must_use]
    pub fn alert_channels<'a>(&'a self, cfg: &'a Config) -> &'a [String] {
        match self.alerts.mode {
            AlertMode::Global => &cfg.notify.channels,
            AlertMode::Custom => &self.alerts.channels,
            AlertMode::Off => &[],
        }
    }
}

impl Step {
    /// The channel IDs a notify step sends to; empty for other steps.
    #[must_use]
    pub fn channels<'a>(&'a self, cfg: &'a Config) -> &'a [String] {
        match &self.kind {
            StepKind::Notify { channel, .. } if channel.is_empty() => &cfg.notify.channels,
            StepKind::Notify { channel, .. } => std::slice::from_ref(channel),
            _ => &[],
        }
    }
}

impl Config {
    /// Loads `path`; a missing file is the default configuration.
    ///
    /// # Errors
    /// The file cannot be read or parsed.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        match ratatoskr_sys::fsx::read_optional(path) {
            Ok(None) => Ok(Self::default()),
            Ok(Some(data)) => Self::parse(&data).map(|(cfg, _)| cfg),
            Err(e) => Err(format!("读取配置文件：{e}")),
        }
    }

    /// Parses a config file and converts schema 1. The notes say what the
    /// conversion changed; `None` when the file needed none.
    ///
    /// # Errors
    /// The data is not a config.
    pub fn parse(data: &[u8]) -> Result<(Self, Option<Vec<String>>), String> {
        let bad = |e: serde_json::Error| format!("配置文件无法解析：{e}");
        let mut v: serde_json::Value = serde_json::from_slice(data).map_err(bad)?;
        let notes = (v["schema"] == 1).then(|| upgrade(&mut v));
        Ok((serde_json::from_value(v).map_err(bad)?, notes))
    }

    /// Writes `path` atomically with mode 0600.
    ///
    /// # Errors
    /// Serialization or the write failed.
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        ratatoskr_sys::fsx::write_atomic(path, &data, 0o600)
    }

    #[must_use]
    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    #[must_use]
    pub fn channel(&self, id: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    #[must_use]
    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == id)
    }
}

/// Converts a schema 1 file on disk to schema 2 and keeps the original as
/// `backup` (unless one is there already). Returns the conversion notes;
/// `None` when the file needed no conversion. Call it under the config lock.
///
/// # Errors
/// Reading, parsing or writing failed.
pub fn upgrade_file(path: &std::path::Path, backup: &std::path::Path) -> Result<Option<Vec<String>>, String> {
    let Some(data) = ratatoskr_sys::fsx::read_optional(path).map_err(|e| format!("读取配置文件：{e}"))? else {
        return Ok(None);
    };
    let (cfg, notes) = Config::parse(&data)?;
    if notes.is_some() {
        if !backup.exists() {
            ratatoskr_sys::fsx::write_atomic(backup, &data, 0o600).map_err(|e| format!("备份旧配置：{e}"))?;
        }
        cfg.save(path).map_err(|e| format!("写入配置：{e}"))?;
    }
    Ok(notes)
}

/// [`upgrade_file`] for the config in `paths`, with what changed written to
/// the service log. Every writer of the config calls it under the config
/// lock, so a schema 1 file is never overwritten without its backup, even
/// while the daemon is stopped.
///
/// # Errors
/// As [`upgrade_file`].
pub fn upgrade_config(paths: &crate::paths::Paths) -> Result<(), String> {
    if let Some(notes) = upgrade_file(&paths.config(), &paths.config_v1())? {
        // The conversion runs once; its lines belong in the log the page shows.
        crate::log::init(&paths.log());
        crate::info!(
            "config",
            "配置已升级到 schema {SCHEMA}，旧配置保存在 {}",
            paths.config_v1().display()
        );
        for n in notes {
            crate::warn!("config", "{n}");
        }
    }
    Ok(())
}

/// Converts a schema 1 config to schema 2 in place: actions become steps
/// with a stage, the rule's notification switch becomes its failure
/// branch, and a rule that got the global update notification gets a notify
/// step instead. Returns what changed in a way the user should know, as
/// log lines.
pub fn upgrade(v: &mut serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    let mut notes = Vec::new();
    let update = v["notify"]["update"].as_bool().unwrap_or(true);
    let defaults = v["notify"]["channels"].as_array().is_some_and(|a| !a.is_empty());
    // `get_mut`: indexing a missing key would insert a null.
    if let Some(n) = v.get_mut("notify").and_then(Value::as_object_mut) {
        n.remove("update");
        if let Some(t) = n.get_mut("templates").and_then(Value::as_object_mut)
            && let Some(u) = t.remove("update")
        {
            t.insert("success".into(), u);
        }
    }
    let listens: BTreeMap<String, bool> = v["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["id"].as_str()?.to_owned(), a["type"] != "plex")))
        .collect();
    for rule in v.get_mut("rules").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(r) = rule.as_object_mut() {
            upgrade_rule(r, &listens, update && defaults, &mut notes);
        }
    }
    v["schema"] = SCHEMA.into();
    notes
}

type JsonMap = serde_json::Map<String, serde_json::Value>;

/// The name of a schema 1 rule or action, or its ID.
fn label(o: &JsonMap) -> String {
    ["name", "id"]
        .iter()
        .filter_map(|k| o.get(*k).and_then(serde_json::Value::as_str))
        .find(|n| !n.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// One rule of [`upgrade`]. `update`: the global update notification was
/// on and had channels.
fn upgrade_rule(r: &mut JsonMap, listens: &BTreeMap<String, bool>, update: bool, notes: &mut Vec<String>) {
    use serde_json::{Value, json};
    let rname = label(r);
    let notify = r.remove("notify").and_then(|n| n.as_bool()).unwrap_or(true);
    r.insert("alerts".into(), json!({"mode": if notify { "global" } else { "off" }}));
    let mut steps = Vec::new();
    for mut a in r
        .remove("actions")
        .and_then(|a| a.as_array().cloned())
        .unwrap_or_default()
    {
        let Some(o) = a.as_object_mut() else {
            continue;
        };
        if let Some(stage) = upgrade_stage(o, &rname, listens, notes) {
            o.insert("stage".into(), stage.into());
            steps.push(a);
        }
    }
    if update && notify && !steps.iter().any(|s| s["type"] == "notify") {
        let id = (1..)
            .map(|n| {
                if n == 1 {
                    "notify".to_owned()
                } else {
                    format!("notify-{n}")
                }
            })
            .find(|id| !steps.iter().any(|s| s["id"] == id.as_str()))
            .unwrap_or_default();
        steps.push(json!({"id": id, "type": "notify", "stage": "notify"}));
        notes.push(format!(
            "规则「{rname}」加了一个通知步骤，代替原来的全局「映射更新」通知"
        ));
    }
    r.insert("steps".into(), Value::Array(steps));
}

/// The stage of a schema 1 action, or `None` when it is dropped.
fn upgrade_stage(
    o: &mut JsonMap,
    rname: &str,
    listens: &BTreeMap<String, bool>,
    notes: &mut Vec<String>,
) -> Option<&'static str> {
    use serde_json::Value;
    let port_sync = o.remove("port_sync").and_then(|p| p.as_bool()).unwrap_or(false);
    let aname = label(o);
    Some(match o.get("type").and_then(Value::as_str).unwrap_or_default() {
        "notify" => {
            let when = o.remove("when");
            match when.as_ref().and_then(Value::as_str).unwrap_or("always") {
                "failure" => {
                    notes.push(format!(
                        "规则「{rname}」的通知「{aname}」只在失败时发送，已删除。失败通知改由规则的失败分支发送"
                    ));
                    return None;
                }
                "always" => notes.push(format!(
                    "规则「{rname}」的通知「{aname}」原来成功和失败都发送，现在只在全部成功时发送"
                )),
                _ => {}
            }
            "notify"
        }
        "app" => {
            let app = o.get("app").and_then(Value::as_str).unwrap_or_default();
            if listens.get(app).copied().unwrap_or(port_sync) {
                "sync"
            } else {
                "publish"
            }
        }
        "gist" => {
            if port_sync {
                notes.push(format!(
                    "规则「{rname}」的 Gist「{aname}」原来在端口同步阶段，现在在发布阶段"
                ));
            }
            "publish"
        }
        _ if port_sync => "sync",
        _ => "publish",
    })
}

/// One problem found by [`validate`]: a path into the config and a code the
/// page translates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
    pub path: String,
    pub code: &'static str,
}

/// IDs: lowercase letters, digits, `-` and `_`, 1 to 32 characters.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Display names go into notifications and HTTP bodies unescaped: no
/// quotes, backslashes, braces, angle brackets or control characters.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    name.chars().count() <= 64 && !name.chars().any(|c| c.is_control() || "\"\\{}<>`$".contains(c))
}

fn valid_host_port(s: &str) -> bool {
    ratatoskr_stun::net::split_host_port(s, 1).is_ok_and(|(h, _)| valid_hostname(h))
}

fn valid_hostname(h: &str) -> bool {
    h.len() <= 253 && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn valid_lan_ipv4(s: &str) -> bool {
    s.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_private())
}

fn valid_url(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://")) && !s.chars().any(char::is_whitespace) && s.len() <= 2048
}

fn valid_header_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

/// Checks everything the daemon relies on. Empty means valid.
#[must_use]
pub fn validate(cfg: &Config) -> Vec<Issue> {
    let mut v = Validator::default();
    if cfg.schema != SCHEMA {
        v.push("schema", "unsupported_schema");
    }
    general(&mut v, &cfg.general);
    notify(&mut v, cfg);
    let mut ids = HashSet::new();
    for (i, ch) in cfg.channels.iter().enumerate() {
        let p = format!("channels.{i}");
        if !valid_id(&ch.id) {
            v.push(&format!("{p}.id"), "invalid_id");
        } else if !ids.insert(ch.id.as_str()) {
            v.push(&format!("{p}.id"), "duplicate_id");
        }
        if !valid_name(&ch.name) {
            v.push(&format!("{p}.name"), "invalid_name");
        }
        channel(&mut v, &p, &ch.kind);
    }
    let mut app_ids = HashSet::new();
    for (i, app) in cfg.apps.iter().enumerate() {
        let p = format!("apps.{i}");
        if !valid_id(&app.id) {
            v.push(&format!("{p}.id"), "invalid_id");
        } else if !app_ids.insert(app.id.as_str()) {
            v.push(&format!("{p}.id"), "duplicate_id");
        }
        if !valid_name(&app.name) {
            v.push(&format!("{p}.name"), "invalid_name");
        }
        self::app(&mut v, &p, &app.kind);
    }
    let mut app_users: BTreeMap<&str, usize> = BTreeMap::new();
    let mut rule_ids = HashSet::new();
    let mut ports = HashSet::new();
    for (i, rule) in cfg.rules.iter().enumerate() {
        let p = format!("rules.{i}");
        if !valid_id(&rule.id) {
            v.push(&format!("{p}.id"), "invalid_id");
        } else if !rule_ids.insert(rule.id.as_str()) {
            v.push(&format!("{p}.id"), "duplicate_id");
        }
        if rule.enabled && !ports.insert((rule.proto, rule.local_port)) {
            v.push(&format!("{p}.local_port"), "duplicate_port");
        }
        self::rule(&mut v, &p, rule, cfg);
        for (j, a) in rule.steps.iter().enumerate() {
            if let StepKind::App { app } = &a.kind
                && rule.enabled
                && a.enabled
                && *app_users.entry(app.as_str()).or_insert(i) != i
            {
                v.push(&format!("{p}.steps.{j}.app"), "app_in_use");
            }
        }
    }
    v.0
}

fn notify(v: &mut Validator, cfg: &Config) {
    let n = &cfg.notify;
    for (i, id) in n.channels.iter().enumerate() {
        if cfg.channel(id).is_none() {
            v.push(&format!("notify.channels.{i}"), "unknown_channel");
        }
    }
    if !(60..=86_400).contains(&n.down_after) {
        v.push("notify.down_after", "out_of_range");
    }
    let t = &n.templates;
    for (name, tpl) in [
        ("success", &t.success),
        ("failure", &t.failure),
        ("down", &t.down),
        ("up", &t.up),
    ] {
        v.template(
            &format!("notify.templates.{name}.title"),
            &tpl.title,
            template::Context::Notify,
        );
        v.template(
            &format!("notify.templates.{name}.body"),
            &tpl.body,
            template::Context::Notify,
        );
    }
}

fn app(v: &mut Validator, p: &str, kind: &AppKind) {
    let Some((https, _, _)) = parse_base_url(kind.url()) else {
        v.push(&format!("{p}.url"), "invalid_url");
        return;
    };
    let interval = kind.interval();
    if interval != 0 && !(60..=86_400).contains(&interval) {
        v.push(&format!("{p}.interval"), "out_of_range");
    }
    let plain = |s: &str| s.chars().all(|c| !c.is_control()) && s.len() <= 256;
    match kind {
        AppKind::Qbittorrent {
            api_key,
            username,
            password,
            ..
        } => {
            if !api_key.bytes().all(|b| b.is_ascii_graphic()) || api_key.len() > 256 {
                v.push(&format!("{p}.api_key"), "invalid_value");
            }
            if !plain(username) {
                v.push(&format!("{p}.username"), "invalid_value");
            }
            if api_key.is_empty() && !username.is_empty() && password.is_empty() {
                v.push(&format!("{p}.password"), "required");
            }
        }
        AppKind::Plex { token, device_key, .. } => {
            if !token.bytes().all(|b| b.is_ascii_graphic()) {
                v.push(&format!("{p}.token"), "invalid_value");
            }
            if !device_key.is_empty() && !crate::apps::valid_device_key(device_key) {
                v.push(&format!("{p}.device_key"), "invalid_value");
            }
        }
        AppKind::Downloadstation {
            username,
            password,
            tls_name,
            fingerprint,
            ..
        } => {
            if username.is_empty() {
                v.push(&format!("{p}.username"), "required");
            } else if !plain(username) {
                v.push(&format!("{p}.username"), "invalid_value");
            }
            if password.is_empty() {
                v.push(&format!("{p}.password"), "required");
            }
            if !tls_name.is_empty() && (!https || !valid_hostname(tls_name) || tls_name.parse::<Ipv4Addr>().is_ok()) {
                v.push(&format!("{p}.tls_name"), "invalid_value");
            }
            if !fingerprint.is_empty()
                && (!https
                    || fingerprint.len() != 64
                    || !fingerprint
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
            {
                v.push(&format!("{p}.fingerprint"), "invalid_value");
            }
        }
    }
}

#[derive(Default)]
struct Validator(Vec<Issue>);

impl Validator {
    fn push(&mut self, path: &str, code: &'static str) {
        self.0.push(Issue {
            path: path.to_owned(),
            code,
        });
    }

    fn template(&mut self, path: &str, text: &str, ctx: template::Context) {
        if template::check(text, ctx).is_err() {
            self.push(path, "invalid_template");
        }
    }
}

fn general(v: &mut Validator, g: &General) {
    if !g.wan_interface.is_empty() && !valid_ifname(&g.wan_interface) {
        v.push("general.wan_interface", "invalid_interface");
    }
    if g.stun_servers.is_empty() {
        v.push("general.stun_servers", "required");
    }
    servers(v, "general.stun_servers", &g.stun_servers);
    servers(v, "general.keepalive_hosts", &g.keepalive_hosts);
}

fn servers(v: &mut Validator, path: &str, list: &[String]) {
    if list.len() > 32 {
        v.push(path, "too_many");
    }
    for (i, s) in list.iter().enumerate() {
        if !valid_host_port(s) {
            v.push(&format!("{path}.{i}"), "invalid_server");
        }
    }
}

fn valid_ifname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 15
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

fn channel(v: &mut Validator, p: &str, kind: &ChannelKind) {
    match kind {
        ChannelKind::Bark {
            server,
            key,
            level,
            copy,
            icon,
            ..
        } => {
            if !valid_url(server) {
                v.push(&format!("{p}.server"), "invalid_url");
            }
            v.template(&format!("{p}.copy"), copy, template::Context::Notify);
            if !icon.is_empty() && !valid_url(icon) {
                v.push(&format!("{p}.icon"), "invalid_url");
            }
            if key.is_empty() {
                v.push(&format!("{p}.key"), "required");
            }
            if !["", "active", "timeSensitive", "passive", "critical"].contains(&level.as_str()) {
                v.push(&format!("{p}.level"), "invalid_value");
            }
        }
        ChannelKind::Telegram { api, token, chat_id } => {
            if !valid_url(api) {
                v.push(&format!("{p}.api"), "invalid_url");
            }
            if token.is_empty() {
                v.push(&format!("{p}.token"), "required");
            }
            if chat_id.is_empty() {
                v.push(&format!("{p}.chat_id"), "required");
            }
        }
        ChannelKind::Webhook {
            url,
            method,
            headers,
            body,
        } => {
            if !valid_url(url) {
                v.push(&format!("{p}.url"), "invalid_url");
            }
            if !METHODS.contains(&method.as_str()) {
                v.push(&format!("{p}.method"), "invalid_value");
            }
            header_list(v, &format!("{p}.headers"), headers);
            v.template(&format!("{p}.body"), body, template::Context::Notify);
        }
    }
}

fn header_list(v: &mut Validator, p: &str, headers: &[Header]) {
    for (i, h) in headers.iter().enumerate() {
        if !valid_header_name(&h.name) {
            v.push(&format!("{p}.{i}.name"), "invalid_value");
        }
        if h.value.contains(['\r', '\n']) {
            v.push(&format!("{p}.{i}.value"), "invalid_value");
        }
        v.template(&format!("{p}.{i}.value"), &h.value, template::Context::Text);
    }
}

fn rule(v: &mut Validator, p: &str, rule: &Rule, cfg: &Config) {
    if !valid_name(&rule.name) {
        v.push(&format!("{p}.name"), "invalid_name");
    }
    if rule.note.chars().count() > 200 {
        v.push(&format!("{p}.note"), "too_long");
    } else if rule.note.chars().any(char::is_control) {
        v.push(&format!("{p}.note"), "invalid_value");
    }
    if rule.local_port == 0 {
        v.push(&format!("{p}.local_port"), "invalid_port");
    }
    if !rule.interface.is_empty() && !valid_ifname(&rule.interface) {
        v.push(&format!("{p}.interface"), "invalid_interface");
    }
    servers(v, &format!("{p}.stun_servers"), &rule.stun_servers);
    servers(v, &format!("{p}.keepalive_hosts"), &rule.keepalive_hosts);
    let ranges: [(&str, u32, u32, u32); 4] = [
        ("keepalive_interval", rule.keepalive_interval, 1, 3600),
        ("probe_interval", rule.probe_interval, 30, 86_400),
        ("timeout", rule.timeout, 1, 30),
        ("retry_interval", rule.retry_interval, 1, 3600),
    ];
    for (field, value, lo, hi) in ranges {
        if !(lo..=hi).contains(&value) {
            v.push(&format!("{p}.{field}"), "out_of_range");
        }
    }
    match rule.dnat.mode {
        DnatMode::None => {}
        DnatMode::Fixed | DnatMode::Follow => {
            if !valid_lan_ipv4(&rule.dnat.host) {
                v.push(&format!("{p}.dnat.host"), "invalid_lan_ip");
            }
            if rule.dnat.mode == DnatMode::Fixed && rule.dnat.port == 0 {
                v.push(&format!("{p}.dnat.port"), "invalid_port");
            }
        }
    }
    alerts(v, p, &rule.alerts, cfg);
    let mut ids = HashSet::new();
    let mut mode_flagged = false;
    for (i, a) in rule.steps.iter().enumerate() {
        let ap = format!("{p}.steps.{i}");
        if !valid_id(&a.id) {
            v.push(&format!("{ap}.id"), "invalid_id");
        } else if !ids.insert(a.id.as_str()) {
            v.push(&format!("{ap}.id"), "duplicate_id");
        }
        if !valid_name(&a.name) {
            v.push(&format!("{ap}.name"), "invalid_name");
        }
        if a.retries > 5 {
            v.push(&format!("{ap}.retries"), "out_of_range");
        }
        if !(1..=300).contains(&a.timeout) {
            v.push(&format!("{ap}.timeout"), "out_of_range");
        }
        if !stage_ok(a, cfg) {
            v.push(&format!("{ap}.stage"), "invalid_stage");
        }
        if let StepKind::App { app } = &a.kind
            && let Some(conn) = cfg.app(app)
        {
            let want = if conn.kind.listens() {
                DnatMode::Follow
            } else {
                DnatMode::Fixed
            };
            if rule.dnat.mode != want && !mode_flagged {
                v.push(&format!("{p}.dnat.mode"), "app_mode");
                mode_flagged = true;
            }
        }
        step(v, &ap, &a.kind, cfg);
    }
}

fn alerts(v: &mut Validator, p: &str, alerts: &Alerts, cfg: &Config) {
    match alerts.mode {
        AlertMode::Custom if alerts.channels.is_empty() => v.push(&format!("{p}.alerts.channels"), "required"),
        AlertMode::Custom => {
            for (i, id) in alerts.channels.iter().enumerate() {
                if cfg.channel(id).is_none() {
                    v.push(&format!("{p}.alerts.channels.{i}"), "unknown_channel");
                }
            }
        }
        AlertMode::Global | AlertMode::Off => {}
    }
}

/// Built-in steps have a fixed stage; custom steps are sync or publish.
fn stage_ok(s: &Step, cfg: &Config) -> bool {
    match &s.kind {
        StepKind::Notify { .. } => s.stage == Stage::Notify,
        StepKind::Gist { .. } => s.stage == Stage::Publish,
        StepKind::Http { .. } | StepKind::Ssh { .. } | StepKind::Script { .. } => s.stage != Stage::Notify,
        StepKind::App { app } => cfg
            .app(app)
            .is_none_or(|c| s.stage == if c.kind.listens() { Stage::Sync } else { Stage::Publish }),
    }
}

/// A notify step's channel; empty means the default channels.
fn notify_channel(v: &mut Validator, p: &str, channel: &str, cfg: &Config) {
    if channel.is_empty() {
        if cfg.notify.channels.is_empty() {
            v.push(&format!("{p}.channel"), "no_default_channel");
        }
    } else if cfg.channel(channel).is_none() {
        v.push(&format!("{p}.channel"), "unknown_channel");
    }
}

fn step(v: &mut Validator, p: &str, kind: &StepKind, cfg: &Config) {
    use template::Context as C;
    match kind {
        StepKind::Notify { channel, title, body } => {
            notify_channel(v, p, channel, cfg);
            v.template(&format!("{p}.title"), title, C::Notify);
            v.template(&format!("{p}.body"), body, C::Notify);
        }
        StepKind::Http {
            method,
            url,
            headers,
            body,
            ..
        } => {
            if !METHODS.contains(&method.as_str()) {
                v.push(&format!("{p}.method"), "invalid_value");
            }
            if !valid_url(url) {
                v.push(&format!("{p}.url"), "invalid_url");
            }
            v.template(&format!("{p}.url"), url, C::Url);
            header_list(v, &format!("{p}.headers"), headers);
            v.template(&format!("{p}.body"), body, C::Text);
        }
        StepKind::Gist {
            gist_id,
            token,
            file,
            content,
            secret,
        } => {
            if gist_id.is_empty() || !gist_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                v.push(&format!("{p}.gist_id"), "invalid_value");
            }
            if token.is_empty() {
                v.push(&format!("{p}.token"), "required");
            }
            if file.is_empty() || file.contains('/') {
                v.push(&format!("{p}.file"), "invalid_value");
            }
            gist_content(v, p, content, secret);
        }
        StepKind::Ssh {
            host,
            port,
            user,
            command,
        } => {
            if !valid_hostname(host) || host.is_empty() {
                v.push(&format!("{p}.host"), "invalid_value");
            }
            if *port == 0 {
                v.push(&format!("{p}.port"), "invalid_port");
            }
            if user.is_empty() || !user.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
                v.push(&format!("{p}.user"), "invalid_value");
            }
            if command.trim().is_empty() {
                v.push(&format!("{p}.command"), "required");
            }
            v.template(&format!("{p}.command"), command, C::Shell);
        }
        StepKind::Script { script } => {
            if script.trim().is_empty() {
                v.push(&format!("{p}.script"), "required");
            }
            if script.len() > 64 * 1024 {
                v.push(&format!("{p}.script"), "too_long");
            }
        }
        StepKind::App { app } => {
            if cfg.app(app).is_none() {
                v.push(&format!("{p}.app"), "unknown_app");
            }
        }
    }
}

/// Gist content and the secret it may refer to as `{{secret}}`.
fn gist_content(v: &mut Validator, p: &str, content: &str, secret: &str) {
    v.template(&format!("{p}.content"), content, template::Context::Gist);
    if secret.is_empty() && template::uses(content, "secret") {
        v.push(&format!("{p}.secret"), "required");
    }
    if secret.len() > 4096 || secret.contains(['\n', '\r']) {
        v.push(&format!("{p}.secret"), "invalid_value");
    }
}

// ---- secrets ----------------------------------------------------------

/// Every secret field with a stable path (by IDs, not positions).
fn secrets_mut(cfg: &mut Config) -> Vec<(String, &mut String)> {
    let mut out = Vec::new();
    for ch in &mut cfg.channels {
        let base = format!("channels/{}", ch.id);
        match &mut ch.kind {
            ChannelKind::Bark { key, .. } => out.push((format!("{base}/key"), key)),
            ChannelKind::Telegram { token, .. } => out.push((format!("{base}/token"), token)),
            ChannelKind::Webhook { url, headers, .. } => {
                out.push((format!("{base}/url"), url));
                for h in headers.iter_mut().filter(|h| h.secret) {
                    out.push((format!("{base}/headers/{}", h.name), &mut h.value));
                }
            }
        }
    }
    for app in &mut cfg.apps {
        let base = format!("apps/{}", app.id);
        match &mut app.kind {
            AppKind::Qbittorrent { api_key, password, .. } => {
                out.push((format!("{base}/api_key"), api_key));
                out.push((format!("{base}/password"), password));
            }
            AppKind::Downloadstation { password, .. } => out.push((format!("{base}/password"), password)),
            AppKind::Plex { token, device_key, .. } => {
                out.push((format!("{base}/token"), token));
                out.push((format!("{base}/device_key"), device_key));
            }
        }
    }
    for rule in &mut cfg.rules {
        for a in &mut rule.steps {
            let base = format!("rules/{}/steps/{}", rule.id, a.id);
            match &mut a.kind {
                StepKind::Gist { token, secret, .. } => {
                    out.push((format!("{base}/token"), token));
                    out.push((format!("{base}/secret"), secret));
                }
                StepKind::Http { headers, .. } => {
                    for h in headers.iter_mut().filter(|h| h.secret) {
                        out.push((format!("{base}/headers/{}", h.name), &mut h.value));
                    }
                }
                StepKind::Notify { .. } | StepKind::Ssh { .. } | StepKind::Script { .. } | StepKind::App { .. } => {}
            }
        }
    }
    out
}

/// Every secret value, for scrubbing text that may echo one.
#[must_use]
pub fn secret_values(cfg: &Config) -> Vec<String> {
    let mut copy = cfg.clone();
    secrets_mut(&mut copy)
        .into_iter()
        .map(|(_, v)| v.clone())
        .filter(|v| v.len() >= 4)
        .collect()
}

/// The page's copy: secrets blanked, plus the paths of those that are set.
#[must_use]
pub fn for_ui(cfg: &Config) -> (Config, Vec<String>) {
    let mut copy = cfg.clone();
    let mut set = Vec::new();
    for (path, value) in secrets_mut(&mut copy) {
        if !value.is_empty() {
            set.push(path);
            value.clear();
        }
    }
    (copy, set)
}

/// Puts stored secrets back into a config from the page: a blank secret
/// keeps the old value unless its path is in `clear`.
pub fn merge_secrets(new: &mut Config, old: &Config, clear: &[String]) {
    let mut old_copy = old.clone();
    let stored: BTreeMap<String, String> = secrets_mut(&mut old_copy)
        .into_iter()
        .map(|(p, v)| (p, v.clone()))
        .collect();
    for (path, value) in secrets_mut(new) {
        if value.is_empty()
            && !clear.contains(&path)
            && let Some(old) = stored.get(&path)
        {
            value.clone_from(old);
        }
    }
}

/// Replaces every stored secret in `text` with `***`.
#[must_use]
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for s in secrets {
        if !s.is_empty() {
            out = out.replace(s.as_str(), "***");
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Config {
        serde_json::from_str(
            r#"{
            "schema": 2,
            "channels": [{"id": "bark", "type": "bark", "key": "secretkey"}],
            "rules": [{
                "id": "plex", "name": "Plex", "enabled": true, "proto": "tcp", "local_port": 41002,
                "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 32400},
                "steps": [
                    {"id": "n", "type": "notify", "stage": "notify", "channel": "bark"},
                    {"id": "g", "type": "gist", "gist_id": "abc123", "token": "ghtoken", "file": "a.txt",
                     "content": "{{ip}}:{{port}}, psk={{secret}}", "secret": "pskvalue"},
                    {"id": "h", "type": "http", "url": "http://192.168.77.10:8080/api?port={{port}}",
                     "headers": [{"name": "Authorization", "value": "Bearer xyz1", "secret": true},
                                 {"name": "Accept", "value": "*/*"}]}
                ]
            }]
        }"#,
        )
        .unwrap()
    }

    #[test]
    fn sample_is_valid_and_defaults_fill_in() {
        let cfg = sample();
        assert_eq!(validate(&cfg), vec![]);
        let rule = &cfg.rules[0];
        assert_eq!(
            (rule.keepalive_interval, rule.probe_interval, rule.timeout),
            (25, 300, 3)
        );
        assert!(rule.steps[0].enabled);
        assert_eq!(
            (rule.steps[1].stage, rule.alerts.mode),
            (Stage::Publish, AlertMode::Global)
        );
        assert_eq!(rule.servers(&cfg.general).len(), DEFAULT_STUN_SERVERS.len());
    }

    #[test]
    fn issues_are_reported_by_path() {
        let mut cfg = sample();
        cfg.rules[0].dnat.host = "8.8.8.8".into();
        cfg.rules[0].steps[0].kind = StepKind::Notify {
            channel: "nope".into(),
            title: "{{nope}}".into(),
            body: String::new(),
        };
        cfg.rules[0].steps[1].stage = Stage::Sync;
        cfg.rules[0].alerts = Alerts {
            mode: AlertMode::Custom,
            channels: vec!["gone".into()],
        };
        let mut dup = cfg.rules[0].clone();
        dup.id = "plex2".into();
        cfg.rules.push(dup);
        let codes: Vec<(String, &str)> = validate(&cfg).into_iter().map(|i| (i.path, i.code)).collect();
        assert!(codes.contains(&("rules.0.dnat.host".into(), "invalid_lan_ip")));
        assert!(codes.contains(&("rules.0.steps.0.channel".into(), "unknown_channel")));
        assert!(codes.contains(&("rules.0.steps.0.title".into(), "invalid_template")));
        assert!(codes.contains(&("rules.0.steps.1.stage".into(), "invalid_stage")));
        assert!(codes.contains(&("rules.0.alerts.channels.0".into(), "unknown_channel")));
        assert!(codes.contains(&("rules.1.local_port".into(), "duplicate_port")));
    }

    #[test]
    fn gist_content_that_uses_the_secret_needs_one() {
        let mut cfg = sample();
        let StepKind::Gist { secret, .. } = &mut cfg.rules[0].steps[1].kind else {
            panic!()
        };
        secret.clear();
        let codes: Vec<(String, &str)> = validate(&cfg).into_iter().map(|i| (i.path, i.code)).collect();
        assert_eq!(codes, vec![("rules.0.steps.1.secret".into(), "required")]);
        let StepKind::Gist { content, .. } = &mut cfg.rules[0].steps[1].kind else {
            panic!()
        };
        "{{ip}}:{{port}}".clone_into(content);
        assert_eq!(validate(&cfg), vec![]);
    }

    #[test]
    fn app_connections_are_checked_against_their_rules() {
        let mut cfg: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "channels": [{"id": "bark", "type": "bark", "key": "k"}],
            "notify": {"channels": ["bark", "gone"], "down_after": 30,
                       "templates": {"down": {"title": "{{nope}}"}}},
            "apps": [
                {"id": "qb", "type": "qbittorrent", "url": "http://192.168.77.10:8080", "username": "admin"},
                {"id": "plex", "type": "plex", "url": "http://192.168.77.10:32400"},
                {"id": "ds", "type": "downloadstation", "url": "http://192.168.77.10:5000",
                 "username": "sync", "password": "dspass1", "tls_name": "nas.example.com", "fingerprint": "AB"}
            ],
            "rules": [
                {"id": "bt", "enabled": true, "proto": "tcp", "local_port": 41001,
                 "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 6881},
                 "steps": [{"id": "a", "type": "app", "app": "qb", "stage": "publish"}]},
                {"id": "bt2", "enabled": true, "proto": "tcp", "local_port": 41003,
                 "dnat": {"mode": "follow", "host": "192.168.77.10"},
                 "steps": [{"id": "a", "type": "app", "app": "qb", "stage": "sync"},
                             {"id": "b", "type": "app", "app": "nope"}]}
            ]
        }))
        .unwrap();
        let codes =
            |cfg: &Config| -> Vec<(String, &str)> { validate(cfg).into_iter().map(|i| (i.path, i.code)).collect() };
        let got = codes(&cfg);
        for want in [
            ("notify.channels.1", "unknown_channel"),
            ("notify.down_after", "out_of_range"),
            ("notify.templates.down.title", "invalid_template"),
            ("apps.0.password", "required"),
            ("apps.2.tls_name", "invalid_value"),
            ("apps.2.fingerprint", "invalid_value"),
            ("rules.0.dnat.mode", "app_mode"),
            ("rules.0.steps.0.stage", "invalid_stage"),
            ("rules.1.steps.0.app", "app_in_use"),
            ("rules.1.steps.1.app", "unknown_app"),
        ] {
            assert!(got.contains(&(want.0.into(), want.1)), "{want:?} not in {got:?}");
        }
        // Plex publishes: fixed DNAT and no port sync needed.
        cfg.rules[0].steps[0].kind = StepKind::App { app: "plex".into() };
        let got = codes(&cfg);
        assert!(!got.iter().any(|(p, _)| p.starts_with("rules.0.")), "{got:?}");
        assert_eq!(cfg.apps[2].kind.interval(), 1800);
        let (page, set) = for_ui(&cfg);
        assert!(set.contains(&"apps/ds/password".to_owned()), "{set:?}");
        assert!(!serde_json::to_string(&page).unwrap().contains("dspass1"));
        assert!(secret_values(&cfg).contains(&"dspass1".to_owned()));
        assert_eq!(cfg.apps[0].kind.interval(), 600);
    }

    #[test]
    fn secrets_round_trip_through_the_page() {
        let stored = sample();
        let (mut page, set) = for_ui(&stored);
        assert_eq!(
            set,
            vec![
                "channels/bark/key",
                "rules/plex/steps/g/token",
                "rules/plex/steps/g/secret",
                "rules/plex/steps/h/headers/Authorization"
            ]
        );
        let text = serde_json::to_string(&page).unwrap();
        for s in ["secretkey", "ghtoken", "pskvalue", "xyz1"] {
            assert!(!text.contains(s), "{s} leaked");
        }
        // Unchanged save keeps everything; an explicit clear empties one.
        merge_secrets(&mut page, &stored, &["rules/plex/steps/g/token".into()]);
        let StepKind::Gist { token, .. } = &page.rules[0].steps[1].kind else {
            panic!()
        };
        assert!(token.is_empty());
        let ChannelKind::Bark { key, .. } = &page.channels[0].kind else {
            panic!()
        };
        assert_eq!(key, "secretkey");
        assert_eq!(scrub("x secretkey y", &secret_values(&stored)), "x *** y");
    }

    #[test]
    fn schema_1_is_converted() {
        let v1 = serde_json::json!({
            "schema": 1,
            "notify": {"channels": ["bark"], "templates": {"update": {"title": "{{name}} ok"}}},
            "channels": [{"id": "bark", "type": "bark", "key": "k"}],
            "apps": [{"id": "qb", "type": "qbittorrent", "url": "http://192.168.77.10:8080"},
                     {"id": "plex", "type": "plex", "url": "http://192.168.77.10:32400"}],
            "rules": [
                {"id": "bt", "name": "BT", "proto": "tcp", "local_port": 41001,
                 "dnat": {"mode": "follow", "host": "192.168.77.10"},
                 "actions": [{"id": "a", "type": "app", "app": "qb", "port_sync": true},
                             {"id": "s", "type": "script", "script": "true", "port_sync": true},
                             {"id": "notify", "type": "notify", "channel": "bark", "when": "success"},
                             {"id": "f", "type": "notify", "channel": "bark", "when": "failure"},
                             {"id": "g", "type": "gist", "gist_id": "a1", "token": "t", "file": "f",
                              "content": "{{port}}", "port_sync": true}]},
                {"id": "px", "proto": "tcp", "local_port": 41002, "notify": false,
                 "dnat": {"mode": "fixed", "host": "192.168.77.10", "port": 32400},
                 "actions": [{"id": "p", "type": "app", "app": "plex"}]},
                {"id": "nt", "proto": "udp", "local_port": 41005, "note": "改端口"}
            ]
        });
        let (cfg, notes) = Config::parse(v1.to_string().as_bytes()).unwrap();
        let notes = notes.unwrap();
        assert_eq!(validate(&cfg), vec![]);
        assert_eq!(cfg.notify.templates.success.title, "{{name}} ok");
        let bt = &cfg.rules[0];
        let got: Vec<(&str, Stage)> = bt.steps.iter().map(|s| (s.id.as_str(), s.stage)).collect();
        assert_eq!(
            got,
            [
                ("a", Stage::Sync),
                ("s", Stage::Sync),
                ("notify", Stage::Notify),
                ("g", Stage::Publish)
            ]
        );
        assert_eq!(bt.alerts.mode, AlertMode::Global);
        let px = &cfg.rules[1];
        assert_eq!((px.steps.len(), px.steps[0].stage), (1, Stage::Publish));
        assert_eq!(px.alerts.mode, AlertMode::Off);
        let nt = &cfg.rules[2].steps;
        assert_eq!(
            (nt.len(), nt[0].id.as_str(), nt[0].channels(&cfg)),
            (1, "notify", &["bark".to_owned()][..])
        );
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(notes[0].contains("只在失败时发送"));
        // A schema 2 file is left as it is.
        let (_, none) = Config::parse(serde_json::to_string(&cfg).unwrap().as_bytes()).unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn upgrade_config_keeps_the_old_config() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::paths::Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let (path, backup) = (paths.config(), paths.config_v1());
        let old = br#"{"schema": 1, "rules": [{"id": "r", "proto": "tcp", "local_port": 1, "actions": []}]}"#;
        std::fs::write(&path, old).unwrap();
        // The log lines are not checked: the log sink is process-wide and
        // the daemon tests move it while running in parallel.
        upgrade_config(&paths).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), old);
        assert_eq!(Config::load(&path).unwrap().schema, SCHEMA);
        assert!(upgrade_file(&path, &backup).unwrap().is_none(), "converted once");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_and_ids() {
        assert!(valid_id("plex-1_a"));
        assert!(!valid_id("Plex"));
        assert!(!valid_id(""));
        assert!(valid_name("qBittorrent 下载"));
        assert!(!valid_name("a\"b"));
        assert!(!valid_name("{{x}}"));
    }
}
