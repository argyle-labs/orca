use std::path::PathBuf;

const PLEX_SPEC_URL: &str =
    "https://raw.githubusercontent.com/LukeHagar/plex-api-spec/main/plex-api-spec.yaml";

fn fixture_path() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/plex-api-spec.yaml"
    ))
}

fn load_fixture() -> anyhow::Result<String> {
    let path = fixture_path();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        return Ok(raw);
    }
    let raw = reqwest::blocking::get(PLEX_SPEC_URL)?
        .error_for_status()?
        .text()?;
    std::fs::write(&path, &raw)?;
    Ok(raw)
}

#[test]
fn plex_31_spec_lowers_and_deserializes_into_openapiv3() -> anyhow::Result<()> {
    let raw = load_fixture()?;

    #[expect(
        clippy::disallowed_types,
        reason = "an upstream OpenAPI document is free-form JSON"
    )]
    let mut value: serde_json::value::Value =
        utils::yaml::from_str(&raw).expect("parse plex spec YAML");

    assert!(
        openapi::lower_31::is_31(&value),
        "fixture must be an OpenAPI 3.1 document"
    );

    let report = openapi::lower_31::lower_to_30(&mut value)
        .expect("plex 3.1 spec must lower cleanly — if this errors, the spec uses a 3.1 construct with no 3.0 equivalent; investigate, do not weaken the error");

    // Real proof: a 3.1.1 document is now valid `openapiv3`.
    let mut spec: openapiv3::OpenAPI = serde_json::value::from_value(value)
        .expect("lowered plex spec must deserialize into openapiv3");
    assert_eq!(spec.openapi, "3.0.3");

    // And it survives the existing normalize pass without panicking.
    let normalized = openapi::normalize::for_progenitor(&mut spec);
    drop(normalized);

    // The lowering should have done real work on a spec this size.
    let total = report.nullable_type_arrays.len()
        + report.examples_to_example.len()
        + report.numeric_exclusive.len()
        + report.const_to_enum.len()
        + report.dropped_schema_keyword.len()
        + report.dropped_content_keywords.len();
    assert!(total > 0, "expected at least one lowering on the Plex spec");
    Ok(())
}
