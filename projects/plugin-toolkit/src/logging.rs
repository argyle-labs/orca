use anyhow::{Context, Result};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub struct Redacted<T: Zeroize>(T);

impl<T: Zeroize> Redacted<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub const fn expose(&self) -> &T {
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

pub trait Zeroize {
    fn zeroize(&mut self);
}

impl Zeroize for String {
    fn zeroize(&mut self) {
        let mut bytes = std::mem::take(self).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

#[must_use]
pub fn scrub(line: &str) -> Cow<'_, str> {
    scrub::scrub_line(line)
}

pub(crate) struct ScrubWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> ScrubWriter<W> {
    pub(crate) fn new(inner: W) -> Self {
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
        self.flush().ok();
    }
}

#[derive(Clone, Copy)]
struct ThrottleEntry {
    last: Instant,
    interval: Duration,
}

static THROTTLE_STATE: LazyLock<Mutex<HashMap<String, ThrottleEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ONCE_STATE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn should_warn_throttled(key: &str, interval: Duration) -> bool {
    let now = Instant::now();
    let mut map = THROTTLE_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, e| now.duration_since(e.last) < e.interval);
    match map.get(key) {
        Some(e) if now.duration_since(e.last) < interval => false,
        _ => {
            map.insert(
                key.to_owned(),
                ThrottleEntry {
                    last: now,
                    interval,
                },
            );
            true
        }
    }
}

pub fn throttle_key_count() -> usize {
    THROTTLE_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len()
}

pub fn should_warn_once(key: &str) -> bool {
    let mut set = ONCE_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.insert(key.to_owned())
}

#[derive(Debug)]
pub struct LogInit<'a> {
    pub filter: Option<&'a str>,
    pub default_filter: &'a str,
    pub tee_path: Option<&'a str>,
    pub tee_max_bytes: Option<u64>,
    pub tee_keep: Option<u8>,
}

pub const DEFAULT_TEE_MAX_BYTES: u64 = 32 * 1024 * 1024;

pub const DEFAULT_TEE_KEEP: u8 = 5;

#[must_use]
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
    for n in (1..keep).rev() {
        plan.push((nth(n), nth(n + 1)));
    }
    plan.push((path.to_path_buf(), nth(1)));
    plan
}

#[must_use]
pub fn oldest_generation(path: &std::path::Path, keep: u8) -> Option<std::path::PathBuf> {
    if keep == 0 {
        return None;
    }
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{keep}"));
    Some(std::path::PathBuf::from(s))
}

