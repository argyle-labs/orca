use std::path::Path;

fn fixtures() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
}

#[test]
fn fixture_spec_renders_the_expected_markdown() -> anyhow::Result<()> {
    let spec = std::fs::read_to_string(fixtures().join("v1.json"))?;
    let rendered = api_docs::render(&spec)?;
    let expected = api_docs::read(&fixtures().join("expected"))?;
    assert_eq!(
        rendered.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (name, content) in &rendered {
        assert_eq!(Some(content), expected.get(name), "{name}");
    }
    Ok(())
}

#[test]
fn committed_docs_match_the_committed_spec() -> anyhow::Result<()> {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let spec = std::fs::read_to_string(root.join("openapi.json"))?;
    let rendered = api_docs::render(&spec)?;
    let committed = api_docs::read(&root.join("docs/api"))?;
    assert!(
        rendered == committed,
        "docs/api is out of date with openapi.json; run `orca openapi docs`"
    );
    Ok(())
}
