//! SSH key and host trust for `ssh` steps. The key lives in the config
//! directory; dbclient reads `known_hosts` under a private `HOME`.
//!
//! Key and `known_hosts` changes hold the SSH lock and go through a private
//! file in the same directory; the old file stays until the new one checks
//! out. Host trust has two phases: [`probe`] reads the host's keys into a
//! scratch `known_hosts`, [`confirm`] records them only for the fingerprint
//! the user confirmed.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde::Serialize;

use ratatoskr_core::actions::ssh_hint;
use ratatoskr_core::config;
use ratatoskr_core::paths::Paths;
use ratatoskr_sys::{Cmd, Output, Runner, fsx, lock};

/// The largest private key accepted, in bytes.
pub const KEY_LIMIT: usize = 16 * 1024;

static SEQ: AtomicU64 = AtomicU64::new(0);

/// A name for a scratch file or directory in `dir`, unique to this call.
fn scratch(dir: &Path, what: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{what}.{}.{n}", std::process::id()))
}

fn ssh_lock(paths: &Paths) -> Result<lock::Lock, String> {
    fsx::ensure_dir(&paths.ssh_dir(), 0o700).map_err(|e| format!("创建 SSH 目录：{e}"))?;
    lock::acquire(&paths.ssh_dir().join(".lock"), Duration::from_secs(10))
        .map_err(|e| format!("SSH 密钥正被别的操作占用，稍后再试：{e}"))
}

fn exit_text(out: &Output) -> String {
    if out.timed_out {
        "超时".into()
    } else {
        out.code.map_or_else(|| "被信号终止".into(), |c| format!("退出码 {c}"))
    }
}

/// The public key line of the private key at `key`.
fn public_of(runner: &dyn Runner, key: &Path) -> Result<String, String> {
    let arg = key.to_string_lossy().into_owned();
    let out = runner
        .run(&Cmd::new("dropbearkey", &["-y", "-f", &arg]).timeout(Duration::from_secs(10)))
        .map_err(|e| format!("没能运行密钥工具（dropbearkey）：{}", e.kind()))?;
    out.stdout
        .lines()
        .find(|l| l.starts_with("ssh-") || l.starts_with("ecdsa-"))
        .filter(|_| out.success())
        .map(|l| l.trim().replace("root@", "ratatoskr@"))
        .ok_or_else(|| "读不出这个私钥。只支持没有密码的 OpenSSH 私钥，或 Dropbear 格式".to_owned())
}

/// Puts the key at `tmp` in place of the stored key once dropbear reads
/// it. `tmp` is gone afterwards either way; the old key stays on failure.
fn install(runner: &dyn Runner, paths: &Paths, tmp: &Path) -> Result<String, String> {
    let result = std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("设置密钥权限：{e}"))
        .and_then(|()| public_of(runner, tmp))
        .and_then(|public| {
            std::fs::rename(tmp, paths.ssh_key())
                .map(|()| public)
                .map_err(|e| format!("保存密钥：{e}"))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Creates the key unless it exists (`force`: a new one anyway); returns
/// the public key.
pub fn keygen(runner: &dyn Runner, paths: &Paths, force: bool) -> Result<String, String> {
    let _guard = ssh_lock(paths)?;
    if !force && paths.ssh_key().exists() {
        return public_of(runner, &paths.ssh_key());
    }
    let tmp = scratch(&paths.ssh_dir(), "keygen");
    let arg = tmp.to_string_lossy().into_owned();
    let cmd = Cmd::new("dropbearkey", &["-t", "ed25519", "-f", &arg]).timeout(Duration::from_secs(30));
    match runner.run(&cmd) {
        Ok(out) if out.success() && tmp.exists() => install(runner, paths, &tmp),
        Ok(out) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("生成密钥失败：{}", exit_text(&out)))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("没能运行密钥工具（dropbearkey）：{}", e.kind()))
        }
    }
}

