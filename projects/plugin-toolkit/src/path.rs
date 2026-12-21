//! Lexical path helpers: they never touch the filesystem or follow symlinks,
//! so trust boundaries must use [`crate::host_paths::canonical_in_roots`].

/// Expand a leading `~/` to the user's `$HOME` directory. If `$HOME` is
/// unset, the tilde is replaced with an empty string.
#[must_use]
pub fn expand_tilde(path: &str) -> String {
    path.strip_prefix("~/").map_or_else(
        || path.to_owned(),
        |rest| {
            let home = crate::process_env::var("HOME").unwrap_or_default();
            format!("{home}/{rest}")
        },
    )
}

pub use ::utils::path::{is_executable_file, resolve_bin, which};

#[must_use]
pub fn segments(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect()
}

fn join(rooted: bool, parts: &[&str]) -> String {
    let joined = parts.join("/");
    if rooted { format!("/{joined}") } else { joined }
}

#[must_use]
pub fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for c in segments(path) {
        if c == ".." {
            out.pop()?;
        } else {
            out.push(c);
        }
    }
    Some(join(path.starts_with('/'), &out))
}

#[must_use]
pub fn normalize_saturating(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for c in segments(path) {
        if c == ".." {
            out.pop();
        } else {
            out.push(c);
        }
    }
    Some(join(true, &out))
}

/// False on any `..`; deny-list checks use [`may_be_under`].
#[must_use]
pub fn contained_under(path: &str, root: &str) -> bool {
    let rooted = root.starts_with('/');
    if path.starts_with('/') != rooted {
        return false;
    }
    let (p, r) = (segments(path), segments(root));
    if r.is_empty() && !rooted {
        return false;
    }
    !p.contains(&"..") && !r.contains(&"..") && p.starts_with(&r)
}

/// Lexical only: `..` after a symlink resolves differently on disk, so this is
/// never a trust boundary; use [`crate::host_paths::canonical_in_roots`].
#[must_use]
pub fn contained_under_normalized(path: &str, root: &str) -> bool {
    match (normalize_saturating(path), normalize_saturating(root)) {
        (Some(p), Some(r)) => segments(&p).starts_with(&segments(&r)),
        _ => false,
    }
}

/// True whenever `path` could resolve under `root`: any `..` in either input
/// counts as a match, so a deny-list fails closed.
#[must_use]
pub fn may_be_under(path: &str, root: &str) -> bool {
    let dotdot = |s: &str| segments(s).contains(&"..");
    dotdot(path) || dotdot(root) || contained_under(path, root)
}

