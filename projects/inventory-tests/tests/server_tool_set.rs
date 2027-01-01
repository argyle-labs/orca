use std::collections::BTreeSet;

use orca_server as _;

const EXPECTED_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/server_tool_names"
);

fn expected_names() -> std::io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(EXPECTED_DIR)? {
        let text = std::fs::read_to_string(entry?.path())?;
        names.extend(
            text.lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(names)
}

#[test]
fn the_server_links_every_tool_hosting_crate() -> std::io::Result<()> {
    let linked: BTreeSet<String> = dispatch::names().into_iter().map(str::to_owned).collect();
    let expected = expected_names()?;
    let missing: Vec<&String> = expected.difference(&linked).collect();
    let unexpected: Vec<&String> = linked.difference(&expected).collect();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "tool set drifted from fixtures/server_tool_names/<domain>.txt\nmissing: {missing:?}\nunexpected: {unexpected:?}"
    );
    Ok(())
}
