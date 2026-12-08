//! Unified logging primitives — scrubbing writer, redaction newtype, and
//! a single subscriber init.
//!
//! ## What this guarantees
//!
//! - **Defense in depth**. Two layers stand between plugin code and the
//!   on-disk log:
//!   1. **Source**: wrap secret values in [`Redacted`] so `Debug`/`Display`
//!      never reveal them (`tracing::info!(token = ?Redacted::new(...))`).
//!      Memory is zeroed on drop.
//!   2. **Sink**: every serialised log line passes through [`scrub`],
//!      which rewrites well-known sensitive patterns (PVE API tokens,
//!      `Authorization: Bearer …`, `X-Api-Key: …`, and quoted JSON fields
//!      whose name is secret-shaped) to `***` *before* it reaches stderr or
//!      the on-disk log. The patterns and the sensitive-keyword list live in
//!      [`utils::scrub`], shared with `contract::plan`'s structured redactor.
//!
//! - **Single setup**. Binaries call [`init`] once. EnvFilter + JSON +
//!   scrubbing writer + tee-to-file are all wired here so the recipe
//!   stays consistent across `orca`, future per-host daemons, and tests.
//!
//! ## What this does not catch
//!
//! Field names not on the keyword list (custom `x-foo-secret` headers,
//! plaintext credentials in URL path segments). Add patterns in
//! [`utils::scrub`] — not here — so every surface tightens at once; the tests
//! below pin the coverage this module depends on.

use anyhow::{Context, Result};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

// ── Redaction newtype ──────────────────────────────────────────────────────

/// Wraps a secret-bearing value so `Debug`/`Display` never reveal it.
/// Memory is zeroed on drop.
///
/// ```
/// # use plugin_toolkit::logging::Redacted;
/// # let api_key = String::from("secret");
/// tracing::info!(token = ?Redacted::new(api_key), "calling upstream");
/// // emits: token=Redacted(***)
/// ```
pub struct Redacted<T: Zeroize>(T);

impl<T: Zeroize> Redacted<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Plaintext access. Use sparingly and only at the wire layer.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T: Zeroize> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Redacted(***)")
    }
}

impl<T: Zeroize> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl<T: Zeroize> Drop for Redacted<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// In-crate `Zeroize` to avoid pulling the upstream crate just for
/// `String`. Overwrites the buffer with zero bytes before drop.
pub trait Zeroize {
    fn zeroize(&mut self);
}

impl Zeroize for String {
    fn zeroize(&mut self) {
        // Writing zero bytes over an owned String's allocation is valid
        // UTF-8 (NULs are legal) and reaches the same bytes the secret
        // was stored in.
        let bytes = unsafe { self.as_bytes_mut() };
        for b in bytes.iter_mut() {
            *b = 0;
        }
        self.clear();
    }
}

// ── Sink-side scrub ────────────────────────────────────────────────────────

/// Scrub a single line, rewriting any matched secret to `***`. Returns
/// `Cow::Borrowed` when nothing matched so the hot path stays
/// allocation-free.
///
/// Thin delegation to [`utils::scrub::scrub_line`]. The patterns and the
/// sensitive-keyword list live in `utils` so `contract::plan`'s structured
/// redactor and this log sink decide "is this a secret?" from ONE list — a
/// second copy here is how one of them ends up missing a field.
pub fn scrub(line: &str) -> Cow<'_, str> {
    utils::scrub::scrub_line(line)
}

/// `std::io::Write` wrapper that scrubs each full line before forwarding
/// it to `inner`. Buffers partial lines so a `tracing-subscriber` event
/// split across multiple `write` calls still gets scrubbed atomically.
pub struct ScrubWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> ScrubWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            buf: Vec::with_capacity(1024),
        }
    }
}

impl<W: Write> Write for ScrubWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let s = String::from_utf8_lossy(&line);
            let cleaned = scrub(&s);
            self.inner.write_all(cleaned.as_bytes())?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let s = String::from_utf8_lossy(&self.buf);
            let cleaned = scrub(&s);
            self.inner.write_all(cleaned.as_bytes())?;
            self.buf.clear();
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for ScrubWriter<W> {
    fn drop(&mut self) {
        _ = self.flush();
    }
}

// ── Log dedupe / throttle gates ──────────────────────────────────────────────
//
// Per-tick reconcile / topology / capability paths re-emit the *same* WARN
// every ~2s while a condition holds (missing runtime socket, cross-namespace
// access, RSS over ceiling). On a host where the condition is persistent that
// buries all signal — a live rc.4 host filled 145 MB of dev log at ~99% noise.
// These gates let a call site decide whether to actually emit, keyed by a
// caller-chosen string, without each site reinventing its own atomics.

