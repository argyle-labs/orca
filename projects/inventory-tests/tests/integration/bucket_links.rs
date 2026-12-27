use std::collections::BTreeSet;
use std::path::Path;

const NON_BUCKET_DEV_DEPS: &[&str] = &[
    "anyhow",
    "async-trait",
    "clap",
    "contract",
    "derive",
    "dispatch",
    "inventory",
    "tempfile",
    "tokio",
    "utils",
];

fn bucket_dev_deps(manifest: &str) -> BTreeSet<String> {
    manifest
        .lines()
        .skip_while(|line| line.trim() != "[dev-dependencies]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once(" = "))
        .map(|(name, _)| name.trim())
        .filter(|name| !NON_BUCKET_DEV_DEPS.contains(name))
        .map(|name| name.replace('-', "_"))
        .collect()
}

fn side_effect_imports(main_rs: &str) -> BTreeSet<String> {
    main_rs
        .lines()
        .filter_map(|line| line.strip_prefix("use "))
        .filter_map(|rest| rest.strip_suffix(" as _;"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_bucket_dev_dependency_is_linked_into_the_binary() -> anyhow::Result<()> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(crate_dir.join("Cargo.toml"))?;
    let main_rs = std::fs::read_to_string(crate_dir.join("tests/integration/main.rs"))?;
    let buckets = bucket_dev_deps(&manifest);
    let linked = side_effect_imports(&main_rs);
    assert!(buckets.len() > 20, "bucket dev-deps not found: {buckets:?}");
    let unlinked: Vec<_> = buckets.difference(&linked).collect();
    assert!(
        unlinked.is_empty(),
        "add `use <crate> as _;` to tests/integration/main.rs for: {unlinked:?}"
    );
    let stray: Vec<_> = linked.difference(&buckets).collect();
    assert!(
        stray.is_empty(),
        "side-effect imports without a dev-dependency: {stray:?}"
    );
    Ok(())
}
