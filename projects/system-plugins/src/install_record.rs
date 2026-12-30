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
            "release",
        )
    })
}

pub fn link_repo(software: &str, repo_url: &str) -> Result<()> {
    db::pool::Db::process().write(|c| {
        db::plugin_installs::set_repo_url(c, db::plugin_installs::LOCAL_SYSTEM, software, repo_url)
            .map(drop)
    })
}

#[must_use]
pub fn recorded_repo(software: &str) -> Option<String> {
    let row = db::pool::Db::process()
        .read(|c| db::plugin_installs::get(c, db::plugin_installs::LOCAL_SYSTEM, software));
    match row {
        Ok(row) => row.and_then(|r| r.repo_url),
        Err(e) => {
            tracing::warn!(plugin = %software, "plugin install record unreadable: {e:#}");
            None
        }
    }
}

pub fn record_sideload(software: &str, handshake_version: &str) -> Result<()> {
    db::pool::Db::process().tx(|c| {
        db::plugin_installs::delete(c, db::plugin_installs::LOCAL_SYSTEM, software)?;
        db::plugin_installs::record_installed(
            c,
            db::plugin_installs::LOCAL_SYSTEM,
            software,
            handshake_version,
            "sideload",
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
            Ok(rows) => rows
                .into_iter()
                .filter_map(|r| r.installed_version.map(|v| (r.plugin_id, v)))
                .collect(),
            Err(e) => {
                tracing::warn!("plugin install records unreadable: {e:#}");
                Self::default()
            }
        }
    }

    #[must_use]
    pub fn of(&self, software: &str, handshake: Option<&str>) -> Option<String> {
        match handshake {
            Some(reported) if !is_unstamped(reported) => Some(reported.to_owned()),
            _ => self
                .0
                .get(software)
                .filter(|recorded| !is_unstamped(recorded))
                .cloned(),
        }
    }
}

impl FromIterator<(String, String)> for InstalledVersions {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(records: I) -> Self {
        Self(records.into_iter().collect())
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
    async fn the_recorded_release_tag_stands_in_only_for_an_unstamped_handshake() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            record("bazarr", "0.1.9").unwrap();
            let versions = InstalledVersions::load();
            assert_eq!(versions.of("bazarr", Some("0")).as_deref(), Some("0.1.9"));
            assert_eq!(versions.of("bazarr", None).as_deref(), Some("0.1.9"));
            assert_eq!(versions.of("plex", Some("0.0.0")), None);
            assert_eq!(versions.of("nfs", Some("0.1.9")).as_deref(), Some("0.1.9"));
        })
        .await;
    }

    #[tokio::test]
    async fn a_linked_repo_survives_a_release_reinstall_and_a_sideload_drops_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            record("pi", "0.1.0").unwrap();
            link_repo("pi", "https://forge.test/argyle-labs/pi").unwrap();
            record("pi", "0.1.1").unwrap();
            assert_eq!(
                recorded_repo("pi").as_deref(),
                Some("https://forge.test/argyle-labs/pi")
            );
            record_sideload("pi", "0.1.2").unwrap();
            assert_eq!(recorded_repo("pi"), None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_real_handshake_wins_over_a_stale_record() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            record("bazarr", "0.1.7").unwrap();
            let versions = InstalledVersions::load();
            assert_eq!(
                versions.of("bazarr", Some("0.1.9")).as_deref(),
                Some("0.1.9")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_sideload_replaces_the_release_record_with_its_handshake() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            record("bazarr", "0.1.9").unwrap();
            db::pool::Db::process()
                .write(|c| {
                    db::plugin_installs::upsert(
                        c,
                        db::plugin_installs::LOCAL_SYSTEM,
                        "bazarr",
                        "locked",
                        Some("0.1.9"),
                    )
                })
                .unwrap();
            record_sideload("bazarr", "0").unwrap();
            let row = db::pool::Db::process()
                .read(|c| db::plugin_installs::get(c, db::plugin_installs::LOCAL_SYSTEM, "bazarr"))
                .unwrap()
                .unwrap();
            assert_eq!(row.source, "sideload");
            assert_eq!(row.installed_version.as_deref(), Some("0"));
            assert_eq!(row.channel, "latest");
            assert_eq!(InstalledVersions::load().of("bazarr", Some("0")), None);
            assert_eq!(recorded_repo("bazarr"), None);
        })
        .await;
    }
}