/// One throttle record: when the key last fired and the interval it fired
/// under. The interval is stored per entry so the self-pruning sweep can decide
/// expiry correctly even when different call sites use different intervals.
#[derive(Clone, Copy)]
struct ThrottleEntry {
    last: Instant,
    interval: Duration,
}

static THROTTLE_STATE: LazyLock<Mutex<HashMap<String, ThrottleEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ONCE_STATE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Returns `true` at most once per `interval` for a given `key`, and always
/// the first time the key is seen. Intended to gate a repeating `warn!` on a
/// persistent condition: `if should_warn_throttled(key, dur) { warn!(...) }`.
/// Keys are caller-namespaced (e.g. `"reconcile:docker:list"`).
///
/// SELF-BOUNDING: every call first drops entries whose interval has elapsed.
/// An expired entry would return `true` and be re-inserted on its next hit
/// anyway, so retaining it is pointless — and retaining it is exactly how this
/// map leaked. A caller that (mis)keys by a *varying* string — e.g. one that
/// embeds a changing error message — used to mint a new permanent entry on
/// every ~2s tick, growing the map without bound for the life of the daemon
/// (the fleet RSS leak). Pruning caps the map at the keys seen within one
/// interval window regardless of key cardinality, so no call site can leak it.
pub fn should_warn_throttled(key: &str, interval: Duration) -> bool {
    let now = Instant::now();
    let mut map = THROTTLE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, e| now.duration_since(e.last) < e.interval);
    match map.get(key) {
        Some(e) if now.duration_since(e.last) < interval => false,
        _ => {
            map.insert(
                key.to_string(),
                ThrottleEntry {
                    last: now,
                    interval,
                },
            );
            true
        }
    }
}

/// Current number of live throttle keys. Exposed for the leak-watch monitor /
/// diagnostics so a runaway key cardinality is observable at runtime. With the
/// self-pruning sweep this stays bounded; a large value flags a caller keying
/// by a high-cardinality (varying) string.
pub fn throttle_key_count() -> usize {
    THROTTLE_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len()
}

/// Returns `true` only the first time `key` is seen for the life of the
/// process, `false` on every later call. Intended to surface a distinct event
/// exactly once: `if should_warn_once(key) { warn!(...) }`.
pub fn should_warn_once(key: &str) -> bool {
    let mut set = ONCE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    set.insert(key.to_string())
}

// ── Unified init ───────────────────────────────────────────────────────────

/// Logging setup options for binary entry points.
pub struct LogInit<'a> {
    /// Env var name that overrides the default filter (e.g. `"ORCA_LOG"`).
    pub env_var: &'a str,
    /// Default filter applied when the env var is unset / invalid.
    pub default_filter: &'a str,
    /// Optional path for a tee'd append-mode log file. `None` =
    /// stderr-only.
    pub tee_path: Option<&'a str>,
    /// Rotate the tee once it passes this many bytes. `None` = the default
    /// [`DEFAULT_TEE_MAX_BYTES`].
    ///
    /// Unrotated, this file grew to 36 MB on mint and its launchd-captured
    /// twin to 123 MB, neither ever pruned (#563). A daemon that fills a disk
    /// with its own logs is an outage it caused itself.
    pub tee_max_bytes: Option<u64>,
    /// How many rotated generations to keep (`daemon.jsonl.1` ..). `None` =
    /// the default [`DEFAULT_TEE_KEEP`].
    pub tee_keep: Option<u8>,
}

/// Rotate the tee at 32 MiB. Large enough to hold a long incident in one
/// file, small enough that `keep` generations stay bounded well under a GB.
pub const DEFAULT_TEE_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Keep 5 rotated generations — matching the fleet's "keep last N" habit and
/// capping the tee's worst case at roughly 6 x 32 MiB.
pub const DEFAULT_TEE_KEEP: u8 = 5;

/// The rename sequence a rotation performs, oldest first, as
/// `(from, to)` pairs. `<path>.<keep>` is dropped rather than renamed.
///
/// Pure so the ordering is testable: performed newest-first would clobber,
/// so the pairs MUST be applied in the order returned (oldest first).
pub fn rotation_plan(
    path: &std::path::Path,
    keep: u8,
) -> Vec<(std::path::PathBuf, std::path::PathBuf)> {
    let mut plan = Vec::new();
    if keep == 0 {
        return plan;
    }
    let nth = |n: u8| -> std::path::PathBuf {
        let mut s = path.as_os_str().to_os_string();
        s.push(format!(".{n}"));
        std::path::PathBuf::from(s)
    };
    // .4 -> .5, .3 -> .4, ... .1 -> .2, then the live file -> .1
    for n in (1..keep).rev() {
        plan.push((nth(n), nth(n + 1)));
    }
    plan.push((path.to_path_buf(), nth(1)));
    plan
}

