use std::path::{Path, PathBuf};

const KEYED_OPEN: &str = concat!("open_", "encrypted");

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            if !path.ends_with("target") && !path.ends_with("node_modules") {
                rust_sources(&path, out)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn keyed_connections_are_opened_only_inside_the_db_pool() -> anyhow::Result<()> {
    let projects = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let db_src = projects.join("db").join("src");
    let mut sources = Vec::new();
    rust_sources(&projects, &mut sources)?;
    let mut offenders = Vec::new();
    for source in sources.iter().filter(|s| !s.starts_with(&db_src)) {
        if std::fs::read_to_string(source)?.contains(KEYED_OPEN) {
            offenders.push(source.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "{KEYED_OPEN} is called outside the db crate; open through db::open_default so the pool reuses keyed connections: {offenders:?}"
    );
    let db_lib = std::fs::read_to_string(db_src.join("lib.rs"))?;
    assert!(
        !db_lib.contains(&format!("pub fn {KEYED_OPEN}")),
        "{KEYED_OPEN} must stay crate-private to the db pool"
    );
    Ok(())
}