fn rotate(path: &std::path::Path, keep: u8) -> io::Result<std::fs::File> {
    if let Some(oldest) = oldest_generation(path, keep) {
        std::fs::remove_file(&oldest).ok();
    }
    for (from, to) in rotation_plan(path, keep) {
        std::fs::rename(&from, &to).ok();
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

#[must_use]
pub const fn stderr_wanted(tee_active: bool, stderr: StderrKind) -> bool {
    !tee_active || matches!(stderr, StderrKind::Terminal)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StderrKind {
    Terminal,
    Redirected,
}

impl StderrKind {
    fn of_process() -> Self {
        use std::io::IsTerminal as _;
        if io::stderr().is_terminal() {
            Self::Terminal
        } else {
            Self::Redirected
        }
    }
}

pub fn check_filter(directives: &str) -> Result<()> {
    tracing_subscriber::EnvFilter::try_new(directives)
        .map(drop)
        .with_context(|| format!("invalid log filter {directives:?}"))
}

pub fn init(opts: &LogInit<'_>) -> Result<()> {
    use tracing_subscriber::EnvFilter;

    let filter = match opts.filter {
        Some(directives) => EnvFilter::try_new(directives)
            .with_context(|| format!("invalid log filter {directives:?}"))?,
        None => EnvFilter::new(opts.default_filter),
    };

    let tee_max = opts.tee_max_bytes.unwrap_or(DEFAULT_TEE_MAX_BYTES);
    let tee_keep = opts.tee_keep.unwrap_or(DEFAULT_TEE_KEEP);
    let tee_file: Option<Arc<Mutex<RotatingFile>>> = opts.tee_path.and_then(|path| {
        RotatingFile::open(std::path::PathBuf::from(path), tee_max, tee_keep)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)))
    });
    let want_stderr = stderr_wanted(tee_file.is_some(), StderrKind::of_process());
    let make_writer = move || -> ScrubWriter<Box<dyn Write + Send>> {
        let writer: Box<dyn Write + Send> = match (&tee_file, want_stderr) {
            (Some(file), false) => Box::new(SharedFile(Arc::clone(file))),
            (Some(file), true) => {
                Box::new(Tee(Box::new(io::stderr()), SharedFile(Arc::clone(file))))
            }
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

    result.ok();
    Ok(())
}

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
        let written = file.metadata().map_or(0, |m| m.len());
        Ok(Self {
            path,
            file,
            written,
            max_bytes,
            keep,
        })
    }

    const fn should_rotate(&self) -> bool {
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
        self.written = self
            .written
            .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct SharedFile(Arc<Mutex<RotatingFile>>);

impl Write for SharedFile {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let mut f = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        let mut f = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f.flush()
    }
}

struct Tee<A: Write, B: Write>(A, B);

impl<A: Write, B: Write> Write for Tee<A, B> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.write_all(b).ok();
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush().ok();
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_supervised_daemon_does_not_also_write_to_stderr() {
        assert!(!stderr_wanted(true, StderrKind::Redirected));
    }

    #[test]
    fn someone_watching_in_a_terminal_still_sees_the_log() {
        assert!(stderr_wanted(true, StderrKind::Terminal));
    }

    #[test]
    fn with_no_tee_stderr_is_the_only_sink_so_it_always_gets_the_stream() {
        assert!(stderr_wanted(false, StderrKind::Redirected));
        assert!(stderr_wanted(false, StderrKind::Terminal));
    }

    #[test]
    fn the_plan_shuffles_oldest_first_so_nothing_is_clobbered() {
        let p = std::path::Path::new("/l/daemon.jsonl");
        let plan = rotation_plan(p, 3);
        let as_str: Vec<(String, String)> = plan
            .iter()
            .map(|(a, b)| (a.display().to_string(), b.display().to_string()))
            .collect();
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
        assert!(rotation_plan(p, 0).is_empty());
        assert_eq!(oldest_generation(p, 0), None);
    }

    #[test]
    fn the_oldest_generation_is_the_one_dropped() {
        let p = std::path::Path::new("/l/d.jsonl");
        assert_eq!(
            oldest_generation(p, 5).unwrap().display().to_string(),
            "/l/d.jsonl.5"
        );
    }

    #[test]
    fn nothing_is_lost_across_a_rotation_boundary() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("daemon.jsonl");
        let mut f = RotatingFile::open(path.clone(), 400, 5)?;
        for i in 0..20 {
            writeln!(f, "line {i:03} padded out to make this line long enough")?;
        }
        f.flush()?;
        assert!(
            path.exists(),
            "a live file must always exist after rotation"
        );
        let rotated: Vec<_> = (1..=5)
            .map(|n| dir.path().join(format!("daemon.jsonl.{n}")))
            .filter(|p| p.exists())
            .collect();
        assert!(!rotated.is_empty(), "nothing rotated; the cap did not fire");

        let mut all = std::fs::read_to_string(&path)?;
        for r in &rotated {
            all.push_str(&std::fs::read_to_string(r)?);
        }
        for i in 0..20 {
            assert!(all.contains(&format!("line {i:03}")), "lost line {i}");
        }
        Ok(())
    }

    #[test]
    fn keep_discards_the_oldest_data_on_purpose() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("d.jsonl");
        let mut f = RotatingFile::open(path.clone(), 50, 2)?;
        writeln!(f, "FIRST-LINE-MARKER padded out so it fills a generation")?;
        for i in 0..40 {
            writeln!(f, "subsequent line {i} also padded out to force rotation")?;
        }
        f.flush()?;
        let mut all = std::fs::read_to_string(&path)?;
        for n in 1..=2 {
            let g = dir.path().join(format!("d.jsonl.{n}"));
            if g.exists() {
                all.push_str(&std::fs::read_to_string(g)?);
            }
        }
        assert!(
            !all.contains("FIRST-LINE-MARKER"),
            "the oldest line must age out, or the cap bounds nothing"
        );
        Ok(())
    }

    #[test]
    fn generations_are_capped_at_keep() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("d.jsonl");
        let mut f = RotatingFile::open(path, 32, 2)?;
        for i in 0..60 {
            writeln!(f, "a fairly long line number {i} to force many rotations")?;
        }
        f.flush()?;
        assert!(!dir.path().join("d.jsonl.3").exists());
        assert!(!dir.path().join("d.jsonl.4").exists());
        Ok(())
    }

    #[test]
    fn an_already_oversized_file_rotates_on_the_first_write() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("d.jsonl");
        std::fs::write(&path, "x".repeat(5000))?;
        let mut f = RotatingFile::open(path.clone(), 1000, 2)?;
        assert!(f.should_rotate(), "seeded size must trip the cap");
        writeln!(f, "fresh")?;
        f.flush()?;
        assert_eq!(std::fs::read_to_string(&path)?.trim(), "fresh");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("d.jsonl.1"))?.len(),
            5000,
            "the old content must survive as generation 1"
        );
        Ok(())
    }

    #[test]
    fn a_zero_cap_disables_rotation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("d.jsonl");
        let mut f = RotatingFile::open(path, 0, 3)?;
        for _ in 0..200 {
            writeln!(f, "never rotated")?;
        }
        f.flush()?;
        assert!(!dir.path().join("d.jsonl.1").exists());
        Ok(())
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
        let line = r"calling PVEAPIToken=user@pve!auto=deadbeef-1111-2222-3333-444444444444";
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
        let line = r"sending X-Api-Key: abc-123-xyz to upstream";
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
        assert_eq!(out.matches("\"***\"").count(), 3);
    }

    #[test]
    fn scrub_clean_line_returns_borrowed() {
        let line = r#"{"event":"tick","count":42}"#;
        let out = scrub(line);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn scrub_writer_passes_through_clean_lines() -> Result<()> {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            writeln!(w, r#"{{"event":"ok","count":1}}"#)?;
            w.flush()?;
        }
        let out = String::from_utf8(sink)?;
        assert!(out.contains(r#""count":1"#));
        Ok(())
    }

    #[test]
    fn scrub_writer_redacts_secret_in_full_line() -> Result<()> {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            writeln!(w, r#"{{"event":"login","password":"hunter2","ok":true}}"#)?;
            w.flush()?;
        }
        let out = String::from_utf8(sink)?;
        assert!(!out.contains("hunter2"));
        assert!(out.contains(r#""password":"***""#));
        Ok(())
    }

    #[test]
    fn should_warn_throttled_suppresses_within_interval_and_allows_after() {
        let key = "test:throttle:within";
        assert!(should_warn_throttled(key, Duration::from_mins(5)));
        assert!(!should_warn_throttled(key, Duration::from_mins(5)));
        assert!(should_warn_throttled(key, Duration::from_secs(0)));
    }

    #[test]
    fn should_warn_throttled_is_self_bounding_under_varying_keys() {
        for i in 0..2000 {
            let _ = should_warn_throttled(&format!("leak:regression:{i}"), Duration::from_secs(0));
        }
        let _ = should_warn_throttled("leak:regression:final", Duration::from_mins(5));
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
        assert!(should_warn_once("test:once:second"));
    }

    #[test]
    fn scrub_writer_buffers_partial_line_until_newline() -> Result<()> {
        let mut sink = Vec::new();
        {
            let mut w = ScrubWriter::new(&mut sink);
            w.write_all(br#"{"event":"x","token":"abc"#)?;
            w.write_all(b"\"}\n")?;
        }
        let out = String::from_utf8(sink)?;
        assert!(out.contains(r#""token":"***""#));
        assert!(!out.contains(r#""token":"abc""#));
        Ok(())
    }
}