/// Does `data` look like a private key: OpenSSH PEM, or dropbear's
/// format (a length-prefixed key type)?
fn looks_like_key(data: &[u8]) -> bool {
    let pem = String::from_utf8_lossy(data);
    let pem = pem.trim_start().starts_with("-----BEGIN ") && pem.contains("PRIVATE KEY-----");
    let dropbear = data
        .get(4..)
        .is_some_and(|rest| rest.starts_with(b"ssh-") || rest.starts_with(b"ecdsa-"));
    pem || dropbear
}

/// Imports a private key that dropbear can read (dropbear format, or
/// unencrypted OpenSSH format on recent dropbear). Returns the public key.
pub fn import(runner: &dyn Runner, paths: &Paths, data: &[u8]) -> Result<String, String> {
    if data.is_empty() || data.len() > KEY_LIMIT {
        return Err(format!("密钥大小不对（应为 1 到 {KEY_LIMIT} 字节）"));
    }
    if !looks_like_key(data) {
        return Err("这不是私钥。只支持没有密码的 OpenSSH 私钥，或 Dropbear 格式".into());
    }
    let _guard = ssh_lock(paths)?;
    let tmp = scratch(&paths.ssh_dir(), "import");
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入密钥：{e}"));
    }
    install(runner, paths, &tmp)
}

/// [`import`] for a key sent as base64 (the page reads files as bytes).
pub fn import_b64(runner: &dyn Runner, paths: &Paths, b64: &str) -> Result<String, String> {
    let compact: String = b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() > KEY_LIMIT.div_ceil(3) * 4 {
        return Err(format!("密钥大小不对（应为 1 到 {KEY_LIMIT} 字节）"));
    }
    let data = STANDARD
        .decode(compact)
        .map_err(|_| "密钥不是有效的 base64".to_owned())?;
    import(runner, paths, &data)
}

/// The public key line (`ssh-ed25519 AAAA… comment`).
pub fn public_key(runner: &dyn Runner, paths: &Paths) -> Result<String, String> {
    public_of(runner, &paths.ssh_key())
}

/// A host's keys as read by [`probe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostKeys {
    pub host: String,
    pub port: u16,
    /// The `known_hosts` lines dbclient wrote.
    pub lines: Vec<String>,
    /// `SHA256:<base64>` of each key, in line order.
    pub fingerprints: Vec<String>,
}

/// The result of [`confirm`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trusted {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    /// Did a login with the recorded key and our key work?
    pub login: bool,
    /// Why not, as a fixed description.
    pub error: String,
}

/// The OpenSSH-style fingerprint of a `known_hosts` line.
fn fingerprint(line: &str) -> Option<String> {
    let blob = line.split_whitespace().nth(2)?;
    let bytes = STANDARD.decode(blob).ok()?;
    let d = ring::digest::digest(&ring::digest::SHA256, &bytes);
    Some(format!("SHA256:{}", STANDARD_NO_PAD.encode(d.as_ref())))
}

fn parse_target(target: &str, port: u16) -> Result<(String, String), String> {
    config::parse_ssh_target(target, port).map_err(|f| match f {
        "port" => "端口无效".to_owned(),
        "host" => "主机名或 IP 无效".to_owned(),
        _ => "目标应为 用户@主机".to_owned(),
    })
}

/// One `true` over dbclient as `user@host`. `accept`: record an unknown
/// host key (only ever into a scratch `HOME`).
fn dbclient(paths: &Paths, home: &Path, to: (&str, &str, u16), accept: bool) -> Cmd {
    let (user, host, port) = to;
    let key = paths.ssh_key().to_string_lossy().into_owned();
    let port = port.to_string();
    let target = format!("{user}@{host}");
    let mut args = Vec::new();
    if accept {
        args.push("-y");
    }
    args.extend(["-T", "-i", &key, "-p", &port, &target, "true"]);
    Cmd::new("dbclient", &args)
        .timeout(Duration::from_secs(20))
        .env("HOME", &home.to_string_lossy())
}