/// False on any `..`; deny-list checks use [`may_be_under`].
#[must_use]
pub fn overlaps(a: &str, b: &str) -> bool {
    contained_under(a, b) || contained_under(b, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_only_touches_leading_tilde_slash() {
        assert_eq!(expand_tilde("/abs/~/x"), "/abs/~/x");
        assert_eq!(expand_tilde("~user/x"), "~user/x");
        assert!(expand_tilde("~/x").ends_with("/x"));
    }

    #[test]
    fn segments_drops_empty_and_dot() {
        assert_eq!(segments("//a/./b//"), vec!["a", "b"]);
        assert_eq!(segments("a/../b"), vec!["a", "..", "b"]);
        assert!(segments("/").is_empty());
        assert!(segments("").is_empty());
    }

    #[test]
    fn normalize_is_strict_about_climbing() {
        assert_eq!(normalize("/a//b/./c/../d/").as_deref(), Some("/a/b/d"));
        assert_eq!(normalize("/a/..").as_deref(), Some("/"));
        assert_eq!(normalize("/").as_deref(), Some("/"));
        assert_eq!(normalize("/../etc"), None);
        assert_eq!(normalize("/a/../../etc"), None);
        assert_eq!(normalize("a/./b/../c").as_deref(), Some("a/c"));
        assert_eq!(normalize("../a"), None);
        assert_eq!(normalize(".").as_deref(), Some(""));
    }

    #[test]
    fn normalize_saturating_clamps_at_root() {
        assert_eq!(normalize_saturating("/../etc").as_deref(), Some("/etc"));
        assert_eq!(
            normalize_saturating("/a/../../b//c/").as_deref(),
            Some("/b/c")
        );
        assert_eq!(normalize_saturating("/").as_deref(), Some("/"));
        assert_eq!(normalize_saturating("a/b"), None);
        assert_eq!(normalize_saturating(""), None);
    }

    #[test]
    fn contained_under_compares_whole_components() {
        assert!(contained_under("/a/b", "/a/b"));
        assert!(contained_under("/a/b/c", "/a/b"));
        assert!(!contained_under("/a/bc", "/a/b"));
        assert!(!contained_under("/mnt/database", "/mnt/data"));
        assert!(contained_under("/a/b/", "/a/b"));
        assert!(contained_under("/a/b", "/a/b/"));
        assert!(contained_under("//a//b/c", "/a/b"));
        assert!(contained_under("/anything", "/"));
    }

    #[test]
    fn contained_under_rejects_any_parent_dir() {
        assert!(!contained_under("/a/b/../../etc", "/a/b"));
        assert!(!contained_under("/a/b/c/..", "/a/b"));
        assert!(!contained_under("/a/b", "/a/b/.."));
    }

    #[test]
    fn contained_under_handles_relative_inputs() {
        assert!(contained_under("a/b", "a"));
        assert!(!contained_under("a/b", "/a"));
        assert!(!contained_under("/a/b", "a"));
        assert!(!contained_under("ab", "a"));
    }

    #[test]
    fn contained_under_normalized_resolves_dots_first() {
        assert!(contained_under_normalized("/a/b/../b/c", "/a/b"));
        assert!(!contained_under_normalized("/a/b/../../etc", "/a/b"));
        assert!(contained_under_normalized("/../a/b", "/a"));
        assert!(!contained_under_normalized("/a/bc", "/a/b"));
        assert!(contained_under_normalized("/a/b/", "//a/b"));
        assert!(!contained_under_normalized("a/b", "a"));
        assert!(!contained_under_normalized("/a/b", "a"));
    }

    #[test]
    fn overlaps_is_symmetric_containment() {
        assert!(overlaps("/mnt/a", "/mnt/a/b"));
        assert!(overlaps("/mnt/a/b", "/mnt/a"));
        assert!(overlaps("/mnt/a/", "/mnt/a"));
        assert!(!overlaps("/mnt/a", "/mnt/ab"));
        assert!(!overlaps("/mnt/a/../b", "/mnt/b"));
    }

    #[test]
    fn empty_or_dot_relative_root_contains_nothing() {
        for root in ["", "."] {
            assert!(!contained_under("a", root), "{root:?}");
            assert!(!contained_under("", root), "{root:?}");
            assert!(!contained_under_normalized("a", root), "{root:?}");
            assert!(!may_be_under("a", root), "{root:?}");
            assert!(!overlaps("a", root), "{root:?}");
        }
    }

    #[test]
    fn nul_and_unicode_forms_compare_bytewise() {
        assert!(!contained_under("/a\0/b", "/a"));
        assert!(!contained_under("/a/b", "/a\0"));
        assert!(!contained_under("/caf\u{e9}/x", "/cafe\u{301}"));
        assert!(!contained_under("/cafe\u{301}/x", "/caf\u{e9}"));
    }

    #[test]
    fn contained_under_normalized_resolves_dots_in_root() {
        assert!(contained_under_normalized("/a/c/d", "/a/b/../c"));
        assert!(!contained_under_normalized("/a/b/d", "/a/b/../c"));
        assert!(contained_under_normalized("/etc/x", "/../etc"));
    }

    #[test]
    fn may_be_under_fails_closed_for_deny_lists() {
        assert!(!contained_under("/srv/../etc", "/etc"));
        assert!(may_be_under("/srv/../etc", "/etc"));
        assert!(may_be_under("/srv/x", "/srv/../etc"));
        assert!(may_be_under("/etc/passwd", "/etc"));
        assert!(may_be_under("/etc", "/etc/"));
        assert!(!may_be_under("/etcetera", "/etc"));
        assert!(!may_be_under("/srv/x", "/etc"));
    }
}
