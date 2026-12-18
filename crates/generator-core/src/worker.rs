//! Runs one adapter worker process and turns its stdout JSON lines into events.
//!
//! - Spawned with an argument array (never a shell), in its own process group (Unix) or Job
//!   Object (Windows), so the whole tree can be killed — that is what frees the VRAM.
//! - Cancel: a `{"type":"cancel"}` line on stdin plus SIGTERM to the group (Unix) / CTRL_BREAK
//!   (Windows), then a forced kill of the whole tree after the grace period.
//! - stdout: one JSON object per line; invalid lines are logged, CRLF is fine, long lines are
//!   truncated instead of exhausting memory. stderr is captured as logs.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use process_wrap::tokio::*;
use serde::Deserialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Lines longer than this are cut (the rest of the line is skipped).
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// What a worker reported.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerEvent {
    Stage { name: String, total: u32 },
    Progress { step: u32, total: Option<u32>, message: Option<String> },
    Log { level: String, msg: String },
    Output { path: String },
    Error { msg: String },
    /// A line on stderr.
    Stderr(String),
    /// A stdout line that isn't a valid protocol message.
    Invalid(String),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    Stage { name: String, #[serde(default)] total: Option<f64> },
    Progress { step: f64, #[serde(default)] total: Option<f64>, #[serde(default)] message: Option<String> },
    Log { #[serde(default)] level: Option<String>, msg: String },
    Output { path: String },
    Error { msg: String },
}

fn to_u32(v: f64) -> u32 {
    if v.is_finite() && v > 0.0 { v.min(u32::MAX as f64) as u32 } else { 0 }
}

/// Parses one stdout line (without its trailing `\n`). Empty lines give `None`.
pub fn parse_line(raw: &[u8]) -> Option<WorkerEvent> {
    let text = String::from_utf8_lossy(raw);
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return None;
    }
    Some(match serde_json::from_str::<Line>(text) {
        Ok(Line::Stage { name, total }) => WorkerEvent::Stage { name, total: total.map(to_u32).unwrap_or(0) },
        Ok(Line::Progress { step, total, message }) => {
            WorkerEvent::Progress { step: to_u32(step), total: total.map(to_u32), message }
        }
        Ok(Line::Log { level, msg }) => WorkerEvent::Log { level: level.unwrap_or_else(|| "info".into()), msg },
        Ok(Line::Output { path }) => WorkerEvent::Output { path },
        Ok(Line::Error { msg }) => WorkerEvent::Error { msg },
        Err(_) => WorkerEvent::Invalid(truncate_for_log(text)),
    })
}

fn truncate_for_log(s: &str) -> String {
    const MAX: usize = 2000;
    if s.len() <= MAX {
        return s.to_string();
    }
    let mut cut = MAX;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}… ({} bytes)", &s[..cut], s.len())
}

/// Reads one line of at most `max` bytes; the rest of an over-long line is skipped.
/// Returns `None` at EOF. Strips `\n` and `\r\n`.
pub async fn read_line_capped<R: AsyncBufRead + Unpin>(reader: &mut R, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut saw_any = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok(saw_any.then(|| strip_cr(line)));
        }
        saw_any = true;
        let (chunk, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], Some(i + 1)),
            None => (buf, None),
        };
        let room = max.saturating_sub(line.len());
        line.extend_from_slice(&chunk[..chunk.len().min(room)]);
        let used = done.unwrap_or(buf.len());
        reader.consume(used);
        if done.is_some() {
            return Ok(Some(strip_cr(line)));
        }
    }
}

fn strip_cr(mut line: Vec<u8>) -> Vec<u8> {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    line
}

/// How to start a worker.
#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerOutcome {
    /// Exit code, if the process exited normally.
    pub code: Option<i32>,
    pub success: bool,
    /// Cancel was requested while it ran.
    pub cancelled: bool,
    /// The process tree had to be force-killed.
    pub killed: bool,
    pub pid: Option<u32>,
}

#[cfg(unix)]
const SIGTERM: i32 = 15;

/// Asks the whole process tree to stop. Errors are ignored (it may already be gone).
fn ask_to_stop(child: &dyn ChildWrapper) {
    #[cfg(unix)]
    {
        let _ = child.signal(SIGTERM);
    }
    #[cfg(windows)]
    {
        // Only reaches workers that share our console (e.g. headless mode in a terminal); GUI
        // builds rely on the cancel line on stdin.
        if let Some(pid) = child.id() {
            unsafe {
                windows_sys::Win32::System::Console::GenerateConsoleCtrlEvent(
                    windows_sys::Win32::System::Console::CTRL_BREAK_EVENT,
                    pid,
                );
            }
        }
    }
}

fn spawn(spec: &WorkerSpec) -> std::io::Result<Box<dyn ChildWrapper>> {
    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut wrap = CommandWrap::from(cmd);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        wrap.wrap(CreationFlags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW));
        wrap.wrap(JobObject);
    }
    #[cfg(unix)]
    {
        wrap.wrap(ProcessGroup::leader());
    }
    wrap.wrap(KillOnDrop);
    wrap.spawn()
}

