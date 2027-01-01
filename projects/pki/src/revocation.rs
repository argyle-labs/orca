use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::leaf::LeafWindow;

#[orca_macros::object(no_schema, eq, verbatim)]
pub struct Revocation {
    #[orca(optional)]
    pub serial: Option<String>,
    #[orca(optional)]
    pub subject: Option<String>,
    #[orca(optional)]
    pub identity_fp: Option<String>,
    pub issued_before: i64,
    pub expires_at: i64,
}

impl Revocation {
    #[must_use]
    pub fn of_subject(subject: &str, identity_fp: Option<&str>, now: i64) -> Self {
        let lasts = if identity_fp.is_some() {
            i64::from(crate::leaf::MAX_OFFLINE_DAYS_MAX) * 86_400
        } else {
            crate::leaf::LEGACY_LIFETIME_SECS
        };
        Self {
            serial: None,
            subject: Some(subject.to_owned()),
            identity_fp: identity_fp.map(str::to_owned),
            issued_before: now,
            expires_at: now + lasts,
        }
    }

    #[must_use]
    pub fn of_serial(window: &LeafWindow) -> Self {
        Self {
            serial: Some(window.serial.clone()),
            subject: None,
            identity_fp: None,
            issued_before: window.not_before,
            expires_at: window.not_after,
        }
    }

    fn covers(&self, window: &LeafWindow, subjects: &[String]) -> bool {
        self.serial.as_deref() == Some(window.serial.as_str())
            || self
                .subject
                .as_ref()
                .is_some_and(|s| subjects.contains(s) && window.not_before <= self.issued_before)
    }
}

#[must_use]
pub fn bars_identity(set: &[Revocation], subject: &str, joined_at: i64, pinned_fp: &str) -> bool {
    set.iter().any(|r| {
        (r.subject.as_deref() == Some(subject) && r.issued_before >= joined_at)
            || r.identity_fp.as_deref() == Some(pinned_fp)
    })
}

#[must_use]
pub fn revocations_path(pki_dir: &Path) -> PathBuf {
    crate::mesh_dir(pki_dir).join("revoked.json")
}

pub fn write_revocations(pki_dir: &Path, set: &[Revocation]) -> Result<()> {
    let path = revocations_path(pki_dir);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    utils::atomic::write_mode(&path, &serde_json::to_vec(set)?, 0o644)
}

#[must_use]
pub fn read_revocations(pki_dir: &Path) -> Vec<Revocation> {
    std::fs::read(revocations_path(pki_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[must_use]
pub fn unexpired(set: Vec<Revocation>, now: i64) -> Vec<Revocation> {
    set.into_iter().filter(|r| r.expires_at > now).collect()
}

fn subjects(cert_der: &[u8]) -> Vec<String> {
    crate::mesh_server_identity(cert_der)
        .ok()
        .flatten()
        .into_iter()
        .chain(crate::peer_common_name(cert_der).ok())
        .collect()
}

static ACTIVE: std::sync::RwLock<Vec<Revocation>> = std::sync::RwLock::new(Vec::new());

pub fn install(set: Vec<Revocation>) {
    *ACTIVE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = set;
}

#[must_use]
pub fn is_revoked(leaf: &[u8]) -> bool {
    set_covers(
        &ACTIVE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        leaf,
    )
}

#[must_use]
pub fn set_covers(set: &[Revocation], cert_der: &[u8]) -> bool {
    if set.is_empty() {
        return false;
    }
    let Ok(window) = LeafWindow::of_der(cert_der) else {
        return true;
    };
    let subjects = subjects(cert_der);
    set.iter().any(|r| r.covers(&window, &subjects))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_der(pki: &Path) -> Vec<u8> {
        let pem = std::fs::read_to_string(crate::mesh_client_cert_path(pki)).unwrap();
        crate::parse_cert_chain(&pem).unwrap()[0].as_ref().to_vec()
    }

    #[test]
    fn a_serial_or_subject_revocation_covers_the_leaf() {
        let dir = tempfile::tempdir().unwrap();
        crate::init_mesh_ca(dir.path(), "host-r").unwrap();
        let der = client_der(dir.path());
        let window = LeafWindow::of_der(&der).unwrap();
        assert!(!set_covers(&[], &der));
        assert!(set_covers(&[Revocation::of_serial(&window)], &der));
        let now = utils::time::now().unix_seconds();
        assert!(set_covers(
            &[Revocation::of_subject("host-r", None, now)],
            &der
        ));
        assert!(!set_covers(
            &[Revocation::of_subject("other", None, now)],
            &der
        ));
        let before = Revocation::of_subject("host-r", None, window.not_before - 1);
        assert!(!set_covers(&[before], &der));
    }

    #[test]
    fn the_installed_set_answers_the_client_side_check() {
        let dir = tempfile::tempdir().unwrap();
        crate::init_mesh_ca(dir.path(), "host-i").unwrap();
        let der = client_der(dir.path());
        let window = LeafWindow::of_der(&der).unwrap();
        install(vec![Revocation::of_serial(&window)]);
        assert!(is_revoked(&der));
        install(Vec::new());
        assert!(!is_revoked(&der));
    }

    #[test]
    fn an_identity_revocation_bars_only_the_membership_it_revoked() {
        let set = [Revocation::of_subject("sys", Some("fp-1"), 10)];
        assert!(bars_identity(&set, "sys", 5, "fp-2"));
        assert!(bars_identity(&set, "sys", 20, "fp-1"));
        assert!(!bars_identity(&set, "sys", 20, "fp-2"));
        assert!(!bars_identity(&set, "other", 5, "fp-2"));
        assert_eq!(set[0].expires_at, 10 + 365 * 86_400);
    }

    #[test]
    fn the_set_is_pruned_once_the_leaf_would_have_expired() {
        let dir = tempfile::tempdir().unwrap();
        crate::init_mesh_ca(dir.path(), "host-p").unwrap();
        let window = LeafWindow::of_der(&client_der(dir.path())).unwrap();
        let set = vec![Revocation::of_serial(&window)];
        write_revocations(dir.path(), &set).unwrap();
        assert_eq!(read_revocations(dir.path()), set);
        assert_eq!(unexpired(set.clone(), window.not_after - 1), set);
        assert!(unexpired(set, window.not_after).is_empty());
    }
}
