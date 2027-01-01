use std::path::Path;

fn fixtures() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
}

#[test]
fn fixture_spec_renders_the_expected_markdown() -> anyhow::Result<()> {
    let spec = std::fs::read_to_string(fixtures().join("v1.json"))?;
    let rendered = api_docs::render(&spec)?;
    let expected = api_docs::read(&fixtures().join("api"))?;
    assert_eq!(
        rendered.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (name, content) in &rendered {
        assert_eq!(Some(content), expected.get(name), "{name}");
    }
    Ok(())
}
