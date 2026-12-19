//! The service log: one line per event, `time level scope message`, in
//! the run directory, rotated by size. Callers never pass secrets.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::time;

const MAX_BYTES: u64 = 256 * 1024;

static SINK: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn sink() -> &'static Mutex<Option<PathBuf>> {
    SINK.get_or_init(|| Mutex::new(None))
}

/// Sends log lines to `path` instead of stderr from now on. The sink is
/// process-wide: only the daemon's entry sets it, never library code that
/// tests run side by side.
pub fn init(path: &Path) {
    if let Ok(mut s) = sink().lock() {
        *s = Some(path.to_path_buf());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

fn line(level: Level, scope: &str, msg: &str) -> String {
    format!(
        "{} {} {} {}\n",
        time::rfc3339(time::now()),
        level.as_str(),
        scope,
        msg.replace('\n', " ")
    )
}

fn append(path: &Path, line: &str) {
    rotate(path);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Writes one line. Newlines in `msg` are flattened.
pub fn write(level: Level, scope: &str, msg: &str) {
    let line = line(level, scope, msg);
    let Ok(guard) = sink().lock() else { return };
    match guard.as_ref() {
        Some(path) => append(path, &line),
        None => eprint!("{line}"),
    }
}

/// Writes one line to the log at `path`, wherever other lines go: a
/// command that is not the daemon can leave a line in the service log.
pub fn write_to(path: &Path, level: Level, scope: &str, msg: &str) {
    let line = line(level, scope, msg);
    // The daemon may rotate the same file under this lock.
    let Ok(_guard) = sink().lock() else { return };
    append(path, &line);
}

fn rotate(path: &Path) {
    if fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(path, path.with_extension("log.1"));
    }
}

/// The last `n` lines of the log and its rotated predecessor.
#[must_use]
pub fn tail(path: &Path, n: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for p in [path.with_extension("log.1"), path.to_path_buf()] {
        if let Ok(text) = fs::read_to_string(&p) {
            lines.extend(text.lines().map(str::to_owned));
        }
    }
    let skip = lines.len().saturating_sub(n);
    lines.split_off(skip)
}

#[macro_export]
macro_rules! info {
    ($scope:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Info, $scope, &format!($($arg)*)) };
}
#[macro_export]
macro_rules! warn {
    ($scope:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Warn, $scope, &format!($($arg)*)) };
}
#[macro_export]
macro_rules! error {
    ($scope:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Error, $scope, &format!($($arg)*)) };
}