/// Connects once with a scratch `known_hosts` and returns the host's
/// keys. Trusts nothing.
pub fn probe(runner: &dyn Runner, paths: &Paths, target: &str, port: u16) -> Result<HostKeys, String> {
    let (user, host) = parse_target(target, port)?;
    if !paths.ssh_key().exists() {
        return Err("还没有 SSH 密钥，先生成或导入密钥".into());
    }
    fsx::ensure_dir(&paths.ssh_dir(), 0o700).map_err(|e| format!("创建 SSH 目录：{e}"))?;
    let home = scratch(&paths.ssh_dir(), "probe");
    let out = fsx::ensure_dir(&home.join(".ssh"), 0o700)
        .map_err(|e| format!("创建临时目录：{e}"))
        .and_then(|()| {
            runner
                .run(&dbclient(paths, &home, (&user, &host, port), true))
                .map_err(|e| format!("没能启动 SSH 客户端（dbclient）：{}", e.kind()))
        });
    let read = std::fs::read_to_string(home.join(".ssh/known_hosts")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&home);
    let out = out?;
    let lines: Vec<String> = read
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    if lines.is_empty() {
        let why = ssh_hint(&out.stderr).map_or_else(|| exit_text(&out), str::to_owned);
        return Err(format!("没有读到主机的指纹：{why}"));
    }
    let fingerprints = lines.iter().filter_map(|l| fingerprint(l)).collect();
    Ok(HostKeys {
        host,
        port,
        lines,
        fingerprints,
    })
}

/// Replaces the lines for the hosts in `lines` with `lines`; keeps the
/// rest. Written atomically, 0600.
fn merge_known_hosts(path: &Path, lines: &[String]) -> Result<(), String> {
    let names: Vec<&str> = lines.iter().filter_map(|l| l.split_whitespace().next()).collect();
    let old = fsx::read_optional(path)
        .map_err(|e| format!("读取 known_hosts：{e}"))?
        .unwrap_or_default();
    let old = String::from_utf8_lossy(&old);
    let mut out: Vec<&str> = old
        .lines()
        .filter(|l| !l.split_whitespace().next().is_some_and(|n| names.contains(&n)))
        .collect();
    out.extend(lines.iter().map(String::as_str));
    let mut text = out.join("\n");
    text.push('\n');
    fsx::write_atomic(path, text.as_bytes(), 0o600).map_err(|e| format!("写入 known_hosts：{e}"))
}

/// Trusts the host when its key still has `fingerprint`: reads the keys
/// again, records them in `known_hosts` (replacing older lines for that
/// host) and tries a login with strict host checking.
pub fn confirm(
    runner: &dyn Runner,
    paths: &Paths,
    target: &str,
    port: u16,
    fingerprint: &str,
) -> Result<Trusted, String> {
    let keys = probe(runner, paths, target, port)?;
    if !keys.fingerprints.iter().any(|f| f == fingerprint) {
        return Err("主机现在的指纹和你确认的不一样，没有信任它".into());
    }
    {
        let _guard = ssh_lock(paths)?;
        fsx::ensure_dir(&paths.ssh_home().join(".ssh"), 0o700).map_err(|e| format!("创建 known_hosts 目录：{e}"))?;
        merge_known_hosts(&paths.known_hosts(), &keys.lines)?;
    }
    let (user, host) = parse_target(target, port)?;
    let login = match runner.run(&dbclient(paths, &paths.ssh_home(), (&user, &host, port), false)) {
        Ok(out) if out.success() => Ok(()),
        Ok(out) => Err(ssh_hint(&out.stderr).map_or_else(|| exit_text(&out), str::to_owned)),
        Err(e) => Err(format!("没能启动 SSH 客户端（dbclient）：{}", e.kind())),
    };
    Ok(Trusted {
        host: keys.host,
        port,
        fingerprint: fingerprint.to_owned(),
        login: login.is_ok(),
        error: login.err().unwrap_or_default(),
    })
}

