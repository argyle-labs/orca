use crate::doc_paths::{repo_root, source_files};
use anyhow::Context as _;

const SUBSCRIBER_BUILDERS: [&str; 4] = [
    concat!("tracing_subscriber::", "fmt"),
    concat!("tracing_subscriber::", "registry"),
    concat!("set_global", "_default"),
    concat!("fmt::", "layer("),
];

#[test]
fn only_the_redacting_sink_builds_a_tracing_subscriber() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    let sink = root
        .join("projects")
        .join("scrub")
        .join("src")
        .join("sink.rs");
    let mut offenders = Vec::new();
    for source in source_files(&root)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "rs") && *p != sink)
    {
        let text = std::fs::read_to_string(&source)?;
        if SUBSCRIBER_BUILDERS.iter().any(|b| text.contains(b)) {
            offenders.push(source.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "these build their own tracing subscriber; go through scrub::sink so every log is redacted: {offenders:?}"
    );
    Ok(())
}
