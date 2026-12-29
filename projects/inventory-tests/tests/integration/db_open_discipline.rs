use crate::doc_paths::{repo_root, source_files};
use anyhow::Context as _;

const KEYED_OPEN: &str = concat!("open_", "encrypted");
const RAW_OPEN: &str = concat!("Connection::", "open(");
const ORCA_DB_MARKERS: [&str; 2] = [concat!("orca", ".db"), concat!("APP_DB", "_FILE")];

const BINDING_LOOKBACK: usize = 3;

fn opens_orca_db_raw(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    lines.iter().enumerate().any(|(at, line)| {
        line.contains(RAW_OPEN)
            && lines
                .get(at.saturating_sub(BINDING_LOOKBACK)..=at)
                .is_some_and(|window| {
                    window
                        .iter()
                        .any(|l| ORCA_DB_MARKERS.iter().any(|m| l.contains(m)))
                })
    })
}

#[test]
fn orca_db_connections_open_only_inside_the_db_crate() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    let db_crate = root.join("projects").join("db");
    let mut offenders = Vec::new();
    for source in source_files(&root)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "rs") && !p.starts_with(&db_crate))
    {
        let text = std::fs::read_to_string(&source)?;
        if text.contains(KEYED_OPEN) || opens_orca_db_raw(&text) {
            offenders.push(source.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "the orca db is opened outside the db crate; go through db::open_default so the pool reuses keyed connections: {offenders:?}"
    );
    Ok(())
}
