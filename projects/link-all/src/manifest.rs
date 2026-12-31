use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::LinkResult;
use crate::cfg;
use crate::cond::{Atom, Cond};

pub(crate) struct Crate {
    pub(crate) package: String,
    pub(crate) dir: PathBuf,
    pub(crate) manifest: PathBuf,
    pub(crate) lib_root: Option<PathBuf>,
    proc_macro: bool,
    lib_name: String,
    features: BTreeMap<String, Vec<String>>,
    implicit: BTreeSet<String>,
    inventory: bool,
    deps: Vec<Dep>,
}

const ORCA_PACKAGES: &[&str] = &["orca", "orca-macros"];

impl Crate {
    pub(crate) fn orca_crates(&self) -> Vec<String> {
        self.deps
            .iter()
            .filter(|dep| ORCA_PACKAGES.contains(&dep.package.as_str()))
            .map(|dep| {
                dep.rename
                    .clone()
                    .unwrap_or_else(|| dep.package.replace('-', "_"))
            })
            .chain(self.inventory.then(|| "inventory".to_owned()))
            .collect()
    }
}

struct Dep {
    key: String,
    package: String,
    optional: bool,
    default_features: bool,
    features: Vec<String>,
    rename: Option<String>,
    target: Cond,
}

pub(crate) struct MemberGraph {
    pub(crate) manifest: PathBuf,
    crates: BTreeMap<String, Crate>,
}

struct Context<'a> {
    root: &'a Path,
    shared: Option<&'a toml::Table>,
    members: &'a BTreeMap<PathBuf, String>,
}

pub(crate) fn read_toml(path: &Path) -> LinkResult<toml::Table> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("link-all: cannot read {}: {e}", path.display()))?;
    text.parse()
        .map_err(|e| format!("link-all: cannot parse {}: {e}", path.display()))
}

fn canonical(path: &Path) -> LinkResult<PathBuf> {
    path.canonicalize()
        .map_err(|e| format!("link-all: cannot resolve {}: {e}", path.display()))
}

fn strings(table: &toml::Table, key: &str, at: &Path) -> LinkResult<Vec<String>> {
    table
        .get(key)
        .map_or_else(|| Ok(Vec::new()), |value| string_list(value, key, at))
}

fn string_list(value: &toml::Value, key: &str, at: &Path) -> LinkResult<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| format!("link-all: `{key}` in {} is not a list", at.display()))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("link-all: `{key}` in {} holds a non-string", at.display()))
        })
        .collect()
}

fn flag(table: &toml::Table, key: &str) -> Option<bool> {
    table
        .get(key)
        .or_else(|| table.get(&key.replace('-', "_")))
        .and_then(toml::Value::as_bool)
}

fn table<'a>(value: &'a toml::Value, what: &str, at: &Path) -> LinkResult<&'a toml::Table> {
    value
        .as_table()
        .ok_or_else(|| format!("link-all: `{what}` in {} is not a table", at.display()))
}

fn workspace_manifest(start: &Path) -> LinkResult<(PathBuf, toml::Table)> {
    for path in start.ancestors().map(|dir| dir.join("Cargo.toml")) {
        if path.is_file() {
            let table = read_toml(&path)?;
            if table.contains_key("workspace") {
                return Ok((path, table));
            }
        }
    }
    Err(format!(
        "link-all: no [workspace] Cargo.toml at or above {}",
        start.display()
    ))
}

impl MemberGraph {
    pub(crate) fn load(start: &Path) -> LinkResult<Self> {
        let (manifest, root_table) = workspace_manifest(start)?;
        let root = manifest
            .parent()
            .ok_or_else(|| format!("link-all: {} has no parent", manifest.display()))?;
        let workspace = root_table
            .get("workspace")
            .map_or_else(|| Ok(None), |w| table(w, "workspace", &manifest).map(Some))?
            .ok_or_else(|| format!("link-all: {} has no [workspace]", manifest.display()))?;
        let tables = strings(workspace, "members", &manifest)?
            .into_iter()
            .map(|member| {
                let path = root.join(member).join("Cargo.toml");
                read_toml(&path).map(|table| (path, table))
            })
            .collect::<LinkResult<Vec<_>>>()?;
        let members = tables
            .iter()
            .map(|(path, table)| {
                Ok((
                    canonical(&path.with_file_name(""))?,
                    package_name(table, path)?,
                ))
            })
            .collect::<LinkResult<BTreeMap<_, _>>>()?;
        let context = Context {
            root,
            shared: workspace
                .get("dependencies")
                .map(|deps| table(deps, "workspace.dependencies", &manifest))
                .transpose()?,
            members: &members,
        };
        let crates = tables
            .iter()
            .map(|(path, table)| {
                let krate = context.krate(path, table)?;
                Ok((krate.package.clone(), krate))
            })
            .collect::<LinkResult<_>>()?;
        Ok(Self { manifest, crates })
    }

