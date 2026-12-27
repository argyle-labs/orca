pub const RELEASE_VERSION: &str = "ORCA_RELEASE_VERSION";

#[must_use]
pub fn normalize_release(raw: &str) -> Option<&str> {
    let v = raw.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    (!v.is_empty()).then_some(v)
}

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the one build-script environment read"
)]
pub fn release_version() -> Option<String> {
    let raw = std::env::var(RELEASE_VERSION).ok()?;
    normalize_release(&raw).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_version_is_trimmed_and_loses_one_leading_v() {
        assert_eq!(normalize_release(" v1.2.3 "), Some("1.2.3"));
        assert_eq!(normalize_release("1.2.3-rc.1"), Some("1.2.3-rc.1"));
        assert_eq!(normalize_release("vv1"), Some("v1"));
    }

    #[test]
    fn a_blank_release_version_is_unset() {
        assert_eq!(normalize_release(""), None);
        assert_eq!(normalize_release("  "), None);
        assert_eq!(normalize_release("v"), None);
    }
}
