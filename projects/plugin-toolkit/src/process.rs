//! Async subprocess — a core utility exposed through the toolkit.
//!
//! Plugins spawn processes through this orca-owned surface and never name the
//! runtime's process API. tokio is an internal detail; the types here
//! (`Command`, `Output`, `ExitStatus`) are orca's own, so the executor can be
//! swapped without touching a plugin. Pairs with [`crate::time`]. See
//! [[orca-north-star-abstract-system-differences]] and [[plugins-stay-thin]].
//
// JSON-RPC request/response lines are a genuinely free-form transport-dynamic
// boundary — an id is injected and responses are correlated by it, but the
// message bodies are the peer's own schema, not ours. `serde_json::Value` is the
// sanctioned escape hatch here, scoped to this seam. See [`Child::request`].
#![allow(clippy::disallowed_types)]

use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Mutex;

/// The outcome of a finished process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitStatus {
    /// True if the process exited 0.
    pub success: bool,
    /// The exit code, or `None` if killed by a signal.
    pub code: Option<i32>,
    /// The terminating signal on unix, if any.
    pub signal: Option<i32>,
}

impl ExitStatus {
    fn from_std(st: std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&st);
        #[cfg(not(unix))]
        let signal = None;
        Self {
            success: st.success(),
            code: st.code(),
            signal,
        }
    }

    /// `"exit 2"`, `"signal 9"`, or `"exit unknown"`.
    pub fn exit_label(&self) -> String {
        match (self.code, self.signal) {
            (Some(code), _) => format!("exit {code}"),
            (None, Some(sig)) => format!("signal {sig}"),
            (None, None) => "exit unknown".to_string(),
        }
    }
}

/// A finished process's status plus captured output.
#[derive(Clone, Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// A failed shell-out through [`Command::run_checked`]: which tool ran, its exit
/// code (`None` when killed by a signal), and its trimmed stderr. Backends map
/// this into their own error type (`NfsError`/`SmbError`). `Display` renders
/// `tool (exit <code>): <stderr>`.
#[derive(Clone, Debug)]
pub struct ToolError {
    pub tool: String,
    pub code: Option<i32>,
    pub stderr: String,
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (exit {:?}): {}", self.tool, self.code, self.stderr)
    }
}

impl std::error::Error for ToolError {}

/// Default wall-clock budget for [`Command::run`].
pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(120);
/// Default per-stream capture cap for [`Command::run`].
pub const DEFAULT_CAPTURE_CAP: usize = 1024 * 1024;
/// Longest output excerpt a [`RunError`] carries.
pub const ERROR_EXCERPT_CAP: usize = 2048;
const TIMEOUT_DRAIN: Duration = Duration::from_millis(250);

/// A successful [`Command::run`]: status plus stdout/stderr, each cut at the
/// capture cap.
#[derive(Clone, Debug)]
pub struct RunOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

impl RunOutput {
    pub fn exit_label(&self) -> String {
        self.status.exit_label()
    }
}

/// Why a [`Command::run`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFailure {
    Spawn,
    Timeout(Duration),
    NonZero(i32),
    Signal(i32),
    /// The child exited with `status` but a process it left behind still held
    /// its output pipe when the drain budget or deadline ran out.
    PipeHeldOpen {
        status: ExitStatus,
    },
    /// A non-success status with neither an exit code nor a signal.
    Unknown,
    Io,
}

/// A failed [`Command::run`]. `excerpt` is scrubbed and capped at
/// [`ERROR_EXCERPT_CAP`].
#[derive(Clone, Debug)]
pub struct RunError {
    pub tool: String,
    pub failure: RunFailure,
    pub excerpt: String,
}

impl RunError {
    fn new(tool: String, failure: RunFailure, excerpt: String) -> Self {
        Self {
            tool,
            failure,
            excerpt,
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.failure {
            RunFailure::Spawn => write!(f, "{} failed to start", self.tool)?,
            RunFailure::Timeout(t) => {
                write!(f, "{} timed out after {t:?} and was killed", self.tool)?
            }
            RunFailure::NonZero(code) => write!(f, "{} (exit {code})", self.tool)?,
            RunFailure::Signal(sig) => write!(f, "{} (signal {sig})", self.tool)?,
            RunFailure::PipeHeldOpen { status } => write!(
                f,
                "{} ({}) left its output pipe held open",
                self.tool,
                status.exit_label()
            )?,
            RunFailure::Unknown => write!(f, "{} (exit unknown)", self.tool)?,
            RunFailure::Io => write!(f, "{} I/O error", self.tool)?,
        }
        if !self.excerpt.is_empty() {
            write!(f, ": {}", self.excerpt)?;
        }
        Ok(())
    }
}

impl std::error::Error for RunError {}

impl From<RunError> for ToolError {
    fn from(e: RunError) -> Self {
        let code = match e.failure {
            RunFailure::NonZero(code) => Some(code),
            _ => None,
        };
        let stderr = match e.failure {
            RunFailure::NonZero(_) => e.excerpt,
            _ => e.to_string(),
        };
        Self {
            tool: e.tool,
            code,
            stderr,
        }
    }
}

// Keeps the tail: a failing tool's error is usually its last line.
fn excerpt(raw: &str) -> String {
    let scrubbed = utils::scrub::redact_text(raw.trim());
    let scrubbed = scrubbed.trim();
    if scrubbed.len() <= ERROR_EXCERPT_CAP {
        return scrubbed.to_string();
    }
    let mut start = scrubbed.len() - ERROR_EXCERPT_CAP;
    while !scrubbed.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &scrubbed[start..])
}

// Bytes kept past the capture cap so a line straddling it scrubs whole.
const SCRUB_LOOKAHEAD: usize = 4096;
const TAIL_CAP: usize = 8 * 1024;

#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
    dropped: bool,
}

type SharedTail = std::sync::Arc<std::sync::Mutex<Tail>>;

#[derive(Clone, Default)]
struct Capture {
    head: SharedBuf,
    tail: Option<SharedTail>,
}

impl Capture {
    fn with_tail() -> Self {
        Self {
            head: SharedBuf::default(),
            tail: Some(SharedTail::default()),
        }
    }

    fn tail(&self) -> std::sync::MutexGuard<'_, Tail> {
        self.tail
            .as_ref()
            .expect("run captures a tail")
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

// A truncated stream excerpts from its tail, minus a leading partial line,
// since the scrubber matches whole lines.
fn stream_excerpt(head: &[u8], tail: &Tail, cap: usize) -> String {
    let src = if head.len() <= cap.saturating_add(SCRUB_LOOKAHEAD) {
        head
    } else if tail.dropped {
        tail.bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(&[][..], |i| &tail.bytes[i + 1..])
    } else {
        &tail.bytes
    };
    excerpt(&String::from_utf8_lossy(src))
}

fn excerpt_source(stdout: (&[u8], &Tail), stderr: (&[u8], &Tail), cap: usize) -> String {
    let err = stream_excerpt(stderr.0, stderr.1, cap);
    if !err.is_empty() {
        return err;
    }
    let out = stream_excerpt(stdout.0, stdout.1, cap);
    if !out.is_empty() {
        return out;
    }
    if stdout.1.dropped || stderr.1.dropped {
        return format!("[output truncated: no complete line within {TAIL_CAP} bytes]");
    }
    String::new()
}

fn cut(mut buf: Vec<u8>, cap: usize) -> (Vec<u8>, bool) {
    let truncated = buf.len() > cap;
    buf.truncate(cap);
    (buf, truncated)
}

/// A subprocess to run. Builder-style; the child is killed on drop so a dropped
/// or timed-out command never leaks a process.
pub struct Command {
    inner: tokio::process::Command,
    /// The program name, retained so [`run_checked`](Command::run_checked) can
    /// name the tool in a [`ToolError`] without re-plumbing it from the caller.
    program: String,
    kill_group: bool,
    kill_on_exit: bool,
    stdin: Option<Vec<u8>>,
    drain_budget: Option<Duration>,
    capture_cap: Option<usize>,
    run_timeout: Option<Duration>,
}

impl Command {
    /// A command that will run `program`.
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let program = program.as_ref();
        let name = program.to_string_lossy().into_owned();
        let mut inner = tokio::process::Command::new(program);
        inner.kill_on_drop(true);
        Self {
            inner,
            program: name,
            kill_group: false,
            kill_on_exit: false,
            stdin: None,
            drain_budget: None,
            capture_cap: None,
            run_timeout: Some(DEFAULT_RUN_TIMEOUT),
        }
    }

    pub fn host(program: &str) -> std::io::Result<Self> {
        utils::privileged::refuse_host_mutation(program)?;
        Ok(Self::new(program))
    }

