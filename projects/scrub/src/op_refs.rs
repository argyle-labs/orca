use crate::REDACTED;

#[must_use]
pub fn redact_op_refs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("op://") {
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

    #[test]
    fn op_references_are_redacted_up_to_a_delimiter() {
        assert_eq!(
            redact_op_refs("token=op://orca/gitea/token and \"op://v/i/f\" done"),
            format!("token={REDACTED} and \"{REDACTED}\" done")
        );
        assert_eq!(redact_op_refs("op://x"), REDACTED);
        assert_eq!(redact_op_refs("plain"), "plain");
    }
}
