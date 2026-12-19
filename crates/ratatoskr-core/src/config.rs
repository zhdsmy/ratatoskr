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

impl DnatMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Fixed => "fixed",
            Self::Follow => "follow",
        }
    }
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
        let notes = if v["schema"] == 1 { Some(upgrade(&mut v)?) } else { None };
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

/// Converts a schema 1 file on disk to schema 2. The result must pass
/// [`validate`] before anything is written. The original goes to `backup`;
/// when `backup` already holds other bytes, to `config.v1.<time>.json`
/// next to it, so no earlier copy is lost. Returns the conversion notes;
/// `None` when the file needed no conversion. Call it under the config
/// lock. On any error `path` is left as it was.
///
/// # Errors
/// Reading, parsing, converting, validating or writing failed.
pub fn upgrade_file(path: &std::path::Path, backup: &std::path::Path) -> Result<Option<Vec<String>>, String> {
    let Some(data) = ratatoskr_sys::fsx::read_optional(path).map_err(|e| format!("读取配置文件：{e}"))? else {
        return Ok(None);
    };
    let (cfg, notes) = Config::parse(&data)?;
    let Some(notes) = notes else {
        return Ok(None);
    };
    if let Some(i) = validate(&cfg).first() {
        return Err(format!("升级后的配置无效：{} {}，原配置保持不变", i.path, i.code));
    }
    keep_backup(backup, &data)?;
    cfg.save(path).map_err(|e| format!("写入配置：{e}"))?;
    Ok(Some(notes))
}

/// Would [`upgrade_file`] convert the file at `path`? `false` when it is
/// missing or does not parse (the conversion would fail on its own).
#[must_use]
pub fn needs_upgrade(path: &std::path::Path) -> bool {
    ratatoskr_sys::fsx::read_optional(path)
        .ok()
        .flatten()
        .and_then(|d| Config::parse(&d).ok())
        .is_some_and(|(_, notes)| notes.is_some())
}

/// Writes `data` to `backup` unless it already holds exactly that; other
/// bytes there are kept and `data` goes to a new timestamped name.
fn keep_backup(backup: &std::path::Path, data: &[u8]) -> Result<(), String> {
    match ratatoskr_sys::fsx::read_optional(backup).map_err(|e| format!("读取旧配置备份：{e}"))? {
        None => ratatoskr_sys::fsx::write_atomic(backup, data, 0o600).map_err(|e| format!("备份旧配置：{e}")),
        Some(same) if same == data => Ok(()),
        Some(_) => {
            let now = crate::time::now();
            for n in 0..100u32 {
                let name = if n == 0 {
                    format!("config.v1.{now}.json")
                } else {
                    format!("config.v1.{now}.{n}.json")
                };
                let copy = backup.with_file_name(name);
                if !copy.exists() {
                    return ratatoskr_sys::fsx::write_atomic(&copy, data, 0o600)
                        .map_err(|e| format!("备份旧配置：{e}"));
                }
            }
            Err("备份旧配置：没有可用的文件名".into())
        }
    }
}

/// [`upgrade_file`] for the config in `paths`, with what changed written to
/// the service log and a version record that names the file it came from
/// (and `lock`, the install lock token, when an install runs it). Every
/// writer of the config calls it under the config lock, so a schema 1 file
/// is never overwritten without its backup, even while the daemon is
/// stopped.
///
/// # Errors
/// As [`upgrade_file`]; writing the version record failed.
pub fn upgrade_config(paths: &crate::paths::Paths, lock: &str) -> Result<(), String> {
    let before = ratatoskr_sys::fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?;
    if let Some(notes) = upgrade_file(&paths.config(), &paths.config_v1())? {
        record(paths, "migrate", lock, before.as_deref(), read_rev(paths))?;
        // The conversion runs once; its lines belong in the log the page
        // shows, also when a command converts.
        let log = paths.log();
        let done = format!(
            "配置已升级到 schema {SCHEMA}，旧配置保存在 {}",
            paths.config_v1().display()
        );
        crate::log::write_to(&log, crate::log::Level::Info, "config", &done);
        for n in notes {
            crate::log::write_to(&log, crate::log::Level::Warn, "config", &n);
        }
    }
    Ok(())
}

/// Converts a schema 1 config to schema 2 in place: actions become steps
/// with a stage, the rule's notification switch becomes its failure
/// branch, and a rule that got the global update notification gets notify
/// steps for the default channels its own notify steps did not cover.
/// Returns what changed in a way the user should know, as log lines.
///
/// # Errors
/// The rules or their actions are not what schema 1 wrote: nothing is
/// guessed and nothing dropped silently.
pub fn upgrade(v: &mut serde_json::Value) -> Result<Vec<String>, String> {
    use serde_json::Value;
    let mut notes = Vec::new();
    let update = v["notify"]["update"].as_bool().unwrap_or(true);
    let mut defaults: Vec<String> = Vec::new();
    for c in v["notify"]["channels"].as_array().into_iter().flatten() {
        let id = c.as_str().ok_or("notify.channels 中有非文本的渠道")?;
        if !defaults.iter().any(|d| d == id) {
            defaults.push(id.to_owned());
        }
    }
    // `get_mut`: indexing a missing key would insert a null.
    if let Some(n) = v.get_mut("notify").and_then(Value::as_object_mut) {
        n.remove("update");
        if n.contains_key("channels") {
            n.insert("channels".into(), defaults.clone().into());
        }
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
    let wanted: &[String] = if update { &defaults } else { &[] };
    match v.get_mut("rules") {
        None | Some(Value::Null) => {}
        Some(Value::Array(rules)) => {
            for rule in rules {
                let r = rule.as_object_mut().ok_or("rules 中有不是对象的规则")?;
                upgrade_rule(r, &listens, wanted, &mut notes)?;
            }
        }
        Some(_) => return Err("rules 不是列表".into()),
    }
    v["schema"] = SCHEMA.into();
    Ok(notes)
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

/// One rule of [`upgrade`]. `defaults`: the default channels the global
/// update notification went to; empty when it was off.
fn upgrade_rule(
    r: &mut JsonMap,
    listens: &BTreeMap<String, bool>,
    defaults: &[String],
    notes: &mut Vec<String>,
) -> Result<(), String> {
    use serde_json::Value;
    let rname = label(r);
    let notify = r.remove("notify").and_then(|n| n.as_bool()).unwrap_or(true);
    r.insert(
        "alerts".into(),
        serde_json::json!({"mode": if notify { "global" } else { "off" }}),
    );
    let actions = match r.remove("actions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a,
        Some(_) => return Err(format!("规则「{rname}」的 actions 不是列表")),
    };
    let mut steps = Vec::new();
    for mut a in actions {
        let o = a
            .as_object_mut()
            .ok_or_else(|| format!("规则「{rname}」的 actions 中有不是对象的动作"))?;
        if let Some(stage) = upgrade_stage(o, &rname, listens, notes) {
            o.insert("stage".into(), stage.into());
            steps.push(a);
        }
    }
    if notify && !defaults.is_empty() {
        cover_defaults(&mut steps, &rname, defaults, notes);
    }
    r.insert("steps".into(), Value::Array(steps));
    Ok(())
}

/// Adds notify steps so every default channel still gets the success
/// notification the global update switch used to send: one step for all
/// defaults when none is covered, else one per uncovered channel. Only
/// enabled, reviewed notify steps count as cover.
fn cover_defaults(steps: &mut Vec<serde_json::Value>, rname: &str, defaults: &[String], notes: &mut Vec<String>) {
    use serde_json::json;
    let mut covered: Vec<&str> = Vec::new();
    for s in steps.iter().filter(|s| s["type"] == "notify") {
        let live = s["enabled"].as_bool().unwrap_or(true) && !s["review"].as_bool().unwrap_or(false);
        let custom = ["title", "body"]
            .iter()
            .any(|k| s[*k].as_str().is_some_and(|t| !t.is_empty()));
        if live && custom {
            notes.push(format!(
                "规则「{rname}」的通知「{}」使用自己的模板，原全局「映射更新」模板不再用于这些渠道",
                s["name"].as_str().or_else(|| s["id"].as_str()).unwrap_or_default()
            ));
        }
        match s["channel"].as_str().unwrap_or_default() {
            _ if !live => {}
            "" => covered.extend(defaults.iter().map(String::as_str)),
            c => covered.push(c),
        }
    }
    let missing: Vec<&String> = defaults.iter().filter(|d| !covered.contains(&d.as_str())).collect();
    let targets: Vec<&str> = if missing.len() == defaults.len() {
        vec![""]
    } else {
        missing.iter().map(|m| m.as_str()).collect()
    };
    for channel in targets.into_iter().filter(|_| !missing.is_empty()) {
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
        steps.push(json!({"id": id, "type": "notify", "stage": "notify", "channel": channel}));
        let to = if channel.is_empty() {
            "默认渠道".to_owned()
        } else {
            format!("渠道 {channel}")
        };
        notes.push(format!(
            "规则「{rname}」加了通知步骤 {id}（{to}），代替原来的全局「映射更新」通知"
        ));
    }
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
    /// The template line (1-based) an `invalid_template` issue is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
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
    crate::url::parse(s).is_ok()
}

/// A URL template is valid when it parses with every `{{...}}` replaced by
/// a harmless value; the rendered URL is parsed again before use.
fn valid_url_template(s: &str) -> bool {
    let mut sample = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        sample.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            return false;
        };
        sample.push('1');
        rest = &rest[start + end + 2..];
    }
    sample.push_str(rest);
    valid_url(&sample)
}

