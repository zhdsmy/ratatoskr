//! SSH key and host trust for `ssh` actions. The key lives in the config
//! directory; dbclient reads `known_hosts` under a private `HOME`.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use ratatoskr_core::paths::Paths;
use ratatoskr_sys::{Cmd, Runner, SystemRunner, fsx};

/// Creates the key unless it exists; returns the public key.
pub fn keygen(paths: &Paths, force: bool) -> Result<String, String> {
    let key = paths.ssh_key();
    fsx::ensure_dir(&paths.ssh_dir(), 0o700).map_err(|e| format!("创建 SSH 目录：{e}"))?;
    if force && key.exists() {
        std::fs::remove_file(&key).map_err(|e| format!("删除旧密钥：{e}"))?;
    }
    let key_arg = key.to_string_lossy().into_owned();
    if !key.exists() {
        let out = SystemRunner
            .run(&Cmd::new("dropbearkey", &["-t", "ed25519", "-f", &key_arg]).timeout(Duration::from_secs(30)))
            .map_err(|e| format!("dropbearkey：{e}"))?;
        if !out.success() {
            return Err(format!("生成密钥失败：{}", out.summary()));
        }
    }
    public_key(paths)
}

/// Imports an existing private key that dropbear can read (dropbear
/// format, or unencrypted OpenSSH format on recent dropbear).
/// Returns the public key.
pub fn import(paths: &Paths, data: &[u8]) -> Result<String, String> {
    if data.is_empty() || data.len() > 16 * 1024 {
        return Err("密钥文件大小不对".into());
    }
    fsx::ensure_dir(&paths.ssh_dir(), 0o700).map_err(|e| format!("创建 SSH 目录：{e}"))?;
    let tmp = paths.ssh_dir().join("import.tmp");
    fsx::write_atomic(&tmp, data, 0o600).map_err(|e| format!("写入密钥：{e}"))?;
    let tmp_arg = tmp.to_string_lossy().into_owned();
    let out = SystemRunner
        .run(&Cmd::new("dropbearkey", &["-y", "-f", &tmp_arg]).timeout(Duration::from_secs(10)))
        .map_err(|e| format!("dropbearkey：{e}"));
    if !out.as_ref().is_ok_and(|o| o.success() && o.stdout.contains("ssh-")) {
        let _ = std::fs::remove_file(&tmp);
        return Err("dropbear 无法读取这个私钥（需要 dropbear 格式或未加密的 OpenSSH 格式）".into());
    }
    std::fs::rename(&tmp, paths.ssh_key()).map_err(|e| format!("保存密钥：{e}"))?;
    public_key(paths)
}

/// The public key line (`ssh-ed25519 AAAA… comment`).
pub fn public_key(paths: &Paths) -> Result<String, String> {
    let key_arg = paths.ssh_key().to_string_lossy().into_owned();
    let out = SystemRunner
        .run(&Cmd::new("dropbearkey", &["-y", "-f", &key_arg]).timeout(Duration::from_secs(10)))
        .map_err(|e| format!("dropbearkey：{e}"))?;
    out.stdout
        .lines()
        .find(|l| l.starts_with("ssh-"))
        .map(|l| l.trim().replace("root@", "ratatoskr@"))
        .ok_or_else(|| format!("读取公钥失败：{}", out.summary()))
}

fn valid_target(target: &str) -> bool {
    let ok =
        |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    target
        .split_once('@')
        .is_some_and(|(u, h)| ok(u) && ok(h) && !u.starts_with('-') && !h.starts_with('-'))
}

/// Connects once with `-y`, which records an unknown host key, and runs
/// `true` to prove the login works. Returns dbclient's messages (they show
/// the host key fingerprint).
pub fn trust(paths: &Paths, target: &str, port: Option<&str>) -> Result<Vec<String>, String> {
    if !valid_target(target) {
        return Err("目标应为 用户@主机".into());
    }
    let port = port.unwrap_or("22");
    if port.parse::<u16>().map_or(true, |p| p == 0) {
        return Err("端口无效".into());
    }
    if !paths.ssh_key().exists() {
        return Err("还没有 SSH 密钥，先执行 ssh-keygen".into());
    }
    fsx::ensure_dir(&paths.ssh_home().join(".ssh"), 0o700).map_err(|e| format!("创建 known_hosts 目录：{e}"))?;
    let key = paths.ssh_key().to_string_lossy().into_owned();
    let cmd = Cmd::new("dbclient", &["-y", "-T", "-i", &key, "-p", port, target, "true"])
        .timeout(Duration::from_secs(20))
        .env("HOME", &paths.ssh_home().to_string_lossy());
    let out = SystemRunner.run(&cmd).map_err(|e| format!("dbclient：{e}"))?;
    // dbclient creates known_hosts with the caller's umask (0 in a router
    // shell), even when the login then fails.
    let known_hosts = paths.known_hosts();
    if known_hosts.exists() {
        std::fs::set_permissions(&known_hosts, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置 known_hosts 权限：{e}"))?;
    }
    let mut lines: Vec<String> = out
        .stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if out.success() {
        lines.push("已记录主机密钥，登录验证成功".into());
        Ok(lines)
    } else {
        Err(format!("登录失败：{}", out.summary()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert!(valid_target("root@192.168.77.8"));
        assert!(valid_target("admin@nas.lan"));
        assert!(!valid_target("root@-oProxyCommand=x"));
        assert!(!valid_target("192.168.77.8"));
        assert!(!valid_target("a b@host"));
    }
}
