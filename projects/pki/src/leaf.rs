use anyhow::{Context, Result};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU32, Ordering};
use utils::time::Timestamp;
use x509_cert::Certificate;
use x509_cert::der::Decode;

pub const DEFAULT_HOURS: u32 = 12;
pub const MIN_HOURS: u32 = 1;
pub const MAX_HOURS: u32 = 48;
pub const MAX_OFFLINE_DAYS_DEFAULT: u16 = 90;
pub const MAX_OFFLINE_DAYS_MIN: u16 = 1;
pub const MAX_OFFLINE_DAYS_MAX: u16 = 365;
pub const LEGACY_LIFETIME_SECS: i64 = crate::PEER_VALIDITY_DAYS * 86_400;
const HOUR_SECS: i64 = 3_600;
const JITTER_PERCENT: i64 = 10;
const BACKDATE_SLACK_SECS: i64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeafLifetime(u32);

impl LeafLifetime {
    pub fn from_hours(hours: u32) -> Result<Self> {
        anyhow::ensure!(
            (MIN_HOURS..=MAX_HOURS).contains(&hours),
            "the mesh leaf lifetime must be {MIN_HOURS} to {MAX_HOURS} hours, got {hours}"
        );
        Ok(Self(hours))
    }

    #[must_use]
    pub const fn hours(self) -> u32 {
        self.0
    }

    #[must_use]
    pub fn secs(self) -> i64 {
        i64::from(self.0) * HOUR_SECS
    }
}

impl Default for LeafLifetime {
    fn default() -> Self {
        Self(DEFAULT_HOURS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxOffline(u16);

impl MaxOffline {
    pub fn from_days(days: u16) -> Result<Self> {
        anyhow::ensure!(
            (MAX_OFFLINE_DAYS_MIN..=MAX_OFFLINE_DAYS_MAX).contains(&days),
            "the max-offline window must be {MAX_OFFLINE_DAYS_MIN} to {MAX_OFFLINE_DAYS_MAX} days, got {days}"
        );
        Ok(Self(days))
    }

    #[must_use]
    pub const fn days(self) -> u16 {
        self.0
    }

    #[must_use]
    pub fn secs(self) -> i64 {
        i64::from(self.0) * 86_400
    }
}

impl Default for MaxOffline {
    fn default() -> Self {
        Self(MAX_OFFLINE_DAYS_DEFAULT)
    }
}

static CURRENT_HOURS: AtomicU32 = AtomicU32::new(DEFAULT_HOURS);

pub fn set_current(lifetime: LeafLifetime) {
    CURRENT_HOURS.store(lifetime.0, Ordering::Relaxed);
}

#[must_use]
pub fn current() -> LeafLifetime {
    LeafLifetime(CURRENT_HOURS.load(Ordering::Relaxed))
}

pub fn ensure_not_self_renewal(signer_id: &str, requester_id: &str) -> Result<()> {
    anyhow::ensure!(
        signer_id != requester_id,
        "renewal refused: {requester_id} cannot sign its own certificate"
    );
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafWindow {
    pub serial: String,
    pub not_before: i64,
    pub not_after: i64,
}

impl LeafWindow {
    pub fn of_pem(cert_pem: &str) -> Result<Self> {
        let der = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
            .next()
            .context("no certificate in PEM")?
            .context("parse cert DER")?;
        Self::of_der(der.as_ref())
    }

    pub fn of_der(der: &[u8]) -> Result<Self> {
        let cert = Certificate::from_der(der).context("parse cert")?;
        let tbs = cert.tbs_certificate();
        let secs = |t: x509_cert::time::Time| {
            i64::try_from(t.to_unix_duration().as_secs()).context("certificate time out of range")
        };
        Ok(Self {
            serial: serial_hex(tbs.serial_number().as_bytes()),
            not_before: secs(tbs.validity().not_before)?,
            not_after: secs(tbs.validity().not_after)?,
        })
    }

    #[must_use]
    pub const fn lifetime_secs(&self) -> i64 {
        self.not_after - self.not_before
    }

    #[must_use]
    pub fn is_legacy(&self) -> bool {
        self.lifetime_secs() > i64::from(MAX_HOURS) * HOUR_SECS + BACKDATE_SLACK_SECS
    }

    #[must_use]
    pub fn renew_at(&self) -> i64 {
        if self.is_legacy() {
            return self.not_before;
        }
        let lifetime = self.lifetime_secs();
        self.not_before + lifetime / 2 - jitter(&self.serial, lifetime * JITTER_PERCENT / 100)
    }

    #[must_use]
    pub const fn finding_at(&self) -> i64 {
        self.not_after - self.lifetime_secs() / 4
    }
}

fn serial_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap_or_default();
        out
    })
}

fn jitter(serial: &str, spread: i64) -> i64 {
    let Ok(spread) = u64::try_from(spread) else {
        return 0;
    };
    if spread == 0 {
        return 0;
    }
    let digest = Sha256::digest(serial.as_bytes());
    let mut head = [0_u8; 8];
    for (slot, byte) in head.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    i64::try_from(u64::from_be_bytes(head) % spread).unwrap_or(0)
}

#[orca_macros::object(
    aliases = camel,
    verbatim,
    description = "This system's mesh leaf certificate: which one it is and when it renews."
)]
pub struct LeafCertState {
    pub serial: String,
    #[orca(description = "When the certificate expires.")]
    pub not_after: Timestamp,
    #[orca(description = "When this system next asks a CA holder to renew it.")]
    pub next_renewal_at: Timestamp,
}