/// One check for every SSH target (steps, `ssh-trust`, the page): a user
/// of `[A-Za-z0-9._-]`, a host name or IPv4 address, neither starting with
/// `-` (no option can hide in them), and a port.
///
/// # Errors
/// The field that is wrong: `user`, `host` or `port`.
pub fn check_ssh_target(user: &str, host: &str, port: u16) -> Result<(), &'static str> {
    let ok_user = (1..=32).contains(&user.len())
        && !user.starts_with('-')
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if !ok_user {
        return Err("user");
    }
    if host.is_empty() || host.starts_with(['-', '.']) || !valid_hostname(host) {
        return Err("host");
    }
    if port == 0 {
        return Err("port");
    }
    Ok(())
}

/// Splits `user@host` and checks it with [`check_ssh_target`].
///
/// # Errors
/// No `@`, or a field is wrong.
pub fn parse_ssh_target(target: &str, port: u16) -> Result<(String, String), &'static str> {
    let (user, host) = target.split_once('@').ok_or("user")?;
    check_ssh_target(user, host, port)?;
    Ok((user.to_owned(), host.to_owned()))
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
    // TCP rules keep their mapping with a connection to a keepalive host:
    // one that inherits the global list needs a non-empty one.
    if cfg
        .rules
        .iter()
        .any(|r| r.enabled && r.proto == Proto::Tcp && r.keepalive(&cfg.general).is_empty())
    {
        v.push("general.keepalive_hosts", "required");
    }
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

/// Channel ID lists: each must exist and appear once.
fn channel_list(v: &mut Validator, p: &str, ids: &[String], cfg: &Config) {
    for (i, id) in ids.iter().enumerate() {
        if cfg.channel(id).is_none() {
            v.push(&format!("{p}.{i}"), "unknown_channel");
        } else if ids[..i].contains(id) {
            v.push(&format!("{p}.{i}"), "duplicate_channel");
        }
    }
}

fn notify(v: &mut Validator, cfg: &Config) {
    let n = &cfg.notify;
    channel_list(v, "notify.channels", &n.channels, cfg);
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
            line: None,
        });
    }

    fn template(&mut self, path: &str, text: &str, ctx: template::Context) {
        if let Err(e) = template::check(text, ctx) {
            self.0.push(Issue {
                path: path.to_owned(),
                code: "invalid_template",
                line: Some(e.line),
            });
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
    servers(v, "general.stun_servers", &g.stun_servers, STUN_PORT);
    servers(v, "general.keepalive_hosts", &g.keepalive_hosts, KEEPALIVE_PORT);
}

/// The port of a STUN server entry without one.
pub const STUN_PORT: u16 = ratatoskr_stun::probe::DEFAULT_PORT;
/// The port of a keepalive host entry without one (HTTP).
pub const KEEPALIVE_PORT: u16 = 80;

/// Entries name valid hosts, each endpoint once: the key is
/// [`ratatoskr_stun::net::endpoint`] with `default_port`, so case, a final
/// dot, leading zeros and the default port written out make no other
/// endpoint. Two entries for one endpoint would count it twice towards the
/// agreement validation needs.
fn servers(v: &mut Validator, path: &str, list: &[String], default_port: u16) {
    if list.len() > 32 {
        v.push(path, "too_many");
    }
    let mut seen: Vec<(String, u16)> = Vec::new();
    for (i, s) in list.iter().enumerate() {
        match valid_host_port(s)
            .then(|| ratatoskr_stun::net::endpoint(s, default_port))
            .flatten()
        {
            None => v.push(&format!("{path}.{i}"), "invalid_server"),
            Some(key) if seen.contains(&key) => v.push(&format!("{path}.{i}"), "duplicate_server"),
            Some(key) => seen.push(key),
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
            if !body.trim().is_empty() {
                v.template(&format!("{p}.body"), body, template::Context::Notify);
            }
        }
    }
}

fn header_list(v: &mut Validator, p: &str, headers: &[Header]) {
    for (i, h) in headers.iter().enumerate() {
        let twin = headers[..i]
            .iter()
            .any(|o| o.name.eq_ignore_ascii_case(&h.name) && (o.secret || h.secret));
        if !valid_header_name(&h.name) {
            v.push(&format!("{p}.{i}.name"), "invalid_value");
        } else if twin {
            // Secrets are stored by header name: two would share one.
            v.push(&format!("{p}.{i}.name"), "duplicate_header");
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
    servers(v, &format!("{p}.stun_servers"), &rule.stun_servers, STUN_PORT);
    servers(
        v,
        &format!("{p}.keepalive_hosts"),
        &rule.keepalive_hosts,
        KEEPALIVE_PORT,
    );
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
        AlertMode::Custom => channel_list(v, &format!("{p}.alerts.channels"), &alerts.channels, cfg),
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
            if !valid_url_template(url) {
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
            match check_ssh_target(user, host, *port) {
                Err("port") => v.push(&format!("{p}.port"), "invalid_port"),
                Err(field) => v.push(&format!("{p}.{field}"), "invalid_value"),
                Ok(()) => {}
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

/// One secret field: its path by IDs, its place in the config (for
/// issues), what it is for, and the value.
struct Slot<'a> {
    path: String,
    at: String,
    /// The entity it belongs to: `channels/<id>`, `apps/<id>`,
    /// `rules/<rid>/steps/<sid>`.
    owner: String,
    /// What the secret unlocks: the entity's type and the endpoint or
    /// object it is sent to. A stored secret moves into a new config only
    /// while this stays the same.
    bind: String,
    /// The position of a secret header in its list.
    header: Option<usize>,
    value: &'a mut String,
}

impl Slot<'_> {
    /// The entity type the binding starts with.
    fn kind(&self) -> &str {
        self.bind.split('|').next().unwrap_or_default()
    }
}

/// `scheme://host[:port]` of a URL or URL template, lowercase: the text up
/// to the path. Template variables in the host stay as written.
fn origin(url: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://").unwrap_or(("", lower.as_str()));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    format!("{scheme}://{}", &rest[..end])
}

/// The secret field `name` of the entity at `base` (IDs) and `at` (place).
fn slot<'a>(base: &str, at: &str, name: &str, bind: String, value: &'a mut String) -> Slot<'a> {
    Slot {
        path: format!("{base}/{name}"),
        at: format!("{at}.{name}"),
        owner: base.to_owned(),
        bind,
        header: None,
        value,
    }
}

/// The secret headers of the entity at `base`, all bound to `to`.
fn header_slots<'a>(out: &mut Vec<Slot<'a>>, base: &str, at: &str, to: &str, headers: &'a mut [Header]) {
    for (j, h) in headers.iter_mut().enumerate().filter(|(_, h)| h.secret) {
        out.push(Slot {
            path: format!("{base}/headers/{}", h.name),
            at: format!("{at}.headers.{j}.value"),
            owner: base.to_owned(),
            bind: to.to_owned(),
            header: Some(j),
            value: &mut h.value,
        });
    }
}

/// Every secret field, with what it is bound to (see [`Slot`]).
fn slots(cfg: &mut Config) -> Vec<Slot<'_>> {
    let mut out = Vec::new();
    for (i, ch) in cfg.channels.iter_mut().enumerate() {
        let (base, at) = (format!("channels/{}", ch.id), format!("channels.{i}"));
        match &mut ch.kind {
            ChannelKind::Bark { server, key, .. } => {
                out.push(slot(&base, &at, "key", format!("bark|{}", origin(server)), key));
            }
            ChannelKind::Telegram { api, token, .. } => {
                out.push(slot(&base, &at, "token", format!("telegram|{}", origin(api)), token));
            }
            ChannelKind::Webhook { url, headers, .. } => {
                // The URL is the secret itself; the headers go to its origin.
                let to = format!("webhook|{}", origin(url));
                out.push(slot(&base, &at, "url", "webhook".into(), url));
                header_slots(&mut out, &base, &at, &to, headers);
            }
        }
    }
    for (i, app) in cfg.apps.iter_mut().enumerate() {
        let (base, at) = (format!("apps/{}", app.id), format!("apps.{i}"));
        match &mut app.kind {
            AppKind::Qbittorrent {
                url,
                api_key,
                username,
                password,
                ..
            } => {
                let to = format!("qbittorrent|{}", origin(url));
                let account = format!("{to}|{username}");
                out.push(slot(&base, &at, "api_key", to, api_key));
                out.push(slot(&base, &at, "password", account, password));
            }
            AppKind::Downloadstation {
                url,
                username,
                password,
                ..
            } => {
                let account = format!("downloadstation|{}|{username}", origin(url));
                out.push(slot(&base, &at, "password", account, password));
            }
            AppKind::Plex {
                url, token, device_key, ..
            } => {
                out.push(slot(&base, &at, "token", format!("plex|{}", origin(url)), token));
                // The device key signs requests to plex.tv only; server
                // tokens are looked up per URL and server identity.
                out.push(slot(&base, &at, "device_key", "plex|plex.tv".into(), device_key));
            }
        }
    }
    for (i, rule) in cfg.rules.iter_mut().enumerate() {
        for (j, a) in rule.steps.iter_mut().enumerate() {
            let (base, at) = (
                format!("rules/{}/steps/{}", rule.id, a.id),
                format!("rules.{i}.steps.{j}"),
            );
            match &mut a.kind {
                StepKind::Gist {
                    gist_id,
                    token,
                    file,
                    secret,
                    ..
                } => {
                    let bind = format!("gist|{gist_id}|{file}");
                    out.push(slot(&base, &at, "token", bind.clone(), token));
                    out.push(slot(&base, &at, "secret", bind, secret));
                }
                StepKind::Http { url, headers, .. } => {
                    header_slots(&mut out, &base, &at, &format!("http|{}", origin(url)), headers);
                }
                StepKind::Notify { .. } | StepKind::Ssh { .. } | StepKind::Script { .. } | StepKind::App { .. } => {}
            }
        }
    }
    out
}

/// Every secret field with a stable path (by IDs, not positions).
fn secrets_mut(cfg: &mut Config) -> Vec<(String, &mut String)> {
    slots(cfg).into_iter().map(|s| (s.path, s.value)).collect()
}

