use std::sync::{LazyLock, RwLock};
use std::time::Duration;

use contract::ToolCtx;
use futures::StreamExt;
use system_plugins::install_guard::is_release_version;
use system_plugins::plugin_manager::{PluginUpdateOutput, installed_plugins_changed};

use crate::quick::QuickCtxFactory;
use crate::source::fetch;
use crate::updates::{InstalledVersion, PluginUpdate};

const CHECK_EVERY: Duration = Duration::from_hours(6);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const FIRST_RETRY: Duration = Duration::from_secs(30);
const MAX_RETRY: Duration = Duration::from_mins(30);
const CONCURRENT_CHECKS: usize = 4;
const MAX_CHECKED_PLUGINS: usize = 256;

static CACHE: LazyLock<RwLock<Vec<PluginUpdate>>> = LazyLock::new(RwLock::default);

pub(crate) fn cached() -> Vec<PluginUpdate> {
    CACHE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn store(updates: Vec<PluginUpdate>) {
    *CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = updates;
}

pub(crate) struct InstalledPlugin {
    name: String,
    repo_url: Option<String>,
}

pub(crate) trait PluginReleaseCheck: Sync {
    fn installed(&self) -> impl Future<Output = anyhow::Result<Vec<InstalledPlugin>>> + Send;
    fn check(&self, name: &str) -> impl Future<Output = anyhow::Result<PluginUpdateOutput>> + Send;
}

struct ToolPluginReleaseCheck(ToolCtx);

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PluginDryRun<'a> {
    name: &'a str,
    #[serde(rename = "dryRun")]
    dry_run: bool,
    #[serde(rename = "releaseLookup")]
    release_lookup: system_plugins::plugin_fetch::ReleaseLookup,
}

const fn update_check(name: &str) -> PluginDryRun<'_> {
    PluginDryRun {
        name,
        dry_run: true,
        release_lookup: system_plugins::plugin_fetch::ReleaseLookup::Cached,
    }
}

impl PluginReleaseCheck for ToolPluginReleaseCheck {
    async fn installed(&self) -> anyhow::Result<Vec<InstalledPlugin>> {
        Ok(crate::overviews::plugin_rows(&self.0)
            .await?
            .into_iter()
            .filter(|r| r.installed_version.is_some())
            .map(|r| InstalledPlugin {
                repo_url: r.catalog.map(|c| c.repo_url),
                name: r.name,
            })
            .collect())
    }

    async fn check(&self, name: &str) -> anyhow::Result<PluginUpdateOutput> {
        fetch("plugin.update", &update_check(name), &self.0).await
    }
}

fn pending(plugin: InstalledPlugin, checked: PluginUpdateOutput) -> Option<PluginUpdate> {
    if checked.target_version.is_empty() {
        return None;
    }
    let installed = match checked.installed_version {
        Some(v) if is_release_version(&v) => checked
            .update_available
            .then_some(InstalledVersion::Release(v))?,
        Some(_) => InstalledVersion::Unversioned,
        None => return None,
    };
    Some(PluginUpdate {
        name: plugin.name,
        installed,
        target: checked.target_version,
        repo_url: plugin.repo_url,
    })
}

async fn installed_within<S: PluginReleaseCheck>(source: &S) -> Option<Vec<InstalledPlugin>> {
    let mut plugins = match tokio::time::timeout(CHECK_TIMEOUT, source.installed()).await {
        Ok(Ok(plugins)) => plugins,
        Ok(Err(e)) => {
            tracing::debug!("plugin update check skipped: {e:#}");
            return None;
        }
        Err(_) => {
            tracing::debug!("listing installed plugins timed out");
            return None;
        }
    };
    if plugins.len() > MAX_CHECKED_PLUGINS {
        tracing::debug!(
            installed = plugins.len(),
            checked = MAX_CHECKED_PLUGINS,
            "plugin update check truncated"
        );
        plugins.truncate(MAX_CHECKED_PLUGINS);
    }
    Some(plugins)
}

fn previous_entry(previous: &[PluginUpdate], name: &str) -> Option<PluginUpdate> {
    previous.iter().find(|u| u.name == name).cloned()
}

async fn check_all<S: PluginReleaseCheck>(
    source: &S,
    previous: &[PluginUpdate],
) -> Vec<PluginUpdate> {
    let Some(plugins) = installed_within(source).await else {
        return previous.to_vec();
    };
    let mut updates: Vec<PluginUpdate> = futures::stream::iter(plugins)
        .map(|plugin| async move {
            let checked = tokio::time::timeout(CHECK_TIMEOUT, source.check(&plugin.name)).await;
            match checked {
                Ok(Ok(output)) => pending(plugin, output),
                Ok(Err(e)) => {
                    tracing::debug!(plugin = %plugin.name, "update check skipped: {e:#}");
                    previous_entry(previous, &plugin.name)
                }
                Err(_) => {
                    tracing::debug!(plugin = %plugin.name, "update check timed out");
                    previous_entry(previous, &plugin.name)
                }
            }
        })
        .buffer_unordered(CONCURRENT_CHECKS)
        .filter_map(std::future::ready)
        .collect()
        .await;
    updates.sort_by(|a, b| a.name.cmp(&b.name));
    updates
}