pub fn leaf_state(cert_pem: &str) -> Result<LeafCertState> {
    let window = LeafWindow::of_pem(cert_pem)?;
    Ok(LeafCertState {
        next_renewal_at: Timestamp::at_unix_seconds(window.renew_at()),
        not_after: Timestamp::at_unix_seconds(window.not_after),
        serial: window.serial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(lifetime: i64) -> LeafWindow {
        LeafWindow {
            serial: "0a1b2c".to_owned(),
            not_before: 1_000_000,
            not_after: 1_000_000 + lifetime,
        }
    }

    #[test]
    fn renewal_happens_at_half_life_minus_bounded_jitter() {
        let w = window(12 * HOUR_SECS);
        let half = w.not_before + 6 * HOUR_SECS;
        let at = w.renew_at();
        assert!(at <= half && at >= half - 12 * HOUR_SECS / 10, "{at}");
        assert_eq!(at, w.renew_at());
    }

    #[test]
    fn a_legacy_long_lived_leaf_renews_at_the_first_opportunity() {
        let w = window(LEGACY_LIFETIME_SECS);
        assert!(w.is_legacy());
        assert_eq!(w.renew_at(), w.not_before);
    }

    #[test]
    fn lifetime_bounds_are_enforced() {
        assert!(LeafLifetime::from_hours(0).is_err());
        assert!(LeafLifetime::from_hours(49).is_err());
        assert_eq!(LeafLifetime::from_hours(1).unwrap().secs(), HOUR_SECS);
        assert_eq!(LeafLifetime::from_hours(48).unwrap().hours(), 48);
        assert_eq!(LeafLifetime::default().hours(), DEFAULT_HOURS);
    }

    #[test]
    fn max_offline_bounds_are_enforced() {
        assert!(MaxOffline::from_days(0).is_err());
        assert!(MaxOffline::from_days(366).is_err());
        assert_eq!(MaxOffline::from_days(365).unwrap().days(), 365);
        assert_eq!(MaxOffline::default().secs(), 90 * 86_400);
    }

    #[test]
    fn a_self_signed_renewal_is_refused() {
        assert!(ensure_not_self_renewal("a", "a").is_err());
        assert!(ensure_not_self_renewal("a", "b").is_ok());
    }

    #[test]
    fn issued_leaves_carry_the_current_short_lifetime() {
        let dir = tempfile::tempdir().unwrap();
        crate::init_mesh_ca(dir.path(), "host-l").unwrap();
        let pem = std::fs::read_to_string(crate::mesh_client_cert_path(dir.path())).unwrap();
        let w = LeafWindow::of_pem(&pem).unwrap();
        assert!(!w.is_legacy());
        assert!(w.lifetime_secs() <= current().secs() + BACKDATE_SLACK_SECS);
        assert!(!leaf_state(&pem).unwrap().serial.is_empty());
    }
}
