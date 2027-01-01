use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use parking_lot::RwLock;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use sha2::{Digest, Sha256};

use super::{StoreError, StoreResult};

pub const CONTENT: &str = "sha256/";

#[orca::object(eq, verbatim)]
pub struct BlobRef {
    pub key: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMeta {
    pub key: String,
    pub size: u64,
    pub modified: SystemTime,
}

pub trait BlobBackend: Send + Sync + std::fmt::Debug {
    fn put(&self, key: Option<&str>, body: &mut dyn Read, max_bytes: u64) -> StoreResult<BlobRef>;
    fn open(&self, key: &str) -> StoreResult<Box<dyn Read + Send>>;
    fn delete(&self, key: &str) -> StoreResult<bool>;
    fn list(&self, prefix: &str) -> StoreResult<Vec<BlobMeta>>;
}

static BACKEND: RwLock<Option<Arc<dyn BlobBackend>>> = RwLock::new(None);

fn valid_key(key: &str) -> StoreResult<()> {
    let ok = !key.is_empty()
        && !key.starts_with('/')
        && key
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if ok {
        Ok(())
    } else {
        Err(StoreError::Rejected(format!("`{key}` is not a blob key")))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Blobs;

impl Blobs {
    pub fn install(backend: Arc<dyn BlobBackend>) {
        *BACKEND.write() = Some(backend);
    }

    pub fn on_disk(root: impl Into<PathBuf>) {
        Self::install(Arc::new(LocalDisk::new(root)));
    }

    fn backend() -> StoreResult<Arc<dyn BlobBackend>> {
        BACKEND
            .read()
            .clone()
            .ok_or_else(|| StoreError::Unavailable("no blob store is configured".to_owned()))
    }

    pub fn put(body: &mut dyn Read, max_bytes: u64) -> StoreResult<BlobRef> {
        Self::backend()?.put(None, body, max_bytes)
    }

    pub fn put_at(key: &str, body: &mut dyn Read, max_bytes: u64) -> StoreResult<BlobRef> {
        valid_key(key)?;
        if key.starts_with(CONTENT) {
            return Err(StoreError::Rejected(format!(
                "`{CONTENT}` keys are content-addressed"
            )));
        }
        Self::backend()?.put(Some(key), body, max_bytes)
    }

    pub fn open(blob: &BlobRef) -> StoreResult<Box<dyn Read + Send>> {
        valid_key(&blob.key)?;
        Self::backend()?.open(&blob.key)
    }

    pub fn delete(blob: &BlobRef) -> StoreResult<bool> {
        valid_key(&blob.key)?;
        Self::backend()?.delete(&blob.key)
    }

    pub fn sweep(
        prefix: &str,
        older_than: Duration,
        keep: impl Fn(&BlobMeta) -> bool,
    ) -> StoreResult<usize> {
        let backend = Self::backend()?;
        let now = SystemTime::now();
        let mut swept = 0;
        for meta in backend.list(prefix)? {
            let age = now.duration_since(meta.modified).unwrap_or_default();
            if age >= older_than && !keep(&meta) && backend.delete(&meta.key)? {
                swept += 1;
            }
        }
        Ok(swept)
    }
}

#[derive(Debug)]
pub struct LocalDisk {
    root: PathBuf,
}

impl LocalDisk {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }

    fn io(e: std::io::Error) -> StoreError {
        StoreError::Failed(e.into())
    }

    fn spool(&self, body: &mut dyn Read, max_bytes: u64) -> StoreResult<(PathBuf, String, u64)> {
        let staging = self.root.join("tmp");
        std::fs::create_dir_all(&staging).map_err(Self::io)?;
        let temp = staging.join(crate::random::hex::<16>()?);
        let mut file = std::fs::File::create(&temp).map_err(Self::io)?;
        let mut hash = Sha256::new();
        let mut size = 0_u64;
        let mut chunk = vec![0_u8; 64 * 1024];
        loop {
            let read = body.read(&mut chunk).map_err(Self::io)?;
            if read == 0 {
                break;
            }
            size += u64::try_from(read).unwrap_or(u64::MAX);
            if max_bytes > 0 && size > max_bytes {
                drop(file);
                drop(std::fs::remove_file(&temp));
                return Err(StoreError::Rejected(format!(
                    "the blob is larger than {max_bytes} bytes"
                )));
            }
            let part = chunk.get(..read).unwrap_or_default();
            hash.update(part);
            file.write_all(part).map_err(Self::io)?;
        }
        file.sync_all().map_err(Self::io)?;
        Ok((temp, hex::encode(hash.finalize()), size))
    }

    fn walk(dir: &Path, root: &Path, out: &mut Vec<BlobMeta>) -> std::io::Result<()> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        for entry in entries {
            let entry = entry?;
            let meta = entry.metadata()?;
            let path = entry.path();
            if meta.is_dir() {
                Self::walk(&path, root, out)?;
            } else if let Ok(rel) = path.strip_prefix(root)
                && let Some(key) = rel.to_str()
            {
                out.push(BlobMeta {
                    key: key.to_owned(),
                    size: meta.len(),
                    modified: meta.modified()?,
                });
            }
        }
        Ok(())
    }
}

impl BlobBackend for LocalDisk {
    fn put(&self, key: Option<&str>, body: &mut dyn Read, max_bytes: u64) -> StoreResult<BlobRef> {
        let (temp, digest, size) = self.spool(body, max_bytes)?;
        let key = key.map_or_else(|| format!("{CONTENT}{digest}"), str::to_owned);
        let target = self.path(&key);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(Self::io)?;
        }
        std::fs::rename(&temp, &target).map_err(Self::io)?;
        Ok(BlobRef { key, size })
    }

