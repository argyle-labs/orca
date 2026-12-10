use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::args::ScopeRequest;
use crate::error::RatchetError;

const WORKSPACE_WIDE_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    ".clippy.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
];

#[derive(Debug, Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Debug, Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Dependency {
    name: String,
    path: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Workspace {
    root: PathBuf,
    names_by_id: BTreeMap<String, String>,
    dirs: BTreeMap<String, PathBuf>,
    local_deps: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug)]
pub(crate) enum Selection {
    Workspace(String),
    Crates(BTreeSet<String>),
}

impl Selection {
    pub(crate) fn includes(&self, krate: &str) -> bool {
        match self {
            Self::Workspace(_) => true,
            Self::Crates(crates) => crates.contains(krate),
        }
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Workspace(why) => format!("full workspace ({why})"),
            Self::Crates(crates) if crates.is_empty() => "no crate affected".to_owned(),
            Self::Crates(crates) => format!(
                "crates {}",
                crates.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

impl Workspace {
    pub(crate) fn load(root: &Path) -> Result<Self, RatchetError> {
        let stdout = run(command("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1", "--locked"])
            .current_dir(root))?;
        let metadata: Metadata =
            serde_json::from_str(&stdout).map_err(|source| RatchetError::Parse {
                what: "cargo metadata".to_owned(),
                source,
            })?;
        let members: BTreeSet<String> = metadata.packages.iter().map(|p| p.name.clone()).collect();
        let mut workspace = Self {
            root: metadata.workspace_root,
            names_by_id: BTreeMap::new(),
            dirs: BTreeMap::new(),
            local_deps: BTreeMap::new(),
        };
        for package in metadata.packages {
            let deps = package
                .dependencies
                .into_iter()
                .filter(|d| d.path.is_some() && members.contains(&d.name))
                .map(|d| d.name)
                .collect();
            let dir = package
                .manifest_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            workspace
                .names_by_id
                .insert(package.id, package.name.clone());
            workspace.dirs.insert(package.name.clone(), dir);
            workspace.local_deps.insert(package.name, deps);
        }
        Ok(workspace)
    }

    pub(crate) fn crate_name(&self, package_id: &str) -> Option<&str> {
        self.names_by_id.get(package_id).map(String::as_str)
    }

    pub(crate) fn select(&self, request: &ScopeRequest) -> Result<Selection, RatchetError> {
        match request {
            ScopeRequest::Workspace => Ok(Selection::Workspace("requested".to_owned())),
            ScopeRequest::Crates(crates) => {
                if let Some(unknown) = crates.iter().find(|c| !self.dirs.contains_key(*c)) {
                    return Err(RatchetError::UnknownCrate(unknown.clone()));
                }
                Ok(Selection::Crates(self.with_dependents(crates.clone())))
            }
            ScopeRequest::Since(reference) => self.select_changed_since(reference),
        }
    }

    fn select_changed_since(&self, reference: &str) -> Result<Selection, RatchetError> {
        let range = format!("{reference}...HEAD");
        let stdout = run(command("git")
            .args(["diff", "--name-only", &range])
            .current_dir(&self.root))?;
        let mut changed = BTreeSet::new();
        for file in stdout.lines().filter(|l| !l.is_empty()) {
            if is_workspace_wide(file) {
                return Ok(Selection::Workspace(format!("{file} changed")));
            }
            if let Some(owner) = self.owner_of(&self.root.join(file)) {
                changed.insert(owner.to_owned());
            }
        }
        Ok(Selection::Crates(self.with_dependents(changed)))
    }

    fn owner_of(&self, file: &Path) -> Option<&str> {
        self.dirs
            .iter()
            .filter(|(_, dir)| file.starts_with(dir))
            .max_by_key(|(_, dir)| dir.components().count())
            .map(|(name, _)| name.as_str())
    }

    fn with_dependents(&self, mut seen: BTreeSet<String>) -> BTreeSet<String> {
        loop {
            let added: Vec<String> = self
                .local_deps
                .iter()
                .filter(|(name, deps)| {
                    !seen.contains(*name) && deps.iter().any(|d| seen.contains(d))
                })
                .map(|(name, _)| name.clone())
                .collect();
            if added.is_empty() {
                return seen;
            }
            seen.extend(added);
        }
    }
}

fn is_workspace_wide(file: &str) -> bool {
    WORKSPACE_WIDE_FILES.contains(&file) || file.starts_with(".cargo/")
}

#[expect(
    clippy::disallowed_methods,
    reason = "the ratchet runs in any cargo workspace, outside orca's process runner"
)]
pub(crate) fn command(program: &str) -> Command {
    Command::new(program)
}

fn run(command: &mut Command) -> Result<String, RatchetError> {
    let shown = format!("{command:?}");
    let output = command.output().map_err(|source| RatchetError::Spawn {
        command: shown.clone(),
        source,
    })?;
    if !output.status.success() {
        return Err(RatchetError::Command {
            command: shown,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
