use std::cmp::Ordering;

#[must_use]
pub fn extract(out: &str) -> Option<&str> {
    let tokens = || {
        out.split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
    };
    let leading = |t: &&str| {
        let t = t.strip_prefix('v').unwrap_or(t);
        t.starts_with(|c: char| c.is_ascii_digit())
    };
    tokens()
        .find(leading)
        .or_else(|| tokens().find(|t| t.chars().any(|c| c.is_ascii_digit())))
        .map(|t| t.strip_prefix('v').unwrap_or(t))
}

fn core(v: &str) -> &str {
    let v = v.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    v.split(['-', '+']).next().unwrap_or("")
}

#[must_use]
pub fn parse_triple(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = core(v).split('.').map(|n| n.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

#[must_use]
pub fn parse_numeric(v: &str) -> Vec<u64> {
    core(v).split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

#[must_use]
pub fn below(version: &str, minimum: &str) -> bool {
    let (a, b) = (parse_numeric(version), parse_numeric(minimum));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        match x.cmp(&y) {
            Ordering::Less => return true,
            Ordering::Greater => return false,
            Ordering::Equal => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_finds_first_digit_token_and_strips_v() {
        assert_eq!(extract("gitea-runner version v4.1.0"), Some("4.1.0"));
        assert_eq!(extract("act_runner version v0.2.11"), Some("0.2.11"));
        assert_eq!(extract("rclone v1.75.1\n- os/version: x"), Some("1.75.1"));
        assert_eq!(extract("1.2.3"), Some("1.2.3"));
        assert_eq!(extract("Docker version 24.0.7, build x"), Some("24.0.7"));
        assert_eq!(extract("x86_64 v1.2"), Some("1.2"));
        assert_eq!(extract("(v2.3.4)"), Some("2.3.4"));
        assert_eq!(extract("build x86_64"), Some("x86_64"));
        assert_eq!(
            extract("Plex Media Server 1.40.2.8395-c67dce28e"),
            Some("1.40.2.8395-c67dce28e")
        );
        assert_eq!(extract("no version here"), None);
        assert_eq!(extract(""), None);
    }

    #[test]
    fn parse_triple_drops_pre_and_build() {
        assert_eq!(parse_triple("1.75.1"), Some((1, 75, 1)));
        assert_eq!(parse_triple("v1.75.1-beta.2+abc"), Some((1, 75, 1)));
        assert_eq!(parse_triple("1.2.3+build"), Some((1, 2, 3)));
        assert_eq!(parse_triple("1.2.3.4"), Some((1, 2, 3)));
        assert_eq!(parse_triple("1.2"), None);
        assert_eq!(parse_triple("1.x.3"), None);
        assert_eq!(parse_triple(""), None);
    }

    #[test]
    fn parse_numeric_is_lenient() {
        assert_eq!(parse_numeric("1.40.2.8395-c67dce28e"), vec![1, 40, 2, 8395]);
        assert_eq!(parse_numeric("1.x.3"), vec![1, 0, 3]);
        assert_eq!(parse_numeric("v2.0+meta"), vec![2, 0]);
        assert_eq!(parse_numeric(""), vec![0]);
    }

    #[test]
    fn below_compares_numeric_components() {
        assert!(below("1.40.0", "1.41.0"));
        assert!(below("1.9.0", "1.10.0"));
        assert!(!below("1.41.0", "1.41.0"));
        assert!(!below("2.0", "1.99.99"));
        assert!(below("1.40.2.8395-abc", "1.41"));
    }

    #[test]
    fn below_treats_missing_components_as_zero() {
        assert!(!below("1.2", "1.2.0"));
        assert!(!below("1.2.0", "1.2"));
        assert!(below("1.2", "1.2.1"));
    }
}
