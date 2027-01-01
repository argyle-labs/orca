use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use plugin_toolkit::prelude::ToolCtx;

pub const REINSTALL_LIMIT: usize = 3;
pub const REINSTALL_WINDOW: Duration = Duration::from_hours(1);
pub const REINSTALL_LOOP_CODE: &str = "plugin.reinstall_loop";
pub const TRUST_FAILED_CODE: &str = "plugin.trust_failed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOrigin {
    Local,
    Caller(String),
    Peer(String),
    Scheduler(&'static str),
}

impl InstallOrigin {
    #[must_use]
    pub fn of(ctx: &ToolCtx) -> Self {
        if let Ok(origin) = ctx.service::<Self>() {
            return origin;
        }
        if let Ok(peer) = ctx.service::<contract::mesh_relay::RelayingPeer>() {
            return Self::Peer(peer.0);
        }
        ctx.caller()
            .map_or(Self::Local, |caller| Self::Caller(caller.username))
    }
}

impl std::fmt::Display for InstallOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Caller(user) => write!(f, "caller {user}"),
            Self::Peer(id) => write!(f, "mesh peer {id}"),
            Self::Scheduler(job) => write!(f, "scheduler job {job}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReinstallLoop {
    pub software: String,
    pub count: usize,
    pub window: Duration,
    pub origin: InstallOrigin,
}

impl ReinstallLoop {
    #[must_use]
    pub fn dedup_key(&self) -> String {
        format!("{REINSTALL_LOOP_CODE}:{}", self.software)
    }

    #[must_use]
    pub fn detail(&self) -> String {
        format!(
            "plugin {} reinstalled {} times in {} min; source: {}",
            self.software,
            self.count,
            self.window.as_secs() / 60,
            self.origin
        )
    }

    #[must_use]
    pub fn steps(&self) -> contract::ManualSteps {
        contract::ManualSteps::new(self.detail())
            .step(
                "Stop the driver",
                format!(
                    "Find what keeps installing {} ({}) and stop it.",
                    self.software, self.origin
                ),
            )
            .step(
                "Confirm the installed release",
                format!(
                    "plugin.detail reports the version of {} on this system.",
                    self.software
                ),
            )
            .command(format!("orca plugin detail {}", self.software))
            .unblocks(format!("installs of {} on this system", self.software))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    software: String,
    sha256: String,
    at: Instant,
}

#[derive(Debug, Default)]
pub struct ReinstallLedger(HashMap<(String, String), VecDeque<Instant>>);

impl ReinstallLedger {
    fn recent(&mut self, software: &str, sha256: &str, now: Instant) -> &mut VecDeque<Instant> {
        let installs = self
            .0
            .entry((software.to_owned(), sha256.to_owned()))
            .or_default();
        while installs
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= REINSTALL_WINDOW)
        {
            installs.pop_front();
        }
        installs
    }

    pub fn reserve(
        &mut self,
        software: &str,
        sha256: &str,
        origin: &InstallOrigin,
        now: Instant,
    ) -> Result<Reservation, ReinstallLoop> {
        let installs = self.recent(software, sha256, now);
        let count = installs.len();
        if count >= REINSTALL_LIMIT {
            let tripped = ReinstallLoop {
                software: software.to_owned(),
                count,
                window: REINSTALL_WINDOW,
                origin: origin.clone(),
            };
            if !matches!(origin, InstallOrigin::Caller(_) | InstallOrigin::Local) {
                return Err(tripped);
            }
            tracing::warn!(plugin = %software, %origin, detail = %tripped.detail(), "explicit install exceeds the reinstall limit; allowing");
        }
        installs.push_back(now);
        Ok(Reservation {
            software: software.to_owned(),
            sha256: sha256.to_owned(),
            at: now,
        })
    }

    pub fn release(&mut self, reservation: &Reservation) {
        if let Some(installs) = self
            .0
            .get_mut(&(reservation.software.clone(), reservation.sha256.clone()))
            && let Some(pos) = installs.iter().rposition(|at| *at == reservation.at)
        {
            installs.remove(pos);
        }
    }
}