/// `ssh-trust user@host [port] [--fingerprint SHA256:…]`: shows the host
/// keys and records them, for the given fingerprint or (as before) for
/// the key the host shows now; then checks the login.
pub fn cli(runner: &dyn Runner, paths: &Paths, args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut port = 22;
    let mut pinned = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--fingerprint" => pinned = Some(it.next().ok_or("--fingerprint 缺少值")?.clone()),
            p if target.is_some() => port = p.parse().map_err(|_| format!("端口无效：{p}"))?,
            t => target = Some(t.to_owned()),
        }
    }
    let target = target.ok_or("缺少 用户@主机")?;
    let keys = probe(runner, paths, &target, port)?;
    for (line, fp) in keys.lines.iter().zip(&keys.fingerprints) {
        let kind = line.split_whitespace().nth(1).unwrap_or("");
        println!("{} {kind} {fp}", keys.host);
    }
    let fp = match pinned {
        Some(p) => p,
        None => keys.fingerprints.first().cloned().ok_or("主机密钥无法识别")?,
    };
    let t = confirm(runner, paths, &target, port, &fp)?;
    println!("已记录主机密钥 {}", t.fingerprint);
    if t.login {
        println!("登录验证成功");
        Ok(())
    } else {
        Err(format!("登录失败：{}", t.error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::Mutex;

    /// dropbearkey and dbclient as files: a key is good when it holds
    /// `GOOD`; dbclient with `-y` writes `host_line`.
    #[derive(Default)]
    struct Fake {
        new_key: Vec<u8>,
        host_line: String,
        login: bool,
        calls: Mutex<Vec<String>>,
    }

    fn ok(stdout: &str) -> Output {
        Output {
            code: Some(0),
            stdout: stdout.into(),
            ..Output::default()
        }
    }

    impl Runner for Fake {
        fn run(&self, cmd: &Cmd) -> io::Result<Output> {
            self.calls.lock().unwrap().push(cmd.display());
            let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
            match (cmd.program.as_str(), args.as_slice()) {
                ("dropbearkey", ["-t", _, "-f", path]) => {
                    std::fs::write(path, &self.new_key)?;
                    Ok(ok(""))
                }
                ("dropbearkey", ["-y", "-f", path]) => {
                    let good = std::fs::read(path)?.ends_with(b"GOOD");
                    Ok(if good {
                        ok("Public key portion is:\nssh-ed25519 AAAA root@router\n")
                    } else {
                        Output {
                            code: Some(1),
                            ..Output::default()
                        }
                    })
                }
                ("dbclient", args) => {
                    let home = cmd.env.iter().find(|(k, _)| k == "HOME").unwrap().1.clone();
                    if args.contains(&"-y") {
                        std::fs::write(format!("{home}/.ssh/known_hosts"), format!("{}\n", self.host_line))?;
                    }
                    Ok(if self.login {
                        ok("")
                    } else {
                        Output {
                            code: Some(1),
                            stderr: "dbclient: Exited: No auth methods could be used.".into(),
                            ..Output::default()
                        }
                    })
                }
                _ => panic!("unexpected {}", cmd.display()),
            }
        }
    }

    fn paths(name: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("ratatoskr-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Paths::under(&root);
        std::fs::create_dir_all(&p.config_dir).unwrap();
        p
    }

    /// Files in the SSH directory other than the lock.
    fn files(p: &Paths) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(p.ssh_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".lock")
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_new_key_replaces_the_old_one_only_when_it_works() {
        let p = paths("keygen");
        let bad = Fake {
            new_key: b"broken".to_vec(),
            ..Fake::default()
        };
        fsx::ensure_dir(&p.ssh_dir(), 0o700).unwrap();
        std::fs::write(p.ssh_key(), b"old GOOD").unwrap();
        assert!(keygen(&bad, &p, true).is_err());
        assert_eq!(std::fs::read(p.ssh_key()).unwrap(), b"old GOOD");
        assert_eq!(files(&p), ["id_ratatoskr"], "no scratch left");
        // Without force an existing key is kept.
        let good = Fake {
            new_key: b"new GOOD".to_vec(),
            ..Fake::default()
        };
        keygen(&good, &p, false).unwrap();
        assert_eq!(std::fs::read(p.ssh_key()).unwrap(), b"old GOOD");
        assert_eq!(keygen(&good, &p, true).unwrap(), "ssh-ed25519 AAAA ratatoskr@router");
        assert_eq!(std::fs::read(p.ssh_key()).unwrap(), b"new GOOD");
        let mode = std::fs::metadata(p.ssh_key()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(files(&p), ["id_ratatoskr"]);
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_import_keeps_the_old_key_unless_dropbear_reads_the_new_one() {
        let p = paths("import");
        let fake = Fake::default();
        fsx::ensure_dir(&p.ssh_dir(), 0o700).unwrap();
        std::fs::write(p.ssh_key(), b"old GOOD").unwrap();
        // Built in pieces so the source never holds a whole key header.
        let kind = ["OPENSSH", "PRIVATE KEY"].join(" ");
        let pem = |tail: &str| format!("-----BEGIN {kind}-----\nxx\n-----END {kind}-----\n{tail}");
        assert!(import(&fake, &p, pem("bad").as_bytes()).is_err());
        assert!(import(&fake, &p, b"just text GOOD").is_err(), "not a key");
        assert!(import(&fake, &p, &vec![b'x'; KEY_LIMIT + 1]).is_err());
        assert!(fake.calls.lock().unwrap().len() == 1, "only the PEM reached dropbear");
        assert_eq!(std::fs::read(p.ssh_key()).unwrap(), b"old GOOD");
        assert_eq!(files(&p), ["id_ratatoskr"]);
        let b64 = STANDARD.encode(pem("GOOD"));
        assert_eq!(
            import_b64(&fake, &p, &b64).unwrap(),
            "ssh-ed25519 AAAA ratatoskr@router"
        );
        assert_eq!(std::fs::read(p.ssh_key()).unwrap(), pem("GOOD").as_bytes());
        let mode = std::fs::metadata(p.ssh_key()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(import_b64(&fake, &p, "not base64!").is_err());
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_host_is_trusted_only_for_the_confirmed_fingerprint() {
        let p = paths("trust");
        fsx::ensure_dir(&p.ssh_dir(), 0o700).unwrap();
        std::fs::write(p.ssh_key(), b"k GOOD").unwrap();
        let blob = STANDARD.encode(b"host key blob");
        let fake = Fake {
            host_line: format!("nas.lan ssh-ed25519 {blob}"),
            login: true,
            ..Fake::default()
        };
        assert!(probe(&fake, &p, "root@-oProxyCommand=x", 22).is_err());
        assert!(fake.calls.lock().unwrap().is_empty(), "a bad target never runs");
        let keys = probe(&fake, &p, "root@nas.lan", 22).unwrap();
        assert_eq!(keys.lines.len(), 1);
        assert!(keys.fingerprints[0].starts_with("SHA256:"));
        assert!(!p.known_hosts().exists(), "a probe trusts nothing");
        assert_eq!(files(&p), ["id_ratatoskr"], "the scratch HOME is gone");

        assert!(confirm(&fake, &p, "root@nas.lan", 22, "SHA256:other").is_err());
        assert!(!p.known_hosts().exists());
        fsx::ensure_dir(&p.ssh_home().join(".ssh"), 0o700).unwrap();
        std::fs::write(p.known_hosts(), "nas.lan ssh-ed25519 OLD\nother.lan ssh-ed25519 KEEP\n").unwrap();
        let t = confirm(&fake, &p, "root@nas.lan", 22, &keys.fingerprints[0]).unwrap();
        assert!(t.login);
        let kh = std::fs::read_to_string(p.known_hosts()).unwrap();
        assert_eq!(kh, format!("other.lan ssh-ed25519 KEEP\nnas.lan ssh-ed25519 {blob}\n"));
        let mode = std::fs::metadata(p.known_hosts()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // The check login ran without -y, against the real known_hosts.
        let calls = fake.calls.lock().unwrap();
        assert!(!calls.last().unwrap().contains(" -y "), "{}", calls.last().unwrap());
        drop(calls);

        let refused = Fake { login: false, ..fake };
        let t = confirm(&refused, &p, "root@nas.lan", 22, &keys.fingerprints[0]).unwrap();
        assert_eq!((t.login, t.error.as_str()), (false, "认证失败：对方没有接受密钥"));
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }
}
