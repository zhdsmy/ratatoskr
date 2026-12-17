//! The control socket: one JSON request line, one JSON response line.

use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::paths::Paths;

/// The longest request or response line.
pub const LINE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// Answers at once, also while the daemon starts.
    Ping,
    Status,
    /// Re-reads `config.json`.
    Reload,
    Probe {
        rule: String,
    },
    Resync {
        rule: String,
    },
    FwApply,
    /// Clears an app connection's pause after a passing check. With
    /// `pause_gen`, only the pause of that generation.
    Resume {
        app: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pause_gen: Option<u64>,
    },
    /// Runs one saved step once on the rule's own worker, never beside its
    /// pipeline, a resync, a check or another test (see
    /// `pipeline::test_step`). `config_sha` is the SHA-256 of the config
    /// file the caller confirmed: a file changed since is refused
    /// (`config_conflict`), at once and again when the worker takes the
    /// test; a daemon that has not loaded it yet refuses (`config_stale`).
    /// Answers `{"result": StepResult}`.
    TestStep {
        rule: String,
        step: String,
        #[serde(default)]
        config_sha: String,
    },
    Stop,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// What kind of error: `starting`, `stopping`, `busy`, `bad_request`,
    /// `too_large`, `timeout`, `no_rule`, `no_mapping`, `queue_failed`,
    /// `reload_failed`, `fw_failed`; for a step test also `no_step`,
    /// `config_stale`, `config_conflict`, `not_running`, `needs_review`,
    /// `disabled`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
}

impl Response {
    #[must_use]
    pub fn ok(data: Option<serde_json::Value>) -> Self {
        Self {
            ok: true,
            data,
            error: String::new(),
            code: String::new(),
        }
    }

    #[must_use]
    pub fn err(error: impl Into<String>) -> Self {
        Self::fail("", error)
    }

    #[must_use]
    pub fn fail(code: &str, error: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: error.into(),
            code: code.to_owned(),
        }
    }
}

/// Why a control call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// No socket, or nobody listens and no daemon process is alive.
    NotRunning,
    /// The socket refuses connections but the daemon process is alive.
    Unavailable(String),
    /// The socket or the run directory cannot be opened.
    Permission(String),
    Timeout,
    /// The answer was not a response line.
    Protocol(String),
    Io(String),
    /// The daemon answered with an error.
    Daemon {
        code: String,
        message: String,
    },
}

impl CallError {
    /// A stable code for scripts and the UI.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::NotRunning => "not_running",
            Self::Unavailable(_) => "unavailable",
            Self::Permission(_) => "permission",
            Self::Timeout => "timeout",
            Self::Protocol(_) => "protocol",
            Self::Io(_) => "io",
            Self::Daemon { code, .. } if code.is_empty() => "daemon",
            Self::Daemon { code, .. } => code,
        }
    }

    /// Is the daemon known not to run? Only then may a caller act in its
    /// place.
    #[must_use]
    pub const fn not_running(&self) -> bool {
        matches!(self, Self::NotRunning)
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => f.write_str("守护进程未运行"),
            Self::Unavailable(e) => write!(f, "守护进程不可用：{e}"),
            Self::Permission(e) => write!(f, "没有权限连接守护进程：{e}"),
            Self::Timeout => f.write_str("等待守护进程超时"),
            Self::Protocol(e) => write!(f, "守护进程的响应无法解析：{e}"),
            Self::Io(e) => write!(f, "与守护进程通信失败：{e}"),
            Self::Daemon { message, .. } => f.write_str(message),
        }
    }
}

impl From<CallError> for String {
    fn from(e: CallError) -> Self {
        e.to_string()
    }
}

/// Is the process in the pid file alive?
fn pid_alive(paths: &Paths) -> Option<u32> {
    let pid: i32 = std::fs::read_to_string(paths.pid()).ok()?.trim().parse().ok()?;
    let p = rustix::process::Pid::from_raw(pid)?;
    match rustix::process::test_kill_process(p) {
        Ok(()) | Err(rustix::io::Errno::PERM) => u32::try_from(pid).ok(),
        Err(_) => None,
    }
}

fn connect(paths: &Paths) -> Result<UnixStream, CallError> {
    UnixStream::connect(paths.socket()).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => CallError::Permission(e.to_string()),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => match pid_alive(paths) {
            None => CallError::NotRunning,
            Some(pid) => CallError::Unavailable(format!("进程 {pid} 仍在运行，但控制套接字无法连接（{e}）")),
        },
        _ => CallError::Io(e.to_string()),
    })
}

/// Sends one request to the daemon.
///
/// # Errors
/// See [`CallError`]: `NotRunning` only when no daemon process is alive.
pub fn call(paths: &Paths, req: &Request, timeout: Duration) -> Result<Option<serde_json::Value>, CallError> {
    let mut stream = connect(paths)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| CallError::Io(e.to_string()))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| CallError::Io(e.to_string()))?;
    let mut line = serde_json::to_string(req).map_err(|e| CallError::Protocol(e.to_string()))?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => CallError::Timeout,
        _ => CallError::Io(format!("发送请求：{e}")),
    })?;
    let resp: Response = match read_line(&stream) {
        Ok(l) => serde_json::from_str(&l).map_err(|e| CallError::Protocol(e.to_string()))?,
        Err(LineError::Timeout) => return Err(CallError::Timeout),
        Err(LineError::Closed) => return Err(CallError::Protocol("连接已关闭，没有响应".into())),
        Err(e) => return Err(CallError::Io(e.to_string())),
    };
    if resp.ok {
        Ok(resp.data)
    } else {
        Err(CallError::Daemon {
            code: resp.code,
            message: resp.error,
        })
    }
}

