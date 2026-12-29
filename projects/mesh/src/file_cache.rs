use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MetadataStamp {
    modified: std::time::SystemTime,
    len: u64,
    inode: u64,
    ctime: i64,
    ctime_nsec: i64,
}

type FileStamp = Option<MetadataStamp>;

fn file_stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some(MetadataStamp {
        modified: meta.modified().ok()?,
        len: meta.len(),
        inode: meta.ino(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    })
}

#[derive(Debug)]
pub(crate) struct StampedCache<T>(Mutex<Option<(Vec<FileStamp>, T)>>);

impl<T> Default for StampedCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> StampedCache<T> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone> StampedCache<T> {
    fn slot(&self) -> MutexGuard<'_, Option<(Vec<FileStamp>, T)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get_or_load(
        &self,
        files: &[PathBuf],
        load: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let stamps: Vec<FileStamp> = files.iter().map(|p| file_stamp(p)).collect();
        let cached = self
            .slot()
            .as_ref()
            .filter(|(seen, _)| *seen == stamps)
            .map(|(_, value)| value.clone());
        if let Some(value) = cached {
            return Ok(value);
        }
        let value = load()?;
        *self.slot() = Some((stamps, value.clone()));
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn loads_after(cache: &StampedCache<usize>, file: &Path, loads: &AtomicUsize) -> usize {
        cache
            .get_or_load(&[file.to_path_buf()], || {
                Ok(loads.fetch_add(1, Ordering::SeqCst) + 1)
            })
            .unwrap()
    }

    fn mtime(path: &Path) -> std::time::SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn an_unchanged_file_is_served_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cert.pem");
        std::fs::write(&file, b"aaaa").unwrap();
        let cache = StampedCache::new();
        let loads = AtomicUsize::new(0);
        assert_eq!(loads_after(&cache, &file, &loads), 1);
        assert_eq!(loads_after(&cache, &file, &loads), 1);
    }

    #[test]
    fn a_rename_over_with_the_same_mtime_and_size_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cert.pem");
        let staged = dir.path().join("cert.pem.new");
        std::fs::write(&file, b"aaaa").unwrap();
        let cache = StampedCache::new();
        let loads = AtomicUsize::new(0);
        assert_eq!(loads_after(&cache, &file, &loads), 1);
        std::fs::write(&staged, b"bbbb").unwrap();
        set_mtime(&staged, mtime(&file));
        std::fs::rename(&staged, &file).unwrap();
        assert_eq!(loads_after(&cache, &file, &loads), 2);
    }

    #[test]
    fn a_same_tick_rewrite_in_place_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cert.pem");
        std::fs::write(&file, b"aaaa").unwrap();
        let cache = StampedCache::new();
        let loads = AtomicUsize::new(0);
        assert_eq!(loads_after(&cache, &file, &loads), 1);
        let before = mtime(&file);
        std::fs::write(&file, b"bbbb").unwrap();
        set_mtime(&file, before);
        assert_eq!(loads_after(&cache, &file, &loads), 2);
    }
}
