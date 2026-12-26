use crate::MediaIdentity;
use crate::identity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[must_use]
pub fn identity_key(id: &MediaIdentity) -> String {
    let mut ext: Vec<String> = id
        .external_ids
        .iter()
        .map(|e| {
            let c = identity::canonicalize(e);
            format!("{}:{}", c.source, c.id)
        })
        .collect();
    if !ext.is_empty() {
        ext.sort();
        return ext.remove(0);
    }
    if let Some(s) = &id.series
        && let Some(seq) = &s.sequence
    {
        return format!(
            "series:{}#{}",
            s.name.trim().to_lowercase(),
            seq.trim().to_lowercase()
        );
    }
    format!(
        "title:{}|{}",
        id.title.trim().to_lowercase(),
        id.year.map(|y| y.to_string()).unwrap_or_default()
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffResult {
    pub new_gaps: Vec<MediaIdentity>,
    pub current_keys: Vec<String>,
}

#[must_use]
pub fn diff_new_gaps(
    current_gaps: &[MediaIdentity],
    already_requested: &BTreeSet<String>,
) -> DiffResult {
    let mut new_gaps = Vec::new();
    let mut current_keys = Vec::with_capacity(current_gaps.len());
    for g in current_gaps {
        let k = identity_key(g);
        if !already_requested.contains(&k) {
            new_gaps.push(g.clone());
        }
        current_keys.push(k);
    }
    DiffResult {
        new_gaps,
        current_keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExternalId, SeriesRef};

    fn isbn(title: &str, isbn: &str) -> MediaIdentity {
        MediaIdentity {
            title: title.into(),
            year: None,
            external_ids: vec![ExternalId {
                source: "isbn".into(),
                id: isbn.into(),
            }],
            series: None,
        }
    }

    #[test]
    fn key_is_canonical_across_id_formats() {
        let a = isbn("Dune", "9780441172719");
        let b = isbn("dune", "978-0-441-17271-9");
        assert_eq!(identity_key(&a), identity_key(&b));
    }

    #[test]
    fn key_falls_back_to_series_then_title() {
        let s = MediaIdentity {
            title: "Words of Radiance".into(),
            year: None,
            external_ids: vec![],
            series: Some(SeriesRef {
                name: "Stormlight".into(),
                sequence: Some("2".into()),
            }),
        };
        assert_eq!(identity_key(&s), "series:stormlight#2");
        let t = MediaIdentity {
            title: "Loose".into(),
            year: Some(2020),
            external_ids: vec![],
            series: None,
        };
        assert_eq!(identity_key(&t), "title:loose|2020");
    }

    #[test]
    fn only_new_gaps_are_returned() {
        let gaps = vec![isbn("A", "1"), isbn("B", "2"), isbn("C", "3")];
        let mut seen = BTreeSet::new();
        seen.insert(identity_key(&isbn("B", "2")));
        let r = diff_new_gaps(&gaps, &seen);
        let titles: Vec<_> = r.new_gaps.iter().map(|g| g.title.clone()).collect();
        assert_eq!(titles, vec!["A".to_owned(), "C".to_owned()]);
        assert_eq!(r.current_keys.len(), 3);
    }

    #[test]
    fn filled_gap_drops_from_persisted_set_and_can_requeue() {
        let run1 = diff_new_gaps(&[isbn("A", "1"), isbn("B", "2")], &BTreeSet::new());
        assert_eq!(run1.new_gaps.len(), 2);
        let seen: BTreeSet<String> = run1.current_keys.into_iter().collect();

        let run2 = diff_new_gaps(&[isbn("B", "2")], &seen);
        assert!(run2.new_gaps.is_empty());
        let seen2: BTreeSet<String> = run2.current_keys.into_iter().collect();

        let run3 = diff_new_gaps(&[isbn("A", "1"), isbn("B", "2")], &seen2);
        let titles: Vec<_> = run3.new_gaps.iter().map(|g| g.title.clone()).collect();
        assert_eq!(titles, vec!["A".to_owned()]);
    }

    #[test]
    fn no_gaps_is_empty_diff() {
        let r = diff_new_gaps(&[], &BTreeSet::new());
        assert!(r.new_gaps.is_empty());
        assert!(r.current_keys.is_empty());
    }
}