pub fn reinstall_ledger() -> MutexGuard<'static, ReinstallLedger> {
    static LEDGER: std::sync::OnceLock<Mutex<ReinstallLedger>> = std::sync::OnceLock::new();
    LEDGER
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
pub struct TrustLedger(HashMap<String, String>);

impl TrustLedger {
    #[must_use]
    pub fn already_failed(&self, software: &str, sha256: &str) -> bool {
        self.0.get(software).is_some_and(|failed| failed == sha256)
    }

    pub fn note_failure(&mut self, software: &str, sha256: &str) -> bool {
        self.0
            .insert(software.to_owned(), sha256.to_owned())
            .as_deref()
            != Some(sha256)
    }

    pub fn note_success(&mut self, software: &str) {
        self.0.remove(software);
    }
}

pub fn trust_ledger() -> MutexGuard<'static, TrustLedger> {
    static LEDGER: std::sync::OnceLock<Mutex<TrustLedger>> = std::sync::OnceLock::new();
    LEDGER
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[must_use]
pub fn trust_failure_steps(software: &str) -> contract::ManualSteps {
    contract::ManualSteps::new(format!(
        "{software} is installed but the privileged helper refused to trust its signature"
    ))
    .step(
        "Check the privileged helper",
        "plugin-trust-signed must be installed and runnable by orca.",
    )
    .step(
        "Reinstall a newer release",
        format!("Trust is requested again once a different {software} artifact is installed."),
    )
    .command(format!("orca plugin update {software}"))
    .unblocks(format!("privileged operations of {software}"))
}

