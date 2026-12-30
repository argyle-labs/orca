use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

use crate::common::RouteDecl;
use crate::doc::{DocDiagnostic, DocName};
use crate::kind::{Document, TreeFileKind};
use crate::network::InterfaceKind;
use crate::problem::{LintProblem, LintReport, ProblemKind};
use crate::resolve::{self, SourceUse};
use crate::scan;
use crate::settings::{self, NoSchemas, SchemaProvider};

const TREE_DOC: DocName = DocName("fleet tree");
const SYSTEM_FILE: &str = "system.toml";
const CLUSTER_FILE: &str = "cluster.toml";
const GIT_DIR: &str = ".git";
const WORKLOADS_DIR: &str = "workloads";
const DATASETS_DIR: &str = "datasets/";
const DATASET_TABLE: &str = "dataset";
const NAME_KEY: &str = "name";
const CLIENT_TABLE: &str = "client";
const KIND_KEY: &str = "kind";

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub file: PathBuf,
    pub parent: Option<PathBuf>,
    pub document: Document,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FleetTree {
    items: Vec<Item>,
}

impl FleetTree {
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileClaim {
    file: PathBuf,
    kind: TreeFileKind,
    parent: Option<PathBuf>,
}

#[derive(Debug, Default)]
struct Walk {
    claims: Vec<FileClaim>,
    problems: Vec<LintProblem>,
}

#[derive(Debug)]
pub struct LoadedTree {
    pub fleet: FleetTree,
    pub report: LintReport,
}

#[derive(Debug)]
struct ConfigTreeEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

impl ConfigTreeEntry {
    fn is_toml(&self) -> bool {
        !self.is_dir && is_toml(&self.path)
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_toml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Walk {
    fn entries(&mut self, root: &Path, dir: &Path) -> Vec<ConfigTreeEntry> {
        let read = match std::fs::read_dir(dir) {
            Ok(read) => read,
            Err(e) => {
                self.problems.push(LintProblem::whole_file(
                    &relative(root, dir),
                    ProblemKind::Io,
                    format!("cannot read directory: {e}"),
                ));
                return Vec::new();
            }
        };
        let mut entries = Vec::new();
        for dir_entry in read.filter_map(Result::ok) {
            let path = dir_entry.path();
            let name = file_name(&path);
            let Ok(file_type) = dir_entry.file_type() else {
                self.problems.push(LintProblem::whole_file(
                    &relative(root, &path),
                    ProblemKind::Io,
                    "cannot read file type".to_owned(),
                ));
                continue;
            };
            if name == GIT_DIR {
                continue;
            }
            let entry = ConfigTreeEntry {
                path,
                name,
                is_dir: file_type.is_dir(),
            };
            if file_type.is_symlink() {
                self.problems.push(LintProblem::whole_file(
                    &relative(root, &entry.path),
                    ProblemKind::Symlink,
                    "symlinks are not followed; put the file in the tree".to_owned(),
                ));
            } else if entry.name.starts_with('.') {
                self.unclaimed(
                    root,
                    &entry,
                    "hidden files and folders are not part of the tree",
                );
            } else {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries
    }

    fn claim(&mut self, file: &Path, kind: TreeFileKind, parent: Option<&Path>) {
        self.claims.push(FileClaim {
            file: file.to_path_buf(),
            kind,
            parent: parent.map(Path::to_path_buf),
        });
    }

    fn unclaimed(&mut self, root: &Path, entry: &ConfigTreeEntry, why: &str) {
        if entry.is_dir {
            for inner in self.entries(root, &entry.path) {
                self.unclaimed(root, &inner, why);
            }
        } else if entry.is_toml() {
            self.problems.push(LintProblem::whole_file(
                &relative(root, &entry.path),
                ProblemKind::Unclaimed,
                format!("no file kind claims this file: {why}"),
            ));
        }
    }

    fn flat(&mut self, root: &Path, dir: &Path, kind: TreeFileKind, parent: Option<&Path>) {
        for entry in self.entries(root, dir) {
            if entry.is_toml() {
                self.claim(&entry.path, kind, parent);
            } else {
                self.unclaimed(root, &entry, "this folder holds only one file per item");
            }
        }
    }

    fn datasets(&mut self, root: &Path, dir: &Path, parent: Option<&Path>) {
        let entries = self.entries(root, dir);
        for entry in &entries {
            if entry.is_dir {
                let own = dir.join(format!("{}.toml", entry.name));
                let parent = entries
                    .iter()
                    .any(|e| e.is_toml() && e.path == own)
                    .then_some(own.as_path());
                self.datasets(root, &entry.path, parent);
            } else if entry.is_toml() {
                self.claim(&entry.path, TreeFileKind::Dataset, parent);
            }
        }
    }

    fn sections(
        &mut self,
        root: &Path,
        dir: &Path,
        files: &[(&str, TreeFileKind)],
        folders: &[(&str, TreeFileKind)],
    ) {
        for entry in self.entries(root, dir) {
            let wanted = if entry.is_dir { folders } else { files };
            match wanted.iter().find(|(n, _)| *n == entry.name) {
                Some((_, kind)) if entry.is_dir => self.flat(root, &entry.path, *kind, None),
                Some((_, kind)) => self.claim(&entry.path, *kind, None),
                None => self.unclaimed(root, &entry, "not a section of this folder"),
            }
        }
    }

    fn apps(&mut self, root: &Path, dir: &Path) {
        for app in self.entries(root, dir) {
            if !app.is_dir {
                self.unclaimed(root, &app, "apps/ holds one folder per app");
                continue;
            }
            let app_file = app.path.join("app.toml");
            for entry in self.entries(root, &app.path) {
                match (entry.is_dir, entry.name.as_str()) {
                    (false, "app.toml") => self.claim(&entry.path, TreeFileKind::App, None),
                    (true, "environments") => {
                        self.flat(
                            root,
                            &entry.path,
                            TreeFileKind::Environment,
                            Some(&app_file),
                        );
                    }
                    _ => self.unclaimed(
                        root,
                        &entry,
                        "an app folder holds app.toml and environments/",
                    ),
                }
            }
        }
    }

    fn node(
        &mut self,
        root: &Path,
        dir: &ConfigTreeEntry,
        parent: Option<&Path>,
        cluster_allowed: bool,
    ) {
        let entries = self.entries(root, &dir.path);
        let has = |name: &str| entries.iter().any(|e| !e.is_dir && e.name == name);
        let (own, is_cluster) = if has(SYSTEM_FILE) {
            (SYSTEM_FILE, false)
        } else if cluster_allowed && has(CLUSTER_FILE) {
            (CLUSTER_FILE, true)
        } else {
            for entry in &entries {
                self.unclaimed(
                    root,
                    entry,
                    "this folder has no system.toml or cluster.toml",
                );
            }
            return;
        };
        let own_path = dir.path.join(own);
        self.claim(
            &own_path,
            if is_cluster {
                TreeFileKind::Cluster
            } else {
                TreeFileKind::System
            },
            parent,
        );
        for entry in &entries {
            match (entry.is_dir, entry.name.as_str()) {
                (false, name) if name == own => {}
                (false, CLUSTER_FILE) => self.unclaimed(
                    root,
                    entry,
                    "a folder holds system.toml or cluster.toml, not both",
                ),
                (true, "plugins") => {
                    self.flat(root, &entry.path, TreeFileKind::Plugin, Some(&own_path));
                }
                (true, WORKLOADS_DIR) if !is_cluster => {
                    self.workloads(root, &entry.path, &own_path);
                }
                (true, _) if is_cluster => self.node(root, entry, Some(&own_path), false),
                _ => self.unclaimed(root, entry, "not part of a system or cluster folder"),
            }
        }
    }

    fn workloads(&mut self, root: &Path, dir: &Path, host: &Path) {
        for entry in self.entries(root, dir) {
            if entry.is_dir {
                self.node(root, &entry, Some(host), false);
            } else if entry.is_toml() {
                self.claim(&entry.path, TreeFileKind::Workload, Some(host));
            }
        }
    }

    fn root(&mut self, root: &Path) {
        for entry in self.entries(root, root) {
            match (entry.is_dir, entry.name.as_str()) {
                (false, "fleet.toml") => self.claim(&entry.path, TreeFileKind::Fleet, None),
                (false, "networks.toml") => {
                    self.claim(&entry.path, TreeFileKind::Networks, None);
                }
                (true, "datasets") => self.datasets(root, &entry.path, None),
                (true, "apps") => self.apps(root, &entry.path),
                (true, "backups") => self.sections(
                    root,
                    &entry.path,
                    &[("policy.toml", TreeFileKind::BackupPolicy)],
                    &[
                        ("targets", TreeFileKind::BackupTarget),
                        ("types", TreeFileKind::BackupType),
                    ],
                ),
                (true, "power") => self.sections(
                    root,
                    &entry.path,
                    &[("shutdown.toml", TreeFileKind::Shutdown)],
                    &[("ups", TreeFileKind::Ups)],
                ),
                (true, "network") => self.sections(
                    root,
                    &entry.path,
                    &[],
                    &[
                        ("switches", TreeFileKind::Switch),
                        ("access-points", TreeFileKind::AccessPoint),
                        ("devices", TreeFileKind::Device),
                        ("clients", TreeFileKind::Client),
                    ],
                ),
                (true, _) => self.node(root, &entry, None, true),
                (false, _) => self.unclaimed(root, &entry, "not a top-level fleet config file"),
            }
        }
    }
}

fn misplaced_dataset(
    file: &str,
    source: &str,
    table: &DeTable<'_>,
    document: &Document,
) -> Option<LintProblem> {
    let Document::Dataset(dataset) = document else {
        return None;
    };
    let name = dataset.dataset.name.as_str();
    let expected = file
        .strip_prefix(DATASETS_DIR)
        .and_then(|rest| rest.strip_suffix(".toml"))
        .unwrap_or(file);
    (name != expected).then(|| {
        LintProblem::at(
            file,
            source,
            name_offset(table).unwrap_or(0),
            ProblemKind::NameMismatch,
            format!("dataset name `{name}` must match its path, `{expected}`"),
        )
    })
}

fn field<'a>(
    table: &'a DeTable<'_>,
    section: &str,
    key: &str,
) -> Option<&'a toml::Spanned<DeValue<'a>>> {
    let DeValue::Table(inner) = table.get(section)?.get_ref() else {
        return None;
    };
    inner.get(key)
}

fn name_offset(table: &DeTable<'_>) -> Option<usize> {
    field(table, DATASET_TABLE, NAME_KEY).map(|name| name.span().start)
}

fn client_interface_problems(file: &str, document: &Document) -> Vec<LintProblem> {
    let Document::Client(client) = document else {
        return Vec::new();
    };
    let interfaces = &client.client.interface;
    if interfaces.is_empty() {
        return vec![LintProblem::whole_file(
            file,
            ProblemKind::Shape,
            "a client needs at least one `[[client.interface]]`".to_owned(),
        )];
    }
    let mut seen = std::collections::BTreeSet::new();
    let reused_macs = interfaces
        .iter()
        .filter(|i| !seen.insert(i.mac.as_str().to_ascii_lowercase()))
        .map(|i| {
            LintProblem::whole_file(
                file,
                ProblemKind::Conflict,
                format!("interface `{}` reuses MAC `{}`", i.name, i.mac),
            )
        });
    let wireless_uplinks = interfaces
        .iter()
        .filter(|i| i.kind == InterfaceKind::Wireless && i.uplink.is_some())
        .map(|i| {
            LintProblem::whole_file(
                file,
                ProblemKind::Conflict,
                format!("wireless interface `{}` cannot have an uplink", i.name),
            )
        });
    reused_macs.chain(wireless_uplinks).collect()
}

fn workload_name_problems(file: &str, document: &Document) -> Vec<LintProblem> {
    let Document::Workload(f) = document else {
        return Vec::new();
    };
    let workload = &f.workload;
    let problem = |kind, message: String| LintProblem::whole_file(file, kind, message);
    let Some(resolved) = workload.resolved_name() else {
        return vec![problem(
            ProblemKind::Shape,
            "a workload needs a `name` or a `plugin`".to_owned(),
        )];
    };
    let stem = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut found = Vec::new();
    if stem != resolved.as_str() {
        found.push(problem(
            ProblemKind::NameMismatch,
            format!("workload `{resolved}` must live in `{resolved}.toml`"),
        ));
    }
    if workload.name.is_some() && workload.name == workload.runs.plugin {
        found.push(problem(
            ProblemKind::RedundantDefault,
            format!("`name = \"{resolved}\"` repeats `plugin`; leave it out"),
        ));
    }
    found
}

fn image_beside_plugin(file: &str, document: &Document) -> Option<LintProblem> {
    let (runs, _) = settings::placement(document)?;
    (runs.image.is_some() && runs.plugin.is_some()).then(|| {
        LintProblem::whole_file(
            file,
            ProblemKind::Conflict,
            "`image` beside `plugin`: the plugin's manifest names the image; use `[override]` with a `reason`".to_owned(),
        )
    })
}

fn addresses_pinned_twice(file: &str, document: &Document) -> Vec<LintProblem> {
    let (routes, attach) = if let Document::System(f) = document {
        (&f.system.routes, &f.body.attach)
    } else if let Document::Workload(f) = document {
        (&f.workload.routes, &f.body.attach)
    } else {
        return Vec::new();
    };
    let pinned = routes
        .iter()
        .filter_map(|route| match route {
            RouteDecl::Pinned(address) => Some(address),
            RouteDecl::FleetNetwork(_) => None,
        })
        .flat_map(|a| [a.ipv4.as_deref(), a.ipv6.as_deref()])
        .flatten()
        .collect::<std::collections::BTreeSet<_>>();
    attach
        .iter()
        .flat_map(|a| [a.ipv4.as_deref(), a.ipv6.as_deref()])
        .flatten()
        .filter(|address| pinned.contains(address))
        .map(|address| {
            LintProblem::whole_file(
                file,
                ProblemKind::Conflict,
                format!("`{address}` is pinned on both a route and an attach; pin it once"),
            )
        })
        .collect()
}

fn imprecise_client_kind(file: &str, source: &str, table: &DeTable<'_>) -> Option<LintProblem> {
    let kind = field(table, CLIENT_TABLE, KIND_KEY)?;
    let message = match kind.get_ref().as_str()? {
        "other" => "client kind `other` is imprecise; name what this client is",
        "iot" => "client kind `iot` is deprecated and reads as `sensor`; name what this client is",
        _ => return None,
    };
    Some(LintProblem::at(
        file,
        source,
        kind.span().start,
        ProblemKind::ImpreciseKind,
        message.to_owned(),
    ))
}

fn read(
    root: &Path,
    claim: FileClaim,
    schemas: &dyn SchemaProvider,
    fleet: &mut FleetTree,
    problems: &mut Vec<LintProblem>,
) -> Vec<SourceUse> {
    let file = relative(root, &claim.file);
    let source = match std::fs::read_to_string(&claim.file) {
        Ok(source) => source,
        Err(e) => {
            problems.push(LintProblem::whole_file(
                &file,
                ProblemKind::Io,
                format!("cannot read file: {e}"),
            ));
            return Vec::new();
        }
    };
    let table = match DeTable::parse(&source) {
        Ok(table) => table,
        Err(e) => {
            problems.push(LintProblem::from_diagnostic(
                &file,
                DocDiagnostic::from_toml(TREE_DOC, &source, &e),
                ProblemKind::Syntax,
            ));
            return Vec::new();
        }
    };
    problems.extend(scan::plaintext_secrets(&file, &source, table.get_ref()));
    let source_uses = scan::secret_sources(table.get_ref())
        .into_iter()
        .map(|used| SourceUse {
            problem: LintProblem::at(
                &file,
                &source,
                used.offset,
                ProblemKind::Conflict,
                format!(
                    "secret source `{}` is not a declared `[[secrets.source]]`",
                    used.name
                ),
            ),
            name: used.name,
        })
        .collect();
    match claim.kind.parse(&source) {
        Ok(document) => {
            problems.extend(misplaced_dataset(
                &file,
                &source,
                table.get_ref(),
                &document,
            ));
            problems.extend(imprecise_client_kind(&file, &source, table.get_ref()));
            problems.extend(client_interface_problems(&file, &document));
            problems.extend(addresses_pinned_twice(&file, &document));
            problems.extend(image_beside_plugin(&file, &document));
            problems.extend(settings::check(&file, &document, schemas));
            problems.extend(workload_name_problems(&file, &document));
            fleet.items.push(Item {
                file: PathBuf::from(&file),
                parent: claim.parent.map(|p| PathBuf::from(relative(root, &p))),
                document,
            });
        }
        Err(diagnostics) => problems.extend(
            diagnostics
                .0
                .into_iter()
                .map(|d| LintProblem::from_diagnostic(&file, d, ProblemKind::Shape)),
        ),
    }
    source_uses
}

#[must_use]
pub fn load(root: &Path) -> LoadedTree {
    load_with(root, &NoSchemas)
}

#[must_use]
pub fn load_with(root: &Path, schemas: &dyn SchemaProvider) -> LoadedTree {
    let mut walk = Walk::default();
    let metadata = std::fs::symlink_metadata(root);
    if metadata.as_ref().is_ok_and(std::fs::Metadata::is_dir) {
        walk.root(root);
    } else if metadata.is_ok_and(|m| m.file_type().is_symlink()) {
        walk.problems.push(LintProblem::whole_file(
            ".",
            ProblemKind::Symlink,
            format!(
                "{} is a symlink; symlinks are not followed, point at the tree itself",
                root.display()
            ),
        ));
    } else {
        walk.problems.push(LintProblem::whole_file(
            ".",
            ProblemKind::Io,
            format!("{} is not a directory", root.display()),
        ));
    }
    let files = walk.claims.len();
    let mut fleet = FleetTree::default();
    let mut problems = walk.problems;
    let mut source_uses = Vec::new();
    for claim in walk.claims {
        source_uses.extend(read(root, claim, schemas, &mut fleet, &mut problems));
    }
    problems.extend(resolve::undeclared_secret_sources(&fleet, source_uses));
    problems.extend(resolve::workload_kinds(&fleet, schemas));
    problems.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    LoadedTree {
        fleet,
        report: LintReport {
            root: root.to_string_lossy().into_owned(),
            files,
            problems,
        },
    }
}