/// Oldest generation, removed before the shuffle so `keep` is a hard cap.
pub fn oldest_generation(path: &std::path::Path, keep: u8) -> Option<std::path::PathBuf> {
    if keep == 0 {
        return None;
    }
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{keep}"));
    Some(std::path::PathBuf::from(s))
}

/// Perform the rotation: drop the oldest, shuffle the rest up, and return a
/// freshly created live file. Best-effort on each rename — a rotation that
/// cannot complete must not take logging down with it.
fn rotate(path: &std::path::Path, keep: u8) -> io::Result<std::fs::File> {
    if let Some(oldest) = oldest_generation(path, keep) {
        _ = std::fs::remove_file(&oldest);
    }
    for (from, to) in rotation_plan(path, keep) {
        _ = std::fs::rename(&from, &to);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

/// Should the subscriber ALSO write to stderr, given a tee is active?
///
/// No, when the process is supervised: the supervisor captures stderr to a
/// file, so every line would be stored twice — 123 MB + 36 MB of identical
/// content on mint (#563), and orca cannot rotate the supervisor's copy
/// because the supervisor holds that fd.
///
/// Yes, when stderr is a terminal: someone is running `orca daemon` in a shell
/// and watching it. Silencing that would be a worse bug than the duplication.
///
/// Pure in its input so the rule is testable without a tty.
pub fn stderr_wanted(tee_active: bool, stderr_is_terminal: bool) -> bool {
    !tee_active || stderr_is_terminal
}

// An audit event's fields are whatever the emitting call site recorded; they
// cross the wire as a Frame::Log `fields` object, which is free-form JSON.
#[allow(clippy::disallowed_types)]
type AuditEvent = (String, serde_json::Map<String, serde_json::Value>);

/// Audit events not yet sent to the host, each tagged with the invoke scope it
/// was raised in. Bounded: past the cap, new events are dropped and counted.
#[allow(clippy::disallowed_types)]
static PENDING_AUDIT: Mutex<std::collections::VecDeque<(u64, AuditEvent)>> =
    Mutex::new(std::collections::VecDeque::new());

const MAX_PENDING_AUDIT: usize = 1024;

static DROPPED_AUDIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static NEXT_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The scope most recently begun; events on a thread that carries no scope
/// of its own are attributed to it. The serve loop runs invokes one at a time.
static ACTIVE_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

std::thread_local! {
    static THREAD_SCOPE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The invoke an audit event belongs to. Carry it to a spawned thread with
/// [`AuditScope::current`] and [`AuditScope::enter`] so that thread's events
/// are delivered with the invoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditScope(u64);

impl AuditScope {
    /// Start a scope for one invoke on this thread.
    pub fn begin() -> Self {
        use std::sync::atomic::Ordering;
        let id = NEXT_SCOPE.fetch_add(1, Ordering::Relaxed);
        THREAD_SCOPE.with(|s| s.set(id));
        ACTIVE_SCOPE.store(id, Ordering::Relaxed);
        Self(id)
    }

    /// The scope this thread is in, if any.
    pub fn current() -> Option<Self> {
        let id = THREAD_SCOPE.with(std::cell::Cell::get);
        (id != 0).then_some(Self(id))
    }

    /// Run `f` on this thread inside the scope.
    pub fn enter<R>(self, f: impl FnOnce() -> R) -> R {
        let previous = THREAD_SCOPE.with(|s| s.replace(self.0));
        let out = f();
        THREAD_SCOPE.with(|s| s.set(previous));
        out
    }

    /// Close the scope and take its audit events, as `(message, fields)`;
    /// `fields` carries `"target": "audit"`.
    #[allow(clippy::disallowed_types)]
    pub fn finish(self) -> Vec<(String, serde_json::Value)> {
        use std::sync::atomic::Ordering;
        THREAD_SCOPE.with(|s| {
            if s.get() == self.0 {
                s.set(0);
            }
        });
        _ = ACTIVE_SCOPE.compare_exchange(self.0, 0, Ordering::Relaxed, Ordering::Relaxed);
        let mut pending = PENDING_AUDIT.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, rest): (Vec<_>, Vec<_>) = pending.drain(..).partition(|(id, _)| *id == self.0);
        pending.extend(rest);
        mine.into_iter()
            .map(|(_, (msg, fields))| (msg, serde_json::Value::Object(fields)))
            .collect()
    }
}

fn queue_audit(event: AuditEvent) {
    use std::sync::atomic::Ordering;
    let scope = match THREAD_SCOPE.with(std::cell::Cell::get) {
        0 => ACTIVE_SCOPE.load(Ordering::Relaxed),
        id => id,
    };
    if scope == 0 {
        return;
    }
    let mut pending = PENDING_AUDIT.lock().unwrap_or_else(|e| e.into_inner());
    if pending.len() >= MAX_PENDING_AUDIT {
        DROPPED_AUDIT.fetch_add(1, Ordering::Relaxed);
        return;
    }
    pending.push_back((scope, event));
}

/// Audit events dropped because the queue was full.
pub fn dropped_audit() -> u64 {
    DROPPED_AUDIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Queues every `audit`-target event under its [`AuditScope`].
pub(crate) struct AuditForward;

#[derive(Default)]
#[allow(clippy::disallowed_types)]
struct AuditFields {
    message: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

#[allow(clippy::disallowed_types)]
impl tracing::field::Visit for AuditFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.fields
                .insert(field.name().to_string(), serde_json::Value::String(text));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.fields.insert(
            field.name().to_string(),
            serde_json::Value::String(value.to_string()),
        );
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.fields
            .insert(field.name().to_string(), serde_json::Value::Bool(value));
    }
}

#[allow(clippy::disallowed_types)]
impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for AuditForward {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() != "audit" {
            return;
        }
        let mut seen = AuditFields::default();
        event.record(&mut seen);
        seen.fields
            .insert("target".into(), serde_json::Value::String("audit".into()));
        queue_audit((seen.message, seen.fields));
    }
}

/// Install a served plugin's subscriber: warnings to stderr, and every audit
/// event queued for the host (see [`AuditScope`]) so it lands in the daemon's
/// own audit log. No filter value mutes the audit events.
#[allow(clippy::disallowed_methods)]
pub fn init_plugin() -> Result<()> {
    use tracing_subscriber::layer::SubscriberExt as _;
    let opts = plugin_log_init();
    let filter = filter_keeping_audit(std::env::var(opts.env_var).ok(), opts.default_filter);
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_writer(|| ScrubWriter::new(io::stderr())),
        )
        .with(AuditForward);
    _ = tracing::subscriber::set_global_default(subscriber);
    Ok(())
}