    fn open(&self, key: &str) -> StoreResult<Box<dyn Read + Send>> {
        match std::fs::File::open(self.path(key)) {
            Ok(file) => Ok(Box::new(file)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
            Err(e) => Err(Self::io(e)),
        }
    }

    fn delete(&self, key: &str) -> StoreResult<bool> {
        match std::fs::remove_file(self.path(key)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Self::io(e)),
        }
    }

    fn list(&self, prefix: &str) -> StoreResult<Vec<BlobMeta>> {
        let mut out = Vec::new();
        Self::walk(&self.root, &self.root, &mut out).map_err(Self::io)?;
        out.retain(|meta| meta.key.starts_with(prefix) && !meta.key.starts_with("tmp/"));
        Ok(out)
    }
}

impl crate::schema::Column for BlobRef {
    const KIND: crate::schema::ColumnKind = crate::schema::ColumnKind::Text;
}

impl ToSql for BlobRef {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(format!("{}:{}", self.size, self.key)))
    }
}

impl FromSql for BlobRef {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        let (size, key) = text
            .split_once(':')
            .ok_or_else(|| FromSqlError::Other(format!("`{text}` is not a blob ref").into()))?;
        Ok(Self {
            key: key.to_owned(),
            size: size
                .parse()
                .map_err(|e: std::num::ParseIntError| FromSqlError::Other(Box::new(e)))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::time::Duration;

    use super::{BlobBackend, LocalDisk, StoreError};

    #[test]
    fn content_addressed_blobs_round_trip_within_their_cap() {
        let dir = tempfile::tempdir().unwrap();
        let disk = LocalDisk::new(dir.path());
        let one = disk.put(None, &mut &b"hello"[..], 16).unwrap();
        let two = disk.put(None, &mut &b"hello"[..], 16).unwrap();
        assert_eq!(one, two);
        assert!(one.key.starts_with(super::CONTENT));
        let mut back = String::new();
        disk.open(&one.key)
            .unwrap()
            .read_to_string(&mut back)
            .unwrap();
        assert_eq!(back, "hello");
        assert!(matches!(
            disk.put(None, &mut &[0_u8; 32][..], 16),
            Err(StoreError::Rejected(_))
        ));
        assert_eq!(disk.list("").unwrap().len(), 1);
        assert!(disk.delete(&one.key).unwrap());
        assert!(matches!(disk.open(&one.key), Err(StoreError::NotFound)));
    }

    #[test]
    fn keys_cannot_escape_the_store() {
        for key in ["../x", "/abs", "a//b", "a/./b", "a b"] {
            assert!(super::valid_key(key).is_err(), "{key}");
        }
        assert!(super::valid_key("logs/2027/01.txt").is_ok());
    }

    #[test]
    fn sweep_removes_old_unkept_blobs() {
        let dir = tempfile::tempdir().unwrap();
        super::Blobs::on_disk(dir.path());
        let keep = super::Blobs::put_at("logs/keep", &mut &b"k"[..], 0).unwrap();
        super::Blobs::put_at("logs/drop", &mut &b"d"[..], 0).unwrap();
        let swept = super::Blobs::sweep("logs/", Duration::ZERO, |m| m.key == keep.key).unwrap();
        assert_eq!(swept, 1);
        assert!(super::Blobs::open(&keep).is_ok());
    }
}
