//! The control socket: one JSON request line, one JSON response line.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::paths::Paths;

const LINE_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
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
    /// Clears an app connection's pause after a passing check.
    Resume {
        app: String,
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
}

impl Response {
    #[must_use]
    pub fn ok(data: Option<serde_json::Value>) -> Self {
        Self {
            ok: true,
            data,
            error: String::new(),
        }
    }

    #[must_use]
    pub fn err(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: error.into(),
        }
    }
}

/// Sends one request to the daemon.
///
/// # Errors
/// The daemon is not running, or it answered with an error.
pub fn call(paths: &Paths, req: &Request, timeout: Duration) -> Result<Option<serde_json::Value>, String> {
    let mut stream = UnixStream::connect(paths.socket()).map_err(|_| "守护进程未运行".to_owned())?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("发送请求：{e}"))?;
    let resp: Response = serde_json::from_str(&read_line(&stream)?).map_err(|e| format!("响应无法解析：{e}"))?;
    if resp.ok { Ok(resp.data) } else { Err(resp.error) }
}

/// Reads one line (at most 1 MiB).
///
/// # Errors
/// I/O error, timeout or an empty stream.
pub fn read_line(stream: &UnixStream) -> Result<String, String> {
    let mut reader = BufReader::new(std::io::Read::take(stream, LINE_LIMIT));
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => Err("连接已关闭".into()),
        Ok(_) => Ok(line),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
            Err("等待守护进程超时".into())
        }
        Err(e) => Err(e.to_string()),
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
    }
}
