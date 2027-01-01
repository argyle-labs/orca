use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use environment::OrcaEnv;

use crate::args::{CrateReach, ScopeRequest};
use crate::baseline::{LintCounts, lint_counts_of_json};
use crate::error::RatchetError;

const WORKSPACE_WIDE_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    ".clippy.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
];

const WORKSPACE_WIDE_DIRS: &[&str] = &[".cargo/", ".config/"];

const INCLUDE_MACROS: &[&str] = &["include_str", "include_bytes", "include"];

#[orca_macros::object(deserialize_only, no_schema, verbatim, no_clone)]
struct CargoMetadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[orca_macros::object(deserialize_only, no_schema, verbatim, no_clone)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<PackageDependency>,
}

#[orca_macros::object(deserialize_only, no_schema, verbatim, no_clone)]
struct PackageDependency {
    name: String,
    path: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Workspace {
    root: PathBuf,
    names_by_id: BTreeMap<String, String>,
    dirs: BTreeMap<String, PathBuf>,
    local_deps: BTreeMap<String, BTreeSet<String>>,
    shared_files: BTreeSet<PathBuf>,
}

#[derive(Debug)]
pub(crate) enum CrateSelection {
    Workspace(String),
    Crates(BTreeSet<String>),
}

impl CrateSelection {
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
    pub(crate) fn load(root: &Path, env: &OrcaEnv) -> Result<Self, RatchetError> {
        let stdout = run(command("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1", "--locked"])
            .current_dir(root))?;
        let metadata: CargoMetadata =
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
            shared_files: BTreeSet::new(),
        };
        let mut uninherited = Vec::new();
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
            if !inherits_workspace_lints(&read(&package.manifest_path)?) {
                uninherited.push(package.name.clone());
            }
            workspace.shared_files.extend(includes_outside(&dir)?);
            workspace.dirs.insert(package.name.clone(), dir);
            workspace.local_deps.insert(package.name, deps);
        }
        if !uninherited.is_empty() {
            return Err(RatchetError::LintsNotInherited(uninherited.join(", ")));
        }
        if let Some(flag) = allowing_rustflag(&workspace.root, env) {
            return Err(RatchetError::RustflagsAllow(flag));
        }
        Ok(workspace)
    }

    #[cfg(test)]
    pub(crate) fn fixture(packages: &[(&str, &str, &str, &[&str])]) -> Self {
        let mut workspace = Self {
            root: PathBuf::from("/ws"),
            names_by_id: BTreeMap::new(),
            dirs: BTreeMap::new(),
            local_deps: BTreeMap::new(),
            shared_files: BTreeSet::new(),
        };
        for (id, name, dir, deps) in packages {
            workspace
                .names_by_id
                .insert((*id).to_owned(), (*name).to_owned());
            workspace
                .dirs
                .insert((*name).to_owned(), PathBuf::from(dir));
            workspace.local_deps.insert(
                (*name).to_owned(),
                deps.iter().map(|d| (*d).to_owned()).collect(),
            );
        }
        workspace
    }

    pub(crate) fn member<'a>(&'a self, name: &str) -> Option<&'a str> {
        self.dirs.get_key_value(name).map(|(k, _)| k.as_str())
    }

    pub(crate) fn contains(&self, file: &str) -> bool {
        let path = Path::new(file);
        path.is_relative() || path.starts_with(&self.root) || generated_source(file).is_some()
    }

    pub(crate) fn relative(&self, file: &str) -> String {
        if let Some(generated) = generated_source(file) {
            return generated;
        }
        Path::new(file)
            .strip_prefix(&self.root)
            .map_or_else(|_| file.to_owned(), |p| p.display().to_string())
    }

    pub(crate) fn crate_name(&self, package_id: &str) -> Option<&str> {
        self.names_by_id.get(package_id).map(String::as_str)
    }

    pub(crate) fn select(
        &self,
        request: &ScopeRequest,
        baseline: &Path,
    ) -> Result<CrateSelection, RatchetError> {
        match request {
            ScopeRequest::Workspace => Ok(CrateSelection::Workspace("requested".to_owned())),
            ScopeRequest::Crates(crates, reach) => {
                if let Some(unknown) = crates.iter().find(|c| !self.dirs.contains_key(*c)) {
                    return Err(RatchetError::UnknownCrate(unknown.clone()));
                }
                Ok(CrateSelection::Crates(match reach {
                    CrateReach::WithDependents => self.with_dependents(crates.clone()),
                    CrateReach::Exact => crates.clone(),
                }))
            }
            ScopeRequest::Since(reference) => {
                let stdout = run(command("git")
                    .args(["diff", "--name-only", &format!("{reference}...HEAD")])
                    .current_dir(&self.root))?;
                Ok(self.select_changed(stdout.lines(), baseline))
            }
        }
    }

    fn select_changed<'a>(
        &self,
        files: impl Iterator<Item = &'a str>,
        baseline: &Path,
    ) -> CrateSelection {
        let baseline = normalize(&self.root.join(baseline));
        let mut changed = BTreeSet::new();
        for file in files.filter(|l| !l.is_empty()) {
            let path = normalize(&self.root.join(file));
            if is_workspace_wide(file) || path == baseline || self.shared_files.contains(&path) {
                return CrateSelection::Workspace(format!("{file} changed"));
            }
            if let Some(owner) = self.owner_of(&path) {
                changed.insert(owner.to_owned());
            }
        }
        CrateSelection::Crates(self.with_dependents(changed))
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
    WORKSPACE_WIDE_FILES.contains(&file)
        || WORKSPACE_WIDE_DIRS.iter().any(|dir| file.starts_with(dir))
        || Path::new(file)
            .components()
            .any(|c| c.as_os_str() == "migrations")
}

