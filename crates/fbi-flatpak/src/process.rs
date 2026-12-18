//! Supervised process execution: streaming output, timeout and cancellation.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use fbi_core::{AppId, FlatpakError};
use nix::errno::Errno;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    Line {
        stream: OutputStream,
        text: String,
    },
    RefStateChanged {
        app_id: AppId,
        state: RefState,
    },
    Progress {
        app_id: Option<AppId>,
        detail: Option<String>,
    },
    Finished {
        exit_code: i32,
    },
}

/// Cooperative cancellation token (cloneable, thread-safe).
#[derive(Debug, Clone)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

/// Typed command description. Never built from a shell string.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

impl CommandSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        for arg in args {
            self.args.push(arg.into());
        }
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOutcome {
    pub exit_code: i32,
    pub cancelled: bool,
    pub timed_out: bool,
}

fn map_spawn_error(error: std::io::Error) -> FlatpakError {
    if error.kind() == std::io::ErrorKind::NotFound {
        FlatpakError::FlatpakMissing
    } else {
        FlatpakError::Io(error.to_string())
    }
}

fn terminate_group(pid: Option<u32>, signal: Signal) {
    if let Some(pid) = pid
        && let Ok(pid) = i32::try_from(pid)
    {
        let _ = killpg(Pid::from_raw(pid), signal);
    }
}

fn command_for(spec: &CommandSpec) -> Command {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        command.process_group(0);
    }
    command
}

fn spawn_command(spec: &CommandSpec) -> Result<Child, FlatpakError> {
    const MAX_BUSY_RETRIES: u32 = 20;
    let mut retries = 0;
    loop {
        match command_for(spec).spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.raw_os_error() == Some(Errno::ETXTBSY as i32)
                    && retries < MAX_BUSY_RETRIES =>
            {
                retries += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(map_spawn_error(error)),
        }
    }
}