async fn refresh<S: PluginReleaseCheck>(source: &S) {
    store(check_all(source, &cached()).await);
}

#[must_use]
pub fn spawn_checker(make_ctx: QuickCtxFactory) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut retry = FIRST_RETRY;
        loop {
            let wait = match make_ctx() {
                Ok(ctx) => {
                    refresh(&ToolPluginReleaseCheck(ctx)).await;
                    retry = FIRST_RETRY;
                    CHECK_EVERY
                }
                Err(e) => {
                    tracing::warn!("plugin update check failed, retrying in {retry:?}: {e:#}");
                    let wait = retry;
                    retry = (retry * 2).min(MAX_RETRY);
                    wait
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = installed_plugins_changed() => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[derive(Default)]
    struct CountingSource {
        plugins: Vec<(&'static str, &'static str)>,
        failing: Vec<&'static str>,
        calls: AtomicUsize,
        in_flight: AtomicUsize,
        peak: AtomicUsize,
    }

    impl PluginReleaseCheck for CountingSource {
        fn installed(&self) -> impl Future<Output = anyhow::Result<Vec<InstalledPlugin>>> + Send {
            std::future::ready(Ok(self
                .plugins
                .iter()
                .map(|(name, _)| InstalledPlugin {
                    name: (*name).to_owned(),
                    repo_url: None,
                })
                .collect()))
        }

        async fn check(&self, name: &str) -> anyhow::Result<PluginUpdateOutput> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if self.failing.contains(&name) {
                anyhow::bail!("release lookup failed");
            }
            let installed = self
                .plugins
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned());
            Ok(PluginUpdateOutput {
                name: name.to_owned(),
                update_available: installed.as_deref() != Some("0.2.0"),
                installed_version: installed,
                target_version: "0.2.0".to_owned(),
                executed: false,
                note: String::new(),
                load_error: None,
            })
        }
    }

    fn source(plugins: Vec<(&'static str, &'static str)>) -> CountingSource {
        CountingSource {
            plugins,
            ..CountingSource::default()
        }
    }

    #[test]
    fn the_plugin_update_check_is_always_a_dry_run() {
        let args = serde_json::to_value(update_check("zwave")).unwrap();
        assert_eq!(contract::plan::dry_run_requested(&args).ok(), Some(true));
        let answer = serde_json::json!({
            "name": "zwave",
            "installedVersion": "0",
            "targetVersion": "0.3.0",
            "updateAvailable": false,
            "executed": false,
            "note": "dry-run",
            "dryRun": true,
        });
        let read: PluginUpdateOutput = serde_json::from_value(answer).unwrap();
        assert!(!read.executed);
    }

    #[tokio::test]
    async fn the_check_fills_the_cache_and_reading_it_makes_no_calls() {
        let src = source(vec![("plex", "0.1.0"), ("sonarr", "0.2.0")]);
        refresh(&src).await;
        assert_eq!(src.calls.load(Ordering::SeqCst), 2);
        for _ in 0..3 {
            assert_eq!(
                cached(),
                vec![PluginUpdate {
                    name: "plex".into(),
                    installed: InstalledVersion::Release("0.1.0".into()),
                    target: "0.2.0".into(),
                    repo_url: None,
                }]
            );
        }
        assert_eq!(src.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_version_zero_plugin_is_an_unversioned_build() {
        let updates = check_all(&source(vec![("dev", "0")]), &[]).await;
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].installed, InstalledVersion::Unversioned);
    }

    #[tokio::test]
    async fn checks_run_at_most_four_at_a_time() {
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
        let src = source(names.iter().map(|n| (*n, "0.1.0")).collect());
        assert_eq!(check_all(&src, &[]).await.len(), names.len());
        assert_eq!(src.peak.load(Ordering::SeqCst), CONCURRENT_CHECKS);
    }

    fn plex_update() -> PluginUpdate {
        PluginUpdate {
            name: "plex".into(),
            installed: InstalledVersion::Release("0.1.0".into()),
            target: "0.2.0".into(),
            repo_url: None,
        }
    }

    #[tokio::test]
    async fn a_failed_check_keeps_the_previous_entry_and_uninstalled_plugins_drop() {
        let previous = vec![
            plex_update(),
            PluginUpdate {
                name: "gone".into(),
                ..plex_update()
            },
        ];
        let src = CountingSource {
            failing: vec!["plex"],
            ..source(vec![("plex", "0.2.0")])
        };
        assert_eq!(check_all(&src, &previous).await, vec![plex_update()]);
    }

    struct HangingSource;

    impl PluginReleaseCheck for HangingSource {
        fn installed(&self) -> impl Future<Output = anyhow::Result<Vec<InstalledPlugin>>> + Send {
            std::future::pending()
        }

        fn check(
            &self,
            _: &str,
        ) -> impl Future<Output = anyhow::Result<PluginUpdateOutput>> + Send {
            std::future::pending()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_installed_listing_times_out_and_keeps_the_cache() {
        let previous = vec![plex_update()];
        assert_eq!(check_all(&HangingSource, &previous).await, previous);
    }
}
