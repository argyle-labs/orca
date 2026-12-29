use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;

type FileStamp = Option<(std::time::SystemTime, u64)>;

fn file_stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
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
