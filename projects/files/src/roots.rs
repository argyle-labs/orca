use crate::ops::expand_tilde;
use crate::tree::{NodeType, TreeNode, build_tree_raw};
use contract::config::Config;
use std::collections::HashSet;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

pub const PLUGINS_ROOT: &str = "orca-plugins";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootScope {
    Standard,
    Admin,
}

impl RootScope {
    #[must_use]
    pub fn for_ctx(ctx: &contract::ToolCtx) -> Self {
        if ctx.owner_cli()
            || ctx
                .relay_caller()
                .is_some_and(|c| c.satisfies(contract::roles::RoleName::Admin.as_str()))
        {
            Self::Admin
        } else {
            Self::Standard
        }
    }
}

#[derive(Debug)]
pub struct FileRoot {
    pub name: String,
    pub path: PathBuf,
    pub ignored: HashSet<String>,
    pub inside_state_dir: bool,
}

impl FileRoot {
    pub fn deny_key_material(&self, path: &Path, config: &Config) -> anyhow::Result<()> {
        if self.inside_state_dir {
            crate::guard::deny_key_material_beneath(path, &self.path, config)
        } else {
            crate::guard::deny_key_material(path, config)
        }
    }
}

#[must_use]
pub fn plugins_dir(config: &Config) -> PathBuf {
    config.app_dir.join(contract::config::APP_PLUGINS_SUBDIR)
}

#[must_use]
pub fn file_roots(config: &Config, scope: RootScope) -> Vec<FileRoot> {
    let mut roots = registered_roots();
    if scope == RootScope::Admin {
        roots.push(FileRoot {
            name: PLUGINS_ROOT.to_owned(),
            path: plugins_dir(config),
            ignored: HashSet::new(),
            inside_state_dir: true,
        });
    }
    roots
}

fn registered_roots() -> Vec<FileRoot> {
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
            inside_state_dir: false,
        })
        .collect()
}

#[must_use]
pub fn build_doc_tree<S: BuildHasher>(
    dir: &Path,
    root_dir: &Path,
    ignored: &HashSet<String, S>,
) -> Vec<TreeNode> {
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

        if children.len() == 1
            && let Some(child) = children.first().filter(|c| c.node_type == NodeType::Dir)
        {
            let merged = format!("{}/{}", node.name, child.name);
            let mut n = child.clone();
            n.name = merged;
            result.push(n);
            continue;
        }

        let mut n = node;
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
