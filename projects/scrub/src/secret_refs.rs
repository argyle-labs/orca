use std::collections::BTreeSet;

use crate::REDACTED;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemeSet {
    prefixes: BTreeSet<String>,
}

impl SchemeSet {
    pub fn new(schemes: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        Self {
            prefixes: schemes
                .into_iter()
                .map(|s| s.as_ref().trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .map(|s| format!("{s}://"))
                .collect(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }

    fn earliest(&self, text: &str) -> Option<usize> {
        let lower = text.to_ascii_lowercase();
        self.prefixes
            .iter()
            .flat_map(|prefix| lower.match_indices(prefix.as_str()).map(|(at, _)| at))
            .filter(|&at| starts_a_scheme(&lower, at))
            .min()
    }
}

fn starts_a_scheme(text: &str, at: usize) -> bool {
    text.get(..at)
        .and_then(|before| before.chars().next_back())
        .is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
}

#[must_use]
pub fn secret_refs(text: &str, schemes: &SchemeSet) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = schemes.earliest(rest) {
        out.push_str(rest.get(..at).unwrap_or_default());
        out.push_str(REDACTED);
        let reference = rest.get(at..).unwrap_or_default();
        let end = reference
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
            .unwrap_or(reference.len());
        rest = reference.get(end..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schemes() -> SchemeSet {
        SchemeSet::new(["test", "vault-x"])
    }

    #[test]
    fn registered_references_are_redacted_up_to_a_delimiter() {
        assert_eq!(
            secret_refs(
                "token=test://vault/item/field and \"vault-x://a/b\" done",
                &schemes()
            ),
            format!("token={REDACTED} and \"{REDACTED}\" done")
        );
        assert_eq!(secret_refs("TEST://x", &schemes()), REDACTED);
    }

    #[test]
    fn unregistered_schemes_and_embedded_names_are_left_alone() {
        let text = "https://example.com contest://x mytest://y";
        assert_eq!(secret_refs(text, &schemes()), text);
        assert_eq!(secret_refs("test://x", &SchemeSet::default()), "test://x");
    }

    #[test]
    fn blank_schemes_are_ignored() {
        assert!(SchemeSet::new(["", "  "]).is_empty());
    }
}
