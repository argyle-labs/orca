use std::future::Future;
use std::path::{Path, PathBuf};

use anyhow::Result;
use utils::json::JsonRpcValue;

pub const VERSION_PATH: &str = "/api/catalog/version";

const MAX_CACHED_CATALOGS: usize = 8;

#[derive::orca_struct(no_schema, verbatim, eq)]
pub struct CatalogVersion {
    pub epoch: u64,
    pub generation: u64,
    pub version: String,
    pub role: Option<String>,
    pub can_mutate: bool,
}

#[derive::orca_struct(no_schema, verbatim, no_clone)]
struct CachedCatalog {
    url: String,
    path: String,
    stamp: CatalogVersion,
    body: JsonRpcValue,
}

#[derive(Debug)]
pub struct CatalogDiskCache {
    dir: PathBuf,
}

impl CatalogDiskCache {
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    #[must_use]
    pub fn under_state_dir(state_dir: &Path) -> Self {
        Self::new(state_dir.join("cache").join("catalog"))
    }

    pub async fn get_or_fetch(
        &self,
        url: &str,
        path: &str,
        stamp: &CatalogVersion,
        fetch: impl Future<Output = Result<JsonRpcValue>>,
    ) -> Result<JsonRpcValue> {
        if let Some(body) = self.read(url, path, stamp) {
            return Ok(body);
        }
        let body = fetch.await?;
        let entry = CachedCatalog {
            url: url.to_owned(),
            path: path.to_owned(),
            stamp: stamp.clone(),
            body,
        };
        if let Err(e) = self.write(&entry) {
            tracing::debug!("catalog cache write failed: {e:#}");
        }
        Ok(entry.body)
    }

    fn file(&self, url: &str, path: &str) -> PathBuf {
        let key: String = format!("{url}{path}")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        self.dir.join(format!("{key}.json"))
    }

    fn read(&self, url: &str, path: &str, stamp: &CatalogVersion) -> Option<JsonRpcValue> {
        let raw = std::fs::read(self.file(url, path)).ok()?;
        let cached: CachedCatalog = serde_json::from_slice(&raw).ok()?;
        (cached.url == url && cached.path == path && &cached.stamp == stamp).then_some(cached.body)
    }

    fn write(&self, entry: &CachedCatalog) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let file = self.file(&entry.url, &entry.path);
        let staging = file.with_extension("json.tmp");
        std::fs::write(&staging, serde_json::to_vec(entry)?)?;
        std::fs::rename(&staging, &file)?;
        self.prune()
    }

    fn prune(&self) -> Result<()> {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.dir)?
            .filter_map(|e| {
                let e = e.ok()?;
                Some((e.metadata().ok()?.modified().ok()?, e.path()))
            })
            .collect();
        if files.len() <= MAX_CACHED_CATALOGS {
            return Ok(());
        }
        files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, stale) in files.split_off(MAX_CACHED_CATALOGS) {
            std::fs::remove_file(stale)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn stamp(generation: u64) -> CatalogVersion {
        CatalogVersion {
            epoch: 7,
            generation,
            version: "1.2.3".into(),
            role: Some("admin".into()),
            can_mutate: false,
        }
    }

    async fn fetch_counted(
        cache: &CatalogDiskCache,
        stamp: &CatalogVersion,
        fetches: &AtomicUsize,
    ) -> JsonRpcValue {
        cache
            .get_or_fetch("http://127.0.0.1:1", "/api/catalog", stamp, async {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(serde_json::json!([{ "name": "a.list", "generation": stamp.generation }]))
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn same_generation_hits_and_a_new_generation_refetches() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogDiskCache::under_state_dir(dir.path());
        let fetches = AtomicUsize::new(0);

        let first = fetch_counted(&cache, &stamp(1), &fetches).await;
        let hit = fetch_counted(&cache, &stamp(1), &fetches).await;
        assert_eq!(first, hit);
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        let miss = fetch_counted(&cache, &stamp(2), &fetches).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        assert_eq!(miss[0]["generation"], 2);
        fetch_counted(&cache, &stamp(2), &fetches).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn the_cache_directory_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogDiskCache::under_state_dir(dir.path());
        for i in 0..MAX_CACHED_CATALOGS * 2 {
            cache
                .get_or_fetch(&format!("http://h{i}"), "/api/catalog", &stamp(1), async {
                    Ok(serde_json::json!([]))
                })
                .await
                .unwrap();
        }
        let kept = std::fs::read_dir(dir.path().join("cache").join("catalog"))
            .unwrap()
            .count();
        assert!(kept <= MAX_CACHED_CATALOGS, "{kept} cached catalogs kept");
    }
}
