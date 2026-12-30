use std::collections::HashMap;

use anyhow::Result;

#[must_use]
pub fn is_unstamped(version: &str) -> bool {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .all(|part| part == "0")
}

pub fn record(software: &str, version: &str) -> Result<()> {
    db::pool::Db::process().write(|c| {
        db::plugin_installs::record_installed(
            c,
            db::plugin_installs::LOCAL_SYSTEM,
            software,
            version,
        )
    })
}

#[derive(Debug, Default)]
pub struct InstalledVersions(HashMap<String, String>);

impl InstalledVersions {
    #[must_use]
    pub fn load() -> Self {
        let rows = db::pool::Db::process()
            .read(|c| db::plugin_installs::list(c, db::plugin_installs::LOCAL_SYSTEM));
        match rows {
            Ok(rows) => Self(
                rows.into_iter()
                    .filter_map(|r| r.installed_version.map(|v| (r.plugin_id, v)))
                    .collect(),
            ),
            Err(e) => {
                tracing::warn!("plugin install records unreadable: {e:#}");
                Self::default()
            }
        }
    }

    #[must_use]
    pub fn of(&self, software: &str, self_reported: &str) -> Option<String> {
        self.0
            .get(software)
            .cloned()
            .or_else(|| (!is_unstamped(self_reported)).then(|| self_reported.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_versions_are_unstamped_and_real_ones_are_not() {
        for zero in ["0", "0.0.0", "v0.0.0", " 0.0 "] {
            assert!(is_unstamped(zero), "{zero}");
        }
        for real in ["0.1.8", "v0.0.1", "0.0.0-rc.1", "1.0.0"] {
            assert!(!is_unstamped(real), "{real}");
        }
    }

    #[tokio::test]
    async fn the_recorded_release_tag_wins_over_the_handshake() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            record("bazarr", "0.1.9").unwrap();
            let versions = InstalledVersions::load();
            assert_eq!(versions.of("bazarr", "0").as_deref(), Some("0.1.9"));
            assert_eq!(versions.of("bazarr", "0.1.7").as_deref(), Some("0.1.9"));
            assert_eq!(versions.of("plex", "0.0.0"), None);
            assert_eq!(versions.of("nfs", "0.1.9").as_deref(), Some("0.1.9"));
        })
        .await;
    }
}
