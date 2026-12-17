//! The install and uninstall lock (`install.lock` in the run directory),
//! seen from Rust. `install.sh` and `uninstall.sh` hold it while they
//! change the plugin (see `ratatoskr_config.sh`, `lock_take`). Every writer
//! of `config.json` checks it under the config lock and refuses while it is
//! held, so an install snapshot and its rollback never miss a write.
//!
//! A process the installer started on purpose is not refused: the
//! installer's own commands carry `RATATOSKR_LOCK_TOKEN`, and the daemon it
//! starts carries `RATATOSKR_MIGRATE_TOKEN` (for the schema conversion at
//! start only). Both must equal the token in the lock's owner file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::paths::Paths;

/// A lock without an owner file counts as held this long: `mkdir` and the
/// owner file are two steps.
const UNOWNED_GRACE: Duration = Duration::from_secs(60);

/// The error code a refused writer returns (the bridge's code, so the page
/// shows the same message).
pub const CODE: &str = "bridge_maintenance";
/// The message a refused writer returns.
pub const MESSAGE: &str = "正在安装或卸载 Ratatoskr，请稍后再试";

#[must_use]
pub fn lock_dir(paths: &Paths) -> PathBuf {
    paths.run_dir.join("install.lock")
}

/// One value of the owner file.
fn owner_field(lock: &Path, key: &str) -> Option<String> {
    let owner = std::fs::read_to_string(lock.join("owner")).ok()?;
    let prefix = format!("{key}=");
    owner.lines().find_map(|l| l.strip_prefix(&prefix)).map(str::to_owned)
}

/// Field 20 (start time) of `/proc/<pid>/stat`, counted after the command name.
fn start_time(pid: &str) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(") ")?;
    rest.split(' ').nth(19).map(str::to_owned)
}

/// Does the lock's owner still run? Same rule as the shell's `lock_live`.
fn live(lock: &Path) -> bool {
    if !lock.is_dir() {
        return false;
    }
    let Some(pid) = owner_field(lock, "pid").filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) else {
        return std::fs::metadata(lock)
            .and_then(|m| m.modified())
            .map_or(true, |t| t.elapsed().map_or(true, |age| age < UNOWNED_GRACE));
    };
    if start_time(&pid) != owner_field(lock, "start_time") {
        return false;
    }
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| String::from_utf8_lossy(&c).contains("install"))
        .unwrap_or(false)
}

/// The owner's token, when an install or uninstall holds the lock now.
#[must_use]
pub fn held_token(paths: &Paths) -> Option<String> {
    let lock = lock_dir(paths);
    live(&lock).then(|| owner_field(&lock, "token").unwrap_or_default())
}

/// Is an install or uninstall changing the plugin, and is this process not
/// part of it (`RATATOSKR_LOCK_TOKEN`)?
#[must_use]
pub fn active(paths: &Paths) -> bool {
    active_with(paths, std::env::var("RATATOSKR_LOCK_TOKEN").ok().as_deref())
}

fn active_with(paths: &Paths, mine: Option<&str>) -> bool {
    match held_token(paths) {
        None => false,
        Some(token) => mine.is_none_or(|m| m.is_empty() || m != token),
    }
}

/// The token of the install that started this daemon, when it holds the
/// lock now: the daemon may convert the config for it.
#[must_use]
pub fn migrate_token(paths: &Paths) -> Option<String> {
    let mine = std::env::var("RATATOSKR_MIGRATE_TOKEN").ok()?;
    held_token(paths).filter(|t| !mine.is_empty() && *t == mine)
}

/// RPC files the bridge left behind: a page request older than two
/// minutes (`ratatoskr_rpc_<rid>.req` in the upload directory) and a
/// bridge input older than one (`rpc_<rid>.in` in the run directory).
const RPC_LEFT: [(&str, &str, u64); 2] = [("ratatoskr_rpc_", ".req", 120), ("rpc_", ".in", 60)];
/// Successful removals per directory and pass.
const PRUNE_MATCHED: usize = 512;

/// Is `name` `<prefix><rid><suffix>` with an RPC ID of 10 to 16 lowercase
/// letters and digits?
fn rpc_name(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|n| n.strip_suffix(suffix))
        .is_some_and(|rid| {
            (10..=16).contains(&rid.len()) && rid.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Removes RPC files the bridge left behind (see [`RPC_LEFT`]): regular
/// files only, never through a symlink, at most [`PRUNE_MATCHED`] files
/// with a bridge name per directory, however many other files it holds.
/// Returns how many went.
#[must_use]
pub fn prune_rpc(paths: &Paths) -> usize {
    let mut removed = 0;
    let dirs = [&paths.upload_dir, &paths.run_dir];
    for (dir, (prefix, suffix, age)) in dirs.into_iter().zip(RPC_LEFT) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let start = removed;
        let named = entries
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| rpc_name(n, prefix, suffix)));
        for entry in named {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let old = meta
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|d| d.as_secs() > age);
            if meta.file_type().is_file() && old && std::fs::remove_file(&path).is_ok() {
                removed += 1;
                if removed - start == PRUNE_MATCHED {
                    break;
                }
            }
        }
    }
    removed
}

