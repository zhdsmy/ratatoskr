//! File locations. Tests and container runs relocate them with
//! `RATATOSKR_KSROOT`, `RATATOSKR_RUN` and `RATATOSKR_UPLOAD`.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Paths {
    /// `/koolshare`
    pub ksroot: PathBuf,
    /// `/koolshare/configs/ratatoskr`: config, state, SSH key (kept on upgrade).
    pub config_dir: PathBuf,
    /// `/tmp/ratatoskr-run`: socket, pid, log.
    pub run_dir: PathBuf,
    /// `/tmp/upload`: served to the page as `/_temp/`.
    pub upload_dir: PathBuf,
}

impl Paths {
    #[must_use]
    pub fn from_env() -> Self {
        let var = |k: &str, d: &str| std::env::var_os(k).map_or_else(|| PathBuf::from(d), PathBuf::from);
        let ksroot = var("RATATOSKR_KSROOT", "/koolshare");
        Self {
            config_dir: ksroot.join("configs/ratatoskr"),
            ksroot,
            run_dir: var("RATATOSKR_RUN", "/tmp/ratatoskr-run"),
            upload_dir: var("RATATOSKR_UPLOAD", "/tmp/upload"),
        }
    }

    #[must_use]
    pub fn under(root: &std::path::Path) -> Self {
        let ksroot = root.join("koolshare");
        Self {
            config_dir: ksroot.join("configs/ratatoskr"),
            ksroot,
            run_dir: root.join("run"),
            upload_dir: root.join("upload"),
        }
    }

    #[must_use]
    pub fn config(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }
    /// The schema 1 config, kept by the conversion to schema 2.
    #[must_use]
    pub fn config_v1(&self) -> PathBuf {
        self.config_dir.join("config.v1.json")
    }
    /// The version record of the config (see `config::Rev`).
    #[must_use]
    pub fn config_rev(&self) -> PathBuf {
        self.config_dir.join("config.rev")
    }
    #[must_use]
    pub fn state(&self) -> PathBuf {
        self.config_dir.join("state.json")
    }
    #[must_use]
    pub fn ssh_dir(&self) -> PathBuf {
        self.config_dir.join("ssh")
    }
    #[must_use]
    pub fn ssh_key(&self) -> PathBuf {
        self.ssh_dir().join("id_ratatoskr")
    }
    /// Dropbear reads `$HOME/.ssh/known_hosts`; the SSH child gets this HOME.
    #[must_use]
    pub fn ssh_home(&self) -> PathBuf {
        self.ssh_dir().join("home")
    }
    #[must_use]
    pub fn known_hosts(&self) -> PathBuf {
        self.ssh_home().join(".ssh/known_hosts")
    }
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.run_dir.join("ctl.sock")
    }
    #[must_use]
    pub fn pid(&self) -> PathBuf {
        self.run_dir.join("ratatoskrd.pid")
    }
    #[must_use]
    pub fn log(&self) -> PathBuf {
        self.run_dir.join("ratatoskr.log")
    }
    #[must_use]
    pub fn config_lock(&self) -> PathBuf {
        self.run_dir.join("config.lock")
    }
    #[must_use]
    pub fn fw_lock(&self) -> PathBuf {
        self.run_dir.join("fw.lock")
    }
    #[must_use]
    pub fn status(&self) -> PathBuf {
        self.upload_dir.join("ratatoskr_status.json")
    }
    #[must_use]
    pub fn bin(&self) -> PathBuf {
        self.ksroot.join("bin/ratatoskrctl")
    }
}
