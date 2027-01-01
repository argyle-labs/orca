use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use environment::{EntryPoint, OrcaEnv};

const SINCE_DIR: &str = "spec/since";

fn since_entries(file: &Path) -> Result<BTreeMap<String, String>, String> {
    let owner = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| format!("{} has no usable name", file.display()))?;
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let entries: BTreeMap<String, String> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    if let Some(stray) = entries
        .keys()
        .find(|path| path.split('.').next() != Some(owner))
    {
        return Err(format!(
            "{}: {stray} belongs in its own owner's file",
            file.display()
        ));
    }
    Ok(entries)
}

fn main() -> Result<(), String> {
    writeln!(
        std::io::stdout().lock(),
        "cargo:rerun-if-changed=build.rs\ncargo:rerun-if-changed={SINCE_DIR}"
    )
    .map_err(|e| e.to_string())?;
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(SINCE_DIR)
        .map_err(|e| e.to_string())?
        .map(|entry| entry.map(|entry| entry.path()).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    files.retain(|file| file.extension().is_some_and(|ext| ext == "json"));
    files.sort();
    let mut source = String::from("static SINCE_ENTRIES: &[(&str, &str)] = &[\n");
    for file in &files {
        for (path, since) in since_entries(file)? {
            writeln!(source, "    ({path:?}, {since:?}),").map_err(|e| e.to_string())?;
        }
    }
    source.push_str("];\n");
    let out = OrcaEnv::load(EntryPoint::Tool)
        .map_err(|report| report.to_string())?
        .out_dir
        .ok_or("OUT_DIR is unset")?;
    std::fs::write(out.join("since_entries.rs"), source).map_err(|e| e.to_string())
}