// ---- the install's config snapshot ---------------------------------------

/// What [`restore_config`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Restored {
    /// The config is the snapshot's: nothing to do.
    Unchanged,
    /// The conversion this install's daemon made was undone.
    Restored,
    /// Someone else wrote the config after the snapshot: it stays, and the
    /// snapshot is kept next to it under this name (`None`: there was no
    /// config before).
    Kept(Option<PathBuf>),
}

/// The config lock, taken by an install that holds the install lock.
fn install_config_lock(paths: &Paths, token: &str) -> Result<ratatoskr_sys::lock::Lock, String> {
    if token.is_empty() || held_token(paths).as_deref() != Some(token) {
        return Err("安装锁不属于本次安装".into());
    }
    ratatoskr_sys::lock::acquire(&paths.config_lock(), Duration::from_secs(30)).map_err(|e| format!("配置锁：{e}"))
}

/// The schema 1 backups next to the config (`config.v1*.json`).
fn v1_backups(paths: &Paths) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&paths.config_dir)
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.starts_with("config.v1") && n.ends_with(".json"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The SHA-256 of a config, or `none` for no file.
fn sha_of(data: Option<&[u8]>) -> String {
    data.map_or_else(|| "none".to_owned(), crate::config::sha256_hex)
}

/// Copies `config.json` and `config.rev` into `dir` (0600) under the config
/// lock, with the list of schema 1 backups. Every writer checks the install
/// lock under the same lock, so nothing written later is missed by
/// [`restore_config`]. `token` is the install lock's.
///
/// # Errors
/// The install lock is not this install's, or a copy failed.
pub fn snapshot_config(paths: &Paths, dir: &Path, token: &str) -> Result<(), String> {
    let _guard = install_config_lock(paths, token)?;
    let io = |what: &str, e: std::io::Error| format!("{what}：{e}");
    ratatoskr_sys::fsx::ensure_dir(dir, 0o700).map_err(|e| io("创建备份目录", e))?;
    let data = ratatoskr_sys::fsx::read_optional(&paths.config()).map_err(|e| io("读取配置文件", e))?;
    if let Some(d) = &data {
        ratatoskr_sys::fsx::write_atomic(&dir.join("config.json"), d, 0o600).map_err(|e| io("备份配置文件", e))?;
        if std::fs::read(dir.join("config.json")).ok().as_deref() != Some(d.as_slice()) {
            return Err("配置文件的备份与原文件不一致".into());
        }
        std::fs::write(dir.join("present"), b"").map_err(|e| io("备份配置文件", e))?;
    }
    if let Some(rev) = ratatoskr_sys::fsx::read_optional(&paths.config_rev()).map_err(|e| io("读取配置版本", e))?
    {
        ratatoskr_sys::fsx::write_atomic(&dir.join("config.rev"), &rev, 0o600).map_err(|e| io("备份配置版本", e))?;
    }
    let mut list = v1_backups(paths).join("\n");
    list.push('\n');
    std::fs::write(dir.join("v1.list"), list).map_err(|e| io("备份配置文件", e))?;
    std::fs::write(dir.join("sha256"), sha_of(data.as_deref())).map_err(|e| io("备份配置文件", e))?;
    Ok(())
}

/// Puts the config of a snapshot back for a rollback, under the config
/// lock: only when the file is still the snapshot's, or is exactly the
/// conversion the daemon of the install with token `migrate` made from it
/// (an install that takes over a dead one's lock passes the dead one's).
/// Any other change came from someone else after the snapshot: that file
/// stays and the snapshot is kept beside it (see [`Restored::Kept`]).
/// Snapshots of older installers (no `sha256`) work too. `token` is the
/// install lock's.
///
/// # Errors
/// The install lock is not this install's, the snapshot is broken, or a
/// write failed.
pub fn restore_config(paths: &Paths, dir: &Path, token: &str, migrate: &str) -> Result<Restored, String> {
    use ratatoskr_sys::fsx;
    let _guard = install_config_lock(paths, token)?;
    let io = |what: &str, e: std::io::Error| format!("{what}：{e}");
    let snap = if dir.join("present").exists() {
        Some(std::fs::read(dir.join("config.json")).map_err(|e| io("读取备份的配置文件", e))?)
    } else {
        None
    };
    let snap_sha = sha_of(snap.as_deref());
    if let Ok(recorded) = std::fs::read_to_string(dir.join("sha256"))
        && recorded.trim() != snap_sha
    {
        return Err("备份的配置文件已损坏".into());
    }
    let now = fsx::read_optional(&paths.config()).map_err(|e| io("读取配置文件", e))?;
    let now_sha = sha_of(now.as_deref());
    if now_sha == snap_sha {
        return Ok(Restored::Unchanged);
    }
    let rev = crate::config::read_rev(paths);
    let ours = rev.by == "migrate"
        && !migrate.is_empty()
        && rev.lock == migrate
        && rev.from_sha256 == snap_sha
        && rev.sha256 == now_sha;
    if !ours {
        let Some(snap) = snap else {
            return Ok(Restored::Kept(None));
        };
        let stamp = crate::time::now();
        let mut kept = paths.config_dir.join(format!("config.json.pre-upgrade.{stamp}"));
        for n in 1..100 {
            if !kept.exists() {
                break;
            }
            kept = paths.config_dir.join(format!("config.json.pre-upgrade.{stamp}.{n}"));
        }
        if kept.exists() {
            return Err("无法为备份的配置文件找到空闲的文件名".into());
        }
        fsx::write_atomic(&kept, &snap, 0o600).map_err(|e| io("保留备份的配置文件", e))?;
        return Ok(Restored::Kept(Some(kept)));
    }
    match &snap {
        Some(d) => fsx::write_atomic(&paths.config(), d, 0o600).map_err(|e| io("恢复配置文件", e))?,
        None => std::fs::remove_file(paths.config()).map_err(|e| io("删除配置文件", e))?,
    }
    match fsx::read_optional(&dir.join("config.rev")).map_err(|e| io("读取备份的配置版本", e))? {
        Some(r) => fsx::write_atomic(&paths.config_rev(), &r, 0o600).map_err(|e| io("恢复配置版本", e))?,
        None => match std::fs::remove_file(paths.config_rev()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io("删除配置版本", e)),
            _ => {}
        },
    }
    // The conversion's own schema 1 copy goes; older ones stay.
    let before = std::fs::read_to_string(dir.join("v1.list")).unwrap_or_default();
    for name in v1_backups(paths) {
        if !before.lines().any(|l| l == name) {
            std::fs::remove_file(paths.config_dir.join(&name)).map_err(|e| io("删除转换留下的备份", e))?;
        }
    }
    Ok(Restored::Restored)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Holds the lock as an install whose owner file is not written yet.
    pub(crate) fn hold(paths: &Paths) {
        std::fs::create_dir_all(lock_dir(paths)).unwrap();
    }

    pub(crate) fn release(paths: &Paths) {
        let _ = std::fs::remove_dir_all(lock_dir(paths));
    }

    #[test]
    fn a_fresh_lock_without_an_owner_counts_as_held() {
        let root = std::env::temp_dir().join(format!("rtk-maint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        assert!(!active_with(&paths, None));
        hold(&paths);
        assert!(active_with(&paths, None));
        assert!(active_with(&paths, Some("other")));
        // The owner file names a token: its holder is not refused.
        std::fs::write(lock_dir(&paths).join("owner"), "token=t1\n").unwrap();
        assert!(active_with(&paths, None), "no pid yet: still held");
        // A pid that does not run: the lock is stale.
        std::fs::write(
            lock_dir(&paths).join("owner"),
            "pid=999999999\nstart_time=1\ntoken=t1\n",
        )
        .unwrap();
        assert!(!active_with(&paths, None));
        release(&paths);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_old_rpc_files_of_the_bridge_are_pruned() {
        let root = std::env::temp_dir().join(format!("rtk-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.upload_dir).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(600);
        let put = |p: &Path, aged: bool| {
            std::fs::write(p, "x").unwrap();
            if aged {
                std::fs::File::options()
                    .write(true)
                    .open(p)
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        };
        let up = |n: &str| paths.upload_dir.join(n);
        let run = |n: &str| paths.run_dir.join(n);
        put(&up("ratatoskr_rpc_abc123def4.req"), true);
        put(&run("rpc_abc123def4.in"), true);
        // Too new, another name, another ID, the result file.
        put(&up("ratatoskr_rpc_abc123def5.req"), false);
        put(&up("ratatoskr_rpc_ABC123DEF9.req"), true);
        put(&up("ratatoskr_rpc_short.req"), true);
        put(&up("ratatoskr_rpc_abc123def4.json"), true);
        put(&run("ctl.sock.rpc_abc123def4.in"), true);
        // A symlink with a matching name is left alone, and so is its target.
        let target = root.join("keep");
        put(&target, true);
        std::os::unix::fs::symlink(&target, up("ratatoskr_rpc_abc123def6.req")).unwrap();
        assert_eq!(prune_rpc(&paths), 2);
        assert!(!up("ratatoskr_rpc_abc123def4.req").exists());
        assert!(!run("rpc_abc123def4.in").exists());
        for kept in [
            up("ratatoskr_rpc_abc123def5.req"),
            up("ratatoskr_rpc_ABC123DEF9.req"),
            up("ratatoskr_rpc_short.req"),
            up("ratatoskr_rpc_abc123def4.json"),
            run("ctl.sock.rpc_abc123def4.in"),
            target,
        ] {
            assert!(kept.exists(), "{}", kept.display());
        }
        assert!(std::fs::symlink_metadata(up("ratatoskr_rpc_abc123def6.req")).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A shared upload directory full of other files: one prune still
    /// finds every old request, wherever the directory lists it.
    #[test]
    fn other_files_never_hide_old_requests() {
        let root = std::env::temp_dir().join(format!("rtk-prune-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.upload_dir).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(600);
        for i in 0..1350 {
            std::fs::write(paths.upload_dir.join(format!("other-{i:04}.bin")), "x").unwrap();
        }
        for i in 0..640 {
            std::fs::create_dir(paths.upload_dir.join(format!("ratatoskr_rpc_d{i:010}.req"))).unwrap();
        }
        let stale: Vec<PathBuf> = (0..40)
            .map(|i| paths.upload_dir.join(format!("ratatoskr_rpc_r{i:010}.req")))
            .collect();
        for p in &stale {
            std::fs::write(p, "secret").unwrap();
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert_eq!(prune_rpc(&paths), 40);
        assert!(stale.iter().all(|p| !p.exists()));
        assert_eq!(std::fs::read_dir(&paths.upload_dir).unwrap().count(), 1350 + 640);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A config dir and an install lock whose owner is gone.
    fn installing(name: &str) -> (std::path::PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("rtk-snap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        hold(&paths);
        std::fs::write(
            lock_dir(&paths).join("owner"),
            "pid=999999999\nstart_time=1\ntoken=t1\n",
        )
        .unwrap();
        (root, paths)
    }

    #[test]
    fn a_rollback_undoes_only_its_own_conversion() {
        let (root, paths) = installing("own");
        let snap = root.join("snap");
        let v1 = br#"{"schema":1}"#;
        std::fs::write(paths.config(), v1).unwrap();
        std::fs::write(paths.config_dir.join("config.v1.1700000000.json"), "older").unwrap();
        // Not this install's lock: no snapshot.
        let e = snapshot_config(&paths, &snap, "t1").unwrap_err();
        assert!(e.contains("安装锁"), "{e}");
        // A lock without a pid counts as held for a minute.
        std::fs::write(lock_dir(&paths).join("owner"), "token=t1\n").unwrap();
        snapshot_config(&paths, &snap, "t1").unwrap();
        assert_eq!(restore_config(&paths, &snap, "t1", "t1").unwrap(), Restored::Unchanged);
        // The daemon of this install converts: undone, with its schema 1 copy.
        crate::config::upgrade_config(&paths, "t1").unwrap();
        assert!(paths.config_v1().exists());
        assert_eq!(restore_config(&paths, &snap, "t1", "t1").unwrap(), Restored::Restored);
        assert_eq!(std::fs::read(paths.config()).unwrap(), v1);
        assert!(!paths.config_v1().exists());
        assert!(paths.config_dir.join("config.v1.1700000000.json").exists());
        // The conversion of a dead install whose lock this one took over.
        crate::config::upgrade_config(&paths, "t0").unwrap();
        assert_eq!(restore_config(&paths, &snap, "t1", "t0").unwrap(), Restored::Restored);
        // A conversion for another install, then a save: both kept.
        crate::config::upgrade_config(&paths, "t0").unwrap();
        assert!(matches!(
            restore_config(&paths, &snap, "t1", "t1").unwrap(),
            Restored::Kept(Some(_))
        ));
        std::fs::write(paths.config(), br#"{"schema":2,"rules":[]}"#).unwrap();
        let Restored::Kept(Some(kept)) = restore_config(&paths, &snap, "t1", "t1").unwrap() else {
            panic!("a later write must stay");
        };
        assert_eq!(std::fs::read(&kept).unwrap(), v1);
        assert_eq!(std::fs::read(paths.config()).unwrap(), br#"{"schema":2,"rules":[]}"#);
        release(&paths);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