fn generated_source(file: &str) -> Option<String> {
    let (before, inside) = file.rsplit_once("/out/")?;
    let (build, unit) = before.rsplit_once('/')?;
    if !build.ends_with("/build") {
        return None;
    }
    let (package, _) = unit.rsplit_once('-')?;
    Some(format!("OUT_DIR/{package}/{inside}"))
}

fn inherits_workspace_lints(manifest: &str) -> bool {
    let mut in_lints = false;
    for line in manifest
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").replace(' ', ""))
    {
        if line.starts_with('[') {
            in_lints = line == "[lints]";
        } else if (in_lints && line == "workspace=true")
            || line == "lints.workspace=true"
            || line == "lints={workspace=true}"
        {
            return true;
        }
    }
    false
}

fn allowing_rustflag(root: &Path, env: &OrcaEnv) -> Option<String> {
    let mut flags: Vec<String> = [&env.rustflags, &env.cargo_build_rustflags]
        .into_iter()
        .flatten()
        .flat_map(|v| v.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .collect();
    if let Some(encoded) = &env.cargo_encoded_rustflags {
        flags.extend(encoded.split('\u{1f}').map(str::to_owned));
    }
    let cargo_home = env
        .cargo_home
        .clone()
        .or_else(|| env.home.as_ref().map(|h| h.join(".cargo")));
    let config_dirs = root
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home);
    for dir in config_dirs {
        for name in ["config.toml", "config"] {
            if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
                flags.extend(config_rustflags(&text));
            }
        }
    }
    allowing_flag(&flags)
}

fn config_rustflags(config: &str) -> Vec<String> {
    let mut flags = Vec::new();
    let mut rest = config;
    while let Some((_, after)) = rest.split_once("rustflags") {
        rest = after;
        let Some(value) = after.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let closing = if value.starts_with('[') { ']' } else { '\n' };
        let assigned = value.split(closing).next().unwrap_or_default();
        let quoted = assigned.split('"').skip(1).step_by(2);
        flags.extend(quoted.flat_map(str::split_whitespace).map(str::to_owned));
    }
    flags
}

fn allowing_flag(flags: &[String]) -> Option<String> {
    flags
        .iter()
        .find(|f| f.starts_with("-A") || f.starts_with("--allow") || f.starts_with("--cap-lints"))
        .cloned()
}

fn includes_outside(dir: &Path) -> Result<BTreeSet<PathBuf>, RatchetError> {
    let mut outside = BTreeSet::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.map_while(Result::ok) {
            let path = entry.path();
            if path.is_dir() && entry.file_name() != "target" {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = read(&path)?;
                let base = path.parent().unwrap_or(dir);
                outside.extend(
                    included_paths(&source)
                        .into_iter()
                        .map(|p| normalize(&base.join(p)))
                        .filter(|p| !p.starts_with(dir)),
                );
            }
        }
    }
    Ok(outside)
}

fn included_paths(source: &str) -> Vec<String> {
    INCLUDE_MACROS
        .iter()
        .flat_map(|mac| {
            source
                .split(&format!("{mac}!("))
                .skip(1)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter_map(|after| {
            let literal = after.trim_start().strip_prefix('"')?;
            literal.split_once('"').map(|(path, _)| path.to_owned())
        })
        .collect()
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other @ (Component::Prefix(_) | Component::RootDir | Component::Normal(_)) => {
                out.push(other);
            }
        }
    }
    out
}

