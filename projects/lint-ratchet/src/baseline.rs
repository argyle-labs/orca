use std::collections::BTreeMap;
use std::path::Path;

use crate::clippy::Counts;
use crate::error::RatchetError;
use crate::scope::CrateSelection;

pub(crate) type Tally = BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>;
pub(crate) type LintCounts = BTreeMap<String, BTreeMap<String, u64>>;
type Platforms = BTreeMap<String, Tally>;

#[derive(Debug, Default)]
pub(crate) struct Baseline {
    os: String,
    platforms: Platforms,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[serde(untagged)]
enum Layout<T> {
    Flat(T),
    PerOs(BTreeMap<String, T>),
}

#[derive(Debug)]
pub(crate) struct BaselineChange {
    pub(crate) krate: String,
    pub(crate) lint: String,
    pub(crate) allowed: u64,
    pub(crate) now: u64,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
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
pub(crate) struct Comparison {
    pub(crate) rises: Vec<BaselineChange>,
    pub(crate) drops: Vec<BaselineChange>,
    pub(crate) new_sites: Vec<NewSite>,
}

impl Comparison {
    pub(crate) const fn passes(&self) -> bool {
        self.rises.is_empty() && self.drops.is_empty() && self.new_sites.is_empty()
    }
}

impl Baseline {
    pub(crate) fn read(path: &Path, os: &str) -> Result<Self, RatchetError> {
        if !path.exists() {
            return Ok(Self {
                os: os.to_owned(),
                platforms: Platforms::new(),
            });
        }
        let text = std::fs::read_to_string(path).map_err(|source| RatchetError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&text, &path.display().to_string(), os)
    }

    fn parse(text: &str, what: &str, os: &str) -> Result<Self, RatchetError> {
        let layout = serde_json::from_str(text).map_err(|source| RatchetError::Parse {
            what: what.to_owned(),
            source,
        })?;
        let platforms = match layout {
            Layout::Flat(tally) => Platforms::from([(os.to_owned(), tally)]),
            Layout::PerOs(platforms) => platforms,
        };
        Ok(Self {
            os: os.to_owned(),
            platforms,
        })
    }

    fn current(&self) -> Option<&Tally> {
        self.platforms.get(&self.os)
    }

    pub(crate) fn write(&self, path: &Path) -> Result<(), RatchetError> {
        let mut text = serde_json::to_string_pretty(&self.platforms).map_err(|source| {
            RatchetError::Parse {
                what: path.display().to_string(),
                source,
            }
        })?;
        text.push('\n');
        std::fs::write(path, text).map_err(|source| RatchetError::Write {
            path: path.to_path_buf(),
            source,
        })
    }

    pub(crate) fn lint_counts(&self) -> LintCounts {
        self.current().map(lint_counts).unwrap_or_default()
    }

    pub(crate) fn updated(
        mut self,
        counts: &Counts,
        selection: &CrateSelection,
        allow_raise: bool,
    ) -> (Option<Self>, Vec<BaselineChange>) {
        let selected: Tally = counts
            .0
            .iter()
            .filter(|(krate, _)| selection.includes(krate))
            .map(|(krate, lints)| (krate.clone(), lints.clone()))
            .collect();
        let rises = rises(&self.lint_counts(), &lint_counts(&selected));
        if !rises.is_empty() && !allow_raise {
            return (None, rises);
        }
        let tally = self.platforms.entry(self.os.clone()).or_default();
        tally.retain(|krate, _| !selection.includes(krate));
        tally.extend(selected);
        (Some(self), rises)
    }