/// Run a bounded read operation and capture stdout/stderr.
pub async fn run_capture(spec: CommandSpec, timeout: Duration) -> Result<Captured, FlatpakError> {
    let child = spawn_command(&spec)?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| FlatpakError::Timeout {
            seconds: timeout.as_secs(),
        })?
        .map_err(|error| FlatpakError::Io(error.to_string()))?;
    Ok(Captured {
        exit_code: output.status.code().unwrap_or(1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

async fn wait_with_grace(
    child: &mut Child,
    pid: Option<u32>,
    grace: Duration,
) -> Result<std::process::ExitStatus, FlatpakError> {
    match tokio::time::timeout(grace, child.wait()).await {
        Ok(result) => result.map_err(|error| FlatpakError::Io(error.to_string())),
        Err(_) => {
            terminate_group(pid, Signal::SIGKILL);
            child
                .wait()
                .await
                .map_err(|error| FlatpakError::Io(error.to_string()))
        }
    }
}

async fn read_lines<R: AsyncRead + Unpin>(
    mut reader: R,
    stream: OutputStream,
    tx: mpsc::Sender<EngineEvent>,
) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                for &byte in &chunk[..n] {
                    if byte == b'\n' || byte == b'\r' {
                        if !buffer.is_empty() {
                            let text = String::from_utf8_lossy(&buffer).into_owned();
                            buffer.clear();
                            let _ = tx.send(EngineEvent::Line { stream, text }).await;
                        }
                    } else {
                        buffer.push(byte);
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !buffer.is_empty() {
        let text = String::from_utf8_lossy(&buffer).into_owned();
        let _ = tx.send(EngineEvent::Line { stream, text }).await;
    }
}

/// Stream output lines live while the process runs.
///
/// The child runs in its own process group. Cancellation or timeout sends
/// SIGTERM to the group, waits `grace`, then sends SIGKILL. Exit codes:
/// 124 on timeout, 130 on cancellation, otherwise the child exit code.
pub async fn run_streaming(
    spec: CommandSpec,
    events: Option<mpsc::Sender<EngineEvent>>,
    cancel: CancelToken,
    timeout: Option<Duration>,
    grace: Duration,
) -> Result<StreamOutcome, FlatpakError> {
    let mut child = spawn_command(&spec)?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (line_tx, mut line_rx) = mpsc::channel::<EngineEvent>(256);
    let stdout_task =
        stdout.map(|s| tokio::spawn(read_lines(s, OutputStream::Stdout, line_tx.clone())));
    let stderr_task =
        stderr.map(|s| tokio::spawn(read_lines(s, OutputStream::Stderr, line_tx.clone())));
    drop(line_tx);

    let mut finish_tx = events.clone();
    let forward = tokio::spawn(async move {
        let mut sender = events;
        while let Some(event) = line_rx.recv().await {
            if let Some(tx) = &sender
                && tx.send(event).await.is_err()
            {
                sender = None;
            }
        }
    });

    let mut cancelled = false;
    let mut timed_out = false;
    let deadline = timeout.map(|d| tokio::time::Instant::now() + d);
    let status_result = if cancel.is_cancelled() {
        cancelled = true;
        terminate_group(pid, Signal::SIGTERM);
        wait_with_grace(&mut child, pid, grace).await
    } else if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
        timed_out = true;
        terminate_group(pid, Signal::SIGTERM);
        wait_with_grace(&mut child, pid, grace).await
    } else {
        tokio::select! {
            status = child.wait() => status.map_err(|error| FlatpakError::Io(error.to_string())),
            _ = cancel.cancelled() => {
                cancelled = true;
                terminate_group(pid, Signal::SIGTERM);
                wait_with_grace(&mut child, pid, grace).await
            }
            _ = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                timed_out = true;
                terminate_group(pid, Signal::SIGTERM);
                wait_with_grace(&mut child, pid, grace).await
            }
        }
    };
    let status = status_result?;

    if let Some(task) = stdout_task {
        let _ = task.await;
    }
    if let Some(task) = stderr_task {
        let _ = task.await;
    }
    let _ = forward.await;

    let exit_code = if cancelled {
        130
    } else if timed_out {
        124
    } else {
        status.code().unwrap_or(1)
    };
    if let Some(tx) = finish_tx.take() {
        let _ = tx.send(EngineEvent::Finished { exit_code }).await;
    }
    Ok(StreamOutcome {
        exit_code,
        cancelled,
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn sh(script: &str) -> CommandSpec {
        CommandSpec::new("sh").args(["-c", script])
    }

    fn collect(tx: &mpsc::Sender<EngineEvent>, line: &str) {
        let _ = tx.try_send(EngineEvent::Line {
            stream: OutputStream::Stdout,
            text: line.to_owned(),
        });
    }

    #[tokio::test]
    async fn streams_lines_and_reports_exit_code() {
        let (tx, mut rx) = mpsc::channel(32);
        let task = tokio::spawn(async move {
            run_streaming(
                sh("printf 'one\\ntwo\\n'; exit 3"),
                Some(tx),
                CancelToken::new(),
                None,
                Duration::from_millis(200),
            )
            .await
        });
        let mut lines = Vec::new();
        let mut finished = None;
        while let Some(event) = rx.recv().await {
            match event {
                EngineEvent::Line { text, .. } => lines.push(text),
                EngineEvent::Finished { exit_code } => finished = Some(exit_code),
                _ => {}
            }
        }
        let outcome = task.await.unwrap().unwrap();
        assert_eq!(lines, vec!["one", "two"]);
        assert_eq!(finished, Some(3));
        assert_eq!(outcome.exit_code, 3);
        assert!(!outcome.cancelled && !outcome.timed_out);
    }

    #[tokio::test]
    async fn delivers_first_line_before_exit() {
        let (tx, mut rx) = mpsc::channel(32);
        let start = tokio::time::Instant::now();
        let task = tokio::spawn(async move {
            run_streaming(
                sh("printf 'first\\n'; sleep 0.4; printf 'second\\n'"),
                Some(tx),
                CancelToken::new(),
                None,
                Duration::from_millis(200),
            )
            .await
        });
        let first = rx.recv().await.unwrap();
        let first_at = start.elapsed();
        assert!(matches!(first, EngineEvent::Line { .. }));
        while rx.recv().await.is_some() {}
        let outcome = task.await.unwrap().unwrap();
        let total = start.elapsed();
        assert!(
            first_at + Duration::from_millis(150) < total,
            "first line arrived too late"
        );
        assert_eq!(outcome.exit_code, 0);
    }

    #[tokio::test]
    async fn timeout_returns_124() {
        let outcome = run_streaming(
            sh("sleep 10"),
            None,
            CancelToken::new(),
            Some(Duration::from_millis(150)),
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert!(outcome.timed_out);
        assert_eq!(outcome.exit_code, 124);
    }

    #[tokio::test]
    async fn cancel_returns_130() {
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let outcome = run_streaming(
            sh("sleep 10"),
            None,
            cancel,
            None,
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert!(outcome.cancelled);
        assert_eq!(outcome.exit_code, 130);
    }

    #[tokio::test]
    async fn missing_executable_is_typed_error() {
        let error = run_streaming(
            CommandSpec::new("/definitely/not/a/real/flatpak"),
            None,
            CancelToken::new(),
            None,
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, FlatpakError::FlatpakMissing));
    }

    #[tokio::test]
    async fn capture_reports_stdout_stderr_and_code() {
        let captured = run_capture(
            sh("printf out; printf err >&2; exit 2"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(captured.exit_code, 2);
        assert_eq!(captured.stdout, "out");
        assert_eq!(captured.stderr, "err");
    }

    #[tokio::test]
    async fn cancel_token_wakes_waiters() {
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            trigger.cancel();
        });
        cancel.cancelled().await;
        assert!(cancel.is_cancelled());
        // Test helper unused warning guard.
        let (tx, _rx) = mpsc::channel(1);
        collect(&tx, "x");
    }
}
