use std::collections::BTreeSet;
use std::fmt::Write as _;

pub(super) struct Rewrite {
    pub source: String,
    pub gets: usize,
    pub rewritten: usize,
}

pub(super) fn classify_gets(
    src: &str,
    allow: &BTreeSet<String>,
    gated: &BTreeSet<String>,
) -> Rewrite {
    if let Some(both) = allow.intersection(gated).next() {
        panic!("{both} is both read-allowlisted and gated");
    }
    let mut source = String::with_capacity(src.len());
    let (mut gets, mut rewritten) = (0, 0);
    for line in src.lines() {
        if line.starts_with("#[orca_tool(") {
            let get_path = line
                .split_once("description = \"Auto-generated from `GET ")
                .and_then(|(_, rest)| rest.split_once("`.\""))
                .map(|(path, _)| path);
            gets += usize::from(get_path.is_some());
            if let Some(path) = get_path {
                let attrs = line
                    .strip_suffix(")]")
                    .unwrap_or_else(|| panic!("multi-line orca_tool attribute: {line}"));
                for key in ["execute_gated", "data_mutation"] {
                    assert!(
                        !attrs.contains(&format!("{key} =")),
                        "GET {path} already sets {key}: {line}"
                    );
                }
                let spec_admin = attrs.contains("role = \"admin\"");
                assert!(
                    spec_admin || !attrs.contains("role ="),
                    "GET {path} already sets role other than admin: {line}"
                );
                assert!(
                    !(spec_admin && allow.contains(path)),
                    "GET {path} is x-orca-admin in the spec and read-allowlisted"
                );
                let (role, execute_gated) = if allow.contains(path) {
                    ("read", false)
                } else {
                    ("admin", gated.contains(path))
                };
                rewritten += 1;
                source.push_str(attrs);
                if !spec_admin {
                    _ = write!(source, ", role = \"{role}\"");
                }
                _ = writeln!(
                    source,
                    ", execute_gated = {execute_gated}, data_mutation = false)]"
                );
                continue;
            }
        }
        source.push_str(line);
        source.push('\n');
    }
    Rewrite {
        source,
        gets,
        rewritten,
    }
}