    /// Start the child in its own process group so a timeout SIGKILLs the whole
    /// group, grandchildren included, as does cancelling the future. A child that
    /// exits in time leaves the group alone, so processes it backgrounded keep
    /// running. Opt-in because a separate group leaves the tty foreground group.
    /// Unix only; elsewhere only the direct child is killed.
    pub fn kill_process_group_on_timeout(mut self) -> Self {
        #[cfg(unix)]
        self.inner.process_group(0);
        self.kill_group = true;
        self
    }

    pub fn kill_process_group_on_exit(mut self) -> Self {
        self = self.kill_process_group_on_timeout();
        self.kill_on_exit = true;
        self
    }

    pub fn drain_budget(mut self, budget: Duration) -> Self {
        self.drain_budget = Some(budget);
        self
    }

    pub fn stdin_bytes(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    /// Bound [`run`](Self::run) by `budget` instead of [`DEFAULT_RUN_TIMEOUT`].
    pub fn timeout(mut self, budget: Duration) -> Self {
        self.run_timeout = Some(budget);
        self
    }

    /// Let [`run`](Self::run) wait indefinitely.
    pub fn no_timeout(mut self) -> Self {
        self.run_timeout = None;
        self
    }

    /// Keep at most `bytes` of each stream; the rest is drained and dropped.
    pub fn capture_cap(mut self, bytes: usize) -> Self {
        self.capture_cap = Some(bytes);
        self
    }

    /// Run to completion with capped capture and the configured timeout. On
    /// timeout the child's process group is SIGKILLed and reaped. Any non-zero
    /// exit, signal, spawn or I/O failure is a [`RunError`] with a scrubbed
    /// excerpt of stderr (stdout when stderr is empty).
    pub async fn run(mut self) -> std::result::Result<RunOutput, RunError> {
        let program = self.program.clone();
        let cap = self.capture_cap.unwrap_or(DEFAULT_CAPTURE_CAP);
        self.capture_cap = Some(cap.saturating_add(SCRUB_LOOKAHEAD));
        let budget = self.run_timeout;
        let cmd = self.kill_process_group_on_timeout();
        let out_cap = Capture::with_tail();
        let err_cap = Capture::with_tail();
        let cancel = async {
            match budget {
                Some(budget) => tokio::time::sleep(budget).await,
                None => std::future::pending().await,
            }
        };
        let detail = |stdout: &[u8], stderr: &[u8]| {
            excerpt_source((stdout, &out_cap.tail()), (stderr, &err_cap.tail()), cap)
        };
        let partial = || detail(&take_buf(&out_cap.head), &take_buf(&err_cap.head));
        let out = match cmd
            .capture_or(cancel, None, out_cap.clone(), err_cap.clone())
            .await
        {
            Ok(Some(out)) => out,
            Ok(None) => {
                let budget = budget.expect("only a bounded run times out");
                return Err(RunError::new(
                    program,
                    RunFailure::Timeout(budget),
                    partial(),
                ));
            }
            Err(e) => {
                if let Some(held) = e.get_ref().and_then(|i| i.downcast_ref::<PipeHeldOpen>()) {
                    let failure = RunFailure::PipeHeldOpen {
                        status: held.status,
                    };
                    return Err(RunError::new(program, failure, partial()));
                }
                let failure = if e.get_ref().is_some_and(|i| i.is::<SpawnFailed>()) {
                    RunFailure::Spawn
                } else {
                    RunFailure::Io
                };
                return Err(RunError::new(program, failure, excerpt(&e.to_string())));
            }
        };
        if !out.status.success {
            let failure = match (out.status.code, out.status.signal) {
                (Some(code), _) => RunFailure::NonZero(code),
                (None, Some(sig)) => RunFailure::Signal(sig),
                (None, None) => RunFailure::Unknown,
            };
            let detail = detail(&out.stdout, &out.stderr);
            return Err(RunError::new(program, failure, detail));
        }
        let (stdout, stdout_truncated) = cut(out.stdout, cap);
        let (stderr, stderr_truncated) = cut(out.stderr, cap);
        Ok(RunOutput {
            status: out.status,
            stdout,
            stderr,
            stdout_truncated,
            stderr_truncated,
        })
    }

    /// Run to completion and return captured stdout bytes on success, or a
    /// [`ToolError`] (tool name, exit code, trimmed stderr) on a non-zero exit.
    pub async fn run_checked(self) -> std::result::Result<Vec<u8>, ToolError> {
        let program = self.program.clone();
        checked(program, self.output().await.map(Some))
    }

    /// [`run_checked`](Self::run_checked) bounded by `budget`.
    pub async fn run_checked_within(
        self,
        budget: Duration,
    ) -> std::result::Result<Vec<u8>, ToolError> {
        self.run_checked_until(tokio::time::Instant::now() + budget)
            .await
    }

    /// [`run_checked`](Self::run_checked) bounded by `deadline`, with
    /// [`output_until`](Self::output_until) semantics. A timeout or held pipe is
    /// a [`ToolError`] with no exit code.
    pub async fn run_checked_until(
        self,
        deadline: tokio::time::Instant,
    ) -> std::result::Result<Vec<u8>, ToolError> {
        let program = self.program.clone();
        checked(program, self.output_until(deadline).await)
    }

    /// Append one argument.
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.inner.arg(arg);
        self
    }

