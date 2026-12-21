#[derive(rust_embed::RustEmbed)]
#[folder = "../../docs"]
struct OrcaDocs;

#[must_use]
pub fn list() -> Vec<String> {
    let mut files: Vec<String> = OrcaDocs::iter()
        .filter(|f| f.ends_with(".md"))
        .map(std::borrow::Cow::into_owned)
        .collect();
    files.sort();
    files
}

#[must_use]
pub fn read(path: &str) -> Option<String> {
    let with_ext = if std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        path.to_owned()
    } else {
        format!("{path}.md")
    };
    OrcaDocs::get(&with_ext).map(|f| String::from_utf8_lossy(&f.data).into_owned())
}

#[must_use]
pub fn search(query: &str) -> Vec<(String, Vec<String>)> {
    let q = query.to_lowercase();
    let mut results = Vec::new();
    for name in OrcaDocs::iter() {
        if !name.ends_with(".md") {
            continue;
        }
        if let Some(file) = OrcaDocs::get(&name) {
            let content = String::from_utf8_lossy(&file.data);
            let matches: Vec<String> = content
                .lines()
                .enumerate()
                .filter(|(_, l)| l.to_lowercase().contains(&q))
                .take(5)
                .map(|(i, l)| format!("L{}: {}", i + 1, l.trim()))
                .collect();
            if !matches.is_empty() {
                results.push((name.into_owned(), matches));
            }
        }
    }
    results
}

fn doc_title(path: &str) -> String {
    OrcaDocs::get(path)
        .and_then(|f| {
            let content = String::from_utf8_lossy(&f.data);
            content
                .lines()
                .find_map(|l| l.strip_prefix("# "))
                .map(|title| title.trim().to_owned())
        })
        .unwrap_or_else(|| {
            let stem = path
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .trim_end_matches(".md");
            stem.replace('-', " ")
        })
}

#[must_use]
pub fn file_count() -> usize {
    list().len()
}

#[must_use]
pub fn tree_typed() -> Vec<crate::tree::TreeNode> {
    use crate::tree::{NodeType, TreeNode};
    use std::collections::BTreeMap;

    let mut top_files: Vec<TreeNode> = Vec::new();
    let mut dirs: BTreeMap<String, Vec<TreeNode>> = BTreeMap::new();

    for path in list() {
        match path.splitn(2, '/').collect::<Vec<_>>().as_slice() {
            [dir, _] if path.contains('/') => {
                let dir = dir.to_string();
                dirs.entry(dir).or_default().push(TreeNode {
                    name: doc_title(&path),
                    path: path.clone(),
                    node_type: NodeType::File,
                    order: None,
                    children: None,
                });
            }
            _ => {
                top_files.push(TreeNode {
                    name: doc_title(&path),
                    path: path.clone(),
                    node_type: NodeType::File,
                    order: None,
                    children: None,
                });
            }
        }
    }

    let mut nodes = top_files;
    for (dir_name, children) in dirs {
        nodes.push(TreeNode {
            name: dir_name.clone(),
            path: dir_name,
            node_type: NodeType::Dir,
            order: None,
            children: Some(children),
        });
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── list ──────────────────────────────────────────────────────────────────

    #[test]
    fn list_returns_nonempty_sorted_md_files() {
        let files = list();
        assert!(!files.is_empty(), "embedded docs should not be empty");
        // All entries should end in .md
        for f in &files {
            assert!(
                std::path::Path::new(f)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md")),
                "unexpected non-.md entry: {f}"
            );
        }
        // Should be sorted
        let mut sorted = files.clone();
        sorted.sort();
        assert_eq!(files, sorted, "list() should return files in sorted order");
    }

    // ── file_count ────────────────────────────────────────────────────────────

    #[test]
    fn file_count_matches_list_len() {
        assert_eq!(file_count(), list().len());
    }

    // ── read ──────────────────────────────────────────────────────────────────

    #[test]
    fn read_known_doc_returns_some() {
        // Pick the first file from list() — guaranteed to exist.
        let first = list().into_iter().next().expect("list should be nonempty");
        let content = read(&first);
        assert!(content.is_some(), "read({first}) should return Some");
        assert!(!content.unwrap().is_empty());
    }

    #[test]
    fn read_without_md_extension_also_works() {
        let first = list().into_iter().next().expect("list should be nonempty");
        let without_ext = first.trim_end_matches(".md");
        let with_ext = read(&first);
        let without = read(without_ext);
        assert_eq!(
            with_ext, without,
            "read with and without .md should return same content"
        );
    }

    #[test]
    fn read_nonexistent_returns_none() {
        let result = read("does-not-exist-xyz");
        assert!(result.is_none());
    }

    // ── search ────────────────────────────────────────────────────────────────

    #[test]
    fn search_finds_matches_in_docs() {
        // "orca" appears in virtually every doc — should always match something.
        let results = search("orca");
        assert!(!results.is_empty(), "search for 'orca' should find results");
        // Each result has a filename and at least one matching line snippet.
        for (name, lines) in &results {
            assert!(
                std::path::Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md")),
                "result name should be .md: {name}"
            );
            assert!(
                !lines.is_empty(),
                "result should have matching lines: {name}"
            );
        }
    }

    #[test]
    fn search_is_case_insensitive() {
        let lower = search("orca");
        let upper = search("ORCA");
        // Both should find at least one result
        assert!(!lower.is_empty());
        assert!(!upper.is_empty());
    }

    #[test]
    fn search_no_match_returns_empty() {
        let results = search("zzz_no_such_term_in_any_doc_xyz_999");
        assert!(
            results.is_empty(),
            "search for nonexistent term should return empty"
        );
    }

    // ── tree ──────────────────────────────────────────────────────────────────

    #[test]
    fn tree_is_nonempty() {
        assert!(!tree_typed().is_empty(), "tree should not be empty");
    }

    #[test]
    fn tree_nodes_have_names_and_only_dirs_have_children() {
        for node in tree_typed() {
            assert!(!node.name.is_empty(), "node missing name: {}", node.path);
            assert_eq!(
                node.children.is_some(),
                node.node_type == crate::tree::NodeType::Dir,
                "{}",
                node.path
            );
        }
    }
}