/// Runs a worker to completion (or cancellation), sending its events to `events`.
pub async fn run_worker(
    spec: WorkerSpec,
    events: mpsc::UnboundedSender<WorkerEvent>,
    cancel: CancellationToken,
    grace: Duration,
) -> std::io::Result<WorkerOutcome> {
    let mut child = spawn(&spec)?;
    let pid = child.id();
    let mut stdin = child.stdin().take();
    let stdout = child.stdout().take();
    let stderr = child.stderr().take();

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<WorkerEvent>();
    let mut readers = Vec::new();
    if let Some(out) = stdout {
        let tx = line_tx.clone();
        readers.push(tokio::spawn(async move {
            let mut r = BufReader::with_capacity(64 * 1024, out);
            while let Ok(Some(line)) = read_line_capped(&mut r, MAX_LINE_BYTES).await {
                if let Some(ev) = parse_line(&line) {
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
            }
        }));
    }
    if let Some(err) = stderr {
        let tx = line_tx.clone();
        readers.push(tokio::spawn(async move {
            let mut r = BufReader::new(err);
            while let Ok(Some(line)) = read_line_capped(&mut r, 64 * 1024).await {
                let text = String::from_utf8_lossy(&line).trim_end().to_string();
                if !text.is_empty() && tx.send(WorkerEvent::Stderr(text)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(line_tx);

    let mut cancelled = false;
    let mut killed = false;
    let mut pipes_open = true;
    let mut kill_at: Option<tokio::time::Instant> = None;
    let mut poll = tokio::time::interval(Duration::from_millis(100));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let leader_status;

    loop {
        tokio::select! {
            ev = line_rx.recv(), if pipes_open => match ev {
                Some(ev) => { let _ = events.send(ev); }
                // Both pipes closed; the leader is (almost certainly) exiting. Keep polling.
                None => pipes_open = false,
            },
            _ = cancel.cancelled(), if !cancelled => {
                cancelled = true;
                if let Some(mut s) = stdin.take() {
                    let _ = s.write_all(b"{\"type\":\"cancel\"}\n").await;
                    let _ = s.flush().await;
                }
                ask_to_stop(child.as_ref());
                kill_at = Some(tokio::time::Instant::now() + grace);
            },
            _ = async { tokio::time::sleep_until(kill_at.unwrap()).await }, if kill_at.is_some() && !killed => {
                killed = true;
                let _ = child.start_kill();
            },
            _ = poll.tick() => {
                // SAFETY: we only call try_wait on the leader; the wrappers' own wait() returns the
                // cached status afterwards and still reaps the rest of the group/job.
                let raw = unsafe { child.try_inner_child_mut() };
                if let Some(raw) = raw {
                    if let Ok(Some(status)) = raw.try_wait() {
                        leader_status = status;
                        break;
                    }
                }
            },
        }
    }

    // The leader exited. Let the readers drain what is left (a stray child may hold the pipes
    // open, so don't wait forever), then make sure nothing from this job keeps running.
    let drain = async {
        while let Some(ev) = line_rx.recv().await {
            let _ = events.send(ev);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(10), Box::into_pin(child.kill())).await;
    for r in readers {
        r.abort();
    }

    Ok(WorkerOutcome { code: leader_status.code(), success: leader_status.success(), cancelled, killed, pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_protocol_lines() {
        assert_eq!(parse_line(b"{\"type\":\"stage\",\"name\":\"shape\",\"total\":30}\r"), Some(WorkerEvent::Stage { name: "shape".into(), total: 30 }));
        assert_eq!(
            parse_line(b"{\"type\":\"progress\",\"step\":12}"),
            Some(WorkerEvent::Progress { step: 12, total: None, message: None })
        );
        assert_eq!(
            parse_line("\u{feff}{\"type\":\"log\",\"msg\":\"héllo\"}".as_bytes()),
            Some(WorkerEvent::Log { level: "info".into(), msg: "héllo".into() })
        );
        assert_eq!(parse_line(b"{\"type\":\"output\",\"path\":\"model.glb\"}"), Some(WorkerEvent::Output { path: "model.glb".into() }));
        assert_eq!(parse_line(b"{\"type\":\"error\",\"msg\":\"boom\"}"), Some(WorkerEvent::Error { msg: "boom".into() }));
        assert_eq!(parse_line(b"   "), None);
        assert!(matches!(parse_line(b"Loading checkpoint shards: 100%"), Some(WorkerEvent::Invalid(_))));
        assert!(matches!(parse_line(b"{\"type\":\"teleport\"}"), Some(WorkerEvent::Invalid(_))));
        assert!(matches!(parse_line(&[0xff, 0xfe, b'x']), Some(WorkerEvent::Invalid(_))));
    }

    #[tokio::test]
    async fn reads_crlf_and_caps_long_lines() {
        let mut data = b"a\r\nbb\n".to_vec();
        data.extend(std::iter::repeat_n(b'x', 100_000));
        data.extend(b"\nlast");
        let mut r = BufReader::with_capacity(1024, &data[..]);
        assert_eq!(read_line_capped(&mut r, 1000).await.unwrap(), Some(b"a".to_vec()));
        assert_eq!(read_line_capped(&mut r, 1000).await.unwrap(), Some(b"bb".to_vec()));
        assert_eq!(read_line_capped(&mut r, 1000).await.unwrap().unwrap().len(), 1000);
        assert_eq!(read_line_capped(&mut r, 1000).await.unwrap(), Some(b"last".to_vec()));
        assert_eq!(read_line_capped(&mut r, 1000).await.unwrap(), None);
    }
}