#[must_use]
pub fn is_release_version(version: &str) -> bool {
    let core = version
        .trim()
        .trim_start_matches('v')
        .split_once('-')
        .map_or_else(|| version.trim().trim_start_matches('v'), |(core, _)| core);
    let parts: Vec<&str> = core.split('.').collect();
    let bare_zero = version.trim().trim_start_matches('v') == "0.0.0";
    !bare_zero
        && parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[must_use]
pub fn artifact_unchanged(
    binary: &Path,
    signature: &Path,
    candidate: &[u8],
    candidate_sig: Option<&str>,
) -> bool {
    let Ok(Some(installed)) = read_optional(binary) else {
        return false;
    };
    let Ok(installed_sig) = read_optional(signature) else {
        return false;
    };
    utils::hash::sha256_hex(&installed) == utils::hash::sha256_hex(candidate)
        && installed_sig.as_deref() == candidate_sig.map(str::as_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unparseable_and_bare_zero_versions_are_not_releases() {
        assert!(!is_release_version("0"));
        assert!(!is_release_version("0.0.0"));
        assert!(!is_release_version("v0.0.0"));
        assert!(is_release_version("0.0.0-dev"));
        assert!(!is_release_version(""));
        assert!(!is_release_version("0.1"));
        assert!(!is_release_version("dev"));
        assert!(is_release_version("0.1.0"));
        assert!(is_release_version("v1.2.3-rc.4"));
    }

    #[test]
    fn identical_artifact_and_signature_is_unchanged() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin = tmp.path().join("p");
        let sig = tmp.path().join("p.minisig");
        std::fs::write(&bin, b"plugin").expect("bin");
        std::fs::write(&sig, b"sig").expect("sig");
        assert!(artifact_unchanged(&bin, &sig, b"plugin", Some("sig")));
        assert!(!artifact_unchanged(&bin, &sig, b"plugin2", Some("sig")));
        assert!(!artifact_unchanged(&bin, &sig, b"plugin", Some("other")));
        assert!(!artifact_unchanged(&bin, &sig, b"plugin", None));
    }

    #[test]
    fn unsigned_identical_artifact_is_unchanged_and_missing_binary_is_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin = tmp.path().join("p");
        let sig = tmp.path().join("p.minisig");
        assert!(!artifact_unchanged(&bin, &sig, b"plugin", None));
        std::fs::write(&bin, b"plugin").expect("bin");
        assert!(artifact_unchanged(&bin, &sig, b"plugin", None));
    }

    #[test]
    fn rate_guard_trips_after_the_limit_and_names_its_origin() {
        let mut ledger = ReinstallLedger::default();
        let origin = InstallOrigin::Peer("0190-peer".to_owned());
        let start = Instant::now();
        for _ in 0..REINSTALL_LIMIT {
            assert!(ledger.reserve("x", "aa", &origin, start).is_ok());
        }
        let tripped = ledger
            .reserve("x", "aa", &origin, start)
            .expect_err("tripped");
        assert_eq!(tripped.count, REINSTALL_LIMIT);
        assert_eq!(tripped.dedup_key(), "plugin.reinstall_loop:x");
        assert_eq!(
            tripped.detail(),
            "plugin x reinstalled 3 times in 60 min; source: mesh peer 0190-peer"
        );
        assert!(ledger.reserve("y", "aa", &origin, start).is_ok());
        assert!(
            ledger
                .reserve("x", "aa", &origin, start + REINSTALL_WINDOW)
                .is_ok()
        );
    }

    #[test]
    fn released_reservation_does_not_count() {
        let mut ledger = ReinstallLedger::default();
        let origin = InstallOrigin::Scheduler("job");
        let start = Instant::now();
        for _ in 0..=REINSTALL_LIMIT {
            let held = ledger.reserve("x", "aa", &origin, start).expect("admitted");
            ledger.release(&held);
        }
        assert!(ledger.reserve("x", "aa", &origin, start).is_ok());
    }

    #[test]
    fn distinct_artifacts_do_not_trip() {
        let mut ledger = ReinstallLedger::default();
        let origin = InstallOrigin::Peer("p".to_owned());
        let start = Instant::now();
        for sha in ["rc1", "rc2", "rc3", "rc4", "rc5"] {
            assert!(ledger.reserve("x", sha, &origin, start).is_ok());
        }
    }

    #[test]
    fn explicit_origins_are_exempt_but_still_counted() {
        let mut ledger = ReinstallLedger::default();
        let start = Instant::now();
        let caller = InstallOrigin::Caller("admin".to_owned());
        for _ in 0..=REINSTALL_LIMIT {
            assert!(ledger.reserve("x", "aa", &caller, start).is_ok());
            assert!(
                ledger
                    .reserve("y", "aa", &InstallOrigin::Local, start)
                    .is_ok()
            );
        }
        assert!(
            ledger
                .reserve("x", "aa", &InstallOrigin::Peer("p".to_owned()), start)
                .is_err()
        );
    }

    #[test]
    fn origin_prefers_scheduler_then_peer_then_caller() {
        let cfg = std::sync::Arc::new(contract::config::Config::under(Path::new("/tmp")));
        let mut ctx = ToolCtx::new(cfg);
        assert_eq!(InstallOrigin::of(&ctx), InstallOrigin::Local);
        ctx.register_service(contract::mesh_relay::RelayingPeer("p1".to_owned()));
        assert_eq!(
            InstallOrigin::of(&ctx),
            InstallOrigin::Peer("p1".to_owned())
        );
        ctx.register_service(InstallOrigin::Scheduler("job"));
        assert_eq!(InstallOrigin::of(&ctx).to_string(), "scheduler job job");
    }

    #[test]
    fn trust_failure_is_noted_once_per_artifact() {
        let mut ledger = TrustLedger::default();
        assert!(!ledger.already_failed("x", "aa"));
        assert!(ledger.note_failure("x", "aa"));
        assert!(!ledger.note_failure("x", "aa"));
        assert!(ledger.already_failed("x", "aa"));
        assert!(!ledger.already_failed("x", "bb"));
        ledger.note_success("x");
        assert!(!ledger.already_failed("x", "aa"));
    }
}
