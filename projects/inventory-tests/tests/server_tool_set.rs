use std::collections::BTreeSet;

use orca_server as _;

const EXPECTED: &str = include_str!("fixtures/server_tool_names.txt");

#[test]
fn the_server_links_every_tool_hosting_crate() {
    let linked: BTreeSet<&str> = dispatch::names().into_iter().collect();
    let expected: BTreeSet<&str> = EXPECTED.lines().filter(|l| !l.is_empty()).collect();
    let missing: Vec<&&str> = expected.difference(&linked).collect();
    let unexpected: Vec<&&str> = linked.difference(&expected).collect();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "tool set drifted from fixtures/server_tool_names.txt\nmissing: {missing:?}\nunexpected: {unexpected:?}"
    );
}
