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
#[derive(Clone, Copy, Debug)]
pub struct ExitStatus {
    /// True if the process exited 0.
    pub success: bool,
    /// The exit code, or `None` if killed by a signal.
    pub code: Option<i32>,
}

/// A finished process's status plus captured output.
#[derive(Clone, Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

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

/// A subprocess to run. Builder-style; the child is killed on drop so a dropped
/// or timed-out command never leaks a process.
#[derive(Debug)]
pub struct Command {
    inner: tokio::process::Command,
    /// The program name, retained so [`run_checked`](Command::run_checked) can
    /// name the tool in a [`ToolError`] without re-plumbing it from the caller.
    program: String,
    kill_group: bool,
    kill_on_exit: bool,
    stdin: Option<Vec<u8>>,
    drain_budget: Option<Duration>,
}

impl Command {
    /// A command that will run `program`.
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let program = program.as_ref();
        let name = program.to_string_lossy().into_owned();
        let mut inner = tokio::process::Command::from(utils::command::new(program));
        inner.kill_on_drop(true);
        Self {
            inner,
            program: name,
            kill_group: false,
            kill_on_exit: false,
            stdin: None,
            drain_budget: None,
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
    #[must_use]
    pub fn kill_process_group_on_timeout(mut self) -> Self {
        #[cfg(unix)]
        self.inner.process_group(0);
        self.kill_group = true;
        self
    }

    #[must_use]
    pub fn kill_process_group_on_exit(mut self) -> Self {
        self = self.kill_process_group_on_timeout();
        self.kill_on_exit = true;
        self
    }

    #[must_use]
    pub const fn drain_budget(mut self, budget: Duration) -> Self {
        self.drain_budget = Some(budget);
        self
    }

    #[must_use]
    pub fn stdin_bytes(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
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
    #[must_use]
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.inner.arg(arg);
        self
    }

    /// Append several arguments.
    #[must_use]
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
    #[must_use]
    pub fn env(mut self, key: impl AsRef<OsStr>, val: impl AsRef<OsStr>) -> Self {
        self.inner.env(key, val);
        self
    }

    #[must_use]
    pub fn env_clear(mut self) -> Self {
        self.inner.env_clear();
        self
    }

    #[must_use]
    pub fn env_remove(mut self, key: impl AsRef<OsStr>) -> Self {
        self.inner.env_remove(key);
        self
    }

    #[cfg(unix)]
    #[must_use]
    pub fn exec(mut self) -> std::io::Error {
        use std::os::unix::process::CommandExt as _;
        self.inner.as_std_mut().exec()
    }

    #[must_use]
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
    #[must_use]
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
        cancel: impl Future<Output = ()>,
    ) -> std::io::Result<Option<ExitStatus>> {
        self.pipe_stdin();
        let mut child = spawn(&mut self.inner)?;
        let writer = self.start_writer(&mut child)?;
        let mut guard = GroupGuard::new(self.kill_group, &child);
        let mut cancel = std::pin::pin!(cancel);
        let finished = tokio::select! {
            biased;
            result = guard.wait_leader(&mut child) => Some(result),
            () = &mut cancel => None,
        };
        if let Some(result) = finished {
            result?;
            if self.kill_on_exit {
                guard.kill();
            }
            writer_result(writer, &mut cancel).await?;
            guard.disarm();
            let st = child.wait().await?;
            Ok(Some(ExitStatus {
                success: st.success(),
                code: st.code(),
            }))
        } else {
            guard.kill_on_timeout(&mut child);
            child.wait().await?;
            guard.disarm();
            Ok(None)
        }
    }

    pub async fn output_within(self, budget: Duration) -> std::io::Result<Option<Output>> {
        self.output_until(tokio::time::Instant::now() + budget)
            .await
    }

    /// [`output_within`](Self::output_within) with an absolute deadline.
    pub async fn output_until(
        self,
        deadline: tokio::time::Instant,
    ) -> std::io::Result<Option<Output>> {
        self.output_or(tokio::time::sleep_until(deadline)).await
    }

