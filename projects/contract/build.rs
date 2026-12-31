use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;

use environment::{EntryPoint, OrcaEnv};

fn variant(zone: &str) -> String {
    let mut name = String::new();
    let mut upper = true;
    let mut chars = zone.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '+' => {
                name.push_str("Plus");
                upper = true;
            }
            '-' if chars.peek().is_some_and(char::is_ascii_digit) => {
                name.push_str("Minus");
                upper = true;
            }
            c if c.is_ascii_alphanumeric() && upper => {
                name.push(c.to_ascii_uppercase());
                upper = c.is_ascii_digit();
            }
            c if c.is_ascii_alphanumeric() => name.push(c.to_ascii_lowercase()),
            _ => upper = true,
        }
    }
    name
}

fn main() -> Result<(), String> {
    writeln!(std::io::stdout().lock(), "cargo:rerun-if-changed=build.rs")
        .map_err(|e| e.to_string())?;
    let bundled = jiff::tz::TimeZoneDatabase::bundled();
    let zones: BTreeMap<String, String> = bundled
        .available()
        .map(|zone| (variant(zone.as_str()), zone.as_str().to_owned()))
        .collect();
    if zones.len() != bundled.available().count() {
        return Err("two IANA zones spell the same Tz variant".to_owned());
    }
    let mut variants = String::new();
    let mut table = String::new();
    for (name, zone) in &zones {
        writeln!(variants, "    {name},").map_err(|e| e.to_string())?;
        writeln!(table, "    (Tz::{name}, {zone:?}),").map_err(|e| e.to_string())?;
    }
    let source = format!(
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]\npub enum Tz {{\n{variants}}}\n\nstatic ZONES: [(Tz, &str); {}] = [\n{table}];\n",
        zones.len()
    );
    let out = OrcaEnv::load(EntryPoint::Tool)
        .map_err(|report| report.to_string())?
        .out_dir
        .ok_or("OUT_DIR is unset")?;
    std::fs::write(out.join("tz.rs"), source).map_err(|e| e.to_string())
}
