use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::clippy::Counts;
use crate::error::RatchetError;
use crate::scope::Selection;

pub(crate) type Tally = BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>;
pub(crate) type LintCounts = BTreeMap<String, BTreeMap<String, u64>>;

#[derive(Debug, Default)]
pub(crate) struct Baseline(Tally);

#[derive(Debug)]
pub(crate) struct Change {
    pub(crate) krate: String,
    pub(crate) lint: String,
    pub(crate) allowed: u64,
    pub(crate) now: u64,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Recorded {
    Count(u64),
    Sites(BTreeMap<String, u64>),
}

#[derive(Debug)]
pub(crate) struct NewSite {
    pub(crate) krate: String,
    pub(crate) lint: String,
    pub(crate) fingerprint: String,
}

#[derive(Debug, Default)]
pub(crate) struct Verdict {
    pub(crate) rises: Vec<Change>,
    pub(crate) drops: Vec<Change>,
    pub(crate) new_sites: Vec<NewSite>,
}

impl Verdict {
    pub(crate) const fn passes(&self) -> bool {
        self.rises.is_empty() && self.drops.is_empty() && self.new_sites.is_empty()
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
        Self::parse(&text, &path.display().to_string())
    }

    fn parse(text: &str, what: &str) -> Result<Self, RatchetError> {
        serde_json::from_str(text)
            .map(Self)
            .map_err(|source| RatchetError::Parse {
                what: what.to_owned(),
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

    pub(crate) fn lint_counts(&self) -> LintCounts {
        lint_counts(&self.0)
    }

    pub(crate) fn updated(
        mut self,
        counts: &Counts,
        selection: &Selection,
        allow_raise: bool,
    ) -> (Option<Self>, Vec<Change>) {
        let rises = rises(&self.lint_counts(), &lint_counts(&counts.0));
        if !rises.is_empty() && !allow_raise {
            return (None, rises);
        }
        self.0.retain(|krate, _| !selection.includes(krate));
        self.0.extend(counts.0.clone());
        (Some(self), rises)
    }

    pub(crate) fn compare(&self, counts: &Counts, selection: &Selection) -> Verdict {
        let allowed = self.lint_counts();
        let now = lint_counts(&counts.0);
        let empty = BTreeMap::new();
        let mut drops = Vec::new();
        for (krate, lints) in allowed.iter().filter(|(k, _)| selection.includes(k)) {
            let current = now.get(krate).unwrap_or(&empty);
            for (lint, &limit) in lints {
                let n = current.get(lint).copied().unwrap_or(0);
                if n < limit {
                    drops.push(change(krate, lint, limit, n));
                }
            }
        }
        Verdict {
            rises: rises(&allowed, &now),
            drops,
            new_sites: self.new_sites(counts),
        }
    }

    fn new_sites(&self, counts: &Counts) -> Vec<NewSite> {
        let empty = BTreeMap::new();
        counts
            .0
            .iter()
            .flat_map(|(krate, lints)| lints.iter().map(move |(lint, sites)| (krate, lint, sites)))
            .flat_map(|(krate, lint, sites)| {
                let known = self
                    .0
                    .get(krate)
                    .and_then(|l| l.get(lint))
                    .unwrap_or(&empty);
                sites
                    .iter()
                    .filter(|(fingerprint, n)| **n > known.get(*fingerprint).copied().unwrap_or(0))
                    .map(move |(fingerprint, _)| NewSite {
                        krate: krate.clone(),
                        lint: lint.clone(),
                        fingerprint: fingerprint.clone(),
                    })
            })
            .collect()
    }
}

pub(crate) fn rises(before: &LintCounts, after: &LintCounts) -> Vec<Change> {
    let empty = BTreeMap::new();
    let mut rises = Vec::new();
    for (krate, lints) in after {
        let allowed = before.get(krate).unwrap_or(&empty);
        for (lint, &now) in lints {
            let limit = allowed.get(lint).copied().unwrap_or(0);
            if now > limit {
                rises.push(change(krate, lint, limit, now));
            }
        }
    }
    rises
}

pub(crate) fn lint_counts_of_json(text: &str, what: &str) -> Result<LintCounts, RatchetError> {
    let parse = |source| RatchetError::Parse {
        what: what.to_owned(),
        source,
    };
    let raw: BTreeMap<String, BTreeMap<String, Recorded>> =
        serde_json::from_str(text).map_err(parse)?;
    Ok(raw
        .into_iter()
        .map(|(krate, lints)| {
            let lints = lints
                .into_iter()
                .map(|(lint, recorded)| match recorded {
                    Recorded::Count(n) => (lint, n),
                    Recorded::Sites(sites) => (lint, sites.values().sum()),
                })
                .collect();
            (krate, lints)
        })
        .collect())
}

fn lint_counts(tally: &Tally) -> LintCounts {
    tally
        .iter()
        .map(|(krate, lints)| {
            let lints = lints
                .iter()
                .map(|(lint, sites)| (lint.clone(), sites.values().sum()))
                .collect();
            (krate.clone(), lints)
        })
        .collect()
}

fn change(krate: &str, lint: &str, allowed: u64, now: u64) -> Change {
    Change {
        krate: krate.to_owned(),
        lint: lint.to_owned(),
        allowed,
        now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tally(sites: &[(&str, u64)]) -> Tally {
        let lint = sites.iter().map(|(fp, n)| ((*fp).to_owned(), *n)).collect();
        BTreeMap::from([(
            "app".to_owned(),
            BTreeMap::from([("clippy::unwrap_used".to_owned(), lint)]),
        )])
    }

    fn all() -> Selection {
        Selection::Workspace("test".to_owned())
    }

    #[test]
    fn new_fingerprint_fails_even_when_the_count_is_unchanged() {
        let baseline = Baseline(tally(&[("a.rs#1", 1)]));
        let verdict = baseline.compare(&Counts(tally(&[("a.rs#2", 1)])), &all());
        assert!(verdict.rises.is_empty());
        assert_eq!(verdict.new_sites.len(), 1);
        assert!(!verdict.passes());
    }

    #[test]
    fn same_fingerprints_pass() {
        let baseline = Baseline(tally(&[("a.rs#1", 2)]));
        assert!(
            baseline
                .compare(&Counts(tally(&[("a.rs#1", 2)])), &all())
                .passes()
        );
    }

    #[test]
    fn update_refuses_a_rise_without_allow_raise() {
        let baseline = Baseline(tally(&[("a.rs#1", 1)]));
        let counts = Counts(tally(&[("a.rs#1", 1), ("a.rs#2", 1)]));
        let (written, rises) = baseline.updated(&counts, &all(), false);
        assert!(written.is_none());
        assert_eq!(rises.len(), 1);
    }

    #[test]
    fn update_raises_with_allow_raise_and_reports_it() {
        let baseline = Baseline(tally(&[("a.rs#1", 1)]));
        let counts = Counts(tally(&[("a.rs#1", 2)]));
        let (written, rises) = baseline.updated(&counts, &all(), true);
        assert_eq!(rises.len(), 1);
        assert_eq!(
            written.map(|b| b.lint_counts()["app"]["clippy::unwrap_used"]),
            Some(2)
        );
    }

    #[test]
    fn update_lowers_without_allow_raise() {
        let baseline = Baseline(tally(&[("a.rs#1", 2)]));
        let (written, rises) = baseline.updated(&Counts(tally(&[("a.rs#1", 1)])), &all(), false);
        assert!(rises.is_empty());
        assert!(written.is_some());
    }

    #[test]
    fn baseline_raised_since_reference_is_detected() {
        let before = lint_counts_of_json(r#"{"app":{"clippy::unwrap_used":1}}"#, "ref").ok();
        let after = Baseline::parse(r#"{"app":{"clippy::unwrap_used":{"a.rs#1":2}}}"#, "now")
            .map(|b| b.lint_counts())
            .ok();
        let (Some(before), Some(after)) = (before, after) else {
            panic!("fixtures parse");
        };
        assert_eq!(rises(&before, &after).len(), 1);
        assert!(rises(&after, &before).is_empty());
    }
}
