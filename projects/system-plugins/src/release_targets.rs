pub const TARGET_TRIPLES: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "aarch64-apple-darwin",
];

#[must_use]
pub fn is_release_triple(triple: &str) -> bool {
    TARGET_TRIPLES.contains(&triple)
}

fn arch_of(triple: &str) -> Option<&str> {
    triple.split('-').next().filter(|a| !a.is_empty())
}

#[must_use]
pub fn linux_asset_candidates(build_target: &str) -> Vec<String> {
    if build_target == "unknown-target" || build_target.is_empty() {
        return Vec::new();
    }
    if !build_target.contains("-linux-") {
        return vec![build_target.to_owned()];
    }
    let Some(arch) = arch_of(build_target) else {
        return Vec::new();
    };
    let musl = format!("{arch}-unknown-linux-musl");
    let gnu = format!("{arch}-unknown-linux-gnu");
    vec![musl, gnu]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcAssetCompleteness {
    pub name: String,
    pub tag: String,
    pub missing: Vec<String>,
}

#[must_use]
pub fn missing_release_assets(
    name: &str,
    version: &str,
    present_asset_names: &[String],
) -> Vec<String> {
    let mut missing = Vec::new();
    for triple in TARGET_TRIPLES {
        let bin = format!("{name}-v{version}-{triple}");
        let sha = format!("{bin}.sha256");
        let has_bin = present_asset_names.iter().any(|a| a == &bin);
        let has_sha = present_asset_names.iter().any(|a| a == &sha);
        if !has_bin || !has_sha {
            missing.push((*triple).to_owned());
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_has_three_unique_triples() {
        assert_eq!(TARGET_TRIPLES.len(), 3);
        let mut sorted = TARGET_TRIPLES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 3, "target triples must be unique");
    }

    #[test]
    fn matrix_is_the_three_in_use_fleet_triples() {
        assert!(is_release_triple("x86_64-unknown-linux-gnu"));
        assert!(is_release_triple("x86_64-unknown-linux-musl"));
        assert!(is_release_triple("aarch64-apple-darwin"));
        assert!(!is_release_triple("aarch64-unknown-linux-gnu"));
        assert!(!is_release_triple("aarch64-unknown-linux-musl"));
        assert!(!is_release_triple("x86_64-apple-darwin"));
    }

    #[test]
    fn linux_prefers_musl_static_then_gnu() {
        assert_eq!(
            linux_asset_candidates("x86_64-unknown-linux-gnu"),
            vec![
                "x86_64-unknown-linux-musl".to_owned(),
                "x86_64-unknown-linux-gnu".to_owned(),
            ]
        );
        assert_eq!(
            linux_asset_candidates("aarch64-unknown-linux-musl"),
            vec![
                "aarch64-unknown-linux-musl".to_owned(),
                "aarch64-unknown-linux-gnu".to_owned(),
            ]
        );
    }

    #[test]
    fn darwin_resolves_to_itself_only() {
        assert_eq!(
            linux_asset_candidates("aarch64-apple-darwin"),
            vec!["aarch64-apple-darwin".to_owned()]
        );
    }

    #[test]
    fn unknown_target_yields_no_candidates() {
        assert!(linux_asset_candidates("unknown-target").is_empty());
        assert!(linux_asset_candidates("").is_empty());
    }

    #[test]
    fn missing_assets_detects_partial_release() {
        let present = vec![
            "ntfy-v0.1.0-x86_64-unknown-linux-gnu".to_owned(),
            "ntfy-v0.1.0-aarch64-unknown-linux-gnu".to_owned(),
        ];
        let missing = missing_release_assets("ntfy", "0.1.0", &present);
        assert_eq!(
            missing.len(),
            TARGET_TRIPLES.len(),
            "no triple is complete without its .sha256"
        );

        let mut full = Vec::new();
        for t in TARGET_TRIPLES {
            full.push(format!("ntfy-v0.1.0-{t}"));
            full.push(format!("ntfy-v0.1.0-{t}.sha256"));
        }
        assert!(missing_release_assets("ntfy", "0.1.0", &full).is_empty());
    }
}
