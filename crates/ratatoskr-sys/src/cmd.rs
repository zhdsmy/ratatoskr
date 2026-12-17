//! External commands with a deadline, a fixed environment and captured
//! output.

use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};

/// Minimal `PATH` for every child: the firmware's, then the soft center's.
pub const PATH: &str = "/koolshare/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// Output kept per stream; the rest is dropped.
const OUTPUT_LIMIT: usize = 64 * 1024;
/// How long to wait for output after the child ended: a background
/// grandchild may hold the pipes open.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// A command to run.
#[derive(Debug, Clone, Default)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    /// Added to the fixed environment (`HOME=/`, [`PATH`]).
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    /// Working directory; `/` when unset.
    pub cwd: Option<String>,
}

impl Cmd {
    #[must_use]
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            timeout: Duration::from_secs(10),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn stdin(mut self, data: Vec<u8>) -> Self {
        self.stdin = Some(data);
        self
    }

    #[must_use]
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// `program arg...` for logs. Arguments are shown as given: callers must
    /// not put secrets in arguments.
    #[must_use]
    pub fn display(&self) -> String {
        let mut s = self.program.clone();
        for a in &self.args {
            s.push(' ');
            s.push_str(a);
        }
        s
    }
}

/// How a command ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// Exit code; `None` when killed by a signal or by the deadline.
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    /// A stream had more than the kept limit: the text is cut. Callers
    /// that parse the whole output (firewall tables) must not act on it.
    pub truncated: bool,
}

impl Output {
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    /// The last non-empty line of stderr, else of stdout, for error messages.
    #[must_use]
    pub fn last_line(&self) -> String {
        let pick = |s: &str| {
            s.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(str::trim)
                .map(str::to_owned)
        };
        pick(&self.stderr).or_else(|| pick(&self.stdout)).unwrap_or_default()
    }

    /// A one-line summary: the exit and the last line.
    #[must_use]
    pub fn summary(&self) -> String {
        let exit = if self.timed_out {
            "timed out".to_owned()
        } else {
            match self.code {
                Some(c) => format!("exit {c}"),
                None => "killed".to_owned(),
            }
        };
        let line = self.last_line();
        if line.is_empty() {
            exit
        } else {
            format!("{exit}: {line}")
        }
    }
}

/// Runs commands. Tests substitute a fake.
pub trait Runner: Send + Sync {
    /// Runs `cmd` to its end or its deadline.
    ///
    /// # Errors
    /// The program could not be started.
    fn run(&self, cmd: &Cmd) -> io::Result<Output>;
}

/// The real thing.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, cmd: &Cmd) -> io::Result<Output> {
        let mut command = Command::new(&cmd.program);
        command
            .args(&cmd.args)
            .env_clear()
            .env("HOME", "/")
            .env("PATH", PATH)
            .env("LANG", "C")
            .current_dir(cmd.cwd.as_deref().unwrap_or("/"))
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own process group, so the deadline kills grandchildren too.
            .process_group(0);
        for (k, v) in &cmd.env {
            command.env(k, v);
        }
        let mut child = command.spawn()?;
        let stdin_thread = child.stdin.take().zip(cmd.stdin.clone()).map(|(mut pipe, data)| {
            thread::spawn(move || {
                // A child that exits without reading closes the pipe: ignore.
                let _ = pipe.write_all(&data);
            })
        });
        let stop = Arc::new(AtomicBool::new(false));
        let out = child.stdout.take().map(|p| drain_async(p, Arc::clone(&stop)));
        let err = child.stderr.take().map(|p| drain_async(p, Arc::clone(&stop)));
        let (code, timed_out) = wait_deadline(&mut child, cmd.timeout)?;
        drop(stdin_thread);
        let until = Instant::now() + DRAIN_GRACE;
        let out = collect(out, until, &stop);
        let err = collect(err, until, &stop);
        Ok(Output {
            code,
            timed_out,
            truncated: out.1 || err.1,
            stdout: out.0,
            stderr: err.0,
        })
    }
}