    pub(crate) fn krate(&self, package: &str) -> LinkResult<&Crate> {
        self.crates
            .get(package)
            .ok_or_else(|| format!("link-all: `{package}` is not a workspace member"))
    }

    pub(crate) fn member_at(&self, dir: &Path) -> LinkResult<&Crate> {
        let dir = canonical(dir)?;
        self.crates
            .values()
            .find(|krate| krate.dir == dir)
            .ok_or_else(|| format!("link-all: {} is not a workspace member", dir.display()))
    }

    pub(crate) fn resolve(&self, root: &Crate) -> LinkResult<FeatureResolution> {
        let enabled = root
            .features
            .keys()
            .chain(&root.implicit)
            .map(|feature| (feature.clone(), Cond::when(Atom::Feature(feature.clone()))))
            .collect();
        let mut resolution = FeatureResolution {
            root: root.package.clone(),
            present: BTreeMap::from([(root.package.clone(), Cond::always())]),
            features: BTreeMap::from([(root.package.clone(), enabled)]),
            activated: BTreeMap::new(),
        };
        loop {
            let mut changed = false;
            let packages: Vec<String> = resolution.present.keys().cloned().collect();
            for package in packages {
                changed |= resolution.expand(self.krate(&package)?);
            }
            if !changed {
                return Ok(resolution);
            }
        }
    }

    pub(crate) fn nameable(
        &self,
        root: &Crate,
        resolution: &FeatureResolution,
    ) -> LinkResult<BTreeMap<String, (String, Cond)>> {
        let mut nameable: BTreeMap<String, (String, Cond)> = BTreeMap::new();
        for dep in &root.deps {
            let name = match &dep.rename {
                Some(rename) => rename.clone(),
                None => self.krate(&dep.package)?.lib_name.clone(),
            };
            let active = resolution.active(root, dep);
            nameable
                .entry(dep.package.clone())
                .or_insert_with(|| (name, Cond::never()))
                .1
                .widen(&active);
        }
        Ok(nameable)
    }
}

fn package_name(table: &toml::Table, at: &Path) -> LinkResult<String> {
    table
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("link-all: {} has no package name", at.display()))
}