/// Every secret value, for scrubbing text that may echo one.
#[must_use]
pub fn secret_values(cfg: &Config) -> Vec<String> {
    let mut copy = cfg.clone();
    let mut values: Vec<_> = secrets_mut(&mut copy)
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(_, v)| v.clone())
        .collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values
}

/// What the page learns about a script step instead of its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptInfo {
    /// `rules/<rid>/steps/<sid>/script`.
    pub path: String,
    /// Bytes of the stored text; 0: no script.
    pub size: usize,
    /// The step waits for review (imported from Lucky).
    pub review: bool,
}

/// Every script step's text is kept from the page: a script may carry a
/// credential inline, confirmed or not. The page gets the path, size and
/// review state; `inspect_step` shows the text on request.
#[must_use]
pub fn scripts(cfg: &Config) -> Vec<ScriptInfo> {
    cfg.rules
        .iter()
        .flat_map(|r| {
            r.steps.iter().filter_map(move |s| match &s.kind {
                StepKind::Script { script } => Some(ScriptInfo {
                    path: format!("rules/{}/steps/{}/script", r.id, s.id),
                    size: script.len(),
                    review: s.review,
                }),
                _ => None,
            })
        })
        .collect()
}

/// The paths of the script steps whose text the page gets blank: all with
/// a text (see [`scripts`]).
#[must_use]
pub fn redacted(cfg: &Config) -> Vec<String> {
    scripts(cfg)
        .into_iter()
        .filter(|s| s.size > 0)
        .map(|s| s.path)
        .collect()
}

/// The page's copy: secrets and every script text blanked, plus the paths
/// of the secrets that are set (see [`redacted`] for scripts).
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
    for s in copy.rules.iter_mut().flat_map(|r| r.steps.iter_mut()) {
        if let StepKind::Script { script } = &mut s.kind {
            script.clear();
        }
    }
    (copy, set)
}

/// How the page's secrets relate to the stored ones.
#[derive(Debug, Clone, Copy, Default)]
pub struct Merge<'a> {
    /// Secret paths the user emptied on purpose (a script's path too).
    pub clear: &'a [String],
    /// Entities the page created in this edit (`channels/<id>`,
    /// `apps/<id>`, `rules/<id>`, `rules/<id>/steps/<id>`) and secret
    /// header rows it created (`<entity>/headers/<name>`): they inherit
    /// nothing, even when they reuse an old ID or name.
    pub fresh: &'a [String],
    /// Secret header rows the page loaded with a stored value and sends
    /// blank to keep it, by their current path (`<entity>/headers/<name>`).
    /// A blank secret header with a stored value under its name that is in
    /// none of `keep`, `fresh` and `clear` is refused (`secret_ambiguous`).
    pub keep: &'a [String],
    /// Current paths of blank rows renamed from a stored header.
    pub renamed: &'a [String],
}

impl Merge<'_> {
    fn is_fresh(&self, owner: &str) -> bool {
        self.fresh
            .iter()
            .any(|f| owner == f || owner.starts_with(&format!("{f}/")))
    }
}

/// A stored secret: its value, binding, and header position.
struct Kept {
    value: String,
    bind: String,
    header: Option<usize>,
}

/// Puts stored secrets back into a config from the page. A blank secret
/// keeps the stored value only when its path is not cleared, its entity
/// is not fresh, and it is bound to the same thing as before: the same
/// entity type and the same endpoint or object (see [`Slot`]). When the
/// endpoint changed (a new server, URL, account, gist or file) the stored
/// value does not follow silently: the slot is reported as
/// `secret_reenter`, and the user enters it again or clears it.
///
/// Secret headers follow the page's word (see [`Merge`]): a row in `keep`
/// keeps the value stored under its name (`secret_reenter` when nothing is
/// stored under that name, as after a rename, or the endpoint changed); a
/// row in `fresh` keeps nothing; a row in neither with a value stored under
/// its name is refused as `secret_ambiguous`. Rows are matched by name, so
/// a pure reorder keeps every value. A row renamed in place that the page
/// does not mention is reported as `secret_reenter` too.
///
/// A blank script keeps its stored text (the page never had it) unless its
/// path is cleared or its step is fresh.
///
/// Returns the slots that need the secret again or a word from the page.
pub fn merge_secrets(new: &mut Config, old: &Config, how: Merge<'_>) -> Vec<Issue> {
    let mut old_copy = old.clone();
    let stored: BTreeMap<String, Kept> = slots(&mut old_copy)
        .into_iter()
        .filter(|s| !s.value.is_empty())
        .map(|s| {
            let kept = Kept {
                value: s.value.clone(),
                bind: s.bind,
                header: s.header,
            };
            (s.path, kept)
        })
        .collect();
    // Legacy pages omitted the row intent on rename. Never infer it by index.
    let old_headers: HashSet<_> = stored
        .iter()
        .filter(|(_, k)| k.header.is_some())
        .filter_map(|(path, k)| Some((path.rsplit_once("/headers/")?.0, k.bind.split('|').next()?)))
        .collect();
    let mut issues = Vec::new();
    let issue = |slot: &Slot<'_>, code: &'static str| Issue {
        path: slot.at.clone(),
        code,
        line: None,
    };
    // Headers last: their binding is the URL, which may itself be a kept secret.
    for headers in [false, true] {
        for slot in slots(new).into_iter().filter(|s| s.header.is_some() == headers) {
            if !slot.value.is_empty() || how.clear.contains(&slot.path) || how.is_fresh(&slot.owner) {
                continue;
            }
            if headers {
                if how.renamed.contains(&slot.path) {
                    issues.push(issue(&slot, "secret_reenter"));
                    continue;
                }
                if how.fresh.contains(&slot.path) {
                    continue;
                }
                let kept = how.keep.contains(&slot.path);
                match stored.get(&slot.path) {
                    Some(k) if kept && k.bind == slot.bind => {
                        slot.value.clone_from(&k.value);
                        continue;
                    }
                    Some(_) if kept => issues.push(issue(&slot, "secret_reenter")),
                    Some(_) => issues.push(issue(&slot, "secret_ambiguous")),
                    None if kept => issues.push(issue(&slot, "secret_reenter")),
                    None => {}
                }
                if kept || stored.contains_key(&slot.path) {
                    continue;
                }
            }
            match stored.get(&slot.path) {
                Some(k) if k.bind == slot.bind => slot.value.clone_from(&k.value),
                Some(k) if k.bind.split('|').next() == Some(slot.kind()) => issues.push(Issue {
                    path: slot.at.clone(),
                    code: "secret_reenter",
                    line: None,
                }),
                // Another type of entity under the same ID: nothing to keep.
                Some(_) => {}
                None => {
                    let renamed = slot.header.is_some() && old_headers.contains(&(slot.owner.as_str(), slot.kind()));
                    if renamed {
                        issues.push(Issue {
                            path: slot.at.clone(),
                            code: "secret_reenter",
                            line: None,
                        });
                    }
                }
            }
        }
    }
    keep_scripts(new, old, how);
    issues
}

/// A blank script keeps the stored text (the page gets every script
/// blank), unless its path is cleared or its step is fresh.
fn keep_scripts(new: &mut Config, old: &Config, how: Merge<'_>) {
    let hidden = redacted(old);
    for rule in &mut new.rules {
        for s in &mut rule.steps {
            let path = format!("rules/{}/steps/{}/script", rule.id, s.id);
            let owner = format!("rules/{}/steps/{}", rule.id, s.id);
            let StepKind::Script { script } = &mut s.kind else {
                continue;
            };
            if !script.is_empty() || !hidden.contains(&path) || how.is_fresh(&owner) || how.clear.contains(&path) {
                continue;
            }
            if let Some(StepKind::Script { script: kept }) = old
                .rule(&rule.id)
                .and_then(|r| r.steps.iter().find(|o| o.id == s.id))
                .map(|o| &o.kind)
            {
                script.clone_from(kept);
            }
        }
    }
}

/// Plex connections in `cfg` that carry a device key. Only `plex_link`
/// sets one; a save from the page must not.
#[must_use]
pub fn plex_device_keys(cfg: &Config) -> Vec<String> {
    cfg.apps
        .iter()
        .filter(|a| matches!(&a.kind, AppKind::Plex { device_key, .. } if !device_key.is_empty()))
        .map(|a| a.id.clone())
        .collect()
}

// ---- versions -----------------------------------------------------------

/// What `config.rev` (0600, next to the config) records about the config
/// file. The version the page sees is `token`: a counter and random bytes,
/// new with every write and never derived from the content, so the same
/// content never comes back with an old version and the version tells
/// nothing about a secret. `sha256` ties the record to the bytes it
/// describes: a file someone else replaced gets a new token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rev {
    pub n: u64,
    pub token: String,
    /// SHA-256 of the config file it describes, lowercase hex.
    pub sha256: String,
    /// What wrote it: `save`, `plex_link`, `import_lucky`, `migrate`,
    /// `restore`, `external` (found changed).
    pub by: String,
    /// `migrate`: the install lock token of the install it ran for.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lock: String,
    /// `migrate`: SHA-256 of the file before the conversion.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from_sha256: String,
    /// Generation of each app connection ID: grows when a connection is
    /// created again under it (new, another type, or marked fresh), and
    /// never goes back, also after a deletion.
    pub apps: BTreeMap<String, u64>,
    /// Target generation of each channel, app connection and sync step, by
    /// owner path (`channels/<id>`, `apps/<id>`, `rules/<id>/steps/<id>`):
    /// changes with the route, also after a deletion. A random number,
    /// never a digest: it tells nothing about a secret.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<String, u64>,
    /// Independent random namespace. Re-created for external edits and legacy records.
    pub ledger: String,
}

impl Rev {
    /// The target identity of `owner` (see [`Rev::targets`]), as stored
    /// with a note, an incident or a confirmation: opaque, never a secret.
    #[must_use]
    pub fn target(&self, owner: &str) -> String {
        format!("{}.{}", self.ledger, self.targets.get(owner).copied().unwrap_or(0))
    }
}