/// What a toolkit-served plugin logs: warnings plus the audit trail, to the
/// stderr it inherits from the daemon.
pub fn plugin_log_init() -> LogInit<'static> {
    LogInit {
        env_var: "ORCA_LOG",
        default_filter: "warn",
        tee_path: None,
        tee_max_bytes: None,
        tee_keep: None,
    }
}

/// Install the global tracing subscriber: JSON-line output, EnvFilter,
/// scrubbing writer wrapping `stderr` (+ tee file when set).
///
/// Idempotent across repeated calls — second call is a no-op.
#[allow(clippy::disallowed_methods)]
pub fn init(opts: LogInit<'_>) -> Result<()> {
    let filter = filter_keeping_audit(std::env::var(opts.env_var).ok(), opts.default_filter);

    // Open the tee file ONCE, not per log event. `make_writer` is a
    // `MakeWriter` that tracing invokes on every event; opening the file in
    // there ran a create/open syscall (and leaked the churn the fleet leak
    // watch flagged) for every log line. Open here and share an append-mode
    // handle — O_APPEND keeps concurrent writes atomically positioned, and the
    // Mutex serialises the interleave.
    let tee_max = opts.tee_max_bytes.unwrap_or(DEFAULT_TEE_MAX_BYTES);
    let tee_keep = opts.tee_keep.unwrap_or(DEFAULT_TEE_KEEP);
    let tee_file: Option<Arc<Mutex<RotatingFile>>> = opts.tee_path.and_then(|path| {
        RotatingFile::open(std::path::PathBuf::from(path), tee_max, tee_keep)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)))
    });
    // Decided ONCE, not per event: whether stderr also gets the stream.
    let want_stderr = {
        use std::io::IsTerminal as _;
        stderr_wanted(tee_file.is_some(), io::stderr().is_terminal())
    };
    let make_writer = move || -> ScrubWriter<Box<dyn Write + Send>> {
        let writer: Box<dyn Write + Send> = match (&tee_file, want_stderr) {
            // Supervised with a tee: the tee is the only structured sink, and
            // the supervisor's stderr file stays small enough to be useful.
            (Some(file), false) => Box::new(SharedFile(file.clone())),
            (Some(file), true) => Box::new(Tee(Box::new(io::stderr()), SharedFile(file.clone()))),
            // No tee — stderr is the only sink there is, terminal or not.
            (None, _) => Box::new(io::stderr()),
        };
        ScrubWriter::new(writer)
    };

    let result = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_target(true)
        .with_writer(make_writer)
        .try_init();

    // try_init returns Err if a subscriber is already set — that's the
    // idempotent path, not a real failure.
    _ = result;
    Ok(())
}