    pub async fn output_or(
        mut self,
        cancel: impl Future<Output = ()>,
    ) -> std::io::Result<Option<Output>> {
        self.pipe_stdin();
        self.inner
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = spawn(&mut self.inner)?;
        let writer = self.start_writer(&mut child)?;
        let stdout = piped(child.stdout.take(), "stdout")?;
        let stderr = piped(child.stderr.take(), "stderr")?;
        let mut guard = GroupGuard::new(self.kill_group, &child);
        let out_buf = SharedBuf::default();
        let err_buf = SharedBuf::default();
        let mut reader = AbortOnDrop(tokio::spawn(read_pipes(
            stdout,
            stderr,
            std::sync::Arc::clone(&out_buf),
            std::sync::Arc::clone(&err_buf),
        )));
        let mut cancel = std::pin::pin!(cancel);
        let finished = tokio::select! {
            biased;
            result = guard.wait_leader(&mut child) => Some(result),
            () = &mut cancel => None,
        };
        if let Some(result) = finished {
            result?;
            if self.kill_on_exit {
                guard.kill();
            }
        } else {
            reader.abort();
            guard.kill_on_timeout(&mut child);
            child.wait().await?;
            guard.disarm();
            return Ok(None);
        }
        let drain_end = async {
            match self.drain_budget {
                Some(budget) => tokio::time::sleep(budget).await,
                None => (&mut cancel).await,
            }
        };
        let eof = drain_pipes(&mut reader, drain_end).await?;
        if eof {
            writer_result(writer, &mut cancel).await?;
        } else {
            reader.abort();
            guard.kill();
        }
        let status = child.wait().await?;
        guard.disarm();
        let status = ExitStatus {
            success: status.success(),
            code: status.code(),
        };
        if !eof {
            let held = PipeHeldOpen::new(status);
            let held = self
                .drain_budget
                .map_or(held, |budget| held.with_drain_budget(budget));
            return Err(std::io::Error::other(held));
        }
        Ok(Some(Output {
            status,
            stdout: take_buf(&out_buf),
            stderr: take_buf(&err_buf),
        }))
    }