impl Context<'_> {
    fn krate(&self, path: &Path, manifest: &toml::Table) -> LinkResult<Crate> {
        let package = package_name(manifest, path)?;
        let dir = canonical(&path.with_file_name(""))?;
        let lib = manifest
            .get("lib")
            .map(|lib| table(lib, "lib", path))
            .transpose()?;
        let lib_name = lib
            .and_then(|lib| lib.get("name"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| package.replace('-', "_"), str::to_owned);
        let proc_macro = lib.and_then(|lib| flag(lib, "proc-macro")).unwrap_or(false);
        let lib_root = lib
            .and_then(|lib| lib.get("path"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| dir.join("src/lib.rs"), |lib| dir.join(lib));
        let features: BTreeMap<String, Vec<String>> = match manifest.get("features") {
            Some(features) => table(features, "features", path)?
                .iter()
                .map(|(name, entries)| Ok((name.clone(), string_list(entries, name, path)?)))
                .collect::<LinkResult<_>>()?,
            None => BTreeMap::new(),
        };
        let (deps, inventory) = self.deps(manifest, &dir, path)?;
        let explicit: BTreeSet<&str> = features
            .values()
            .flatten()
            .filter_map(|entry| entry.strip_prefix("dep:"))
            .collect();
        let implicit = deps
            .iter()
            .filter(|dep| dep.optional && !explicit.contains(dep.key.as_str()))
            .map(|dep| dep.key.clone())
            .collect();
        Ok(Crate {
            implicit,
            inventory,
            deps,
            lib_root: (lib_root.is_file() && !proc_macro).then_some(lib_root),
            proc_macro,
            package,
            manifest: dir.join("Cargo.toml"),
            dir,
            lib_name,
            features,
        })
    }

    fn deps(&self, manifest: &toml::Table, dir: &Path, at: &Path) -> LinkResult<(Vec<Dep>, bool)> {
        let mut sections = vec![(None, manifest.get("dependencies"))];
        if let Some(targets) = manifest.get("target") {
            for (key, target) in table(targets, "target", at)? {
                sections.push((Some(key.as_str()), target.get("dependencies")));
            }
        }
        let mut deps = Vec::new();
        let mut inventory = false;
        for (target, section) in sections {
            let Some(section) = section else { continue };
            for (key, spec) in table(section, "dependencies", at)? {
                inventory |= key == "inventory";
                let Some(mut dep) = self.dep(key, spec, dir, at)? else {
                    continue;
                };
                dep.target = target.map_or_else(|| Ok(Cond::always()), |t| cfg::target(t, at))?;
                deps.push(dep);
            }
        }
        Ok((deps, inventory))
    }

    fn dep(&self, key: &str, spec: &toml::Value, dir: &Path, at: &Path) -> LinkResult<Option<Dep>> {
        let Some(spec) = spec.as_table() else {
            return Ok(None);
        };
        let inherited = flag(spec, "workspace") == Some(true);
        let (source, base) = if inherited {
            let shared = self
                .shared
                .and_then(|shared| shared.get(key))
                .ok_or_else(|| {
                    format!(
                        "link-all: `{key}` in {} is not in workspace.dependencies",
                        at.display()
                    )
                })?;
            let Some(shared) = shared.as_table() else {
                return Ok(None);
            };
            (shared, self.root)
        } else {
            (spec, dir)
        };
        let Some(path) = source.get("path") else {
            return Ok(None);
        };
        let path = path.as_str().ok_or_else(|| {
            format!(
                "link-all: path of `{key}` in {} is not a string",
                at.display()
            )
        })?;
        let Some(package) = self.members.get(&canonical(&base.join(path))?) else {
            return Ok(None);
        };
        let mut features = strings(source, "features", at)?;
        if inherited {
            features.extend(strings(spec, "features", at)?);
        }
        Ok(Some(Dep {
            key: key.to_owned(),
            package: package.clone(),
            optional: flag(spec, "optional") == Some(true),
            default_features: flag(source, "default-features").unwrap_or(true)
                || flag(spec, "default-features") == Some(true),
            features,
            rename: source
                .contains_key("package")
                .then(|| key.replace('-', "_")),
            target: Cond::always(),
        }))
    }
}

pub(crate) struct FeatureResolution {
    root: String,
    pub(crate) present: BTreeMap<String, Cond>,
    pub(crate) features: BTreeMap<String, BTreeMap<String, Cond>>,
    activated: BTreeMap<(String, String), Cond>,
}

fn widen<K: Ord>(map: &mut BTreeMap<K, Cond>, key: K, when: &Cond) -> bool {
    !when.is_never() && map.entry(key).or_default().widen(when)
}

impl FeatureResolution {
    fn active(&self, krate: &Crate, dep: &Dep) -> Cond {
        let present = self
            .present
            .get(&krate.package)
            .cloned()
            .unwrap_or_default();
        let enabled = if dep.optional {
            self.activated
                .get(&(krate.package.clone(), dep.key.clone()))
                .cloned()
                .unwrap_or_default()
        } else {
            Cond::always()
        };
        present.and(&dep.target).and(&enabled)
    }

    fn expand(&mut self, krate: &Crate) -> bool {
        if krate.proc_macro {
            return false;
        }
        let mut changed = false;
        let enabled = self
            .features
            .get(&krate.package)
            .cloned()
            .unwrap_or_default();
        for (feature, when) in &enabled {
            match krate.features.get(feature) {
                Some(entries) => {
                    for entry in entries {
                        changed |= self.apply(krate, entry, when);
                    }
                }
                None if krate.implicit.contains(feature) => {
                    changed |= self.activate(krate, feature, when);
                }
                None => {}
            }
        }
        for dep in &krate.deps {
            let active = self.active(krate, dep);
            changed |= widen(&mut self.present, dep.package.clone(), &active);
            let features = self.features.entry(dep.package.clone()).or_default();
            for feature in dep
                .features
                .iter()
                .cloned()
                .chain(dep.default_features.then(|| "default".to_owned()))
            {
                changed |= widen(features, feature, &active);
            }
        }
        changed
    }

    fn activate(&mut self, krate: &Crate, key: &str, when: &Cond) -> bool {
        krate.deps.iter().any(|dep| dep.key == key && dep.optional)
            && widen(
                &mut self.activated,
                (krate.package.clone(), key.to_owned()),
                when,
            )
    }

    fn apply(&mut self, krate: &Crate, entry: &str, when: &Cond) -> bool {
        if let Some(key) = entry.strip_prefix("dep:") {
            return self.activate(krate, key, when);
        }
        let Some((key, feature)) = entry.split_once('/') else {
            if krate.package == self.root {
                return false;
            }
            return widen(
                self.features.entry(krate.package.clone()).or_default(),
                entry.to_owned(),
                when,
            );
        };
        let (key, weak) = key
            .strip_suffix('?')
            .map_or((key, false), |key| (key, true));
        let mut changed = !weak && self.activate(krate, key, when);
        for dep in krate.deps.iter().filter(|dep| dep.key == key) {
            let active = self.active(krate, dep).and(when);
            changed |= widen(
                self.features.entry(dep.package.clone()).or_default(),
                feature.to_owned(),
                &active,
            );
        }
        changed
    }
}
