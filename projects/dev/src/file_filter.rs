use std::time::UNIX_EPOCH;

use anyhow::{Result, ensure};
use utils::time::Timestamp;

use crate::file_kind::{FileKind, KindReport};

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Which entries to return.")]
pub enum EntryType {
    #[default]
    #[orca(description = "Regular files only.")]
    File,
    #[orca(description = "Directories only.")]
    Dir,
    #[orca(description = "Files and directories.")]
    Any,
}

fn timestamp_arg(raw: &str) -> Result<Timestamp, utils::time::ParseError> {
    Timestamp::parse_rfc3339(raw)
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone)]
pub struct FileFilter {
    #[arg(long)]
    #[orca(description = "Only files of at least this many bytes.")]
    pub min_size: Option<u64>,
    #[arg(long)]
    #[orca(description = "Only files of at most this many bytes.")]
    pub max_size: Option<u64>,
    #[arg(long, value_parser = timestamp_arg)]
    #[orca(description = "Only entries modified at or after this RFC 3339 instant.")]
    pub modified_after: Option<Timestamp>,
    #[arg(long, value_parser = timestamp_arg)]
    #[orca(description = "Only entries modified at or before this RFC 3339 instant.")]
    pub modified_before: Option<Timestamp>,
    #[arg(long)]
    #[orca(description = "Only files of these kinds, judged by content.")]
    pub kind: Vec<FileKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryFacts {
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<Timestamp>,
}

impl FileFilter {
    pub fn validate(&self) -> Result<()> {
        if let (Some(min), Some(max)) = (self.min_size, self.max_size) {
            ensure!(min <= max, "minSize {min} is larger than maxSize {max}");
        }
        if let (Some(after), Some(before)) = (self.modified_after, self.modified_before) {
            ensure!(
                after <= before,
                "modifiedAfter {} is later than modifiedBefore {}",
                after.to_rfc3339(),
                before.to_rfc3339()
            );
        }
        Ok(())
    }

    #[must_use]
    pub const fn wants_kind(&self) -> bool {
        !self.kind.is_empty()
    }

    #[must_use]
    pub fn admits(&self, entry_type: EntryType, facts: &EntryFacts) -> bool {
        let type_ok = match entry_type {
            EntryType::File => !facts.is_dir,
            EntryType::Dir => facts.is_dir,
            EntryType::Any => true,
        };
        let sized = self.min_size.is_some() || self.max_size.is_some();
        let size_ok = if facts.is_dir {
            !sized && !self.wants_kind()
        } else {
            self.min_size.is_none_or(|min| facts.size >= min)
                && self.max_size.is_none_or(|max| facts.size <= max)
        };
        let time_ok = facts.modified.map_or_else(
            || self.modified_after.is_none() && self.modified_before.is_none(),
            |at| {
                self.modified_after.is_none_or(|after| at >= after)
                    && self.modified_before.is_none_or(|before| at <= before)
            },
        );
        type_ok && size_ok && time_ok
    }

    #[must_use]
    pub fn admits_kind(&self, report: &KindReport) -> bool {
        !self.wants_kind() || self.kind.contains(&report.kind)
    }
}

#[must_use]
pub fn facts(entry: &ignore::DirEntry) -> Option<EntryFacts> {
    entry.metadata().ok().map(|meta| facts_of(&meta))
}

#[must_use]
pub fn facts_of(meta: &std::fs::Metadata) -> EntryFacts {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .and_then(Timestamp::from_unix_millis);
    EntryFacts {
        is_dir: meta.is_dir(),
        size: meta.len(),
        modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: u64, millis: i64) -> EntryFacts {
        EntryFacts {
            is_dir: false,
            size,
            modified: Timestamp::from_unix_millis(millis),
        }
    }

    fn at(millis: i64) -> Option<Timestamp> {
        Timestamp::from_unix_millis(millis)
    }

    #[test]
    fn size_time_and_type_bounds_are_inclusive() {
        let filter = FileFilter {
            min_size: Some(10),
            max_size: Some(20),
            modified_after: at(1_000),
            modified_before: at(2_000),
            ..FileFilter::default()
        };
        assert!(filter.admits(EntryType::File, &file(10, 1_000)));
        assert!(filter.admits(EntryType::File, &file(20, 2_000)));
        assert!(!filter.admits(EntryType::File, &file(9, 1_500)));
        assert!(!filter.admits(EntryType::File, &file(15, 2_001)));
        assert!(!filter.admits(EntryType::Dir, &file(15, 1_500)));
        let dir = EntryFacts {
            is_dir: true,
            size: 0,
            modified: at(1_500),
        };
        assert!(!filter.admits(EntryType::Any, &dir));
        assert!(FileFilter::default().admits(EntryType::Dir, &dir));
    }

    #[test]
    fn inverted_ranges_are_refused() {
        let sizes = FileFilter {
            min_size: Some(2),
            max_size: Some(1),
            ..FileFilter::default()
        };
        assert!(sizes.validate().is_err());
        let times = FileFilter {
            modified_after: at(2),
            modified_before: at(1),
            ..FileFilter::default()
        };
        assert!(times.validate().is_err());
        assert!(FileFilter::default().validate().is_ok());
    }
}
