use std::future::Future;
use std::path::{Path, PathBuf};

use anyhow::Result;
use utils::json::JsonRpcValue;

pub const VERSION_PATH: &str = "/api/catalog/version";

const MAX_CACHED_CATALOGS: usize = 8;
const CACHE_EXTENSION: &str = "json";

#[derive::orca_struct(no_schema, verbatim, eq)]
pub struct CatalogVersion {
    pub epoch: u64,
    pub generation: u64,
    pub version: String,
    pub role: Option<contract::roles::CallerRole>,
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
        let key = utils::hash::sha256_hex(format!("{url}\0{path}").as_bytes());
        self.dir.join(format!("{key}.{CACHE_EXTENSION}"))
    }

    fn read(&self, url: &str, path: &str, stamp: &CatalogVersion) -> Option<JsonRpcValue> {
        let raw = std::fs::read(self.file(url, path)).ok()?;
        let cached: CachedCatalog = serde_json::from_slice(&raw).ok()?;
        (cached.url == url && cached.path == path && &cached.stamp == stamp).then_some(cached.body)
    }

    fn write(&self, entry: &CachedCatalog) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        utils::path::chmod_dir_owner_only(&self.dir)?;
        utils::atomic::write(
            &self.file(&entry.url, &entry.path),
            &serde_json::to_vec(entry)?,
        )?;
        self.prune()
    }

    fn prune(&self) -> Result<()> {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.dir)?
            .filter_map(|e| {
                let path = e.ok()?.path();
                if path.extension()? != CACHE_EXTENSION {
                    return None;
                }
                Some((path.metadata().ok()?.modified().ok()?, path))
            })
            .collect();
        if files.len() <= MAX_CACHED_CATALOGS {
            return Ok(());
        }
        files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, stale) in files.split_off(MAX_CACHED_CATALOGS) {
            match std::fs::remove_file(stale) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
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
            role: Some(contract::roles::CallerRole::Admin),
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

    #[tokio::test]
    async fn role_and_mutate_grant_are_part_of_the_cache_key() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogDiskCache::under_state_dir(dir.path());
        let fetches = AtomicUsize::new(0);
        fetch_counted(&cache, &stamp(1), &fetches).await;

        let reader = CatalogVersion {
            role: Some(contract::roles::CallerRole::ReadOnly),
            ..stamp(1)
        };
        fetch_counted(&cache, &reader, &fetches).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 2);

        let mutator = CatalogVersion {
            can_mutate: true,
            ..reader
        };
        fetch_counted(&cache, &mutator, &fetches).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 3);

        let anonymous = CatalogVersion {
            role: None,
            ..mutator
        };
        fetch_counted(&cache, &anonymous, &fetches).await;
        assert_eq!(fetches.load(Ordering::SeqCst), 4);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_cache_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogDiskCache::under_state_dir(dir.path());
        fetch_counted(&cache, &stamp(1), &AtomicUsize::new(0)).await;
        let catalog_dir = dir.path().join("cache").join("catalog");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&catalog_dir), 0o700);
        for entry in std::fs::read_dir(&catalog_dir).unwrap() {
            assert_eq!(mode(&entry.unwrap().path()), 0o600);
        }
    }

    #[tokio::test]
    async fn prune_leaves_in_flight_temp_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogDiskCache::under_state_dir(dir.path());
        fetch_counted(&cache, &stamp(1), &AtomicUsize::new(0)).await;
        let catalog_dir = dir.path().join("cache").join("catalog");
        let staging = catalog_dir.join(".pending.json.tmp-1");
        std::fs::write(&staging, b"{}").unwrap();
        for i in 0..MAX_CACHED_CATALOGS * 2 {
            cache
                .get_or_fetch(&format!("http://h{i}"), "/api/catalog", &stamp(1), async {
                    Ok(serde_json::json!([]))
                })
                .await
                .unwrap();
        }
        assert!(staging.exists());
    }
}