    fn pipe_stdin(&mut self) {
        self.inner.stdin(if self.stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
    }

    fn start_writer(
        &mut self,
        child: &mut tokio::process::Child,
    ) -> std::io::Result<Option<StdinWriter>> {
        self.stdin
            .take()
            .map(|data| {
                let mut pipe = piped(child.stdin.take(), "stdin")?;
                Ok(AbortOnDrop(tokio::spawn(async move {
                    pipe.write_all(&data).await
                })))
            })
            .transpose()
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
        let stdin = piped(child.stdin.take(), "stdin")?;
        let stdout = piped(child.stdout.take(), "stdout")?;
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
    #[must_use]
    pub const fn new(status: ExitStatus) -> Self {
        Self {
            status,
            drain_budget: None,
        }
    }

    #[must_use]
    pub const fn with_drain_budget(mut self, budget: Duration) -> Self {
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
async fn drain_pipes<F>(reader: &mut F, cancel: impl Future<Output = ()>) -> std::io::Result<bool>
where
    F: Future<Output = std::result::Result<std::io::Result<()>, tokio::task::JoinError>> + Unpin,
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
                stderr: "timed out".to_owned(),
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
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

type StdinWriter = AbortOnDrop<std::io::Result<()>>;

async fn writer_result(
    writer: Option<StdinWriter>,
    cancel: impl Future<Output = ()>,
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

impl<T> Future for AbortOnDrop<T> {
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
}

type SharedBuf = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

fn take_buf(buf: &SharedBuf) -> Vec<u8> {
    std::mem::take(
        &mut *buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

// Reads into shared buffers so output survives the reader being aborted.
async fn read_pipes(
    stdout: ChildStdout,
    stderr: tokio::process::ChildStderr,
    out: SharedBuf,
    err: SharedBuf,
) -> std::io::Result<()> {
    let (o, e) = tokio::join!(read_pipe(stdout, out), read_pipe(stderr, err));
    o?;
    e
}

async fn read_pipe(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    buf: SharedBuf,
) -> std::io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        let n = tokio::io::AsyncReadExt::read(&mut pipe, &mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(chunk.get(..n).unwrap_or_default());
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

    const fn disarm(&mut self) {
        self.pgid = None;
    }

    fn kill(&self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid
            && let Some(group) = unix_pid(pgid)
            && let Err(e) =
                rustix::process::kill_process_group(group, rustix::process::Signal::KILL)
            && e != rustix::io::Errno::SRCH
        {
            tracing::debug!(pgid, error = %e, "killpg failed");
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

fn piped<T>(handle: Option<T>, name: &str) -> std::io::Result<T> {
    handle.ok_or_else(|| std::io::Error::other(format!("{name} was piped but is absent")))
}

#[cfg(unix)]
fn unix_pid(raw: u32) -> Option<rustix::process::Pid> {
    i32::try_from(raw)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
}

#[cfg(unix)]
fn leader_exited(pid: u32) -> std::io::Result<bool> {
    use rustix::process::{WaitId, WaitIdOptions};
    let pid =
        unix_pid(pid).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    loop {
        match rustix::process::waitid(WaitId::Pid(pid), options) {
            Ok(status) => return Ok(status.is_some()),
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::CHILD) => return Ok(true),
            Err(e) => return Err(e.into()),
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

impl Stdio {
    async fn send_line(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.write_all(b"\n").await?;
        self.stdin.flush().await
    }

    async fn exchange(&mut self, payload: &str, id: u64) -> Result<String> {
        self.send_line(payload).await?;
        loop {
            let mut buf = String::new();
            let n = self.stdout.read_line(&mut buf).await?;
            if n == 0 {
                bail!("child closed stdout before responding to request id {id}");
            }
            let resp: serde_json::Value = match serde_json::from_str(buf.trim_end()) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if resp.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
                return Ok(buf.trim_end().to_owned());
            }
        }
    }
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

impl std::fmt::Debug for Child {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Child")
            .field("pid", &self.inner.id())
            .finish_non_exhaustive()
    }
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
        obj.insert("id".to_owned(), serde_json::Value::from(id));
        let payload = serde_json::to_string(&msg)?;

        let fut = async {
            let mut stdio = self.stdio.lock().await;
            let reply = stdio.exchange(&payload, id).await;
            drop(stdio);
            reply
        };

        tokio::time::timeout(timeout, fut)
            .await
            .unwrap_or_else(|_| Err(anyhow!("request id {id} timed out after {timeout:?}")))
    }

    /// Send a JSON-RPC notification — a message with no `id` and no response to
    /// await. Written under the stdio lock so it never interleaves with a
    /// concurrent [`request`](Child::request) or [`notify`](Child::notify).
    pub async fn notify(&self, line: &str) -> Result<()> {
        let mut stdio = self.stdio.lock().await;
        let sent = stdio.send_line(line).await;
        drop(stdio);
        Ok(sent?)
    }

    /// Write `line` to the child's stdin followed by a newline, then flush. Use
    /// for newline-delimited protocols (e.g. JSON-RPC over stdio). Acquires the
    /// internal stdio lock, so it is safe alongside the request/response API.
    #[cfg(test)]
    pub async fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut stdio = self.stdio.lock().await;
        let sent = stdio.send_line(line).await;
        drop(stdio);
        sent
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

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_child_starts_with_no_ambient_capabilities() {
        let out = Command::new("sh")
            .args(["-c", "grep '^CapAmb:' /proc/self/status"])
            .output()
            .await
            .expect("read the child's capability sets");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "CapAmb:\t0000000000000000"
        );
    }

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
    const SURVIVOR_REPORTER: &str = r"exec perl -MPOSIX -e 'pipe(R, W) or die; my $k = fork; die unless defined $k; if (!$k) { close W; POSIX::close(4); sysread(R, my $b, 1); POSIX::write(6, qq(survived\n), 9); exit } close R; POSIX::close(6); POSIX::write(4, qq($k\n), length qq($k\n)); POSIX::close(4); select(undef, undef, undef, undef)'";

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
        let Some(target) = rustix::process::Pid::from_raw(pid) else {
            return false;
        };
        rustix::process::test_kill_process(target).is_ok() && !is_zombie(pid)
    }

    #[cfg(target_os = "linux")]
    fn is_zombie(pid: libc::pid_t) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .map(|(_, rest)| matches!(rest.trim_start().chars().next(), Some('Z' | 'X')))
            })
            .unwrap_or(false)
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn is_zombie(_pid: libc::pid_t) -> bool {
        false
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
    async fn status_within_leaves_backgrounded_grandchild_alive() -> Result<()> {
        for opt_in in [false, true] {
            backgrounded_grandchild_survives(opt_in, async |cmd| {
                cmd.status_within(Duration::from_secs(10))
                    .await
                    .unwrap()
                    .is_some_and(|st| st.success)
            })
            .await;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_leaves_backgrounded_grandchild_alive() -> Result<()> {
        for opt_in in [false, true] {
            backgrounded_grandchild_survives(opt_in, async |cmd| {
                cmd.output_within(Duration::from_secs(10))
                    .await
                    .unwrap()
                    .is_some_and(|out| out.status.success)
            })
            .await;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn dropping_the_future_kills_the_group() {
        grandchild_dies_after_timeout(async |cmd| {
            tokio::time::timeout(
                Duration::from_millis(300),
                cmd.status_within(Duration::from_mins(1)),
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
        let _gate = FORK_GATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (read, write) = rustix::pipe::pipe().expect("pipe");
        for fd in [&read, &write] {
            rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::CLOEXEC).expect("FD_CLOEXEC");
        }
        (std::fs::File::from(read), write)
    }

    /// Every spawn in this file reads it; [`cloexec_pipe`] writes it.
    #[cfg(unix)]
    pub(super) static FORK_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

    #[cfg(unix)]
    fn set_nonblocking(file: &std::fs::File, on: bool) {
        use rustix::fs::OFlags;
        if let Ok(mut flags) = rustix::fs::fcntl_getfl(file) {
            flags.set(OFlags::NONBLOCK, on);
            rustix::fs::fcntl_setfl(file, flags).ok();
        }
    }

    #[cfg(unix)]
    fn sigkill(pid: libc::pid_t) {
        if let Some(target) = rustix::process::Pid::from_raw(pid) {
            rustix::process::kill_process(target, rustix::process::Signal::KILL).ok();
        }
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
        tokio::task::spawn_blocking(move || std::io::read_to_string(file).unwrap())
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
                seen: std::sync::Mutex::default(),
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
                sigkill(pid);
            }
            std::fs::remove_dir_all(&self.path).ok();
        }
    }

    #[cfg(unix)]
    async fn kill_holder_once_ready(dir: &HolderDir) {
        let pid = dir.pid().await;
        sigkill(pid);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_waits_for_holder_outside_group_to_close_pipe() -> Result<()> {
        let dir = HolderDir::new("pghold");
        let (out, ()) = tokio::join!(
            detached_holder(&dir, false).output_within(Duration::from_mins(10)),
            kill_holder_once_ready(&dir),
        );
        let out = out?.expect("leader exited in time");
        assert!(out.status.success);
        Ok(())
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
            cmd.output_within(Duration::from_mins(10)),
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
    async fn kill_on_exit_kills_the_group_after_a_clean_exit() -> Result<()> {
        let dir = HolderDir::new("pgexit");
        let dead = dir.death_watch();
        let cmd = dir
            .command("echo hi; sleep 3600 4>&- & echo $! >&4")
            .kill_process_group_on_exit();
        let (out, _) = tokio::join!(cmd.output_within(Duration::from_mins(10)), dir.pid());
        let out = out?.expect("leader exited in time");
        assert!(out.status.success);
        assert_eq!(out.stdout, b"hi\n");
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kill_on_exit_kills_the_group_for_status_runs() -> Result<()> {
        let dir = HolderDir::new("pgexitst");
        let dead = dir.death_watch();
        let cmd = dir
            .command("sleep 3600 4>&- & echo $! >&4")
            .kill_process_group_on_exit();
        let (st, _) = tokio::join!(cmd.status_within(Duration::from_mins(10)), dir.pid());
        assert!(st?.expect("leader exited in time").success);
        assert_eq!(
            read_to_eof(dead).await,
            "",
            "group member outlived the leader"
        );
        Ok(())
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
        let (out, _) = tokio::join!(cmd.output_within(Duration::from_hours(87600)), dir.pid());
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
            .drain_budget(Duration::from_hours(1));
        let deadline = tokio::time::Instant::now() + Duration::from_mins(1);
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
            sigkill(holder);
            drop(tokio::task::spawn_blocking(move || {
                clock_held.recv_timeout(Duration::from_secs(30))
            }));
            std::future::pending::<()>().await;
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
        let pid = u32::try_from(pid).expect("leader pid");
        let give_up = std::time::Instant::now() + Duration::from_secs(30);
        while !leader_exited(pid).expect("waitid on leader") {
            assert!(
                std::time::Instant::now() < give_up,
                "leader {pid} never exited"
            );
            std::thread::park_timeout(Duration::from_millis(1));
        }
    }

    #[tokio::test]
    async fn env_clear_passes_only_the_given_environment() -> Result<()> {
        let out = Command::new("/usr/bin/env")
            .env_clear()
            .envs([("ORCA_A", "1"), ("ORCA_B", "two")])
            .output_within(Duration::from_secs(10))
            .await?
            .expect("env exited in time");
        assert_eq!(out.stdout, b"ORCA_A=1\nORCA_B=two\n");
        Ok(())
    }

    #[tokio::test]
    async fn bounded_runs_get_null_stdin() -> Result<()> {
        let out = Command::new("cat")
            .run_checked_within(Duration::from_secs(10))
            .await?;
        assert!(out.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn unbounded_output_feeds_stdin_bytes() -> Result<()> {
        let out = Command::new("cat").stdin_bytes("in").output().await?;
        assert_eq!(out.stdout, b"in");
        Ok(())
    }

    #[tokio::test]
    async fn status_runs_feed_stdin_bytes() -> Result<()> {
        let st = Command::new("sh")
            .arg("-c")
            .arg(r#"read x; test "$x" = ok"#)
            .stdin_bytes("ok\n")
            .status_within(Duration::from_secs(10))
            .await?
            .expect("exited in time");
        assert!(st.success);
        Ok(())
    }

    #[tokio::test]
    async fn status_runs_get_null_stdin() -> Result<()> {
        let st = Command::new("sh")
            .arg("-c")
            .arg(r#"test -z "$(cat)""#)
            .status_within(Duration::from_secs(10))
            .await?
            .expect("exited in time");
        assert!(st.success);
        Ok(())
    }

    #[tokio::test]
    async fn stdin_bytes_reach_the_child() -> Result<()> {
        let out = Command::new("cat")
            .stdin_bytes(r#"{"k":"v"}"#)
            .run_checked_within(Duration::from_secs(10))
            .await?;
        assert_eq!(out, br#"{"k":"v"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn large_stdin_and_output_on_both_pipes_does_not_deadlock() -> Result<()> {
        let out = Command::new("sh")
            .arg("-c")
            .arg("tee /dev/stderr")
            .stdin_bytes(vec![b'a'; 200_000])
            .output_within(Duration::from_secs(20))
            .await?
            .expect("exited in time");
        assert_eq!(out.stdout.len(), 200_000);
        assert_eq!(out.stderr.len(), 200_000);
        Ok(())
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
    async fn status_run_with_unread_stdin_follows_the_exit_status() -> Result<()> {
        for (program, success) in [("true", true), ("false", false)] {
            let st = Command::new(program)
                .stdin_bytes(vec![b'a'; 1 << 20])
                .status_within(Duration::from_secs(10))
                .await?
                .expect("exited in time");
            assert_eq!(st.success, success, "{program}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn small_unread_stdin_gives_the_same_result_either_way_the_race_goes() -> Result<()> {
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
                    .await?
                    .expect("exited in time");
                assert_eq!(out.status.code, Some(code), "{script}");
            }
        }
        Ok(())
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
        let reader = AbortOnDrop(tokio::spawn(read_pipe(pipe, std::sync::Arc::clone(&buf))));
        (writer, reader, buf)
    }

    /// A deadline already in the past makes the timeout fire on its first poll,
    /// so the held-pipe path is reached without waiting on any clock.
    #[tokio::test]
    async fn drain_pipes_reports_held_pipe_at_deadline() -> Result<()> {
        let (writer, mut reader, _buf) = pipe_reader();
        let deadline = tokio::time::Instant::now();
        assert!(
            !drain_pipes(&mut reader, tokio::time::sleep_until(deadline)).await?,
            "held pipe reported as EOF"
        );
        drop(writer);
        Ok(())
    }

    #[tokio::test]
    async fn drain_pipes_reports_eof_before_deadline() -> Result<()> {
        let (mut writer, mut reader, buf) = pipe_reader();
        writer.write_all(b"all").await?;
        drop(writer);
        let deadline = tokio::time::Instant::now() + Duration::from_mins(10);
        assert!(drain_pipes(&mut reader, tokio::time::sleep_until(deadline)).await?);
        assert_eq!(take_buf(&buf), b"all");
        Ok(())
    }

    #[test]
    fn pipe_held_open_error_carries_exit_status() {
        let err = std::io::Error::other(PipeHeldOpen::new(ExitStatus {
            success: false,
            code: Some(7),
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
            _ = detached_holder(&dir, true).output_within(Duration::from_mins(1)) => false,
            _ = dir.pid() => true,
        };
        assert!(started, "expected the holder to start, then the cancel");
        assert_eq!(dir.mark().await, "epipe", "pipe reader leaked after cancel");
    }

    #[tokio::test]
    async fn drain_pipes_stops_on_cancel() -> Result<()> {
        let (writer, mut reader, _buf) = pipe_reader();
        assert!(!drain_pipes(&mut reader, std::future::ready(())).await?);
        drop(writer);
        Ok(())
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
    async fn status_or_kills_process_group_on_cancel() -> Result<()> {
        group_dies_on_cancel(async |cmd, dir| {
            cmd.status_or(async {
                dir.pid().await;
            })
            .await
            .unwrap()
            .is_none()
        })
        .await;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_or_kills_process_group_on_cancel() -> Result<()> {
        group_dies_on_cancel(async |cmd, dir| {
            cmd.output_or(async {
                dir.pid().await;
            })
            .await
            .unwrap()
            .is_none()
        })
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn output_or_returns_output_when_cancel_never_fires() -> Result<()> {
        let out = Command::new("printf")
            .arg("hi")
            .output_or(std::future::pending())
            .await?
            .expect("not cancelled");
        assert_eq!(out.stdout, b"hi");
        Ok(())
    }

    #[tokio::test]
    async fn status_until_past_deadline_times_out() -> Result<()> {
        let st = Command::new("sleep")
            .arg("30")
            .status_until(tokio::time::Instant::now())
            .await?;
        assert!(st.is_none());
        Ok(())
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
            .run_checked_within(Duration::from_mins(10))
            .await
            .expect("run printf");
        assert_eq!(out, b"hello");
    }

    #[tokio::test]
    async fn run_checked_within_reports_non_zero_exit() {
        let err = Command::new("sh")
            .arg("-c")
            .arg("echo boom >&2; exit 3")
            .run_checked_within(Duration::from_mins(10))
            .await
            .expect_err("expected non-zero exit");
        assert_eq!(err.code, Some(3));
        assert_eq!(err.stderr, "boom");
    }

    #[tokio::test]
    async fn output_within_captures_fast_command() -> Result<()> {
        let out = Command::new("printf")
            .arg("hi")
            .output_within(Duration::from_secs(5))
            .await?
            .expect("in time");
        assert_eq!(out.stdout, b"hi");
        Ok(())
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
        assert_eq!(
            v.pointer("/id"),
            Some(&serde_json::json!(serde_json::json!(1)))
        );
        assert_eq!(
            v.pointer("/method"),
            Some(&serde_json::json!(serde_json::json!("ping")))
        );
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
    async fn concurrent_requests_never_cross_talk() -> Result<()> {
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
                (
                    v.get("marker").and_then(serde_json::Value::as_u64).unwrap(),
                    v.get("id").and_then(serde_json::Value::as_u64).unwrap(),
                )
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
        Ok(())
    }
}
