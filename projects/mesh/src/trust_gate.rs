use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use pki::file_cache::StampedCache;

type Digest = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrustReading {
    Read(Digest),
    Unreadable(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrustGeneration {
    epoch: u64,
    trust: TrustReading,
}

pub(crate) struct TrustGate {
    files: Vec<PathBuf>,
    certs: StampedCache<Digest>,
    registry_version: fn() -> Result<u64>,
    epoch: AtomicU64,
    unreadable_reads: AtomicU64,
}

fn files_digest(files: &[PathBuf]) -> Result<Digest> {
    let mut contents = Vec::new();
    for file in files {
        match std::fs::read(file) {
            Ok(bytes) => {
                contents.push(1);
                contents.extend_from_slice(&bytes.len().to_be_bytes());
                contents.extend_from_slice(&bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => contents.push(0),
            Err(e) => return Err(anyhow::Error::new(e).context(format!("read {}", file.display()))),
        }
    }
    Ok(utils::hash::sha256(&contents))
}

impl TrustGate {
    pub(crate) fn new(files: Vec<PathBuf>, registry_version: fn() -> Result<u64>) -> Self {
        Self {
            files,
            certs: StampedCache::new(),
            registry_version,
            epoch: AtomicU64::new(0),
            unreadable_reads: AtomicU64::new(0),
        }
    }

    fn read_trust(&self) -> Result<Digest> {
        let certs = self
            .certs
            .get_or_load(&self.files, || files_digest(&self.files))?;
        let registry = (self.registry_version)()?;
        let mut combined = certs.to_vec();
        combined.extend_from_slice(&registry.to_be_bytes());
        Ok(utils::hash::sha256(&combined))
    }

    pub(crate) fn current(&self) -> TrustGeneration {
        let epoch = self.epoch.load(Ordering::SeqCst);
        let trust = match self.read_trust() {
            Ok(digest) => TrustReading::Read(digest),
            Err(e) => {
                tracing::warn!("[mesh] trust state unreadable; refusing connection reuse: {e:#}");
                TrustReading::Unreadable(self.unreadable_reads.fetch_add(1, Ordering::SeqCst))
            }
        };
        TrustGeneration { epoch, trust }
    }

    pub(crate) fn holds(&self, generation: TrustGeneration) -> bool {
        self.current() == generation
    }

    pub(crate) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_REGISTRY: fn() -> Result<u64> = || Ok(0);

    #[test]
    fn an_unchanged_trust_state_keeps_its_generation() {
        let gate = TrustGate::new(Vec::new(), NO_REGISTRY);
        assert_eq!(gate.current(), gate.current());
    }

    #[test]
    fn invalidating_starts_a_new_generation() {
        let gate = TrustGate::new(Vec::new(), NO_REGISTRY);
        let before = gate.current();
        gate.invalidate();
        assert_ne!(before, gate.current());
    }

    #[test]
    fn a_rewritten_trust_file_starts_a_new_generation() {
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        std::fs::write(&ca, b"first").unwrap();
        let gate = TrustGate::new(vec![ca.clone()], NO_REGISTRY);
        let before = gate.current();
        std::fs::write(&ca, b"second").unwrap();
        assert_ne!(before, gate.current());
    }

    #[test]
    fn an_unreadable_trust_state_never_repeats_a_generation() {
        let gate = TrustGate::new(Vec::new(), || anyhow::bail!("registry unreadable"));
        assert_ne!(gate.current(), gate.current());
    }
}