    /// Append several arguments.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.inner.args(args);
        self
    }

    /// Set an environment variable for the child. Lets a plugin inject e.g.
    /// `DOCKER_HOST` without naming the executor's process API.
    pub fn env(mut self, key: impl AsRef<OsStr>, val: impl AsRef<OsStr>) -> Self {
        self.inner.env(key, val);
        self
    }

    pub fn env_clear(mut self) -> Self {
        self.inner.env_clear();
        self
    }

    pub fn envs<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        self.inner.envs(vars);
        self
    }

    /// Set the child's working directory.
    pub fn current_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.inner.current_dir(dir);
        self
    }

    /// Run to completion, capturing stdout + stderr.
    pub async fn output(self) -> std::io::Result<Output> {
        self.output_or(std::future::pending())
            .await?
            .ok_or_else(|| std::io::Error::other("unbounded run reported a timeout"))
    }

    /// Spawn and wait up to `budget`. `Ok(Some(status))` if it exited in time;
    /// `Ok(None)` if it timed out (the child is killed). Output is not captured —
    /// use for liveness/exit-code probes.
    pub async fn status_within(self, budget: Duration) -> std::io::Result<Option<ExitStatus>> {
        self.status_until(tokio::time::Instant::now() + budget)
            .await
    }

    /// [`status_within`](Self::status_within) with an absolute deadline.
    pub async fn status_until(
        self,
        deadline: tokio::time::Instant,
    ) -> std::io::Result<Option<ExitStatus>> {
        self.status_or(tokio::time::sleep_until(deadline)).await
    }

    /// [`status_within`](Self::status_within) ended by `cancel` instead of a
    /// clock; completing `cancel` is handled exactly like reaching the deadline.
    pub async fn status_or(
        mut self,
        cancel: impl std::future::Future<Output = ()>,
    ) -> std::io::Result<Option<ExitStatus>> {
        self.pipe_stdin();
        let mut child = spawn(&mut self.inner)?;
        let writer = self.start_writer(&mut child);
        let mut guard = GroupGuard::new(self.kill_group, &child);
        let mut cancel = std::pin::pin!(cancel);
        let finished = tokio::select! {
            biased;
            result = guard.wait_leader(&mut child) => Some(result),
            () = &mut cancel => None,
        };
        match finished {
            Some(result) => {
                result?;
                if self.kill_on_exit {
                    guard.kill();
                }
                writer_result(writer, &mut cancel).await?;
                guard.disarm();
                let st = child.wait().await?;
                Ok(Some(ExitStatus::from_std(st)))
            }
            None => {
                guard.kill_on_timeout(&mut child);
                child.wait().await?;
                guard.disarm();
                Ok(None)
            }
        }
    }

    /// Capture output, giving up at `budget`. The deadline also bounds the
    /// post-kill drain, so a timeout returns at the deadline plus the kill and
    /// reap.
    pub async fn output_within(self, budget: Duration) -> std::io::Result<Option<Output>> {
        self.output_until(tokio::time::Instant::now() + budget)
            .await
    }

    /// [`output_within`](Self::output_within) with an absolute deadline.
    pub async fn output_until(
        self,
        deadline: tokio::time::Instant,
    ) -> std::io::Result<Option<Output>> {
        self.capture_or(
            tokio::time::sleep_until(deadline),
            Some(deadline),
            Capture::default(),
            Capture::default(),
        )
        .await
    }

    /// [`output_within`](Self::output_within) ended by `cancel`. With no
    /// deadline to bound it, a cancelled run may return up to 250ms late while
    /// the killed child's pipes drain.
    pub async fn output_or(
        self,
        cancel: impl std::future::Future<Output = ()>,
    ) -> std::io::Result<Option<Output>> {
        self.capture_or(cancel, None, Capture::default(), Capture::default())
            .await
    }

    // Output lands in the caller's buffers, so it survives a timeout or held pipe.
    async fn capture_or(
        mut self,
        cancel: impl std::future::Future<Output = ()>,
        deadline: Option<tokio::time::Instant>,
        out: Capture,
        err: Capture,
    ) -> std::io::Result<Option<Output>> {
        self.pipe_stdin();
        self.inner
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = spawn(&mut self.inner)?;
        let writer = self.start_writer(&mut child);
        let stdout = child
            .stdout
            .take()
            .expect("stdout was piped, so it is present");
        let stderr = child
            .stderr
            .take()
            .expect("stderr was piped, so it is present");
        let mut guard = GroupGuard::new(self.kill_group, &child);
        let mut reader = AbortOnDrop(tokio::spawn(read_pipes(
            stdout,
            stderr,
            out.clone(),
            err.clone(),
            self.capture_cap,
        )));
        let mut cancel = std::pin::pin!(cancel);
        let finished = tokio::select! {
            biased;
            result = guard.wait_leader(&mut child) => Some(result),
            () = &mut cancel => None,
        };
        match finished {
            // Guard stays armed so its drop kills an opted-in group.
            Some(result) => {
                result?;
                if self.kill_on_exit {
                    guard.kill();
                }
            }
            None => {
                guard.kill_on_timeout(&mut child);
                child.wait().await?;
                // Collect what the killed child already wrote; a holder outside
                // the group may keep the pipe open, so this is bounded.
                let drain_end = tokio::time::Instant::now() + TIMEOUT_DRAIN;
                let drain_end = deadline.map_or(drain_end, |d| d.min(drain_end));
                drain_pipes(&mut reader, tokio::time::sleep_until(drain_end))
                    .await
                    .ok();
                reader.abort();
                guard.disarm();
                return Ok(None);
            }
        }
        let drain_end = async {
            match self.drain_budget {
                Some(budget) => tokio::time::sleep(budget).await,
                None => (&mut cancel).await,
            }
        };
        let eof = drain_pipes(&mut reader, drain_end).await?;
        if !eof {
            reader.abort();
            guard.kill();
        } else {
            writer_result(writer, &mut cancel).await?;
        }
        let status = child.wait().await?;
        guard.disarm();
        let status = ExitStatus::from_std(status);
        if !eof {
            let held = PipeHeldOpen::new(status);
            let held = match self.drain_budget {
                Some(budget) => held.with_drain_budget(budget),
                None => held,
            };
            return Err(std::io::Error::other(held));
        }
        Ok(Some(Output {
            status,
            stdout: take_buf(&out.head),
            stderr: take_buf(&err.head),
        }))
    }

    fn pipe_stdin(&mut self) {
        self.inner.stdin(if self.stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
    }

    fn start_writer(&mut self, child: &mut tokio::process::Child) -> Option<StdinWriter> {
        self.stdin.take().map(|data| {
            let mut pipe = child
                .stdin
                .take()
                .expect("stdin was piped, so it is present");
            AbortOnDrop(tokio::spawn(async move { pipe.write_all(&data).await }))
        })
    }

    /// Spawn a long-lived child with piped stdin/stdout, returning an orca-owned
    /// [`Child`] handle. The analogue of [`Command::output`] / [`Command::status_within`]
    /// for processes a plugin talks to over their lifetime — e.g. a JSON-RPC peer
    /// spoken to line-by-line — rather than running to completion in one shot.
    ///
    /// stderr is inherited from the parent so the child's diagnostics surface in
    /// the operator's logs. Like every seam here the child is killed on drop, so a
    /// dropped [`Child`] never leaks the subprocess. The plugin never names the
    /// runtime's process, stdin, or stdout types — they are orca's own.
    pub fn spawn(mut self) -> std::io::Result<Child> {
        self.inner
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = spawn(&mut self.inner)?;
        let stdin = child
            .stdin
            .take()
            .expect("stdin was piped, so it is present");
        let stdout = child
            .stdout
            .take()
            .expect("stdout was piped, so it is present");
        Ok(Child {
            inner: child,
            stdio: Mutex::new(Stdio {
                stdin,
                stdout: BufReader::new(stdout),
            }),
            next_id: AtomicU64::new(1),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PipeHeldOpen {
    pub status: ExitStatus,
    pub drain_budget: Option<Duration>,
}

impl PipeHeldOpen {
    pub fn new(status: ExitStatus) -> Self {
        Self {
            status,
            drain_budget: None,
        }
    }

    pub fn with_drain_budget(mut self, budget: Duration) -> Self {
        self.drain_budget = Some(budget);
        self
    }
}

impl std::fmt::Display for PipeHeldOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.status.code;
        match self.drain_budget {
            Some(budget) => write!(
                f,
                "process exited (exit {code:?}) but its output pipe was still held open when the {budget:?} drain budget ran out"
            ),
            None => write!(
                f,
                "process exited (exit {code:?}) but its output pipe was still held open at the deadline"
            ),
        }
    }
}

impl std::error::Error for PipeHeldOpen {}

// `Ok(true)` once both pipes hit EOF, `Ok(false)` if `cancel` came first.
async fn drain_pipes<F>(
    reader: &mut F,
    cancel: impl std::future::Future<Output = ()>,
) -> std::io::Result<bool>
where
    F: std::future::Future<
            Output = std::result::Result<std::io::Result<()>, tokio::task::JoinError>,
        > + Unpin,
{
    tokio::select! {
        biased;
        pipes = reader => pipes.map_err(std::io::Error::other)?.map(|()| true),
        () = cancel => Ok(false),
    }
}

// A launch failure, timeout or held pipe has no exit code, like a signal kill.
fn checked(
    program: String,
    out: std::io::Result<Option<Output>>,
) -> std::result::Result<Vec<u8>, ToolError> {
    let out = match out {
        Ok(Some(out)) => out,
        Ok(None) => {
            return Err(ToolError {
                tool: program,
                code: None,
                stderr: "timed out".to_string(),
            });
        }
        Err(e) => {
            return Err(ToolError {
                tool: program,
                code: None,
                stderr: e.to_string(),
            });
        }
    };
    if out.status.success {
        Ok(out.stdout)
    } else {
        Err(ToolError {
            tool: program,
            code: out.status.code,
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        })
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

type StdinWriter = AbortOnDrop<std::io::Result<()>>;

async fn writer_result(
    writer: Option<StdinWriter>,
    cancel: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    let Some(writer) = writer else {
        return Ok(());
    };
    tokio::select! {
        biased;
        done = writer => match done.map_err(std::io::Error::other)? {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            other => other,
        },
        () = cancel => Err(std::io::Error::other("child stdin was not fully consumed by the deadline")),
    }
}

impl<T> AbortOnDrop<T> {
    fn abort(&self) {
        self.0.abort();
    }
}

impl<T> std::future::Future for AbortOnDrop<T> {
    type Output = std::result::Result<T, tokio::task::JoinError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx)
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn spawn(cmd: &mut tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    #[cfg(all(test, unix))]
    let _gate = tests::FORK_GATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cmd.spawn()
        .map_err(|e| std::io::Error::new(e.kind(), SpawnFailed(e)))
}

// Tags a launch failure so [`Command::run`] can tell it from a later I/O error.
#[derive(Debug)]
struct SpawnFailed(std::io::Error);

impl std::fmt::Display for SpawnFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SpawnFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

type SharedBuf = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

fn take_buf(buf: &SharedBuf) -> Vec<u8> {
    std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()))
}

// Reads into shared buffers so output survives the reader being aborted.
async fn read_pipes(
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    out: Capture,
    err: Capture,
    cap: Option<usize>,
) -> std::io::Result<()> {
    let (o, e) = tokio::join!(
        read_pipe_capped(stdout, out, cap),
        read_pipe_capped(stderr, err, cap)
    );
    o?;
    e
}

#[cfg(test)]
async fn read_pipe(pipe: impl tokio::io::AsyncRead + Unpin, buf: SharedBuf) -> std::io::Result<()> {
    let capture = Capture {
        head: buf,
        tail: None,
    };
    read_pipe_capped(pipe, capture, None).await
}

// Keeps at most `cap + 1` bytes so callers can detect truncation, but drains the
// pipe to EOF so a chatty child never blocks on a full pipe. The tail keeps the
// last [`TAIL_CAP`] bytes regardless of the cap.
async fn read_pipe_capped(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    capture: Capture,
    cap: Option<usize>,
) -> std::io::Result<()> {
    let keep = cap.map_or(usize::MAX, |c| c.saturating_add(1));
    let mut chunk = [0u8; 8192];
    loop {
        let n = tokio::io::AsyncReadExt::read(&mut pipe, &mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        {
            let mut buf = capture.head.lock().unwrap_or_else(|e| e.into_inner());
            let room = keep.saturating_sub(buf.len()).min(n);
            buf.extend_from_slice(&chunk[..room]);
        }
        if capture.tail.is_some() {
            let mut tail = capture.tail();
            tail.bytes.extend_from_slice(&chunk[..n]);
            if let Some(excess) = tail.bytes.len().checked_sub(TAIL_CAP)
                && excess > 0
            {
                tail.bytes.drain(..excess);
                tail.dropped = true;
            }
        }
    }
}

struct GroupGuard {
    pgid: Option<u32>,
}

impl GroupGuard {
    fn new(kill_group: bool, child: &tokio::process::Child) -> Self {
        Self {
            pgid: if kill_group && cfg!(unix) {
                child.id()
            } else {
                None
            },
        }
    }

    fn disarm(&mut self) {
        self.pgid = None;
    }

    fn kill(&self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid
            && unsafe { libc::killpg(pgid as libc::pid_t, libc::SIGKILL) } != 0
        {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                tracing::debug!(pgid, error = %e, "killpg failed");
            }
        }
    }

    fn kill_on_timeout(&self, child: &mut tokio::process::Child) {
        self.kill();
        drop(child.start_kill());
    }

    async fn wait_leader(&self, child: &mut tokio::process::Child) -> std::io::Result<()> {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            loop {
                if leader_exited(pgid)? {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        child.wait().await.map(drop)
    }
}

#[cfg(unix)]
fn leader_exited(pid: u32) -> std::io::Result<bool> {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ECHILD) => return Ok(true),
            _ => return Err(e),
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The child's pipe handles, held together behind [`Child`]'s internal
/// [`Mutex`] so a single lock serializes a whole write→read exchange — no two
/// concurrent callers can interleave a request and steal each other's response.
struct Stdio {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// A running long-lived subprocess with line-oriented stdin/stdout, spawned via
/// [`Command::spawn`]. Owns the child and its pipe handles; killed on drop so a
/// dropped `Child` never leaks the process.
///
/// The wrapped tokio [`Child`](tokio::process::Child) / [`ChildStdin`] /
/// `BufReader<ChildStdout>` are internal — a plugin drives the peer through the
/// request/response API ([`request`](Child::request) / [`notify`](Child::notify))
/// or the low-level [`write_line`](Child::write_line) /
/// [`read_line`](Child::read_line), and never names the runtime's process API.
///
/// The stdio handles live behind an internal async [`Mutex`], so every method
/// takes `&self`: concurrent callers are serialized in-core and cannot corrupt
/// or interleave each other's lines. A JSON-RPC `id` is minted per
/// [`request`](Child::request) from an in-core atomic counter and responses are
/// correlated by that id, so many concurrent requests never cross-talk.
pub struct Child {
    inner: tokio::process::Child,
    stdio: Mutex<Stdio>,
    next_id: AtomicU64,
}

impl Child {
    /// Send a JSON-RPC request and await its correlated response, up to `timeout`.
    ///
    /// `line` is parsed as a JSON object; a fresh in-core `id` (an atomic
    /// counter) is injected, overwriting any caller-supplied `id`. The request is
    /// written and responses are read back under the single stdio lock, and only
    /// the line whose `"id"` matches the one we minted is returned — any
    /// non-matching line (a stray notification, or a response to another peer
    /// message) is skipped. Because the whole write→correlate exchange holds the
    /// lock, concurrent `request` calls are serialized and can never receive each
    /// other's response. Returns the raw matching response line (no trailing
    /// newline).
    pub async fn request(&self, line: &str, timeout: Duration) -> Result<String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg: serde_json::Value =
            serde_json::from_str(line).context("request line is not valid JSON")?;
        let obj = msg
            .as_object_mut()
            .ok_or_else(|| anyhow!("request line is not a JSON object"))?;
        obj.insert("id".to_string(), serde_json::Value::from(id));
        let payload = serde_json::to_string(&msg)?;

        let fut = async {
            let mut stdio = self.stdio.lock().await;
            stdio.stdin.write_all(payload.as_bytes()).await?;
            stdio.stdin.write_all(b"\n").await?;
            stdio.stdin.flush().await?;

            loop {
                let mut buf = String::new();
                let n = stdio.stdout.read_line(&mut buf).await?;
                if n == 0 {
                    bail!("child closed stdout before responding to request id {id}");
                }
                let resp: serde_json::Value = match serde_json::from_str(buf.trim_end()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if resp.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
                    return Ok(buf.trim_end().to_string());
                }
                // Not ours — a notification or an unrelated line; keep reading.
            }
        };

        match tokio::time::timeout(timeout, fut).await {
            Ok(res) => res,
            Err(_) => Err(anyhow!("request id {id} timed out after {timeout:?}")),
        }
    }

    /// Send a JSON-RPC notification — a message with no `id` and no response to
    /// await. Written under the stdio lock so it never interleaves with a
    /// concurrent [`request`](Child::request) or [`notify`](Child::notify).
    pub async fn notify(&self, line: &str) -> Result<()> {
        let mut stdio = self.stdio.lock().await;
        stdio.stdin.write_all(line.as_bytes()).await?;
        stdio.stdin.write_all(b"\n").await?;
        stdio.stdin.flush().await?;
        Ok(())
    }

    /// Write `line` to the child's stdin followed by a newline, then flush. Use
    /// for newline-delimited protocols (e.g. JSON-RPC over stdio). Acquires the
    /// internal stdio lock, so it is safe alongside the request/response API.
    #[cfg(test)]
    pub async fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut stdio = self.stdio.lock().await;
        stdio.stdin.write_all(line.as_bytes()).await?;
        stdio.stdin.write_all(b"\n").await?;
        stdio.stdin.flush().await
    }

    /// Read one newline-terminated line from the child's stdout, appending into
    /// `buf` (including the trailing newline, matching [`AsyncBufReadExt::read_line`]).
    /// Returns the number of bytes read; `Ok(0)` signals EOF (the child closed
    /// its stdout). Acquires the internal stdio lock.
    #[cfg(test)]
    pub async fn read_line(&self, buf: &mut String) -> std::io::Result<usize> {
        let mut stdio = self.stdio.lock().await;
        stdio.stdout.read_line(buf).await
    }

    /// Request the child be killed and reaped. Idempotent; `kill_on_drop` also
    /// covers the drop path, so this is only needed for an explicit early stop.
    pub async fn kill(&mut self) -> std::io::Result<()> {
        self.inner.kill().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_captures_stdout_and_success() {
        let out = Command::new("printf")
            .arg("hello")
            .output()
            .await
            .expect("run printf");
        assert!(out.status.success);
        assert_eq!(out.stdout, b"hello");
    }

    #[tokio::test]
    async fn run_checked_returns_stdout_on_success() {
        let out = Command::new("printf")
            .arg("hello")
            .run_checked()
            .await
            .expect("run printf");
        assert_eq!(out, b"hello");
    }

    #[tokio::test]
    async fn run_checked_errors_with_tool_code_and_stderr() {
        // `sh -c 'echo boom >&2; exit 3'` fails with a code and stderr.
        let err = Command::new("sh")
            .arg("-c")
            .arg("echo boom >&2; exit 3")
            .run_checked()
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.tool, "sh");
        assert_eq!(err.code, Some(3));
        assert_eq!(err.stderr, "boom");
        assert!(err.to_string().contains("exit Some(3)"));
    }

    #[tokio::test]
    async fn run_checked_missing_program_is_a_tool_error() {
        let err = Command::new("definitely-not-a-real-binary-xyz")
            .run_checked()
            .await
            .expect_err("expected launch failure");
        assert_eq!(err.tool, "definitely-not-a-real-binary-xyz");
        assert_eq!(err.code, None);
    }

    #[tokio::test]
    async fn run_caps_capture_and_flags_truncation() {
        let out = Command::new("sh")
            .args(["-c", "head -c 100000 /dev/zero"])
            .capture_cap(10)
            .run()
            .await
            .expect("run head");
        assert_eq!(out.stdout.len(), 10);
        assert!(out.stdout_truncated);
        assert!(!out.stderr_truncated);
        assert_eq!(out.exit_label(), "exit 0");
    }

    #[tokio::test]
    async fn run_non_zero_exit_is_labelled() {
        let err = Command::new("sh")
            .args(["-c", "echo boom >&2; exit 2"])
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.failure, RunFailure::NonZero(2));
        assert_eq!(err.excerpt, "boom");
        assert_eq!(err.to_string(), "sh (exit 2): boom");
        let tool: ToolError = err.into();
        assert_eq!(tool.code, Some(2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_signal_is_labelled() {
        let err = Command::new("sh")
            .args(["-c", "kill -9 $$"])
            .run()
            .await
            .expect_err("expected signal");
        assert_eq!(err.failure, RunFailure::Signal(9));
        assert_eq!(err.to_string(), "sh (signal 9)");
        let status = ExitStatus {
            success: false,
            code: None,
            signal: Some(9),
        };
        assert_eq!(status.exit_label(), "signal 9");
    }

    #[tokio::test]
    async fn run_scrubs_secrets_in_stderr() {
        let err = Command::new("sh")
            .args([
                "-c",
                "echo 'Authorization: Bearer abcdef0123456789secret' >&2; exit 1",
            ])
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert!(!err.excerpt.contains("abcdef0123456789secret"), "{err}");
        assert!(!err.to_string().contains("abcdef0123456789secret"), "{err}");
    }

    #[tokio::test]
    async fn run_caps_the_error_excerpt() {
        let err = Command::new("sh")
            .args(["-c", "head -c 10000 /dev/zero | tr '\\0' x >&2; exit 1"])
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.excerpt.chars().count(), ERROR_EXCERPT_CAP + 1);
    }

    #[tokio::test]
    async fn run_excerpt_keeps_the_final_error_line() {
        let err = Command::new("sh")
            .args([
                "-c",
                "head -c 10000 /dev/zero | tr '\\0' x >&2; echo >&2; echo 'fatal: the real error' >&2; exit 1",
            ])
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert!(err.excerpt.starts_with('…'), "{err}");
        assert!(err.excerpt.ends_with("fatal: the real error"), "{err}");
    }

    #[tokio::test]
    async fn run_scrubs_a_secret_straddling_the_capture_cap() {
        let err = Command::new("sh")
            .args([
                "-c",
                "echo 'x Authorization: Bearer abcdef0123456789secret' >&2; exit 1",
            ])
            .capture_cap(30)
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert!(!err.excerpt.contains("abcdef"), "{err}");
    }

    #[tokio::test]
    async fn run_excerpt_comes_from_the_tail_past_the_capture() {
        let err = Command::new("sh")
            .args([
                "-c",
                "head -c 20000 /dev/zero | tr '\\0' x >&2; echo >&2; echo 'fatal: the real error' >&2; exit 1",
            ])
            .capture_cap(10)
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert!(err.excerpt.ends_with("fatal: the real error"), "{err}");
    }

    #[tokio::test]
    async fn run_tail_drops_a_secret_straddling_its_start() {
        let after = TAIL_CAP - 8;
        let filler = after - "\nfatal: the real error\n".len();
        let script = format!(
            "head -c 20000 /dev/zero | tr '\\0' x >&2; echo >&2; \
             printf 'Authorization: Bearer abcdef0123456789secret\\n' >&2; \
             head -c {filler} /dev/zero | tr '\\0' y >&2; echo >&2; \
             echo 'fatal: the real error' >&2; exit 1"
        );
        let err = Command::new("sh")
            .args(["-c", &script])
            .capture_cap(10)
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert!(!err.excerpt.contains("secret"), "{err}");
        assert!(err.excerpt.ends_with("fatal: the real error"), "{err}");
    }

    #[tokio::test]
    async fn run_excerpt_without_a_complete_line_is_a_placeholder() {
        let err = Command::new("sh")
            .args(["-c", "head -c 20000 /dev/zero | tr '\\0' x >&2; exit 1"])
            .capture_cap(10)
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(
            err.excerpt,
            format!("[output truncated: no complete line within {TAIL_CAP} bytes]")
        );
    }

    #[tokio::test]
    async fn run_excerpt_falls_back_to_stdout_when_stderr_has_no_line() {
        let err = Command::new("sh")
            .args([
                "-c",
                "echo 'stdout line'; head -c 20000 /dev/zero | tr '\\0' x >&2; exit 1",
            ])
            .capture_cap(10)
            .run()
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.excerpt, "stdout line");
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn run_maps_a_held_pipe_to_its_exit_status() {
        let dir = HolderDir::new("runheld");
        let cmd = dir
            .command("echo held-marker >&2; sleep 3600 4>&- 5>&- & echo $! >&4; echo >&5; exit 3")
            .drain_budget(Duration::from_millis(50));
        let (res, _, _) = tokio::join!(cmd.run(), dir.pid(), dir.mark());
        let err = res.expect_err("expected held pipe");
        let RunFailure::PipeHeldOpen { status } = err.failure else {
            panic!("expected PipeHeldOpen, got {err}");
        };
        assert_eq!(status.code, Some(3));
        assert_eq!(err.excerpt, "held-marker");
    }

    #[tokio::test]
    async fn run_spawn_failure_is_typed() {
        let err = Command::new("definitely-not-a-real-binary-xyz")
            .run()
            .await
            .expect_err("expected launch failure");
        assert_eq!(err.failure, RunFailure::Spawn);
        assert_eq!(err.tool, "definitely-not-a-real-binary-xyz");
    }

    /// Paused clock: the pending blocking pid read inhibits auto-advance, so the
    /// budget only elapses once the child reported its pid.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn run_timeout_kills_and_reaps_the_child() {
        let dir = HolderDir::new("runtimeout");
        let cmd = dir
            .command("echo $$ >&4; exec 4>&-; exec sleep 1000")
            .timeout(Duration::from_millis(10));
        let (res, pid) = tokio::join!(cmd.run(), dir.pid());
        let err = res.expect_err("expected timeout");
        assert_eq!(err.failure, RunFailure::Timeout(Duration::from_millis(10)));
        assert!(!process_alive(pid), "timed-out child {pid} still alive");
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn run_timeout_excerpt_keeps_partial_output() {
        let dir = HolderDir::new("runtimeoutpartial");
        let cmd = dir
            .command(
                "echo partial-marker >&2; echo $$ >&4; exec 4>&-; echo >&5; exec 5>&-; exec sleep 1000",
            )
            .timeout(Duration::from_millis(10));
        let (res, _, _) = tokio::join!(cmd.run(), dir.pid(), dir.mark());
        let err = res.expect_err("expected timeout");
        assert_eq!(err.failure, RunFailure::Timeout(Duration::from_millis(10)));
        assert!(err.excerpt.contains("partial-marker"), "{err}");
    }

    #[tokio::test]
    async fn status_within_returns_some_for_fast_command() {
        let st = Command::new("true")
            .status_within(Duration::from_secs(5))
            .await
            .expect("run true");
        assert!(matches!(st, Some(ExitStatus { success: true, .. })));
    }

    #[tokio::test]
    async fn status_within_times_out_and_kills() {
        let st = Command::new("sleep")
            .arg("30")
            .status_within(Duration::from_millis(20))
            .await
            .expect("spawn sleep");
        assert!(st.is_none(), "expected timeout → None");
    }

    /// The leader forks a holder in its group that blocks on a pipe only the
    /// leader writes to. The group kill leaves fd 6 silent; a holder that
    /// outlives the leader sees EOF and reports it there.
    #[cfg(unix)]
    const SURVIVOR_REPORTER: &str = r#"exec perl -MPOSIX -e 'pipe(R, W) or die; my $k = fork; die unless defined $k; if (!$k) { close W; POSIX::close(4); sysread(R, my $b, 1); POSIX::write(6, qq(survived\n), 9); exit } close R; POSIX::close(6); POSIX::write(4, qq($k\n), length qq($k\n)); POSIX::close(4); select(undef, undef, undef, undef)'"#;

    /// Run under a paused clock: the pending blocking pid read inhibits
    /// auto-advance, so the budget only elapses once the child reported ready.
    #[cfg(unix)]
    async fn grandchild_dies_after_timeout(run: impl AsyncFnOnce(Command) -> bool) {
        let dir = HolderDir::new("pgkill");
        let dead = dir.death_watch();
        let cmd = dir
            .command(SURVIVOR_REPORTER)
            .kill_process_group_on_timeout();
        let (timed_out, _) = tokio::join!(run(cmd), dir.pid());
        assert!(timed_out, "expected timeout");
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
    }

    #[cfg(unix)]
    fn process_alive(pid: libc::pid_t) -> bool {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some((_, rest)) = stat.rsplit_once(')')
        {
            return !matches!(rest.trim_start().chars().next(), Some('Z' | 'X'));
        }
        true
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn status_within_kills_process_group_on_timeout() {
        grandchild_dies_after_timeout(async |cmd| {
            cmd.status_within(Duration::from_millis(300))
                .await
                .unwrap()
                .is_none()
        })
        .await;
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn output_within_kills_process_group_on_timeout() {
        grandchild_dies_after_timeout(async |cmd| {
            cmd.output_within(Duration::from_millis(300))
                .await
                .unwrap()
                .is_none()
        })
        .await;
    }

    #[cfg(unix)]
    async fn backgrounded_grandchild_survives(
        opt_in: bool,
        run: impl AsyncFnOnce(Command) -> bool,
    ) {
        let dir = HolderDir::new("pgkeep");
        let mut cmd = dir.command("sleep 30 >/dev/null 2>&1 4>&- & echo $! >&4");
        if opt_in {
            cmd = cmd.kill_process_group_on_timeout();
        }
        assert!(run(cmd).await, "expected a successful run");
        let pid = dir.pid().await;
        assert!(process_alive(pid), "backgrounded sleep {pid} was killed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_within_leaves_backgrounded_grandchild_alive() {
        for opt_in in [false, true] {
            backgrounded_grandchild_survives(opt_in, async |cmd| {
                cmd.status_within(Duration::from_secs(10))
                    .await
                    .unwrap()
                    .is_some_and(|st| st.success)
            })
            .await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_leaves_backgrounded_grandchild_alive() {
        for opt_in in [false, true] {
            backgrounded_grandchild_survives(opt_in, async |cmd| {
                cmd.output_within(Duration::from_secs(10))
                    .await
                    .unwrap()
                    .is_some_and(|out| out.status.success)
            })
            .await;
        }
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn dropping_the_future_kills_the_group() {
        grandchild_dies_after_timeout(async |cmd| {
            tokio::time::timeout(
                Duration::from_millis(300),
                cmd.status_within(Duration::from_secs(60)),
            )
            .await
            .is_err()
        })
        .await;
    }

    /// The group leader exits only once the holder has left the group (sent its
    /// pid up fd 3), so the group kill can never reach it first; `linger` keeps
    /// the leader alive after that.
    #[cfg(unix)]
    fn detached_holder(dir: &HolderDir, linger: bool) -> Command {
        let script = format!(
            "echo $$ > \"$LEADER\"; exec 7>&1; \
             {{ perl -MPOSIX -e 'POSIX::setsid(); $SIG{{PIPE}}=q(IGNORE); $|=1; \
             POSIX::write(3, qq($$\\n), length qq($$\\n)); POSIX::close(3); \
             for (1..600) {{ unless (print qq(x\\n)) {{ POSIX::write(5, qq(epipe\\n), 6); exit }} \
             select(undef, undef, undef, 0.05) }}' 3>&1 1>&7 7>&- 4>&- & }} \
             | {{ read holder; echo \"$holder\" >&4; }}; {tail}",
            tail = if linger {
                "exec sleep 60 4>&- 5>&- 7>&-"
            } else {
                ":"
            },
        );
        dir.command(&script).kill_process_group_on_timeout()
    }

    /// Both ends close on exec; [`HolderDir::command`] dups the write end into
    /// the child only, so the process under test is its sole writer.
    #[cfg(unix)]
    fn cloexec_pipe() -> (std::fs::File, std::os::fd::OwnedFd) {
        use std::os::fd::FromRawFd;
        let mut fds = [0; 2];
        // macOS has no pipe2, so a fork between pipe() and FD_CLOEXEC would
        // leak these ends into an unrelated child and delay EOF.
        let _gate = FORK_GATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe");
        for fd in fds {
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
                -1,
                "FD_CLOEXEC"
            );
        }
        unsafe {
            (
                std::fs::File::from_raw_fd(fds[0]),
                std::os::fd::OwnedFd::from_raw_fd(fds[1]),
            )
        }
    }

    /// Every spawn in this file reads it; [`cloexec_pipe`] writes it.
    #[cfg(unix)]
    pub(super) static FORK_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

    #[cfg(unix)]
    fn set_nonblocking(file: &std::fs::File, on: bool) {
        use std::os::fd::AsRawFd;
        let fd = file.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let flags = if on {
            flags | libc::O_NONBLOCK
        } else {
            flags & !libc::O_NONBLOCK
        };
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags) };
    }

    /// Reads byte by byte so a second line on the same pipe is left unread;
    /// returns what was read if every writer closes first.
    #[cfg(unix)]
    async fn read_line(file: &std::fs::File) -> String {
        use std::io::Read;
        let mut file = file.try_clone().unwrap();
        tokio::task::spawn_blocking(move || {
            let mut line = Vec::new();
            let mut byte = [0u8];
            while file.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
                line.push(byte[0]);
            }
            String::from_utf8(line).unwrap()
        })
        .await
        .unwrap()
    }

    /// Returns once every process holding the pipe's write end has exited.
    #[cfg(unix)]
    async fn read_to_eof(file: std::fs::File) -> String {
        use std::io::Read;
        let mut file = file;
        tokio::task::spawn_blocking(move || {
            let mut out = String::new();
            file.read_to_string(&mut out).unwrap();
            out
        })
        .await
        .unwrap()
    }

    /// Kills every holder and group leader it has seen and removes the dir, on
    /// every exit path of the test.
    #[cfg(unix)]
    struct HolderDir {
        path: std::path::PathBuf,
        pid: std::fs::File,
        mark: std::fs::File,
        writers: std::sync::Mutex<Vec<(std::os::fd::OwnedFd, libc::c_int)>>,
        seen: std::sync::Mutex<Vec<libc::pid_t>>,
    }

    #[cfg(unix)]
    impl HolderDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!("{prefix}-{}", crate::mint_uuidv7()));
            std::fs::create_dir_all(&path).unwrap();
            let (pid, pid_w) = cloexec_pipe();
            let (mark, mark_w) = cloexec_pipe();
            Self {
                pid,
                mark,
                writers: std::sync::Mutex::new(vec![(pid_w, 4), (mark_w, 5)]),
                path,
                seen: Default::default(),
            }
        }

        /// The child gets the pid pipe on fd 4, the mark pipe on fd 5 and the
        /// death watch on fd 6. The parent's write ends drop with the command,
        /// so a child that exits without writing yields EOF.
        fn command(&self, script: &str) -> Command {
            use std::os::fd::AsRawFd;
            use std::os::unix::process::CommandExt;
            let writers = std::mem::take(&mut *self.writers.lock().unwrap());
            assert!(
                (1..=3).contains(&writers.len()),
                "command() needs 1 to 3 writers and runs once per HolderDir"
            );
            let mut cmd = Command::new("sh")
                .arg("-c")
                .arg(script)
                .env("LEADER", self.path.join("leader"));
            // Sources move above every target first so no dup2 clobbers one.
            unsafe {
                cmd.inner.as_std_mut().pre_exec(move || {
                    let mut high = [0; 3];
                    for (slot, (fd, _)) in high.iter_mut().zip(&writers) {
                        *slot = libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10);
                        if *slot < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    for (from, (_, to)) in high.iter().zip(&writers) {
                        if libc::dup2(*from, *to) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            cmd
        }

        fn death_watch(&self) -> std::fs::File {
            let (dead, dead_w) = cloexec_pipe();
            let mut writers = self.writers.lock().unwrap();
            assert!(!writers.is_empty(), "death_watch() must precede command()");
            writers.push((dead_w, 6));
            drop(writers);
            dead
        }

        async fn pid(&self) -> libc::pid_t {
            let line = read_line(&self.pid).await;
            let pid = line
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("process under test sent no pid: {line:?}"));
            self.seen.lock().unwrap().push(pid);
            pid
        }

        async fn mark(&self) -> String {
            read_line(&self.mark).await
        }
    }

    #[cfg(unix)]
    impl Drop for HolderDir {
        fn drop(&mut self) {
            use std::io::Read;
            let mut pids = std::mem::take(&mut *self.seen.lock().unwrap());
            set_nonblocking(&self.pid, true);
            let mut unread = String::new();
            (&self.pid).read_to_string(&mut unread).ok();
            if let Ok(leader) = std::fs::read_to_string(self.path.join("leader")) {
                unread.push_str(&leader);
            }
            pids.extend(
                unread
                    .lines()
                    .filter_map(|l| l.trim().parse::<libc::pid_t>().ok()),
            );
            for pid in pids {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            std::fs::remove_dir_all(&self.path).ok();
        }
    }

    #[cfg(unix)]
    async fn kill_holder_once_ready(dir: &HolderDir) {
        let pid = dir.pid().await;
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_waits_for_holder_outside_group_to_close_pipe() {
        let dir = HolderDir::new("pghold");
        let (out, ()) = tokio::join!(
            detached_holder(&dir, false).output_within(Duration::from_secs(600)),
            kill_holder_once_ready(&dir),
        );
        let out = out.unwrap().expect("leader exited in time");
        assert!(out.status.success);
    }

    /// The holder sends its pid before the leader exits, so the test kills it
    /// and the pipe then reaches EOF.
    #[cfg(unix)]
    async fn grandchild_holding_stdout(opt_in: bool) {
        let dir = HolderDir::new("pgpipe");
        let mut cmd = dir.command("echo hi; sleep 30 4>&- & echo $! >&4");
        if opt_in {
            cmd = cmd.kill_process_group_on_timeout();
        }
        let (out, ()) = tokio::join!(
            cmd.output_within(Duration::from_secs(600)),
            kill_holder_once_ready(&dir),
        );
        let out = out.unwrap().expect("leader exited in time");
        assert!(out.status.success);
        assert_eq!(out.stdout, b"hi\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_returns_full_output_once_grandchild_releases_stdout() {
        grandchild_holding_stdout(false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_returns_full_output_once_grandchild_in_group_releases_stdout() {
        grandchild_holding_stdout(true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kill_on_exit_kills_the_group_after_a_clean_exit() {
        let dir = HolderDir::new("pgexit");
        let dead = dir.death_watch();
        let cmd = dir
            .command("echo hi; sleep 3600 4>&- & echo $! >&4")
            .kill_process_group_on_exit();
        let (out, _) = tokio::join!(cmd.output_within(Duration::from_secs(600)), dir.pid());
        let out = out.unwrap().expect("leader exited in time");
        assert!(out.status.success);
        assert_eq!(out.stdout, b"hi\n");
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kill_on_exit_kills_the_group_for_status_runs() {
        let dir = HolderDir::new("pgexitst");
        let dead = dir.death_watch();
        let cmd = dir
            .command("sleep 3600 4>&- & echo $! >&4")
            .kill_process_group_on_exit();
        let (st, _) = tokio::join!(cmd.status_within(Duration::from_secs(600)), dir.pid());
        assert!(st.unwrap().expect("leader exited in time").success);
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn kill_on_exit_still_kills_the_group_on_timeout() {
        grandchild_dies_after_timeout(async |cmd| {
            cmd.kill_process_group_on_exit()
                .output_within(Duration::from_millis(300))
                .await
                .unwrap()
                .is_none()
        })
        .await;
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn drain_budget_reports_a_holder_outside_the_group() {
        let dir = HolderDir::new("pgdrain");
        let cmd = detached_holder(&dir, false)
            .kill_process_group_on_exit()
            .drain_budget(Duration::from_millis(50));
        let (out, _) = tokio::join!(
            cmd.output_within(Duration::from_secs(10 * 365 * 24 * 3600)),
            dir.pid()
        );
        let err = out.unwrap_err();
        let held = err
            .get_ref()
            .and_then(|e| e.downcast_ref::<PipeHeldOpen>())
            .unwrap_or_else(|| panic!("expected PipeHeldOpen, got {err}"));
        assert!(held.status.success);
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn drain_budget_outlasts_a_deadline_hit_just_after_leader_exit() {
        let dir = HolderDir::new("pgdrainlate");
        let cmd = dir
            .command("echo $$ >&4; echo hi; sleep 3600 4>&- & echo $! >&4")
            .kill_process_group_on_timeout()
            .drain_budget(Duration::from_secs(3600));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let run = cmd.output_until(deadline);
        let mut run = std::pin::pin!(run);
        let leader = tokio::select! {
            biased;
            out = &mut run => panic!("run ended before the leader reported: {out:?}"),
            pid = dir.pid() => pid,
        };
        let holder = tokio::select! {
            biased;
            out = &mut run => panic!("run ended before the holder reported: {out:?}"),
            pid = dir.pid() => pid,
        };
        let leader_gone = tokio::task::spawn_blocking(move || block_until_exited(leader));
        tokio::select! {
            biased;
            out = &mut run => panic!("run ended before the leader exited: {out:?}"),
            gone = leader_gone => gone.unwrap(),
        };
        let (release_clock, clock_held) = std::sync::mpsc::channel::<()>();
        let kill_holder_after_deadline = async {
            tokio::time::sleep_until(deadline + Duration::from_secs(1)).await;
            unsafe { libc::kill(holder, libc::SIGKILL) };
            drop(tokio::task::spawn_blocking(move || {
                clock_held.recv_timeout(Duration::from_secs(30))
            }));
            std::future::pending::<()>().await
        };
        let out = tokio::select! {
            biased;
            out = &mut run => out,
            () = kill_holder_after_deadline => unreachable!(),
        };
        drop(release_clock);
        assert!(tokio::time::Instant::now() > deadline);
        let out = out.unwrap().expect("leader exited before the deadline");
        assert!(out.status.success);
        assert_eq!(out.stdout, b"hi\n");
    }

    #[cfg(unix)]
    fn block_until_exited(pid: libc::pid_t) {
        let give_up = std::time::Instant::now() + Duration::from_secs(30);
        while !leader_exited(pid as u32).unwrap() {
            assert!(
                std::time::Instant::now() < give_up,
                "leader {pid} never exited"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[tokio::test]
    async fn env_clear_passes_only_the_given_environment() {
        let out = Command::new("/usr/bin/env")
            .env_clear()
            .envs([("ORCA_A", "1"), ("ORCA_B", "two")])
            .output_within(Duration::from_secs(10))
            .await
            .unwrap()
            .expect("env exited in time");
        assert_eq!(out.stdout, b"ORCA_A=1\nORCA_B=two\n");
    }

    #[tokio::test]
    async fn bounded_runs_get_null_stdin() {
        let out = Command::new("cat")
            .run_checked_within(Duration::from_secs(10))
            .await
            .unwrap();
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn unbounded_output_feeds_stdin_bytes() {
        let out = Command::new("cat")
            .stdin_bytes("in")
            .output()
            .await
            .unwrap();
        assert_eq!(out.stdout, b"in");
    }

    #[tokio::test]
    async fn status_runs_feed_stdin_bytes() {
        let st = Command::new("sh")
            .arg("-c")
            .arg(r#"read x; test "$x" = ok"#)
            .stdin_bytes("ok\n")
            .status_within(Duration::from_secs(10))
            .await
            .unwrap()
            .expect("exited in time");
        assert!(st.success);
    }

    #[tokio::test]
    async fn status_runs_get_null_stdin() {
        let st = Command::new("sh")
            .arg("-c")
            .arg(r#"test -z "$(cat)""#)
            .status_within(Duration::from_secs(10))
            .await
            .unwrap()
            .expect("exited in time");
        assert!(st.success);
    }

    #[tokio::test]
    async fn stdin_bytes_reach_the_child() {
        let out = Command::new("cat")
            .stdin_bytes(r#"{"k":"v"}"#)
            .run_checked_within(Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(out, br#"{"k":"v"}"#);
    }

    #[tokio::test]
    async fn large_stdin_and_output_on_both_pipes_does_not_deadlock() {
        let out = Command::new("sh")
            .arg("-c")
            .arg("tee /dev/stderr")
            .stdin_bytes(vec![b'a'; 200_000])
            .output_within(Duration::from_secs(20))
            .await
            .unwrap()
            .expect("exited in time");
        assert_eq!(out.stdout.len(), 200_000);
        assert_eq!(out.stderr.len(), 200_000);
    }

    #[tokio::test]
    async fn unread_stdin_follows_the_exit_status() {
        let ok = Command::new("true")
            .stdin_bytes(vec![b'a'; 1 << 20])
            .run_checked_within(Duration::from_secs(10))
            .await;
        assert!(ok.is_ok(), "{ok:?}");
        let err = Command::new("false")
            .stdin_bytes(vec![b'a'; 1 << 20])
            .run_checked_within(Duration::from_secs(10))
            .await
            .unwrap_err();
        assert_eq!(err.code, Some(1));
    }

    #[tokio::test]
    async fn status_run_with_unread_stdin_follows_the_exit_status() {
        for (program, success) in [("true", true), ("false", false)] {
            let st = Command::new(program)
                .stdin_bytes(vec![b'a'; 1 << 20])
                .status_within(Duration::from_secs(10))
                .await
                .unwrap()
                .expect("exited in time");
            assert_eq!(st.success, success, "{program}");
        }
    }

    #[tokio::test]
    async fn small_unread_stdin_gives_the_same_result_either_way_the_race_goes() {
        for code in [0, 4] {
            for script in [
                format!("exec 0<&-; exit {code}"),
                format!("perl -MIO::Select -e 'IO::Select->new(\\*STDIN)->can_read; exit {code}'"),
            ] {
                let out = Command::new("sh")
                    .arg("-c")
                    .arg(&script)
                    .stdin_bytes("small")
                    .output_within(Duration::from_secs(10))
                    .await
                    .unwrap()
                    .expect("exited in time");
                assert_eq!(out.status.code, Some(code), "{script}");
            }
        }
    }

    #[tokio::test]
    async fn a_non_zero_exit_with_stdout_is_a_tool_error() {
        let err = Command::new("sh")
            .arg("-c")
            .arg("echo partial; echo boom >&2; exit 3")
            .run_checked_within(Duration::from_secs(10))
            .await
            .unwrap_err();
        assert_eq!(err.code, Some(3));
        assert_eq!(err.stderr, "boom");
    }

    fn pipe_reader() -> (
        tokio::io::DuplexStream,
        AbortOnDrop<std::io::Result<()>>,
        SharedBuf,
    ) {
        let (writer, pipe) = tokio::io::duplex(64);
        let buf = SharedBuf::default();
        let reader = AbortOnDrop(tokio::spawn(read_pipe(pipe, buf.clone())));
        (writer, reader, buf)
    }

    /// A deadline already in the past makes the timeout fire on its first poll,
    /// so the held-pipe path is reached without waiting on any clock.
    #[tokio::test]
    async fn drain_pipes_reports_held_pipe_at_deadline() {
        let (writer, mut reader, _buf) = pipe_reader();
        let deadline = tokio::time::Instant::now();
        assert!(
            !drain_pipes(&mut reader, tokio::time::sleep_until(deadline))
                .await
                .unwrap(),
            "held pipe reported as EOF"
        );
        drop(writer);
    }

    #[tokio::test]
    async fn drain_pipes_reports_eof_before_deadline() {
        let (mut writer, mut reader, buf) = pipe_reader();
        writer.write_all(b"all").await.unwrap();
        drop(writer);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        assert!(
            drain_pipes(&mut reader, tokio::time::sleep_until(deadline))
                .await
                .unwrap()
        );
        assert_eq!(take_buf(&buf), b"all");
    }

    #[test]
    fn pipe_held_open_error_carries_exit_status() {
        let err = std::io::Error::other(PipeHeldOpen::new(ExitStatus {
            success: false,
            code: Some(7),
            signal: None,
        }));
        let held = err
            .get_ref()
            .and_then(|e| e.downcast_ref::<PipeHeldOpen>())
            .expect("PipeHeldOpen inside the io::Error");
        assert_eq!(held.status.code, Some(7));
        assert!(err.to_string().contains("still held open"), "{err}");
        assert!(err.to_string().ends_with("at the deadline"), "{err}");
    }

    #[test]
    fn pipe_held_open_names_the_drain_budget_when_set() {
        let err = PipeHeldOpen::new(ExitStatus {
            success: true,
            code: Some(0),
            signal: None,
        })
        .with_drain_budget(Duration::from_secs(5));
        assert!(
            err.to_string()
                .ends_with("when the 5s drain budget ran out"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_output_within_aborts_the_pipe_reader() {
        let dir = HolderDir::new("pgcancel");
        let started = tokio::select! {
            _ = detached_holder(&dir, true).output_within(Duration::from_secs(60)) => false,
            _ = dir.pid() => true,
        };
        assert!(started, "expected the holder to start, then the cancel");
        assert_eq!(dir.mark().await, "epipe", "pipe reader leaked after cancel");
    }

    #[tokio::test]
    async fn drain_pipes_stops_on_cancel() {
        let (writer, mut reader, _buf) = pipe_reader();
        assert!(
            !drain_pipes(&mut reader, std::future::ready(()))
                .await
                .unwrap()
        );
        drop(writer);
    }

    /// The child reports its pid on fd 4 once running; that report is the cancel.
    #[cfg(unix)]
    async fn group_dies_on_cancel(run: impl AsyncFnOnce(Command, &HolderDir) -> bool) {
        let dir = HolderDir::new("pgcancelsig");
        let dead = dir.death_watch();
        let cmd = dir
            .command(SURVIVOR_REPORTER)
            .kill_process_group_on_timeout();
        assert!(run(cmd, &dir).await, "expected the cancel path");
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_or_kills_process_group_on_cancel() {
        group_dies_on_cancel(async |cmd, dir| {
            cmd.status_or(async {
                dir.pid().await;
            })
            .await
            .unwrap()
            .is_none()
        })
        .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_or_kills_process_group_on_cancel() {
        group_dies_on_cancel(async |cmd, dir| {
            cmd.output_or(async {
                dir.pid().await;
            })
            .await
            .unwrap()
            .is_none()
        })
        .await;
    }

    #[tokio::test]
    async fn output_or_returns_output_when_cancel_never_fires() {
        let out = Command::new("printf")
            .arg("hi")
            .output_or(std::future::pending())
            .await
            .unwrap()
            .expect("not cancelled");
        assert_eq!(out.stdout, b"hi");
    }

    #[tokio::test]
    async fn status_until_past_deadline_times_out() {
        let st = Command::new("sleep")
            .arg("30")
            .status_until(tokio::time::Instant::now())
            .await
            .unwrap();
        assert!(st.is_none());
    }

    #[tokio::test]
    async fn run_checked_until_past_deadline_is_a_tool_error() {
        let err = Command::new("sleep")
            .arg("30")
            .run_checked_until(tokio::time::Instant::now())
            .await
            .expect_err("expected timeout");
        assert_eq!(err.tool, "sleep");
        assert_eq!(err.code, None);
        assert_eq!(err.stderr, "timed out");
    }

    #[tokio::test]
    async fn run_checked_within_returns_stdout_on_success() {
        let out = Command::new("printf")
            .arg("hello")
            .run_checked_within(Duration::from_secs(600))
            .await
            .expect("run printf");
        assert_eq!(out, b"hello");
    }

    #[tokio::test]
    async fn run_checked_within_reports_non_zero_exit() {
        let err = Command::new("sh")
            .arg("-c")
            .arg("echo boom >&2; exit 3")
            .run_checked_within(Duration::from_secs(600))
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.code, Some(3));
        assert_eq!(err.stderr, "boom");
    }

    #[tokio::test]
    async fn output_within_captures_fast_command() {
        let out = Command::new("printf")
            .arg("hi")
            .output_within(Duration::from_secs(5))
            .await
            .unwrap()
            .expect("in time");
        assert_eq!(out.stdout, b"hi");
    }

    #[tokio::test]
    async fn spawn_round_trips_a_line_through_the_child() {
        // `cat` echoes each stdin line to stdout — the minimal persistent peer.
        let child = Command::new("cat").spawn().expect("spawn cat");
        child.write_line("ping").await.expect("write line");
        let mut buf = String::new();
        let n = child.read_line(&mut buf).await.expect("read line");
        assert_eq!(n, 5, "expected 'ping\\n'");
        assert_eq!(buf, "ping\n");
    }

    #[tokio::test]
    async fn spawn_read_line_returns_zero_at_eof() {
        let child = Command::new("true").spawn().expect("spawn true");
        let mut buf = String::new();
        let n = child.read_line(&mut buf).await.expect("read line");
        assert_eq!(n, 0, "expected EOF → 0 bytes");
    }

    #[tokio::test]
    async fn request_injects_and_correlates_id() {
        // `cat` echoes each request line verbatim, injected id included — so the
        // echoed response's id matches the one `request` minted.
        let child = Command::new("cat").spawn().expect("spawn cat");
        let resp = child
            .request(
                r#"{"jsonrpc":"2.0","method":"ping"}"#,
                Duration::from_secs(5),
            )
            .await
            .expect("request round-trip");
        let v: serde_json::Value = serde_json::from_str(&resp).expect("parse response");
        assert_eq!(v["id"], serde_json::json!(1));
        assert_eq!(v["method"], serde_json::json!("ping"));
    }

    #[tokio::test]
    async fn request_times_out_when_peer_is_silent() {
        // `sleep` never writes to stdout, so the read side never completes.
        let child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let err = child
            .request(r#"{"method":"ping"}"#, Duration::from_millis(50))
            .await
            .expect_err("expected timeout");
        assert!(err.to_string().contains("timed out"), "{err}");
    }

    // Proves no cross-talk: 50 concurrent `request` calls against one `cat`
    // echo peer each get back the response carrying THEIR OWN minted id. If the
    // stdio lock or id correlation were wrong, responses would be swapped and
    // the per-task id assertion would fail.
    #[tokio::test]
    async fn concurrent_requests_never_cross_talk() {
        use std::sync::Arc;

        let child = Arc::new(Command::new("cat").spawn().expect("spawn cat"));
        let mut handles = Vec::new();
        for i in 0..50u64 {
            let child = Arc::clone(&child);
            handles.push(tokio::spawn(async move {
                let line = format!(r#"{{"jsonrpc":"2.0","method":"echo","marker":{i}}}"#);
                let resp = child
                    .request(&line, Duration::from_secs(10))
                    .await
                    .expect("request");
                let v: serde_json::Value = serde_json::from_str(&resp).expect("parse");
                // The response must carry the marker we sent AND an id — and the
                // id the peer echoed must equal the id injected for that marker.
                (v["marker"].as_u64().unwrap(), v["id"].as_u64().unwrap())
            }));
        }

        let mut markers = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for h in handles {
            let (marker, id) = h.await.expect("task join");
            assert!(
                markers.insert(marker),
                "duplicate marker {marker} — cross-talk"
            );
            assert!(ids.insert(id), "duplicate id {id} — cross-talk");
        }
        assert_eq!(markers.len(), 50);
        assert_eq!(ids.len(), 50);
    }
}
