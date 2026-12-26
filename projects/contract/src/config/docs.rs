static CONFIG_DOCS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/config-docs");

fn filenames() -> impl Iterator<Item = &'static str> {
    CONFIG_DOCS.files().filter_map(|f| f.path().to_str())
}

pub fn list_filenames() -> Vec<String> {
    let mut names: Vec<String> = filenames().map(str::to_owned).collect();
    names.sort();
    names
}

#[must_use]
pub fn list_basenames() -> Vec<String> {
    let mut names: Vec<String> = filenames()
        .filter_map(|s| {
            let path = std::path::Path::new(s);
            path.file_stem().map(|s| s.to_string_lossy().into_owned())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

#[must_use]
pub fn get(name: &str) -> Option<String> {
    let candidates = [
        format!("{name}.md"),
        format!("{}.md", name.to_uppercase()),
        format!("{name}.json"),
        name.to_owned(),
    ];
    for candidate in candidates {
        if let Some(file) = CONFIG_DOCS.get_file(&candidate) {
            return Some(String::from_utf8_lossy(file.contents()).into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_filenames_non_empty() {
        let names = list_filenames();
        assert!(!names.is_empty(), "expected embedded config docs");
    }

    #[test]
    fn known_docs_present() {
        for required in ["AGENTS", "RULES", "TOOL_RULES", "DELEGATION", "PERSONA"] {
            assert!(
                get(required).is_some(),
                "expected config doc {required} to be embedded"
            );
        }
    }

    #[test]
    fn lookup_is_case_insensitive() {
        let upper = get("TOOL_RULES").unwrap();
        let lower = get("tool_rules").unwrap();
        assert_eq!(upper, lower);
    }

    #[test]
    fn unknown_returns_none() {
        assert!(get("definitely_does_not_exist_xyz").is_none());
    }

    #[test]
    fn json_doc_resolvable() {
        assert!(get("plugin-schema").is_some());
    }
}