/// An append-mode log file that rotates once it passes `max_bytes`.
///
/// Size is tracked in-process and seeded from the file's length at open, so
/// the steady state costs no syscall per line — only the write itself. A
/// `stat` per event is what made the previous open-per-line implementation
/// expensive, and this must not reintroduce it.
struct RotatingFile {
    path: std::path::PathBuf,
    file: std::fs::File,
    written: u64,
    max_bytes: u64,
    keep: u8,
}

impl RotatingFile {
    fn open(path: std::path::PathBuf, max_bytes: u64, keep: u8) -> io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        // Seed from the existing length: a daemon restarting onto an already
        // oversized file must rotate on its first write, not append forever.
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(RotatingFile {
            path,
            file,
            written,
            max_bytes,
            keep,
        })
    }

    /// True once the live file has passed the cap. `max_bytes == 0` disables
    /// rotation entirely, for callers that manage the file themselves.
    fn should_rotate(&self) -> bool {
        self.max_bytes > 0 && self.written >= self.max_bytes
    }
}

impl Write for RotatingFile {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.should_rotate()
            && let Ok(fresh) = rotate(&self.path, self.keep)
        {
            self.file = fresh;
            self.written = 0;
        }
        let n = self.file.write(b)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// A shared append-mode file handle for the tee side. Cloned per
/// `make_writer` call but backed by a single open file — the write lock
/// serialises interleaved log lines from concurrent tasks.
struct SharedFile(Arc<Mutex<RotatingFile>>);

impl Write for SharedFile {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        // A poisoned lock still holds a valid file; recover the guard so a
        // panicking logger elsewhere doesn't silence the tee.
        let mut f = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        let mut f = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.flush()
    }
}

struct Tee<A: Write, B: Write>(A, B);

impl<A: Write, B: Write> Write for Tee<A, B> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        // Best-effort on the tee side: a failed file write doesn't
        // sink the primary stderr write.
        _ = self.1.write_all(b);
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        _ = self.1.flush();
        self.0.flush()
    }
}

/// Tracing subscriber init helper used by binaries that need finer
/// control than [`init`] (e.g. custom layer stacks). Returns the
/// `EnvFilter` so callers can compose their own layer set.
pub fn env_filter(env_var: &str, default_filter: &str) -> Result<tracing_subscriber::EnvFilter> {
    tracing_subscriber::EnvFilter::try_new(default_filter).context("invalid default log filter")?;
    Ok(filter_keeping_audit(
        std::env::var(env_var).ok(),
        default_filter,
    ))
}