/// The target identities of a loaded config (see [`Rev::targets`]): from
/// `config.rev` when it describes the loaded file; otherwise generations
/// counted from `boot` on, which no record saved by another start (or by
/// a record) ever matches.
#[derive(Debug, Clone, Default)]
pub struct Gens {
    rev: Option<Rev>,
    local: BTreeMap<String, u64>,
    boot: String,
    seq: u64,
}

impl Gens {
    /// The identities for `cfg`, read from the file with SHA-256 `sha`;
    /// `prev` are the ones in effect for `old` until now.
    #[must_use]
    pub fn next(prev: &Self, old: Option<&Config>, cfg: &Config, paths: &crate::paths::Paths, sha: &str) -> Self {
        let rev = read_rev(paths);
        let known = rev.ledger.len() == 24
            && !rev.token.is_empty()
            && !sha.is_empty()
            && rev.sha256 == sha
            && routes(cfg).keys().eq(rev.targets.keys());
        Self {
            rev: known.then_some(rev),
            local: next_targets(prev.local.clone(), old, cfg, &[], prev.seq + 1),
            seq: prev.seq + 1,
            boot: prev.boot.clone(),
        }
    }

    /// Identities counted from `boot` on only (see [`Gens`]).
    #[must_use]
    pub fn local(boot: &str, cfg: &Config) -> Self {
        Self {
            rev: None,
            local: next_targets(BTreeMap::new(), None, cfg, &[], 1),
            seq: 1,
            boot: boot.to_owned(),
        }
    }

    /// The identity of `owner` (`channels/<id>`, `apps/<id>`,
    /// `rules/<id>/steps/<id>`): opaque, never a secret.
    #[must_use]
    pub fn of(&self, owner: &str) -> String {
        match &self.rev {
            Some(r) => r.target(owner),
            None => format!("{}:{}", self.boot, self.local.get(owner).copied().unwrap_or(0)),
        }
    }

    /// The identity of channel `id`.
    #[must_use]
    pub fn channel(&self, id: &str) -> String {
        self.of(&format!("channels/{id}"))
    }
}

/// What decides where each channel, app connection and sync step delivers
/// or whom it signs in as, by owner path (see [`Rev::targets`]): a
/// channel's server, device key, bot token, chat, method, URL and headers;
/// a connection's type, URL, account and secrets; a step's request,
/// headers, command or script. Kept in memory only, to compare two
/// configs: secrets included, never written or logged.
fn routes(cfg: &Config) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for ch in &cfg.channels {
        let what = match &ch.kind {
            ChannelKind::Bark { server, key, .. } => {
                serde_json::json!(["bark", server.trim().trim_end_matches('/'), key])
            }
            ChannelKind::Telegram { api, token, chat_id } => {
                serde_json::json!(["telegram", api.trim().trim_end_matches('/'), token, chat_id])
            }
            ChannelKind::Webhook {
                url, method, headers, ..
            } => serde_json::json!(["webhook", method, url.trim(), headers]),
        };
        out.insert(format!("channels/{}", ch.id), what.to_string());
    }
    for a in &cfg.apps {
        let mut what = serde_json::to_value(&a.kind).unwrap_or_default();
        if let Some(m) = what.as_object_mut() {
            m.remove("interval");
        }
        out.insert(format!("apps/{}", a.id), what.to_string());
    }
    for r in &cfg.rules {
        for s in &r.steps {
            let what = match &s.kind {
                StepKind::Http {
                    method, url, headers, ..
                } => serde_json::json!(["http", method, url.trim(), headers]),
                StepKind::Ssh {
                    host,
                    port,
                    user,
                    command,
                } => serde_json::json!(["ssh", host, port, user, command]),
                StepKind::Script { script } => serde_json::json!(["script", script]),
                StepKind::Gist {
                    gist_id,
                    file,
                    token,
                    secret,
                    ..
                } => serde_json::json!(["gist", gist_id, file, token, secret]),
                StepKind::App { .. } | StepKind::Notify { .. } => serde_json::json!(s.kind),
            };
            out.insert(format!("rules/{}/steps/{}", r.id, s.id), what.to_string());
        }
    }
    out
}

/// The target generations after writing `new` over `old` (see
/// [`Rev::targets`]): a new owner, one marked fresh and one whose route
/// changed take the new generation. No tombstones are needed.
fn next_targets(
    mut gens: BTreeMap<String, u64>,
    old: Option<&Config>,
    new: &Config,
    fresh: &[String],
    generation: u64,
) -> BTreeMap<String, u64> {
    let before = old.map(routes).unwrap_or_default();
    let now = routes(new);
    for (owner, route) in &now {
        let is_fresh = fresh.iter().any(|f| owner == f || owner.starts_with(&format!("{f}/")));
        if is_fresh || !gens.contains_key(owner) || before.get(owner) != Some(route) {
            gens.insert(owner.clone(), generation);
        }
    }
    gens.retain(|owner, _| now.contains_key(owner));
    gens
}

/// SHA-256 of `data`, lowercase hex.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// The record next to the config; an empty one when it is missing or
/// unreadable.
#[must_use]
pub fn read_rev(paths: &crate::paths::Paths) -> Rev {
    ratatoskr_sys::fsx::read_optional(&paths.config_rev())
        .ok()
        .flatten()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

/// Writes a new record for the config file as it is on disk now. Call it
/// under the config lock. Returns the new token.
///
/// # Errors
/// Reading the config, random bytes or writing the record failed.
pub fn record(
    paths: &crate::paths::Paths,
    by: &str,
    lock: &str,
    from: Option<&[u8]>,
    carry: Rev,
) -> Result<String, String> {
    let data = ratatoskr_sys::fsx::read_optional(&paths.config())
        .map_err(|e| format!("读取配置文件：{e}"))?
        .unwrap_or_default();
    let n = read_rev(paths).n.checked_add(1).ok_or("配置版本已耗尽")?;
    let random = ratatoskr_stun::probe::transaction_id().map_err(|e| format!("随机数：{e}"))?;
    let hex: String = random[..8].iter().map(|b| format!("{b:02x}")).collect();
    let reset = carry.ledger.is_empty() || matches!(by, "external" | "migrate");
    let ledger = if reset {
        random.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        carry.ledger
    };
    let targets = if reset {
        // A missing entry is never a previously assigned generation.
        Config::parse(&data).map_or_else(
            |_| BTreeMap::new(),
            |(cfg, _)| next_targets(BTreeMap::new(), None, &cfg, &[], 1),
        )
    } else {
        carry.targets
    };
    let rev = Rev {
        n,
        token: format!("{n}-{hex}"),
        sha256: sha256_hex(&data),
        by: by.to_owned(),
        lock: lock.to_owned(),
        from_sha256: from.map(sha256_hex).unwrap_or_default(),
        apps: carry.apps,
        targets,
        ledger,
    };
    let text = serde_json::to_vec_pretty(&rev).map_err(|e| e.to_string())?;
    ratatoskr_sys::fsx::write_atomic(&paths.config_rev(), &text, 0o600).map_err(|e| format!("写入配置版本：{e}"))?;
    Ok(rev.token)
}

/// The version of the config, under the config lock: the token of its
/// record, or `none` when there is no config file. A file without a
/// record, or one someone else changed, gets a new token first.
///
/// # Errors
/// The config or the record cannot be read or written.
pub fn version(paths: &crate::paths::Paths) -> Result<String, String> {
    let Some(data) = ratatoskr_sys::fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?
    else {
        return Ok("none".to_owned());
    };
    let rev = read_rev(paths);
    if rev.ledger.len() == 24
        && !rev.token.is_empty()
        && rev.sha256 == sha256_hex(&data)
        && Config::parse(&data).is_ok_and(|(cfg, _)| routes(&cfg).keys().eq(rev.targets.keys()))
    {
        return Ok(rev.token);
    }
    // What changed is unknown: every target counts as new.
    let carry = Rev {
        targets: BTreeMap::new(),
        ..rev
    };
    record(paths, "external", "", None, carry)
}

/// The generation of an app connection ID (see [`Rev::apps`]).
#[must_use]
pub fn app_gen(rev: &Rev, id: &str) -> u64 {
    rev.apps.get(id).copied().unwrap_or(0)
}

/// How a write came about.
#[derive(Debug, Clone, Copy, Default)]
pub struct Write<'a> {
    /// See [`Rev::by`].
    pub by: &'a str,
    /// Entities the page created in this edit (see [`Merge::fresh`]).
    pub fresh: &'a [String],
}