pub(crate) fn baseline_at(
    root: &Path,
    reference: &str,
    baseline: &Path,
    os: &str,
) -> Result<Option<LintCounts>, RatchetError> {
    let top = run(command("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(root))?;
    let absolute = std::path::absolute(baseline).map_err(|source| RatchetError::Read {
        path: baseline.to_path_buf(),
        source,
    })?;
    let top = PathBuf::from(top.trim());
    let top = top.canonicalize().unwrap_or(top);
    let absolute = absolute.canonicalize().unwrap_or(absolute);
    let relative = absolute.strip_prefix(&top).unwrap_or(&absolute);
    let object = format!("{reference}:{}", relative.display());
    let exists = command("git")
        .args(["cat-file", "-e", &object])
        .current_dir(&top)
        .status()
        .is_ok_and(|s| s.success());
    if !exists {
        return Ok(Some(LintCounts::new()));
    }
    let text = run(command("git").args(["show", &object]).current_dir(&top))?;
    lint_counts_of_json(&text, &object, os)
}

fn read(path: &Path) -> Result<String, RatchetError> {
    std::fs::read_to_string(path).map_err(|source| RatchetError::Read {
        path: path.to_path_buf(),
        source,
    })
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
    let output = utils::cmd::run_checked(command, shown)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> Workspace {
        let mut ws =
            Workspace::fixture(&[("a-id", "a", "/ws/a", &[]), ("b-id", "b", "/ws/b", &[])]);
        ws.shared_files
            .insert(PathBuf::from("/ws/fixtures/shared.json"));
        ws
    }

    fn select(files: &[&str]) -> CrateSelection {
        workspace().select_changed(
            files.iter().copied(),
            Path::new(".config/lint-baseline.json"),
        )
    }

    #[test]
    fn baseline_change_selects_the_workspace() {
        assert!(matches!(
            select(&[".config/lint-baseline.json"]),
            CrateSelection::Workspace(_)
        ));
    }

    #[test]
    fn baseline_outside_config_selects_the_workspace() {
        let ws = workspace();
        let selection = ws.select_changed(
            std::iter::once("lint/baseline.json"),
            Path::new("lint/baseline.json"),
        );
        assert!(matches!(selection, CrateSelection::Workspace(_)));
    }

    #[test]
    fn root_config_include_sources_and_migrations_select_the_workspace() {
        for file in [
            ".config/deny.toml",
            "fixtures/shared.json",
            "a/migrations/001.up.sql",
        ] {
            assert!(
                matches!(select(&[file]), CrateSelection::Workspace(_)),
                "{file}"
            );
        }
    }

    #[test]
    fn crate_file_selects_only_its_crate() {
        assert!(matches!(select(&["a/src/lib.rs"]), CrateSelection::Crates(c) if c.len() == 1));
    }

    #[test]
    fn exact_crates_leave_out_their_dependents() -> Result<(), RatchetError> {
        let ws = Workspace::fixture(&[("a-id", "a", "/ws/a", &[]), ("b-id", "b", "/ws/b", &["a"])]);
        let baseline = Path::new(".config/lint-baseline.json");
        let crates = BTreeSet::from(["a".to_owned()]);
        let widened = ws.select(
            &ScopeRequest::Crates(crates.clone(), CrateReach::WithDependents),
            baseline,
        )?;
        let exact = ws.select(&ScopeRequest::Crates(crates, CrateReach::Exact), baseline)?;
        assert!(matches!(widened, CrateSelection::Crates(c) if c.len() == 2));
        assert!(matches!(exact, CrateSelection::Crates(c) if c.len() == 1 && c.contains("a")));
        Ok(())
    }

    #[test]
    fn include_literals_are_found_and_resolved() {
        let source =
            r#"const A: &str = include_str!("../../fixtures/x.json"); include!( "gen.rs" );"#;
        assert_eq!(included_paths(source), ["../../fixtures/x.json", "gen.rs"]);
        assert_eq!(
            normalize(&Path::new("/ws/a/src").join("../../fixtures/x.json")),
            PathBuf::from("/ws/fixtures/x.json")
        );
    }

    #[test]
    fn generated_sources_drop_the_target_dir_and_build_hash() {
        let ws = workspace();
        assert_eq!(
            ws.relative(
                "/any/target/prepush/target/debug/build/orca-agents-6e0ac10d/out/embedded.rs"
            ),
            "OUT_DIR/orca-agents/embedded.rs"
        );
        assert_eq!(ws.relative("/ws/a/src/lib.rs"), "a/src/lib.rs");
    }

    #[test]
    fn manifest_must_inherit_workspace_lints() {
        assert!(inherits_workspace_lints(
            "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n"
        ));
        assert!(inherits_workspace_lints("lints.workspace = true\n"));
        assert!(!inherits_workspace_lints("[package]\nname = \"a\"\n"));
        assert!(!inherits_workspace_lints(
            "[lints]\n[package]\nworkspace = true\n"
        ));
        assert!(!inherits_workspace_lints(
            "[lints.clippy]\nworkspace = true\n"
        ));
    }

    #[test]
    fn rustflags_allowing_lints_are_found() {
        let config = "[build]\nrustflags = [\"-C\", \"target-cpu=native\", \"-Aclippy::all\"]\n[target.x]\nrustflags = \"--cap-lints warn\"\n";
        let flags = config_rustflags(config);
        assert_eq!(allowing_flag(&flags).as_deref(), Some("-Aclippy::all"));
        assert_eq!(
            allowing_flag(&config_rustflags("rustflags = \"--cap-lints allow\"")).as_deref(),
            Some("--cap-lints")
        );
        assert_eq!(
            allowing_flag(&["-A".to_owned(), "warnings".to_owned()]).as_deref(),
            Some("-A")
        );
        assert!(
            allowing_flag(&config_rustflags("rustflags = [\"-Ctarget-cpu=native\"]")).is_none()
        );
    }
}