/// What a reader kept, and whether it dropped any.
type Drained = (String, bool);

/// Waits for a reader until `until`, then tells it to stop: a background
/// grandchild that keeps the pipe open must not keep the thread alive.
fn collect(rx: Option<mpsc::Receiver<Drained>>, until: Instant, stop: &AtomicBool) -> Drained {
    let Some(rx) = rx else {
        return Drained::default();
    };
    if let Ok(got) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        return got;
    }
    stop.store(true, Ordering::Relaxed);
    rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
}

fn drain_async<P>(pipe: P, stop: Arc<AtomicBool>) -> mpsc::Receiver<Drained>
where
    P: Read + AsFd + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(drain(pipe, &stop));
    });
    rx
}

/// Reads to EOF, or until `stop` is set. The pipe is non-blocking so the
/// reader sees `stop` even while nothing arrives.
fn drain<P: Read + AsFd>(mut pipe: P, stop: &AtomicBool) -> Drained {
    let blocking = rustix::io::ioctl_fionbio(pipe.as_fd(), true).is_err();
    let mut kept = Vec::new();
    let mut cut = false;
    let mut buf = [0u8; 4096];
    let mut pause = Duration::from_millis(2);
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = OUTPUT_LIMIT.saturating_sub(kept.len());
                cut |= n > room;
                kept.extend_from_slice(&buf[..n.min(room)]);
                pause = Duration::from_millis(2);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !blocking => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), cut)
}

fn wait_deadline(child: &mut Child, timeout: Duration) -> io::Result<(Option<i32>, bool)> {
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(5);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status.code(), false));
        }
        if Instant::now() >= deadline {
            if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
                let _ = kill_process_group(pid, Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Ok((None, true));
        }
        thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
        pause = (pause * 2).min(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_env() {
        let out = SystemRunner
            .run(&Cmd::new("/bin/sh", &["-c", "echo \"$HOME:$X\"; echo bad >&2; exit 3"]).env("X", "y"))
            .unwrap();
        assert_eq!(out.code, Some(3));
        assert_eq!(out.stdout, "/:y\n");
        assert_eq!(out.summary(), "exit 3: bad");
    }

    #[test]
    fn stdin_is_passed() {
        let out = SystemRunner
            .run(&Cmd::new("/bin/cat", &[]).stdin(b"hello".to_vec()))
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout, "hello");
    }

    #[test]
    fn deadline_kills() {
        let start = Instant::now();
        let out = SystemRunner
            .run(&Cmd::new("/bin/sh", &["-c", "sleep 5"]).timeout(Duration::from_millis(200)))
            .unwrap();
        assert!(out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(out.summary(), "timed out");
    }

    #[test]
    fn oversized_output_is_marked_truncated() {
        let out = SystemRunner
            .run(&Cmd::new("/bin/sh", &["-c", "head -c 70000 /dev/zero | tr '\\0' a"]))
            .unwrap();
        assert!(out.success());
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), OUTPUT_LIMIT);
        let small = SystemRunner.run(&Cmd::new("/bin/sh", &["-c", "echo hi"])).unwrap();
        assert!(!small.truncated);
    }

    #[test]
    fn a_reader_stops_when_told_while_the_pipe_stays_open() {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"part").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let rx = drain_async(reader, Arc::clone(&stop));
        let start = Instant::now();
        let got = collect(Some(rx), Instant::now() + Duration::from_millis(100), &stop);
        // The writer is still open: without the stop the reader would block
        // until it closes, and its thread would never end.
        assert_eq!(got, ("part".to_owned(), false));
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(writer);
    }

    #[test]
    fn a_background_grandchild_does_not_hold_the_run() {
        let start = Instant::now();
        let out = SystemRunner
            .run(&Cmd::new("/bin/sh", &["-c", "sleep 3 & echo hi"]))
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout, "hi\n");
        assert!(start.elapsed() < Duration::from_millis(2500));
    }
}
