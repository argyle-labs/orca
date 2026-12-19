//! Filesystem roots — named path aliases registered via `db::docs`.
//! Moved from `namespace::file_roots`; legacy `Value`-returning tool fns
//! (`list_roots`/`get_tree`/`read_doc`/`search_docs`) were dead code and dropped.

use crate::ops::expand_tilde;
use crate::tree::{NodeType, TreeNode, build_tree_raw};
use contract::config::Config;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct FileRoot {
    pub name: String,
    pub path: PathBuf,
    pub ignored: HashSet<String>,
}

#[must_use]
pub fn file_roots(_config: &Config) -> Vec<FileRoot> {
    let Ok(conn) = db::open_default() else {
        return vec![];
    };
    let patterns: HashSet<String> = crate::docs::list_ignore_patterns(&conn)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let rows = crate::docs::list_roots(&conn).unwrap_or_default();
    rows.into_iter()
        .map(|r| FileRoot {
            name: r.name,
            path: PathBuf::from(expand_tilde(&r.path)),
            ignored: patterns.clone(),
        })
        .collect()
}

#[must_use]
pub fn build_doc_tree(dir: &Path, root_dir: &Path, ignored: &HashSet<String>) -> Vec<TreeNode> {
    build_tree_raw(dir, root_dir, ignored)
}

#[must_use]
pub fn count_doc_files(nodes: &[TreeNode]) -> usize {
    nodes
        .iter()
        .map(|n| match n.node_type {
            NodeType::File => 1,
            NodeType::Dir => n.children.as_ref().map_or(0, |c| count_doc_files(c)),
        })
        .sum()
}

fn find_single_doc_file(nodes: &[TreeNode]) -> Option<TreeNode> {
    for node in nodes {
        if node.node_type == NodeType::File {
            return Some(node.clone());
        }
        if let Some(children) = node.children.as_ref()
            && let Some(found) = find_single_doc_file(children)
        {
            return Some(found);
        }
    }
    None
}

#[must_use]
pub fn compact_doc_tree(nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    let mut result = vec![];
    for node in nodes {
        if node.node_type == NodeType::File {
            result.push(node);
            continue;
        }

        let children_raw = node.children.clone().unwrap_or_default();
        let children = compact_doc_tree(children_raw);

        if count_doc_files(&children) == 1
            && let Some(file) = find_single_doc_file(&children)
        {
            result.push(file);
            continue;
        }

        if children.len() == 1 && children[0].node_type == NodeType::Dir {
            let child = &children[0];
            let merged = format!("{}/{}", node.name, child.name);
            let mut n = child.clone();
            n.name = merged;
            result.push(n);
            continue;
        }

        let mut n = node.clone();
        n.children = Some(children);
        result.push(n);
    }
    result
}

#[must_use]
pub fn collect_all_doc_files(nodes: &[TreeNode]) -> Vec<TreeNode> {
    let mut files = vec![];
    for node in nodes {
        if node.node_type == NodeType::File {
            files.push(node.clone());
        } else if let Some(children) = node.children.as_ref() {
            files.extend(collect_all_doc_files(children));
        }
    }
    files
}
