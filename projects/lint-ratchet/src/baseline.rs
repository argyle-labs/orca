use std::collections::BTreeMap;
use std::path::Path;

use crate::clippy::Counts;
use crate::error::RatchetError;
use crate::scope::Selection;

#[derive(Debug, Default)]
pub(crate) struct Baseline(BTreeMap<String, BTreeMap<String, u64>>);

#[derive(Debug)]
pub(crate) struct Change {
    pub(crate) krate: String,
    pub(crate) lint: String,
    pub(crate) allowed: u64,
    pub(crate) now: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Verdict {
    pub(crate) rises: Vec<Change>,
    pub(crate) drops: Vec<Change>,
}

impl Verdict {
    pub(crate) const fn passes(&self) -> bool {
        self.rises.is_empty() && self.drops.is_empty()
    }
}

impl Baseline {
    pub(crate) fn read(path: &Path) -> Result<Self, RatchetError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path).map_err(|source| RatchetError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        serde_json::from_str(&text)
            .map(Self)
            .map_err(|source| RatchetError::Parse {
                what: path.display().to_string(),
                source,
            })
    }

    pub(crate) fn write(&self, path: &Path) -> Result<(), RatchetError> {
        let mut text =
            serde_json::to_string_pretty(&self.0).map_err(|source| RatchetError::Parse {
                what: path.display().to_string(),
                source,
            })?;
        text.push('\n');
        std::fs::write(path, text).map_err(|source| RatchetError::Write {
            path: path.to_path_buf(),
            source,
        })
    }

    pub(crate) fn updated(mut self, counts: &Counts, selection: &Selection) -> Self {
        self.0.retain(|krate, _| !selection.includes(krate));
        self.0.extend(counts.0.clone());
        self
    }

    pub(crate) fn compare(&self, counts: &Counts, selection: &Selection) -> Verdict {
        let mut verdict = Verdict::default();
        let empty = BTreeMap::new();
        for (krate, lints) in &counts.0 {
            let allowed = self.0.get(krate).unwrap_or(&empty);
            for (lint, &now) in lints {
                let limit = allowed.get(lint).copied().unwrap_or(0);
                if now > limit {
                    verdict.rises.push(change(krate, lint, limit, now));
                }
            }
        }
        for (krate, lints) in self.0.iter().filter(|(k, _)| selection.includes(k)) {
            let current = counts.0.get(krate).unwrap_or(&empty);
            for (lint, &limit) in lints {
                let now = current.get(lint).copied().unwrap_or(0);
                if now < limit {
                    verdict.drops.push(change(krate, lint, limit, now));
                }
            }
        }
        verdict
    }
}

fn change(krate: &str, lint: &str, allowed: u64, now: u64) -> Change {
    Change {
        krate: krate.to_owned(),
        lint: lint.to_owned(),
        allowed,
        now,
    }
}