/// Writes `cfg` and a new version record; returns the new version. Call it
/// under the config lock, after checking that no install runs.
///
/// # Errors
/// Writing the config or its record failed.
pub fn write_config(paths: &crate::paths::Paths, cfg: &Config, how: Write<'_>) -> Result<String, String> {
    let old = Config::load(&paths.config()).ok();
    let rev = read_rev(paths);
    // A file changed outside Ratatoskr since its record: what it changed
    // is unknown, so every target counts as new.
    let on_disk = ratatoskr_sys::fsx::read_optional(&paths.config()).ok().flatten();
    let ledger = if rev.ledger.len() == 24
        && !rev.token.is_empty()
        && on_disk.is_some_and(|d| rev.sha256 == sha256_hex(&d))
        && old
            .as_ref()
            .is_some_and(|cfg| routes(cfg).keys().eq(rev.targets.keys()))
    {
        rev.ledger
    } else {
        String::new()
    };
    // A new target gets a random counter, independent of any evicted row
    // or restored ledger. All comparisons also include the owner path.
    let random = ratatoskr_stun::probe::transaction_id().map_err(|e| format!("随机数：{e}"))?;
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&random[..8]);
    let targets = next_targets(rev.targets, old.as_ref(), cfg, how.fresh, u64::from_le_bytes(bytes));
    let mut apps = rev.apps;
    for a in &cfg.apps {
        let before = old.as_ref().and_then(|o| o.app(&a.id));
        let again = before.is_none_or(|b| b.kind.type_name() != a.kind.type_name())
            || how.fresh.iter().any(|f| *f == format!("apps/{}", a.id));
        if again {
            *apps.entry(a.id.clone()).or_insert(0) += 1;
        }
    }
    // Keep the generations of deleted IDs (a new connection under one
    // must not look like the old), within a bound.
    if apps.len() > 256 {
        let live: Vec<&str> = cfg.apps.iter().map(|a| a.id.as_str()).collect();
        let mut gone: Vec<(u64, String)> = apps
            .iter()
            .filter(|(id, _)| !live.contains(&id.as_str()))
            .map(|(id, g)| (*g, id.clone()))
            .collect();
        gone.sort();
        for (_, id) in gone.into_iter().take(apps.len().saturating_sub(256)) {
            apps.remove(&id);
        }
    }
    cfg.save(&paths.config()).map_err(|e| format!("写入配置：{e}"))?;
    let carry = Rev {
        apps,
        targets,
        ledger,
        ..Rev::default()
    };
    record(paths, how.by, "", None, carry)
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
        let clear = ["rules/plex/steps/g/token".to_owned()];
        let keep = header_rows(&set);
        let issues = merge_secrets(
            &mut page,
            &stored,
            Merge {
                clear: &clear,
                fresh: &[],
                keep: &keep,
                renamed: &[],
            },
        );
        assert_eq!(issues, vec![]);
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
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        let (path, backup) = (paths.config(), paths.config_v1());
        let old = br#"{"schema": 1, "rules": [{"id": "r", "proto": "tcp", "local_port": 1, "actions": []}]}"#;
        std::fs::write(&path, old).unwrap();
        upgrade_config(&paths, "tok").unwrap();
        let log = crate::log::tail(&paths.log(), 10);
        assert!(log[0].contains(" info config 配置已升级到 schema 2"), "{log:?}");
        assert_eq!(std::fs::read(&backup).unwrap(), old);
        let rev = read_rev(&paths);
        assert_eq!((rev.by.as_str(), rev.lock.as_str()), ("migrate", "tok"));
        assert_eq!(rev.from_sha256, sha256_hex(old));
        assert_eq!(rev.sha256, sha256_hex(&std::fs::read(&path).unwrap()));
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

    #[test]
    fn a_reused_id_inherits_no_secret() {
        let stored = sample();
        // The page deleted the gist step `g` and made an HTTP step `g`.
        let (mut page, _) = for_ui(&stored);
        page.rules[0].steps[1].kind = StepKind::Http {
            method: "POST".into(),
            url: "http://192.168.77.10/".into(),
            headers: vec![],
            body: String::new(),
            expect: String::new(),
        };
        // And re-created the channel `bark` as a new one.
        let fresh = ["channels/bark".to_owned()];
        let issues = merge_secrets(
            &mut page,
            &stored,
            Merge {
                clear: &[],
                fresh: &fresh,
                keep: &auth(),
                renamed: &[],
            },
        );
        assert_eq!(issues, vec![], "a new entity has nothing to enter again");
        let ChannelKind::Bark { key, .. } = &page.channels[0].kind else {
            panic!()
        };
        assert!(key.is_empty(), "a fresh channel starts without the old key");
        let StepKind::Http { headers, .. } = &page.rules[0].steps[2].kind else {
            panic!()
        };
        assert_eq!(headers[0].value, "Bearer xyz1", "untouched entities keep theirs");
        // Same path, other kind: the gist token does not move to a webhook URL.
        let (mut swapped, _) = for_ui(&stored);
        swapped.channels[0].kind = ChannelKind::Telegram {
            api: "https://api.telegram.org".into(),
            token: String::new(),
            chat_id: "1".into(),
        };
        assert_eq!(merge_secrets(&mut swapped, &stored, keeping(&auth())), vec![]);
        let ChannelKind::Telegram { token, .. } = &swapped.channels[0].kind else {
            panic!()
        };
        assert!(token.is_empty());
    }

    /// The sample's secret header row, kept blank by the page.
    fn auth() -> Vec<String> {
        vec!["rules/plex/steps/h/headers/Authorization".to_owned()]
    }

    fn keeping(keep: &[String]) -> Merge<'_> {
        Merge {
            keep,
            ..Merge::default()
        }
    }

    /// The secret header rows among the set secrets of a page load: what a
    /// page that keeps every loaded row sends as `keep`.
    fn header_rows(set: &[String]) -> Vec<String> {
        set.iter().filter(|p| p.contains("/headers/")).cloned().collect()
    }

    fn reenter(issues: &[Issue]) -> Vec<&str> {
        issues
            .iter()
            .filter(|i| i.code == "secret_reenter")
            .map(|i| i.path.as_str())
            .collect()
    }

    #[test]
    fn a_secret_stays_with_its_target() {
        let stored = sample();
        // Another Bark server, gist file and HTTP host: nothing moves.
        let (mut page, _) = for_ui(&stored);
        let ChannelKind::Bark { server, .. } = &mut page.channels[0].kind else {
            panic!()
        };
        *server = "https://bark.example.net".into();
        let StepKind::Gist { file, .. } = &mut page.rules[0].steps[1].kind else {
            panic!()
        };
        *file = "b.txt".into();
        let StepKind::Http { url, .. } = &mut page.rules[0].steps[2].kind else {
            panic!()
        };
        *url = "http://192.168.77.11:8080/api?port={{port}}".into();
        let issues = merge_secrets(&mut page, &stored, keeping(&auth()));
        assert_eq!(
            reenter(&issues),
            [
                "channels.0.key",
                "rules.0.steps.1.token",
                "rules.0.steps.1.secret",
                "rules.0.steps.2.headers.0.value"
            ]
        );
        assert!(secret_values(&page).is_empty(), "{:?}", secret_values(&page));
        // The same host with another path keeps the header.
        let (mut page, _) = for_ui(&stored);
        let StepKind::Http { url, .. } = &mut page.rules[0].steps[2].kind else {
            panic!()
        };
        *url = "HTTP://192.168.77.10:8080/other".into();
        assert_eq!(merge_secrets(&mut page, &stored, keeping(&auth())), vec![]);
        assert!(secret_values(&page).contains(&"Bearer xyz1".to_owned()));
    }

    #[test]
    fn secret_headers_follow_their_name() {
        let stored = sample();
        // Reordered: the header keeps its value by name.
        let (mut page, _) = for_ui(&stored);
        let StepKind::Http { headers, .. } = &mut page.rules[0].steps[2].kind else {
            panic!()
        };
        headers.swap(0, 1);
        assert_eq!(merge_secrets(&mut page, &stored, keeping(&auth())), vec![]);
        let StepKind::Http { headers, .. } = &page.rules[0].steps[2].kind else {
            panic!()
        };
        assert_eq!(
            (headers[1].name.as_str(), headers[1].value.as_str()),
            ("Authorization", "Bearer xyz1")
        );
        // Renamed in place: the value is not carried to the new name.
        let (mut page, _) = for_ui(&stored);
        let StepKind::Http { headers, .. } = &mut page.rules[0].steps[2].kind else {
            panic!()
        };
        headers[0].name = "X-Token".into();
        let issues = merge_secrets(&mut page, &stored, Merge::default());
        assert_eq!(reenter(&issues), ["rules.0.steps.2.headers.0.value"]);
        assert!(!secret_values(&page).contains(&"Bearer xyz1".to_owned()));
    }

    /// A config with one secret header in an HTTP step and one in a
    /// Webhook channel, and the paths and places of the two rows.
    fn with_header_rows() -> (Config, [(&'static str, &'static str); 2]) {
        let mut cfg = sample();
        cfg.channels.push(
            serde_json::from_value(serde_json::json!({
                "id": "hook", "type": "webhook", "url": "https://hooks.example.net/a/one?k=1",
                "headers": [{"name": "X-Key", "value": "hookkey1", "secret": true},
                            {"name": "X-Tenant", "value": "t1"}]
            }))
            .unwrap(),
        );
        let rows = [
            ("rules/plex/steps/h/headers/Authorization", "rules.0.steps.2.headers"),
            ("channels/hook/headers/X-Key", "channels.1.headers"),
        ];
        (cfg, rows)
    }

    /// The headers of the HTTP step (`0`) or the Webhook channel (`1`).
    fn rows_of(cfg: &mut Config, which: usize) -> (&mut Vec<Header>, &mut String) {
        if which == 0 {
            let StepKind::Http { headers, url, .. } = &mut cfg.rules[0].steps[2].kind else {
                panic!()
            };
            (headers, url)
        } else {
            let ChannelKind::Webhook { headers, url, .. } = &mut cfg.channels[1].kind else {
                panic!()
            };
            (headers, url)
        }
    }

    /// The secret header contract, for HTTP steps and Webhook channels
    /// alike: the page says which blank rows keep their stored value
    /// (`keep`), which are new (`fresh`) and which it cleared; a row it says
    /// nothing about while a value is stored under its name is refused.
    #[test]
    fn secret_header_rows_say_what_they_inherit() {
        let (stored, rows) = with_header_rows();
        let (_, set) = for_ui(&stored);
        let all = header_rows(&set);
        assert_eq!(all, [rows[1].0, rows[0].0]);
        let values = ["Bearer xyz1", "hookkey1"];
        for (which, (path, at)) in rows.iter().enumerate() {
            let value = |cfg: &mut Config, i: usize| rows_of(cfg, which).0[i].value.clone();
            let others: Vec<String> = all.iter().filter(|p| *p != path).cloned().collect();
            let keep_all = all.clone();
            // Pure reorder: kept by name.
            let (mut page, _) = for_ui(&stored);
            rows_of(&mut page, which).0.swap(0, 1);
            assert_eq!(merge_secrets(&mut page, &stored, keeping(&keep_all)), vec![], "{path}");
            assert_eq!(value(&mut page, 1), values[which]);
            // Deleted and made again under the same name, left blank: a
            // fresh row inherits nothing.
            let (mut page, _) = for_ui(&stored);
            let (headers, _) = rows_of(&mut page, which);
            let name = headers[0].name.clone();
            headers.remove(0);
            headers.push(Header {
                name,
                value: String::new(),
                secret: true,
            });
            let fresh = [(*path).to_owned()];
            let how = Merge {
                clear: &[],
                fresh: &fresh,
                keep: &others,
                renamed: &[],
            };
            assert_eq!(merge_secrets(&mut page, &stored, how), vec![], "{path}");
            assert_eq!(value(&mut page, 1), "", "{path}: a new row starts empty");
            // The same without a word from the page: refused, nothing kept.
            let (mut page, _) = for_ui(&stored);
            let issues = merge_secrets(&mut page, &stored, keeping(&others));
            assert_eq!(
                issues,
                vec![Issue {
                    path: format!("{at}.0.value"),
                    code: "secret_ambiguous",
                    line: None
                }],
                "{path}"
            );
            assert_eq!(value(&mut page, 0), "");
            // Renamed: the value stays behind, whether the page lists the
            // new name as kept or says nothing.
            for keep in [true, false] {
                let (mut page, _) = for_ui(&stored);
                rows_of(&mut page, which).0[0].name = "X-Renamed".into();
                let renamed = format!("{}/X-Renamed", path.rsplit_once('/').unwrap().0);
                let mut list = others.clone();
                if keep {
                    list.push(renamed);
                }
                let issues = merge_secrets(&mut page, &stored, keeping(&list));
                assert_eq!(reenter(&issues), [format!("{at}.0.value")], "{path} keep={keep}");
                assert_eq!(value(&mut page, 0), "");
            }
            // Another path on the same origin: a kept row keeps its value
            // (bound to the origin); a fresh row does not.
            // (A Webhook URL is a secret itself: the page sends it in full.)
            let moved = ["http://192.168.77.10:8080/other?x=1", "https://hooks.example.net/b/two"][which];
            let (mut page, _) = for_ui(&stored);
            *rows_of(&mut page, which).1 = moved.into();
            assert_eq!(merge_secrets(&mut page, &stored, keeping(&keep_all)), vec![], "{path}");
            assert_eq!(value(&mut page, 0), values[which]);
            let (mut page, _) = for_ui(&stored);
            *rows_of(&mut page, which).1 = moved.into();
            let how = Merge {
                clear: &[],
                fresh: &fresh,
                keep: &others,
                renamed: &[],
            };
            assert_eq!(merge_secrets(&mut page, &stored, how), vec![]);
            assert_eq!(value(&mut page, 0), "");
            // Cleared on purpose: empty, no issue.
            let (mut page, _) = for_ui(&stored);
            let how = Merge {
                clear: &fresh,
                fresh: &[],
                keep: &others,
                renamed: &[],
            };
            assert_eq!(merge_secrets(&mut page, &stored, how), vec![]);
            assert_eq!(value(&mut page, 0), "");
        }
    }

    /// Every script is kept from the page, confirmed or not; a blank one
    /// keeps the stored text unless cleared or new.
    #[test]
    fn no_script_text_reaches_the_page() {
        let mut stored = sample();
        for (id, review) in [("waiting", true), ("confirmed", false)] {
            let step = serde_json::json!({"id": id, "type": "script", "stage": "sync",
                "review": review, "script": format!("curl -H 'X-Key: {id}-hidden' http://x")});
            stored.rules[0].steps.push(serde_json::from_value(step).unwrap());
        }
        let (mut page, _) = for_ui(&stored);
        let text = serde_json::to_string(&page).unwrap();
        assert!(!text.contains("hidden"), "{text}");
        assert_eq!(
            redacted(&stored),
            ["rules/plex/steps/waiting/script", "rules/plex/steps/confirmed/script"]
        );
        let info = scripts(&stored);
        assert_eq!(
            (info[1].size, info[1].review),
            ("curl -H 'X-Key: confirmed-hidden' http://x".len(), false)
        );
        // An unrelated save keeps both texts.
        page.rules[0].name = "Plex 2".into();
        assert_eq!(merge_secrets(&mut page, &stored, keeping(&auth())), vec![]);
        let texts: Vec<&str> = page.rules[0].steps[3..]
            .iter()
            .map(|s| match &s.kind {
                StepKind::Script { script } => script.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(
            texts,
            [
                "curl -H 'X-Key: waiting-hidden' http://x",
                "curl -H 'X-Key: confirmed-hidden' http://x"
            ]
        );
        // A cleared script stays empty.
        let (mut page, _) = for_ui(&stored);
        let clear = ["rules/plex/steps/confirmed/script".to_owned()];
        let how = Merge {
            clear: &clear,
            fresh: &[],
            keep: &auth(),
            renamed: &[],
        };
        assert_eq!(merge_secrets(&mut page, &stored, how), vec![]);
        assert_eq!(page.rules[0].steps[4].kind, StepKind::Script { script: String::new() });
    }

    #[test]
    fn app_secrets_follow_url_and_account() {
        let stored: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "apps": [
                {"id": "qb", "type": "qbittorrent", "url": "http://192.168.77.10:8080",
                 "username": "admin", "password": "qbpass", "api_key": "qbkey"},
                {"id": "px", "type": "plex", "url": "http://192.168.77.10:32400",
                 "token": "plextoken", "device_key": "devkey"}
            ]
        }))
        .unwrap();
        // Another user on the same server: the password needs entering,
        // the API key (bound to the server) stays.
        let (mut page, _) = for_ui(&stored);
        let AppKind::Qbittorrent { username, .. } = &mut page.apps[0].kind else {
            panic!()
        };
        *username = "other".into();
        // Another Plex server: the token stays behind, the plex.tv device
        // key goes along.
        let AppKind::Plex { url, .. } = &mut page.apps[1].kind else {
            panic!()
        };
        *url = "http://192.168.77.11:32400".into();
        let issues = merge_secrets(&mut page, &stored, Merge::default());
        assert_eq!(reenter(&issues), ["apps.0.password", "apps.1.token"]);
        let kept = secret_values(&page);
        assert!(kept.contains(&"qbkey".to_owned()) && kept.contains(&"devkey".to_owned()));
        assert!(!kept.contains(&"qbpass".to_owned()) && !kept.contains(&"plextoken".to_owned()));
        // Deleted and made again under the same ID: nothing, no issue.
        let (mut page, _) = for_ui(&stored);
        let fresh = ["apps/qb".to_owned(), "apps/px".to_owned()];
        let how = Merge {
            clear: &[],
            fresh: &fresh,
            keep: &[],
            renamed: &[],
        };
        assert_eq!(merge_secrets(&mut page, &stored, how), vec![]);
        assert!(secret_values(&page).is_empty());
    }

    #[test]
    fn a_script_waiting_for_review_stays_off_the_page() {
        let mut stored = sample();
        let step = serde_json::json!({"id": "lucky-script", "type": "script", "stage": "sync",
            "enabled": false, "review": true, "script": "curl -H 'X-Key: hidden1' http://x"});
        stored.rules[0].steps.push(serde_json::from_value(step).unwrap());
        assert_eq!(redacted(&stored), ["rules/plex/steps/lucky-script/script"]);
        let (mut page, _) = for_ui(&stored);
        assert!(!serde_json::to_string(&page).unwrap().contains("hidden1"));
        assert_eq!(merge_secrets(&mut page, &stored, keeping(&auth())), vec![]);
        let StepKind::Script { script } = &page.rules[0].steps[3].kind else {
            panic!()
        };
        assert!(
            script.contains("hidden1"),
            "the blank page copy keeps the stored script"
        );
        // A fresh step does not.
        let (mut page, _) = for_ui(&stored);
        let fresh = ["rules/plex/steps/lucky-script".to_owned()];
        let how = Merge {
            clear: &[],
            fresh: &fresh,
            keep: &[],
            renamed: &[],
        };
        merge_secrets(&mut page, &stored, how);
        assert_eq!(page.rules[0].steps[3].kind, StepKind::Script { script: String::new() });
    }

    #[test]
    fn config_versions() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-rev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::paths::Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        assert_eq!(version(&paths).unwrap(), "none");
        let cfg = sample();
        let save = Write { by: "save", fresh: &[] };
        let a = write_config(&paths, &cfg, save).unwrap();
        assert_eq!(version(&paths).unwrap(), a, "stable while nothing writes");
        // The same content again is a new version, and none of them come
        // from the content.
        let b = write_config(&paths, &cfg, save).unwrap();
        assert_ne!(a, b);
        assert!(!a.contains(&sha256_hex(&std::fs::read(paths.config()).unwrap())));
        // A file replaced behind our back gets a new version too.
        std::fs::write(paths.config(), b"{\"schema\": 2}").unwrap();
        let c = version(&paths).unwrap();
        assert!(c != b && c != a);
        assert_eq!(read_rev(&paths).by, "external");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(paths.config_rev()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A Webhook `w`, a Bark `b` and a Telegram `t`, saved under a new
    /// directory named for `name`.
    fn three_channels(name: &str) -> (std::path::PathBuf, crate::paths::Paths, Config) {
        let dir = std::env::temp_dir().join(format!("ratatoskr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::paths::Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let base: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "channels": [
                {"id": "w", "type": "webhook", "url": "https://hooks.example.com/a?team=1", "method": "POST",
                 "headers": [{"name": "X-Tenant", "value": "blue"}, {"name": "X-Key", "value": "k1", "secret": true}]},
                {"id": "b", "type": "bark", "key": "devicekey1"},
                {"id": "t", "type": "telegram", "token": "1:bot", "chat_id": "42"}
            ]
        }))
        .unwrap();
        write_config(&paths, &base, Write { by: "save", fresh: &[] }).unwrap();
        (dir, paths, base)
    }

    /// The identities of `w`, `b` and `t` in `config.rev`.
    fn channel_ids(paths: &crate::paths::Paths) -> [String; 3] {
        let rev = read_rev(paths);
        ["w", "b", "t"].map(|c| rev.target(&format!("channels/{c}")))
    }

    #[test]
    fn target_generations_follow_where_a_channel_delivers() {
        let (dir, paths, base) = three_channels("targets");
        let save = Write { by: "save", fresh: &[] };
        let ids = channel_ids;
        let first = ids(&paths);
        write_config(&paths, &base, save).unwrap();
        assert_eq!(ids(&paths), first, "the same routes keep their identity");
        let edit = |f: &dyn Fn(&mut Config)| {
            let mut c = base.clone();
            f(&mut c);
            write_config(&paths, &c, save).unwrap();
            let now = ids(&paths);
            write_config(&paths, &base, save).unwrap();
            now
        };
        let path_only = edit(&|c| {
            if let ChannelKind::Webhook { url, .. } = &mut c.channels[0].kind {
                *url = "https://hooks.example.com/b?team=1".into();
            }
        });
        assert!(
            path_only[0] != first[0] && path_only[1] == first[1],
            "the URL path moves the Webhook only"
        );
        let query = edit(&|c| {
            if let ChannelKind::Webhook { url, .. } = &mut c.channels[0].kind {
                *url = "https://hooks.example.com/a?team=2".into();
            }
        });
        assert_ne!(query[0], path_only[0]);
        let tenant = edit(&|c| {
            if let ChannelKind::Webhook { headers, .. } = &mut c.channels[0].kind {
                headers[0].value = "green".into();
            }
        });
        assert_ne!(tenant[0], query[0], "a routing header");
        let secret = edit(&|c| {
            if let ChannelKind::Webhook { headers, .. } = &mut c.channels[0].kind {
                headers[1].value = "k2".into();
            }
        });
        assert_ne!(secret[0], tenant[0], "a secret header");
        let device = edit(&|c| {
            if let ChannelKind::Bark { key, .. } = &mut c.channels[1].kind {
                *key = "devicekey2".into();
            }
        });
        assert!(device[1] != first[1] && device[2] == first[2], "the Bark device key");
        let chat = edit(&|c| {
            if let ChannelKind::Telegram { chat_id, .. } = &mut c.channels[2].kind {
                *chat_id = "43".into();
            }
        });
        assert_ne!(chat[2], first[2], "the Telegram chat");
        let now = ids(&paths);
        let wording = edit(&|c| {
            c.channels[1].name = "phone".into();
            if let ChannelKind::Bark { sound, .. } = &mut c.channels[1].kind {
                *sound = "bell".into();
            }
        });
        assert_eq!(wording, now, "a name or a sound moves nothing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn target_generations_move_for_a_new_channel_and_an_outside_edit() {
        let (dir, paths, base) = three_channels("targets-new");
        let save = Write { by: "save", fresh: &[] };
        let ids = channel_ids;
        let now = ids(&paths);
        // Deleted and made again under its ID: a new identity.
        let mut gone = base.clone();
        gone.channels.remove(1);
        write_config(&paths, &gone, save).unwrap();
        write_config(&paths, &base, save).unwrap();
        assert_ne!(ids(&paths)[1], now[1]);
        // Marked fresh by the page: a new identity too.
        let before = ids(&paths);
        let fresh = ["channels/t".to_owned()];
        write_config(
            &paths,
            &base,
            Write {
                by: "save",
                fresh: &fresh,
            },
        )
        .unwrap();
        assert_ne!(ids(&paths)[2], before[2]);
        // Changed behind our back: every identity moves.
        let before = ids(&paths);
        std::fs::write(paths.config(), serde_json::to_vec(&base).unwrap()).unwrap();
        version(&paths).unwrap();
        let after = ids(&paths);
        assert!(before.iter().zip(&after).all(|(a, b)| a != b), "{before:?} {after:?}");
        // The record holds counters only, never a secret or a digest of one.
        let rev = String::from_utf8(std::fs::read(paths.config_rev()).unwrap()).unwrap();
        for secret in ["devicekey", "k1", "k2", "1:bot", "hooks.example.com"] {
            assert!(!rev.contains(secret), "{secret} in {rev}");
        }
        // Identities hold only for the file the record describes.
        let sha = sha256_hex(&std::fs::read(paths.config()).unwrap());
        let known = Gens::next(&Gens::local("boot", &base), None, &base, &paths, &sha);
        assert_eq!(known.channel("w"), after[0]);
        let unknown = Gens::next(&Gens::local("boot", &base), None, &base, &paths, "other");
        assert!(unknown.channel("w").starts_with("boot:"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recreated_target_after_ledger_loss_or_many_deleted_ids() {
        let (dir, paths, base) = three_channels("ledger-reset");
        let mut seen = HashSet::new();
        for broken in [None, Some("{"), Some("{}")] {
            if let Some(b) = broken {
                std::fs::write(paths.config_rev(), b).unwrap();
            } else {
                std::fs::remove_file(paths.config_rev()).unwrap();
            }
            version(&paths).unwrap();
            assert!(seen.insert(channel_ids(&paths)[0].clone()));
        }
        let mut many = base.clone();
        many.channels = (0..1100)
            .map(|i| {
                let mut ch = base.channels[0].clone();
                ch.id = format!("c{i}");
                ch
            })
            .collect();
        write_config(&paths, &many, Write::default()).unwrap();
        write_config(&paths, &base, Write::default()).unwrap();
        assert!(seen.insert(channel_ids(&paths)[0].clone()));
        assert!(read_rev(&paths).targets.len() < 1024);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn app_generations_never_go_back() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-appgen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::paths::Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let with: Config = serde_json::from_value(serde_json::json!({
            "schema": 2,
            "apps": [{"id": "qb", "type": "qbittorrent", "url": "http://192.168.77.10:8080"}]
        }))
        .unwrap();
        let save = Write { by: "save", fresh: &[] };
        write_config(&paths, &with, save).unwrap();
        let first = app_gen(&read_rev(&paths), "qb");
        write_config(&paths, &with, save).unwrap();
        assert_eq!(app_gen(&read_rev(&paths), "qb"), first, "an edit keeps it");
        let mut without = with.clone();
        without.apps.clear();
        write_config(&paths, &without, save).unwrap();
        write_config(&paths, &with, save).unwrap();
        let again = app_gen(&read_rev(&paths), "qb");
        assert!(again > first, "{again} after {first}");
        let fresh = ["apps/qb".to_owned()];
        write_config(
            &paths,
            &with,
            Write {
                by: "save",
                fresh: &fresh,
            },
        )
        .unwrap();
        assert!(app_gen(&read_rev(&paths), "qb") > again);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stricter_checks() {
        let mut cfg = sample();
        let StepKind::Http { headers, url, .. } = &mut cfg.rules[0].steps[2].kind else {
            panic!()
        };
        headers[1] = Header {
            name: "authorization".into(),
            value: "x".into(),
            secret: false,
        };
        *url = "http://user:pw@192.168.77.10/{{port}}".into();
        cfg.notify.channels = vec!["bark".into(), "bark".into()];
        cfg.general.keepalive_hosts.clear();
        cfg.rules[0].stun_servers = vec!["stun.example.net".into(), "STUN.example.net:3478".into()];
        cfg.rules[0].steps.push(Step {
            id: "s".into(),
            name: String::new(),
            enabled: true,
            stage: Stage::Publish,
            stop_on_failure: false,
            retries: 0,
            timeout: 10,
            review: false,
            kind: StepKind::Ssh {
                host: "-oProxyCommand=x".into(),
                port: 22,
                user: "root".into(),
                command: "true".into(),
            },
        });
        let codes: Vec<(String, &str)> = validate(&cfg).into_iter().map(|i| (i.path, i.code)).collect();
        for want in [
            ("rules.0.steps.2.headers.1.name", "duplicate_header"),
            ("rules.0.steps.2.url", "invalid_url"),
            ("notify.channels.1", "duplicate_channel"),
            ("general.keepalive_hosts", "required"),
            ("rules.0.steps.3.host", "invalid_value"),
            ("rules.0.stun_servers.1", "duplicate_server"),
        ] {
            assert!(codes.contains(&(want.0.to_owned(), want.1)), "{want:?} in {codes:?}");
        }
        assert!(valid_url_template("https://h:{{port}}/x?p={{port}}"));
        assert!(!valid_url_template("https://h/{{port"));
        assert_eq!(check_ssh_target("-l", "nas", 22), Err("user"));
        assert_eq!(parse_ssh_target("root@nas", 22), Ok(("root".into(), "nas".into())));
        assert_eq!(parse_ssh_target("nas", 22), Err("user"));
    }

    /// One endpoint written two ways is one entry too many; the default
    /// port is STUN's for servers and HTTP's for keepalive hosts.
    #[test]
    fn servers_name_each_endpoint_once() {
        let codes = |stun: &[&str], hosts: &[&str]| {
            let mut cfg = sample();
            cfg.rules[0].stun_servers = stun.iter().map(|s| (*s).to_owned()).collect();
            cfg.rules[0].keepalive_hosts = hosts.iter().map(|s| (*s).to_owned()).collect();
            validate(&cfg)
                .into_iter()
                .filter(|i| i.path.starts_with("rules.0.stun_servers") || i.path.starts_with("rules.0.keepalive_hosts"))
                .map(|i| (i.path, i.code))
                .collect::<Vec<_>>()
        };
        let dup = |path: &str| vec![(path.to_owned(), "duplicate_server")];
        for second in [
            "stun.example.com:3478",
            "stun.example.com:03478",
            "STUN.example.com",
            "stun.example.com.",
        ] {
            assert_eq!(
                codes(&["stun.example.com", second], &[]),
                dup("rules.0.stun_servers.1"),
                "{second}"
            );
        }
        assert_eq!(codes(&["stun.example.com", "stun.example.com:19302"], &[]), vec![]);
        for bad in [
            "[2001:db8::1]:3478",
            "[2001:db8::1]",
            "2001:db8::1",
            "stun.example.com:+3478",
        ] {
            assert_eq!(
                codes(&[bad], &[]),
                vec![("rules.0.stun_servers.0".to_owned(), "invalid_server")],
                "{bad}"
            );
        }
        for second in ["example.com:80", "example.com:0080", "EXAMPLE.com"] {
            assert_eq!(
                codes(&[], &["example.com", second]),
                dup("rules.0.keepalive_hosts.1"),
                "{second}"
            );
        }
        assert_eq!(codes(&[], &["example.com", "example.com:3478"]), vec![]);
    }

    fn v1_rule(actions: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "schema": 1,
            "notify": {"update": true, "channels": ["a", "b", "a"]},
            "channels": [{"id": "a", "type": "bark", "key": "k"}, {"id": "b", "type": "bark", "key": "k"}],
            "rules": [{"id": "r", "proto": "udp", "local_port": 41000, "actions": actions}]
        })
    }

    #[test]
    fn migration_covers_every_default_channel() {
        let steps = |actions: serde_json::Value| {
            let (cfg, notes) = Config::parse(v1_rule(&actions).to_string().as_bytes()).unwrap();
            assert_eq!(cfg.notify.channels, ["a", "b"], "defaults deduplicated");
            let got: Vec<(String, String)> = cfg.rules[0]
                .steps
                .iter()
                .filter_map(|s| match &s.kind {
                    StepKind::Notify { channel, .. } => Some((s.id.clone(), channel.clone())),
                    _ => None,
                })
                .collect();
            (got, notes.unwrap())
        };
        let (got, _) = steps(serde_json::json!([{"id": "n", "type": "notify", "channel": "a", "when": "success"}]));
        assert_eq!(
            got,
            [("n".into(), "a".into()), ("notify".into(), "b".into())],
            "b was not covered"
        );
        let (got, _) = steps(serde_json::json!([
            {"id": "n", "type": "notify", "channel": "", "enabled": false, "when": "success"}
        ]));
        assert_eq!(
            got,
            [("n".into(), String::new()), ("notify".into(), String::new())],
            "a disabled step covers nothing"
        );
        let (got, notes) = steps(serde_json::json!([
            {"id": "n", "type": "notify", "channel": "", "title": "mine", "when": "success"}
        ]));
        assert_eq!(got.len(), 1);
        assert!(notes.iter().any(|n| n.contains("自己的模板")), "{notes:?}");
        // A disabled step for one channel covers neither: one inherited step.
        let (got, _) = steps(serde_json::json!([
            {"id": "n", "type": "notify", "channel": "a", "enabled": false, "when": "success"}
        ]));
        assert_eq!(got, [("n".into(), "a".into()), ("notify".into(), String::new())]);
        // Each default covered: nothing added.
        let (got, notes) = steps(serde_json::json!([
            {"id": "n", "type": "notify", "channel": "a", "when": "success"},
            {"id": "notify", "type": "notify", "channel": "b", "when": "success"}
        ]));
        assert_eq!(got.len(), 2);
        assert!(!notes.iter().any(|n| n.contains("加了通知步骤")), "{notes:?}");
        // Neither covered: one inherited step whose ID does not clash.
        let (got, _) =
            steps(serde_json::json!([{"id": "notify", "type": "script", "script": "true", "when": "success"}]));
        assert_eq!(got, [("notify-2".into(), String::new())]);
    }

    #[test]
    fn migration_adds_no_notification_that_was_off() {
        let parse = |v: serde_json::Value| Config::parse(v.to_string().as_bytes()).unwrap().0;
        let mut v = v1_rule(&serde_json::json!([]));
        v["notify"]["update"] = false.into();
        assert!(parse(v).rules[0].steps.is_empty(), "the global switch was off");
        let mut v = v1_rule(&serde_json::json!([]));
        v["rules"][0]["notify"] = false.into();
        let cfg = parse(v);
        assert!(cfg.rules[0].steps.is_empty(), "the rule had notifications off");
        assert_eq!(cfg.rules[0].alerts.mode, AlertMode::Off);
        // A schema 2 file is read as it is: a step the user removed stays
        // removed.
        let migrated = parse(v1_rule(
            &serde_json::json!([{"id": "n", "type": "notify", "channel": "a", "when": "success"}]),
        ));
        assert_eq!(migrated.rules[0].steps.len(), 2);
        let mut again = serde_json::to_value(&migrated).unwrap();
        again["rules"][0]["steps"].as_array_mut().unwrap().truncate(1);
        let (cfg, notes) = Config::parse(again.to_string().as_bytes()).unwrap();
        assert_eq!(cfg.rules[0].steps.len(), 1);
        assert!(notes.is_none(), "no upgrade for schema 2");
    }

    #[test]
    fn migration_refuses_what_it_cannot_read() {
        for bad in [serde_json::json!({"x": 1}), serde_json::json!([1])] {
            let v = v1_rule(&bad);
            assert!(Config::parse(v.to_string().as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_failed_upgrade_leaves_the_file_and_backups_stay() {
        let dir = std::env::temp_dir().join(format!("ratatoskr-upgrade-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, backup) = (dir.join("config.json"), dir.join("config.v1.json"));
        let broken = v1_rule(&serde_json::json!("nope")).to_string();
        std::fs::write(&path, &broken).unwrap();
        assert!(upgrade_file(&path, &backup).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert!(!backup.exists());
        // Converts, but the result is invalid (port 0): nothing is written.
        let invalid =
            serde_json::json!({"schema": 1, "rules": [{"id": "r", "proto": "udp", "local_port": 0}]}).to_string();
        std::fs::write(&path, &invalid).unwrap();
        assert!(upgrade_file(&path, &backup).unwrap_err().contains("local_port"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        // An older backup with other bytes is kept; this one gets a new name.
        std::fs::write(&backup, b"older").unwrap();
        let good = v1_rule(&serde_json::json!([])).to_string();
        std::fs::write(&path, &good).unwrap();
        upgrade_file(&path, &backup).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), b"older");
        let copies: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("config.v1.") && n != "config.v1.json")
            .collect();
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(std::fs::read_to_string(dir.join(&copies[0])).unwrap(), good);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Sets `value` at a dotted path (`rules.0.steps.0.url`); an index one
    /// past the end appends.
    fn set_at(root: &mut serde_json::Value, path: &str, value: serde_json::Value) {
        let (parent, last) = path.rsplit_once('.').map_or(("", path), |(p, l)| (p, l));
        let pointer = if parent.is_empty() {
            String::new()
        } else {
            format!("/{}", parent.replace('.', "/"))
        };
        let at = root.pointer_mut(&pointer).unwrap_or_else(|| panic!("no {parent}"));
        match at {
            serde_json::Value::Array(list) => {
                let i: usize = last.parse().unwrap();
                if i == list.len() {
                    list.push(value);
                } else {
                    list[i] = value;
                }
            }
            serde_json::Value::Object(map) => {
                map.insert(last.to_owned(), value);
            }
            _ => panic!("{path} is not in an array or object"),
        }
    }

    /// The vector the page preview checks too (web/test/unit.test.mjs):
    /// every row of ui-rpc.md section 4, through the page's copy.
    #[test]
    fn shared_secret_binding_vector() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/vectors/secret-binding.json")).unwrap();
        let (stored, _) = Config::parse(v["base"].to_string().as_bytes()).unwrap();
        let strings = |x: &serde_json::Value| -> Vec<String> {
            x.as_array()
                .map(|a| a.iter().map(|s| s.as_str().unwrap().to_owned()).collect())
                .unwrap_or_default()
        };
        for case in v["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let (page, _) = for_ui(&stored);
            let mut page = serde_json::to_value(&page).unwrap();
            for edit in case["set"].as_array().into_iter().flatten() {
                set_at(&mut page, edit[0].as_str().unwrap(), edit[1].clone());
            }
            let mut page: Config = serde_json::from_value(page).unwrap();
            let (clear, fresh, keep) = (strings(&case["clear"]), strings(&case["fresh"]), strings(&case["keep"]));
            let how = Merge {
                clear: &clear,
                fresh: &fresh,
                keep: &keep,
                renamed: &strings(&case["renamed"]),
            };
            let mut issues: Vec<Vec<String>> = merge_secrets(&mut page, &stored, how)
                .into_iter()
                .map(|i| vec![i.path, i.code.to_owned()])
                .collect();
            issues.sort();
            let want: Vec<Vec<String>> = case["issues"].as_array().unwrap().iter().map(strings).collect();
            assert_eq!(issues, want, "{name}");
            let mut copy = page.clone();
            let values: BTreeMap<String, String> = slots(&mut copy)
                .into_iter()
                .map(|s| (s.path, s.value.clone()))
                .collect();
            let empty: Vec<String> = values
                .iter()
                .filter(|(_, v)| v.is_empty())
                .map(|(p, _)| p.clone())
                .collect();
            assert_eq!(empty, strings(&case["empty"]), "{name}");
            for (path, want) in case["values"].as_object().into_iter().flatten() {
                assert_eq!(values.get(path).map(String::as_str), want.as_str(), "{name}: {path}");
            }
            if let Some(want) = case["script"].as_str() {
                let script = page.rules[0].steps.iter().find_map(|s| match &s.kind {
                    StepKind::Script { script } => Some(script.as_str()),
                    _ => None,
                });
                assert_eq!(script, Some(want), "{name}");
            }
        }
    }
}