/// Why a line could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineError {
    Closed,
    Timeout,
    TooLarge,
    Io(String),
}

impl LineError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Timeout => "timeout",
            Self::TooLarge => "too_large",
            Self::Io(_) => "io",
        }
    }
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("连接已关闭"),
            Self::Timeout => f.write_str("等待超时"),
            Self::TooLarge => write!(f, "超过 {} 字节", LINE_LIMIT),
            Self::Io(e) => f.write_str(e),
        }
    }
}

/// Reads one line of at most [`LINE_LIMIT`] bytes.
///
/// # Errors
/// I/O error, timeout, an empty stream, or a longer line.
pub fn read_line(stream: &UnixStream) -> Result<String, LineError> {
    let limit = u64::try_from(LINE_LIMIT).unwrap_or(u64::MAX).saturating_add(1);
    let mut reader = BufReader::new(stream.take(limit));
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => Err(LineError::Closed),
        Ok(n) if n > LINE_LIMIT => Err(LineError::TooLarge),
        Ok(_) => Ok(line),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Err(LineError::Timeout),
        Err(e) => Err(LineError::Io(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let req: Request = serde_json::from_str(r#"{"cmd":"resync","rule":"qb"}"#).unwrap();
        assert_eq!(req, Request::Resync { rule: "qb".into() });
        assert_eq!(
            serde_json::to_string(&Request::FwApply).unwrap(),
            r#"{"cmd":"fw-apply"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::err("x")).unwrap(),
            r#"{"ok":false,"error":"x"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::fail("busy", "x")).unwrap(),
            r#"{"ok":false,"error":"x","code":"busy"}"#
        );
        // An older client resumes without a generation.
        let req: Request = serde_json::from_str(r#"{"cmd":"resume","app":"qb"}"#).unwrap();
        assert_eq!(
            req,
            Request::Resume {
                app: "qb".into(),
                pause_gen: None
            }
        );
        assert_eq!(serde_json::to_string(&Request::Ping).unwrap(), r#"{"cmd":"ping"}"#);
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"probe","rule":"a","x":1}"#).is_err());
    }

    fn paths(name: &str) -> Paths {
        // Short: socket paths have a small length limit.
        let root = std::path::PathBuf::from(format!("/tmp/rtk-ctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Paths::under(&root);
        std::fs::create_dir_all(&p.run_dir).unwrap();
        p
    }

    fn done(p: &Paths) {
        std::fs::remove_dir_all(p.ksroot.parent().unwrap()).unwrap();
    }

    #[test]
    fn no_socket_and_no_process_is_not_running() {
        let p = paths("none");
        let e = call(&p, &Request::Ping, Duration::from_secs(1)).unwrap_err();
        assert_eq!(e, CallError::NotRunning);
        assert_eq!(String::from(e), "守护进程未运行");
        done(&p);
    }

    #[test]
    fn a_live_process_without_a_socket_is_not_called_stopped() {
        let p = paths("alive");
        std::fs::write(p.pid(), format!("{}\n", std::process::id())).unwrap();
        let e = call(&p, &Request::Ping, Duration::from_secs(1)).unwrap_err();
        assert!(matches!(e, CallError::Unavailable(_)), "{e:?}");
        assert!(!e.not_running());
        done(&p);
    }

    #[test]
    fn a_silent_daemon_times_out_and_a_bad_answer_is_a_protocol_error() {
        let p = paths("silent");
        let listener = std::os::unix::net::UnixListener::bind(p.socket()).unwrap();
        let server = std::thread::spawn(move || {
            let (a, _) = listener.accept().unwrap();
            let (mut b, _) = listener.accept().unwrap();
            b.write_all(b"not json\n").unwrap();
            std::thread::sleep(Duration::from_millis(600));
            drop(a);
        });
        let e = call(&p, &Request::Ping, Duration::from_millis(300)).unwrap_err();
        assert_eq!(e, CallError::Timeout);
        let e = call(&p, &Request::Ping, Duration::from_secs(2)).unwrap_err();
        assert!(matches!(e, CallError::Protocol(_)), "{e:?}");
        server.join().unwrap();
        done(&p);
    }

    #[test]
    fn a_daemon_error_keeps_its_code() {
        let p = paths("code");
        let listener = std::os::unix::net::UnixListener::bind(p.socket()).unwrap();
        let server = std::thread::spawn(move || {
            let (mut a, _) = listener.accept().unwrap();
            let _ = read_line(&a).unwrap();
            a.write_all(b"{\"ok\":false,\"error\":\"x\",\"code\":\"starting\"}\n")
                .unwrap();
        });
        let e = call(&p, &Request::Reload, Duration::from_secs(2)).unwrap_err();
        assert_eq!(e.code(), "starting");
        server.join().unwrap();
        done(&p);
    }

    #[test]
    fn an_overlong_line_is_too_large() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'x'; 64 * 1024];
            for _ in 0..=(LINE_LIMIT / chunk.len()) {
                if b.write_all(&chunk).is_err() {
                    return;
                }
            }
            let _ = b.write_all(b"\n");
        });
        assert_eq!(read_line(&a), Err(LineError::TooLarge));
        drop(a);
        writer.join().unwrap();
    }
}
