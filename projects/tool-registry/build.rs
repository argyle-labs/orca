use std::fmt::Write as _;
use std::io::Write as _;

use environment::{EntryPoint, OrcaEnv};

const SINCE_DIR: &str = "spec/since";

fn main() -> Result<(), String> {
    writeln!(
        std::io::stdout().lock(),
        "cargo:rerun-if-changed=build.rs\ncargo:rerun-if-changed={SINCE_DIR}"
    )
    .map_err(|e| e.to_string())?;
    let mut files: Vec<String> = std::fs::read_dir(SINCE_DIR)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext == "json")
        })
        .collect();
    files.sort();
    let mut source = String::from("static SINCE_FILES: &[&str] = &[\n");
    for file in &files {
        writeln!(
            source,
            "    include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{SINCE_DIR}/{file}\")),"
        )
        .map_err(|e| e.to_string())?;
    }
    source.push_str("];\n");
    let out = OrcaEnv::load(EntryPoint::Tool)
        .map_err(|report| report.to_string())?
        .out_dir
        .ok_or("OUT_DIR is unset")?;
    std::fs::write(out.join("since_files.rs"), source).map_err(|e| e.to_string())
}
