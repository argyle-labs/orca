use std::fmt;

use crate::EntryPoint;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Missing {
        name: &'static str,
        expected: &'static str,
        entry: EntryPoint,
    },
    Malformed {
        name: &'static str,
        expected: &'static str,
    },
    Unknown {
        name: String,
        suggestion: Option<&'static str>,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing {
                name,
                expected,
                entry,
            } => write!(
                f,
                "{name}: required by {entry} but not set (expected {expected})"
            ),
            Self::Malformed { name, expected } => {
                write!(f, "{name}: malformed value (expected {expected})")
            }
            Self::Unknown {
                name,
                suggestion: Some(close),
            } => write!(f, "{name}: unknown ORCA_* variable; did you mean {close}?"),
            Self::Unknown {
                name,
                suggestion: None,
            } => write!(f, "{name}: unknown ORCA_* variable"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvReport {
    pub problems: Vec<Problem>,
}

impl fmt::Display for EnvReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.problems.len();
        let noun = if count == 1 { "problem" } else { "problems" };
        write!(f, "environment has {count} {noun}:")?;
        for problem in &self.problems {
            write!(f, "\n  {problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for EnvReport {}

pub(crate) fn nearest<'a>(
    name: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let limit = (name.len() / 4).max(2);
    candidates
        .map(|c| (distance(name, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row.first().copied().unwrap_or(i);
        let mut previous = i + 1;
        let mut next = Vec::with_capacity(row.len());
        next.push(previous);
        for (j, cb) in b.iter().enumerate() {
            let above = row.get(j + 1).copied().unwrap_or(usize::MAX);
            let cost = usize::from(ca != *cb);
            let best = (diagonal + cost).min(above + 1).min(previous + 1);
            next.push(best);
            diagonal = above;
            previous = best;
        }
        row = next;
    }
    row.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_edits() {
        assert_eq!(distance("ORCA_HOME", "ORCA_HOME"), 0);
        assert_eq!(distance("ORCA_HOEM", "ORCA_HOME"), 2);
        assert_eq!(distance("ORCA_HTPP_PORT", "ORCA_HTTP_PORT"), 1);
        assert_eq!(distance("", "abc"), 3);
    }

    #[test]
    fn nearest_picks_the_closest_within_reach() {
        let names = ["ORCA_HOME", "ORCA_HTTP_PORT", "ORCA_HTTPS_PORT"];
        assert_eq!(
            nearest("ORCA_HTTP_PROT", names.into_iter()),
            Some("ORCA_HTTP_PORT")
        );
        assert_eq!(nearest("ORCA_ZZZZZZZZZZZZZ", names.into_iter()), None);
    }
}
