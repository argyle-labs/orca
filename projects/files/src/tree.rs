use std::collections::HashSet;
use std::hash::BuildHasher;
use std::path::Path;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, Deserialize, Clone, ToSchema, Debug)]
pub struct TreeNode {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub node_type: NodeType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(no_recursion)]
    pub children: Option<Vec<Self>>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, ToSchema, Copy)]
#[serde(rename_all = "lowercase")]
pub enum NodeType {
    File,
    Dir,
}

fn parse_numeric_prefix(name: &str) -> (Option<u32>, String) {
    if let Some((prefix, rest)) = name.split_once('-')
        && !prefix.is_empty()
        && prefix.chars().all(|c| c.is_ascii_digit())
    {
        let order = prefix.parse::<u32>().ok();
        return (order, rest.to_owned());
    }
    (None, name.to_owned())
}

fn strip_app_prefix(title: &str) -> String {
    // Strip "AppName — " prefix from titles like "my-cli — Patterns"
    if let Some((_, rest)) = title.split_once(" \u{2014} ") {
        rest.trim().to_owned()
    } else {
        title.to_owned()
    }
}

fn extract_title(path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    // Prefer frontmatter `name:` — authoritative for agent/command files
    if let Some(rest) = content.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        for line in rest.get(..end).unwrap_or_default().lines() {
            if let Some(val) = line.strip_prefix("name:") {
                let name = val.trim().to_owned();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    // Fall back to first H1 heading
    content
        .lines()
        .find_map(|l| l.strip_prefix("# "))
        .map(|title| strip_app_prefix(title.trim()))
}

fn is_dir(full: &Path) -> bool {
    if let Ok(meta) = full.metadata() {
        return meta.is_dir();
    }
    // Handle broken symlinks gracefully
    false
}

#[must_use]
pub fn build_tree_raw<S: BuildHasher>(
    dir: &Path,
    root_dir: &Path,
    ignored: &HashSet<String, S>,
) -> Vec<TreeNode> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || ignored.contains(&name) {
            continue;
        }
        // A link could point out of the root; `files.*` never follows one.
        if entry.file_type().is_ok_and(|t| t.is_symlink()) {
            continue;
        }
        let full = entry.path();
        let rel = full
            .strip_prefix(root_dir)
            .unwrap_or(&full)
            .to_string_lossy()
            .to_string();

        if is_dir(&full) {
            let children = build_tree_raw(&full, root_dir, ignored);
            if !children.is_empty() {
                let (order, stripped) = parse_numeric_prefix(&name);
                let display_name = match order {
                    Some(n) => format!("{n}. {stripped}"),
                    None => stripped,
                };
                nodes.push(TreeNode {
                    name: display_name,
                    path: rel,
                    order,
                    node_type: NodeType::Dir,
                    children: Some(children),
                });
            }
        } else {
            let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext == "md" || ext == "mdx" {
                let stem = full
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&name)
                    .to_owned();
                let (order, stem_stripped) = parse_numeric_prefix(&stem);
                let base_title = extract_title(&full).unwrap_or(stem_stripped);
                let title = match order {
                    Some(n) => format!("{n}. {base_title}"),
                    None => base_title,
                };
                nodes.push(TreeNode {
                    name: title,
                    path: rel,
                    order,
                    node_type: NodeType::File,
                    children: None,
                });
            }
        }
    }
    nodes.sort_by(|a, b| match (a.order, b.order) {
        (Some(oa), Some(ob)) => oa.cmp(&ob),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.path.cmp(&b.path),
    });
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;

    fn make_file(dir: &Path, name: &str, content: &str) {
        fs::write(dir.join(name), content).unwrap();
    }

    fn make_dir(dir: &Path, name: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn build_tree_raw_returns_md_files() {
        let tmp = tempfile::tempdir().unwrap();
        make_file(tmp.path(), "README.md", "# Hello");
        make_file(tmp.path(), "notes.txt", "ignored");
        let ignored = HashSet::new();
        let nodes = build_tree_raw(tmp.path(), tmp.path(), &ignored);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_type, NodeType::File);
    }

    #[test]
    fn build_tree_raw_ignores_dotfiles() {
        let tmp = tempfile::tempdir().unwrap();
        make_file(tmp.path(), ".hidden.md", "# Hidden");
        make_file(tmp.path(), "visible.md", "# Visible");
        let ignored = HashSet::new();
        let nodes = build_tree_raw(tmp.path(), tmp.path(), &ignored);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "Visible");
    }

    #[test]
    fn extract_title_prefers_frontmatter_name() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("agent.md");
        fs::write(&f, "---\nname: My Agent\n---\n# Other Heading\n").unwrap();
        assert_eq!(extract_title(&f), Some("My Agent".to_owned()));
    }

    #[test]
    fn extract_title_falls_back_to_h1() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("doc.md");
        fs::write(&f, "# The Title\nSome content.").unwrap();
        assert_eq!(extract_title(&f), Some("The Title".to_owned()));
    }

    #[test]
    fn extract_title_returns_none_for_empty_file() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("empty.md");
        fs::write(&f, "").unwrap();
        assert_eq!(extract_title(&f), None);
    }

    #[test]
    fn raw_tree_preserves_single_file_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = make_dir(tmp.path(), "guides");
        make_file(&sub, "intro.md", "# Intro");
        let ignored = HashSet::new();
        let raw = build_tree_raw(tmp.path(), tmp.path(), &ignored);
        // raw should keep guides/ as a dir, not collapse it
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].node_type, NodeType::Dir);
        assert_eq!(raw[0].name, "guides");
    }

    #[test]
    fn extract_title_strips_app_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("doc.md");
        fs::write(
            &f,
            "# my-cli \u{2014} Patterns: Idioms and Conventions\nContent.",
        )
        .unwrap();
        assert_eq!(
            extract_title(&f),
            Some("Patterns: Idioms and Conventions".to_owned())
        );
    }

    #[test]
    fn extract_title_no_prefix_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("doc.md");
        fs::write(&f, "# Just A Title\nContent.").unwrap();
        assert_eq!(extract_title(&f), Some("Just A Title".to_owned()));
    }
}