/// The operator's filter (or the default) with `audit=info` added last, so no
/// filter value can mute the audit trail.
fn filter_keeping_audit(
    from_env: Option<String>,
    default_filter: &str,
) -> tracing_subscriber::EnvFilter {
    use tracing_subscriber::EnvFilter;
    let filter = from_env
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(default_filter));
    filter.add_directive("audit=info".parse().expect("a static directive"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_filter_value_mutes_an_info_audit_event() {
        let daemon_default = "warn,orca=info,tower_http=warn";
        for from_env in [
            None,
            Some("off"),
            Some("audit=off"),
            Some("error"),
            Some("bad=["),
        ] {
            let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let writer = sink.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_env_filter(super::filter_keeping_audit(
                    from_env.map(String::from),
                    daemon_default,
                ))
                .with_writer(move || Capture(writer.clone()))
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                tracing::callsite::rebuild_interest_cache();
                tracing::info!(target: "audit", "kept");
            });
            let out = String::from_utf8(sink.lock().unwrap().clone()).unwrap();
            assert!(out.contains("kept"), "{from_env:?} muted the audit event");
        }
    }

    #[test]
    fn an_audit_event_on_a_spawned_thread_is_delivered_with_its_invoke() {
        use tracing_subscriber::layer::SubscriberExt as _;
        let subscriber = tracing_subscriber::registry().with(super::AuditForward);
        let dispatch = tracing::Dispatch::new(subscriber);
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::callsite::rebuild_interest_cache();
            let mine = super::AuditScope::begin();
            let other = super::AuditScope::begin();
            let carried = mine;
            let worker_dispatch = dispatch.clone();
            std::thread::spawn(move || {
                tracing::dispatcher::with_default(&worker_dispatch, || {
                    carried.enter(|| tracing::info!(target: "audit", "from the worker"));
                });
            })
            .join()
            .unwrap();
            other.enter(|| tracing::info!(target: "audit", "from another invoke"));
            let delivered = mine.finish();
            assert_eq!(delivered.len(), 1, "{delivered:?}");
            assert_eq!(delivered[0].0, "from the worker");
            assert_eq!(delivered[0].1["target"], "audit");
            let theirs = other.finish();
            assert_eq!(theirs.len(), 1, "{theirs:?}");
        });
    }

    #[test]
    fn a_served_plugins_lifecycle_record_reaches_its_sink() {
        let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(super::filter_keeping_audit(
                None,
                super::plugin_log_init().default_filter,
            ))
            .with_writer(move || Capture(writer.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            utils::lifecycle_audit::record(&utils::lifecycle_audit::LifecycleRecord {
                verb: "container.restart",
                caller: "daemon",
                caller_id: "",
                role: "",
                runtime: "pct",
                container: "101",
                outcome: utils::lifecycle_audit::Outcome::Ok,
            });
        });
        let out = String::from_utf8(sink.lock().unwrap().clone()).unwrap();
        assert!(
            out.contains("container lifecycle") && out.contains("101"),
            "{out}"
        );
    }

    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // ── #563: the daemon must not fill the disk with its own logs ───────

    #[test]
    fn a_supervised_daemon_does_not_also_write_to_stderr() {
        // The duplication itself: supervisor captures stderr to a file AND
        // the tee writes the same JSON. 123 MB + 36 MB of identical content.
        assert!(!super::stderr_wanted(true, false));
    }

    #[test]
    fn someone_watching_in_a_terminal_still_sees_the_log() {
        // Silencing an operator running `orca daemon` in a shell would be a
        // worse bug than the duplication this fixes.
        assert!(super::stderr_wanted(true, true));
    }

    #[test]
    fn with_no_tee_stderr_is_the_only_sink_so_it_always_gets_the_stream() {
        assert!(super::stderr_wanted(false, false));
        assert!(super::stderr_wanted(false, true));
    }

    #[test]
    fn the_plan_shuffles_oldest_first_so_nothing_is_clobbered() {
        let p = std::path::Path::new("/l/daemon.jsonl");
        let plan = super::rotation_plan(p, 3);
        let as_str: Vec<(String, String)> = plan
            .iter()
            .map(|(a, b)| (a.display().to_string(), b.display().to_string()))
            .collect();
        // Applied in THIS order: .2->.3 before .1->.2 before live->.1.
        // Reversed, each rename would overwrite the generation not yet moved.
        assert_eq!(
            as_str,
            vec![
                ("/l/daemon.jsonl.2".into(), "/l/daemon.jsonl.3".into()),
                ("/l/daemon.jsonl.1".into(), "/l/daemon.jsonl.2".into()),
                ("/l/daemon.jsonl".into(), "/l/daemon.jsonl.1".into()),
            ]
        );
    }

    #[test]
    fn keep_zero_rotates_nothing() {
        let p = std::path::Path::new("/l/d.jsonl");
        assert!(super::rotation_plan(p, 0).is_empty());
        assert_eq!(super::oldest_generation(p, 0), None);
    }

    #[test]
    fn the_oldest_generation_is_the_one_dropped() {
        let p = std::path::Path::new("/l/d.jsonl");
        assert_eq!(
            super::oldest_generation(p, 5)
                .unwrap()
                .display()
                .to_string(),
            "/l/d.jsonl.5"
        );
    }

    #[test]
    fn nothing_is_lost_across_a_rotation_boundary() {
        // The contract is NOT "no line is ever lost" — `keep` exists precisely
        // to discard old data (see the next test). What must hold is that a
        // rotation itself loses nothing: everything written stays readable
        // across the boundary while it is still within the retained window.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.jsonl");
        // Cap sized so 20 lines span ~2 rotations, well inside keep=5.
        let mut f = super::RotatingFile::open(path.clone(), 400, 5).unwrap();
        for i in 0..20 {
            writeln!(f, "line {i:03} padded out to make this line long enough").unwrap();
        }
        f.flush().unwrap();
        assert!(
            path.exists(),
            "a live file must always exist after rotation"
        );
        let rotated: Vec<_> = (1..=5)
            .map(|n| dir.path().join(format!("daemon.jsonl.{n}")))
            .filter(|p| p.exists())
            .collect();
        assert!(!rotated.is_empty(), "nothing rotated; the cap did not fire");

        let mut all = std::fs::read_to_string(&path).unwrap();
        for r in &rotated {
            all.push_str(&std::fs::read_to_string(r).unwrap());
        }
        for i in 0..20 {
            assert!(all.contains(&format!("line {i:03}")), "lost line {i}");
        }
    }

    #[test]
    fn keep_discards_the_oldest_data_on_purpose() {
        // The complement of the test above, and the reason the cap works at
        // all: once `keep` generations are full, the oldest lines GO. A
        // rotation scheme that kept everything would not bound anything.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.jsonl");
        let mut f = super::RotatingFile::open(path.clone(), 50, 2).unwrap();
        writeln!(f, "FIRST-LINE-MARKER padded out so it fills a generation").unwrap();
        for i in 0..40 {
            writeln!(f, "subsequent line {i} also padded out to force rotation").unwrap();
        }
        f.flush().unwrap();
        let mut all = std::fs::read_to_string(&path).unwrap();
        for n in 1..=2 {
            let g = dir.path().join(format!("d.jsonl.{n}"));
            if g.exists() {
                all.push_str(&std::fs::read_to_string(g).unwrap());
            }
        }
        assert!(
            !all.contains("FIRST-LINE-MARKER"),
            "the oldest line must age out, or the cap bounds nothing"
        );
    }

    #[test]
    fn generations_are_capped_at_keep() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.jsonl");
        let mut f = super::RotatingFile::open(path.clone(), 32, 2).unwrap();
        for i in 0..60 {
            writeln!(f, "a fairly long line number {i} to force many rotations").unwrap();
        }
        f.flush().unwrap();
        // .3 must never exist with keep=2 — otherwise "keep" is advisory and
        // the disk still fills, just more slowly.
        assert!(!dir.path().join("d.jsonl.3").exists());
        assert!(!dir.path().join("d.jsonl.4").exists());
    }

    #[test]
    fn an_already_oversized_file_rotates_on_the_first_write() {
        // A daemon restarting onto the 36 MB file we actually have must not
        // append to it forever; size is seeded from the file at open.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.jsonl");
        std::fs::write(&path, "x".repeat(5000)).unwrap();
        let mut f = super::RotatingFile::open(path.clone(), 1000, 2).unwrap();
        assert!(f.should_rotate(), "seeded size must trip the cap");
        writeln!(f, "fresh").unwrap();
        f.flush().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "fresh");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("d.jsonl.1"))
                .unwrap()
                .len(),
            5000,
            "the old content must survive as generation 1"
        );
    }

    #[test]
    fn a_zero_cap_disables_rotation() {
        // Escape hatch for a caller managing the file itself (logrotate, etc).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.jsonl");
        let mut f = super::RotatingFile::open(path.clone(), 0, 3).unwrap();
        for _ in 0..200 {
            writeln!(f, "never rotated").unwrap();
        }
        f.flush().unwrap();
        assert!(!dir.path().join("d.jsonl.1").exists());
    }

    use super::*;

    #[test]
    fn redacted_debug_hides_value() {
        let r = Redacted::new(String::from("topsecret"));
        assert_eq!(format!("{r:?}"), "Redacted(***)");
        assert_eq!(format!("{r}"), "***");
        assert_eq!(r.expose(), "topsecret");
    }

    #[test]
    fn zeroize_string_clears_buffer() {
        let mut s = String::from("secret");
        s.zeroize();
        assert!(s.is_empty());
    }

    #[test]
    fn scrub_pve_api_token_full_credential() {
        let line = r#"calling PVEAPIToken=user@pve!auto=deadbeef-1111-2222-3333-444444444444"#;
        let out = scrub(line);
        assert!(out.contains("PVEAPIToken=***"));
        assert!(!out.contains("deadbeef"));
        assert!(!out.contains("auto"));
    }

    #[test]
    fn scrub_bearer_authorization_header() {
        let jwt_lookalike = ["aaa", "bbb", "ccc"].join(".");
        let line = format!("header: Authorization: Bearer {jwt_lookalike}");
        let out = scrub(&line);
        assert!(out.contains("Authorization:"));
        assert!(out.contains("***"));
        assert!(!out.contains(&jwt_lookalike));
    }

    #[test]
    fn scrub_x_api_key_header() {
        let line = r#"sending X-Api-Key: abc-123-xyz to upstream"#;
        let out = scrub(line);
        assert!(out.contains("X-Api-Key:"));
        assert!(out.contains("***"));
        assert!(!out.contains("abc-123-xyz"));
    }

    #[test]
    fn scrub_json_token_field() {
        let line = r#"{"event":"login","token":"abc.def.ghi","ok":true}"#;
        let out = scrub(line);
        assert!(out.contains(r#""token":"***""#));
        assert!(!out.contains("abc.def.ghi"));
        assert!(out.contains(r#""event":"login""#));
        assert!(out.contains(r#""ok":true"#));
    }

    #[test]
    fn scrub_json_password_secret_api_key_fields() {
        let pw = "hunter2";
        let sec = ["s", "k", "_live_xyz"].concat();
        let ak = "AIzaSy";
        let line = format!(r#"{{"password":"{pw}","secret":"{sec}","api_key":"{ak}"}}"#);
        let out = scrub(&line);
        assert!(!out.contains(pw));
        assert!(!out.contains(&sec));
        assert!(!out.contains(ak));
        // 3 distinct field replacements
        assert_eq!(out.matches("\"***\"").count(), 3);
    }

    #[test]
    fn scrub_clean_line_returns_borrowed() {
        let line = r#"{"event":"tick","count":42}"#;
        let out = scrub(line);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn scrub_writer_passes_through_clean_lines() {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            writeln!(w, r#"{{"event":"ok","count":1}}"#).unwrap();
            w.flush().unwrap();
        }
        let out = String::from_utf8(sink).unwrap();
        assert!(out.contains(r#""count":1"#));
    }

    #[test]
    fn scrub_writer_redacts_secret_in_full_line() {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            writeln!(w, r#"{{"event":"login","password":"hunter2","ok":true}}"#).unwrap();
            w.flush().unwrap();
        }
        let out = String::from_utf8(sink).unwrap();
        assert!(!out.contains("hunter2"));
        assert!(out.contains(r#""password":"***""#));
    }

    #[test]
    fn should_warn_throttled_suppresses_within_interval_and_allows_after() {
        let key = "test:throttle:within";
        // First call for a key always fires.
        assert!(should_warn_throttled(key, Duration::from_secs(300)));
        // Immediate repeat within the interval is suppressed.
        assert!(!should_warn_throttled(key, Duration::from_secs(300)));
        // A zero interval always re-allows (the elapsed time is never < 0).
        assert!(should_warn_throttled(key, Duration::from_secs(0)));
    }

    #[test]
    fn should_warn_throttled_is_self_bounding_under_varying_keys() {
        // Regression for the fleet RSS leak: a caller that keys by a VARYING
        // string (e.g. one embedding a changing error message) must NOT grow the
        // throttle map without bound. Each of these unique keys is inserted with
        // a zero interval, so it is already expired by the next call and the
        // self-pruning sweep drops it. After N inserts the live key count stays
        // tiny instead of retaining all N forever.
        for i in 0..2000 {
            let _ = should_warn_throttled(&format!("leak:regression:{i}"), Duration::from_secs(0));
        }
        // One more call sweeps the last expired zero-interval entry.
        let _ = should_warn_throttled("leak:regression:final", Duration::from_secs(300));
        let live = throttle_key_count();
        assert!(
            live < 50,
            "throttle map must stay bounded under varying keys; got {live} live keys"
        );
    }

    #[test]
    fn should_warn_once_fires_only_first_time() {
        let key = "test:once:first";
        assert!(should_warn_once(key));
        assert!(!should_warn_once(key));
        assert!(!should_warn_once(key));
        // A distinct key is independent.
        assert!(should_warn_once("test:once:second"));
    }

    #[test]
    fn scrub_writer_buffers_partial_line_until_newline() {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            w.write_all(br#"{"event":"x","token":"abc"#).unwrap();
            // No newline yet — buffer holds the partial line; nothing
            // hits the inner writer until we close the line. Drop+inspect
            // happens after the block to satisfy the borrow checker.
            w.write_all(b"\"}\n").unwrap();
        }
        let out = String::from_utf8(sink).unwrap();
        assert!(out.contains(r#""token":"***""#));
        assert!(!out.contains(r#""token":"abc""#));
    }
}