    pub(crate) fn compare(&self, counts: &Counts, selection: &CrateSelection) -> Comparison {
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
        Comparison {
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
                    .current()
                    .and_then(|t| t.get(krate))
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

pub(crate) fn rises(before: &LintCounts, after: &LintCounts) -> Vec<BaselineChange> {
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

pub(crate) fn lint_counts_of_json(
    text: &str,
    what: &str,
    os: &str,
) -> Result<Option<LintCounts>, RatchetError> {
    let parse = |source| RatchetError::Parse {
        what: what.to_owned(),
        source,
    };
    let raw = match serde_json::from_str(text).map_err(parse)? {
        Layout::<BTreeMap<String, BTreeMap<String, Recorded>>>::Flat(_) => return Ok(None),
        Layout::PerOs(mut platforms) => match platforms.remove(os) {
            Some(raw) => raw,
            None => return Ok(None),
        },
    };
    Ok(Some(
        raw.into_iter()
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
            .collect(),
    ))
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

fn change(krate: &str, lint: &str, allowed: u64, now: u64) -> BaselineChange {
    BaselineChange {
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

    fn baseline(sites: &[(&str, u64)]) -> Baseline {
        Baseline {
            os: "linux".to_owned(),
            platforms: Platforms::from([("linux".to_owned(), tally(sites))]),
        }
    }

    fn all() -> CrateSelection {
        CrateSelection::Workspace("test".to_owned())
    }

    #[test]
    fn new_fingerprint_fails_even_when_the_count_is_unchanged() {
        let baseline = baseline(&[("a.rs#1", 1)]);
        let verdict = baseline.compare(&Counts(tally(&[("a.rs#2", 1)])), &all());
        assert!(verdict.rises.is_empty());
        assert_eq!(verdict.new_sites.len(), 1);
        assert!(!verdict.passes());
    }

    #[test]
    fn same_fingerprints_pass() {
        let baseline = baseline(&[("a.rs#1", 2)]);
        assert!(
            baseline
                .compare(&Counts(tally(&[("a.rs#1", 2)])), &all())
                .passes()
        );
    }

    #[test]
    fn update_refuses_a_rise_without_allow_raise() {
        let baseline = baseline(&[("a.rs#1", 1)]);
        let counts = Counts(tally(&[("a.rs#1", 1), ("a.rs#2", 1)]));
        let (written, rises) = baseline.updated(&counts, &all(), false);
        assert!(written.is_none());
        assert_eq!(rises.len(), 1);
    }

    #[test]
    fn update_raises_with_allow_raise_and_reports_it() {
        let baseline = baseline(&[("a.rs#1", 1)]);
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
        let baseline = baseline(&[("a.rs#1", 2)]);
        let (written, rises) = baseline.updated(&Counts(tally(&[("a.rs#1", 1)])), &all(), false);
        assert!(rises.is_empty());
        assert!(written.is_some());
    }

    #[test]
    fn crate_scoped_update_leaves_unselected_crates_seen_in_the_json_untouched() {
        let baseline = baseline(&[("a.rs#1", 3)]);
        let mut counts = tally(&[("a.rs#1", 1)]);
        counts.insert("lib".to_owned(), BTreeMap::new());
        let only_lib = CrateSelection::Crates(std::collections::BTreeSet::from(["lib".to_owned()]));
        let (written, rises) = baseline.updated(&Counts(counts), &only_lib, false);
        assert!(rises.is_empty());
        assert_eq!(
            written.map(|b| b.lint_counts()["app"]["clippy::unwrap_used"]),
            Some(3)
        );
    }

    #[test]
    fn baseline_raised_since_reference_is_detected() {
        let before = lint_counts_of_json(
            r#"{"linux":{"app":{"clippy::unwrap_used":{"a.rs#1":1}}}}"#,
            "ref",
            "linux",
        )
        .ok()
        .flatten();
        let after = Baseline::parse(
            r#"{"linux":{"app":{"clippy::unwrap_used":{"a.rs#1":2}}}}"#,
            "now",
            "linux",
        )
        .map(|b| b.lint_counts())
        .ok();
        let (Some(before), Some(after)) = (before, after) else {
            panic!("fixtures parse");
        };
        assert_eq!(rises(&before, &after).len(), 1);
        assert!(rises(&after, &before).is_empty());
    }

    #[test]
    fn flat_baseline_is_read_as_the_current_os() {
        let parsed = Baseline::parse(
            r#"{"app":{"clippy::unwrap_used":{"a.rs#1":2}}}"#,
            "old",
            "macos",
        )
        .ok()
        .map(|b| b.lint_counts()["app"]["clippy::unwrap_used"]);
        assert_eq!(parsed, Some(2));
    }

    #[test]
    fn check_reads_only_the_current_os() {
        let text = r#"{"linux":{"app":{"clippy::unwrap_used":{"a.rs#1":3}}},"macos":{"app":{"clippy::unwrap_used":{"a.rs#1":1}}}}"#;
        let Ok(mac) = Baseline::parse(text, "now", "macos") else {
            panic!("fixture parses");
        };
        assert!(
            mac.compare(&Counts(tally(&[("a.rs#1", 1)])), &all())
                .passes()
        );
        let Ok(Some(linux)) = lint_counts_of_json(text, "ref", "linux") else {
            panic!("fixture parses");
        };
        assert_eq!(linux["app"]["clippy::unwrap_used"], 3);
    }

    #[test]
    fn update_rewrites_only_the_current_os() {
        let mut other = baseline(&[("a.rs#1", 5)]);
        other.os = "macos".to_owned();
        other
            .platforms
            .insert("macos".to_owned(), tally(&[("a.rs#1", 1)]));
        let (written, _) = other.updated(&Counts(Tally::new()), &all(), false);
        let Some(written) = written else {
            panic!("a drop is written");
        };
        assert_eq!(
            written.platforms["linux"]["app"]["clippy::unwrap_used"]["a.rs#1"],
            5
        );
        assert!(!written.platforms["macos"].contains_key("app"));
    }

    #[test]
    fn reference_without_the_current_os_is_not_comparable() {
        let counts = lint_counts_of_json(
            r#"{"linux":{"app":{"clippy::unwrap_used":{"a.rs#1":1}}}}"#,
            "ref",
            "macos",
        );
        assert!(counts.is_ok_and(|c| c.is_none()));
    }

    #[test]
    fn flat_reference_is_not_comparable() {
        let counts = lint_counts_of_json(r#"{"app":{"clippy::unwrap_used":1}}"#, "ref", "linux");
        assert!(counts.is_ok_and(|c| c.is_none()));
    }
}
