use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::cfg::BuildEnv;

pub(crate) struct Crate {
    pub(crate) package: String,
    pub(crate) dir: PathBuf,
    pub(crate) manifest: PathBuf,
    pub(crate) lib_root: Option<PathBuf>,
    lib_name: String,
    features: BTreeMap<String, Vec<String>>,
    deps: Vec<Dep>,
}

struct Dep {
    key: String,
    package: String,
    optional: bool,
    default_features: bool,
    features: Vec<String>,
    rename: Option<String>,
}

pub(crate) struct Workspace {
    pub(crate) manifest: PathBuf,
    crates: BTreeMap<String, Crate>,
}

struct Context<'a> {
    root: &'a Path,
    shared: Option<&'a toml::Table>,
    members: &'a BTreeMap<PathBuf, String>,
    env: &'a BuildEnv,
}

pub(crate) fn read_toml(path: &Path) -> Result<toml::Table> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("link-all: cannot read {}: {e}", path.display()))?;
    text.parse()
        .map_err(|e| format!("link-all: cannot parse {}: {e}", path.display()))
}

fn canonical(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .map_err(|e| format!("link-all: cannot resolve {}: {e}", path.display()))
}

fn strings(table: &toml::Table, key: &str, at: &Path) -> Result<Vec<String>> {
    table
        .get(key)
        .map_or_else(|| Ok(Vec::new()), |value| string_list(value, key, at))
}

fn string_list(value: &toml::Value, key: &str, at: &Path) -> Result<Vec<String>> {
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

fn table<'a>(value: &'a toml::Value, what: &str, at: &Path) -> Result<&'a toml::Table> {
    value
        .as_table()
        .ok_or_else(|| format!("link-all: `{what}` in {} is not a table", at.display()))
}

fn workspace_manifest(start: &Path) -> Result<(PathBuf, toml::Table)> {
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

impl Workspace {
    pub(crate) fn load(start: &Path, env: &BuildEnv) -> Result<Self> {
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
            .collect::<Result<Vec<_>>>()?;
        let members = tables
            .iter()
            .map(|(path, table)| {
                Ok((
                    canonical(&path.with_file_name(""))?,
                    package_name(table, path)?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let context = Context {
            root,
            shared: workspace
                .get("dependencies")
                .map(|deps| table(deps, "workspace.dependencies", &manifest))
                .transpose()?,
            members: &members,
            env,
        };
        let crates = tables
            .iter()
            .map(|(path, table)| {
                let krate = context.krate(path, table)?;
                Ok((krate.package.clone(), krate))
            })
            .collect::<Result<_>>()?;
        Ok(Self { manifest, crates })
    }

    pub(crate) fn members(&self) -> impl Iterator<Item = &Crate> {
        self.crates.values()
    }

    pub(crate) fn krate(&self, package: &str) -> Result<&Crate> {
        self.crates
            .get(package)
            .ok_or_else(|| format!("link-all: `{package}` is not a workspace member"))
    }

    pub(crate) fn member_at(&self, dir: &Path) -> Result<&Crate> {
        let dir = canonical(dir)?;
        self.crates
            .values()
            .find(|krate| krate.dir == dir)
            .ok_or_else(|| format!("link-all: {} is not a workspace member", dir.display()))
    }

    pub(crate) fn resolve(&self, root: &Crate, env: &BuildEnv) -> Result<Resolution> {
        let enabled = root
            .features
            .keys()
            .chain(root.deps.iter().filter(|d| d.optional).map(|d| &d.key))
            .filter(|feature| env.enables(feature))
            .cloned()
            .collect();
        let mut resolution = Resolution {
            features: BTreeMap::from([(root.package.clone(), enabled)]),
            activated: BTreeMap::new(),
        };
        loop {
            let before = resolution.size();
            let snapshot = resolution.features.clone();
            for (package, enabled) in &snapshot {
                resolution.expand(self.krate(package)?, enabled);
            }
            if resolution.size() == before {
                return Ok(resolution);
            }
        }
    }

    pub(crate) fn nameable(
        &self,
        root: &Crate,
        resolution: &Resolution,
    ) -> Result<BTreeMap<String, String>> {
        root.deps
            .iter()
            .filter(|dep| resolution.is_active(root, dep))
            .map(|dep| {
                let name = match &dep.rename {
                    Some(rename) => rename.clone(),
                    None => self.krate(&dep.package)?.lib_name.clone(),
                };
                Ok((dep.package.clone(), name))
            })
            .collect()
    }
}

fn package_name(table: &toml::Table, at: &Path) -> Result<String> {
    table
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("link-all: {} has no package name", at.display()))
}

impl Context<'_> {
    fn krate(&self, path: &Path, manifest: &toml::Table) -> Result<Crate> {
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
        let lib_root = lib
            .and_then(|lib| lib.get("path"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| dir.join("src/lib.rs"), |lib| dir.join(lib));
        let features = match manifest.get("features") {
            Some(features) => table(features, "features", path)?
                .iter()
                .map(|(name, entries)| Ok((name.clone(), string_list(entries, name, path)?)))
                .collect::<Result<_>>()?,
            None => BTreeMap::new(),
        };
        Ok(Crate {
            deps: self.deps(manifest, &dir, path)?,
            lib_root: lib_root.is_file().then_some(lib_root),
            package,
            manifest: dir.join("Cargo.toml"),
            dir,
            lib_name,
            features,
        })
    }

    fn deps(&self, manifest: &toml::Table, dir: &Path, at: &Path) -> Result<Vec<Dep>> {
        let mut sections = vec![manifest.get("dependencies")];
        if let Some(targets) = manifest.get("target") {
            for (key, target) in table(targets, "target", at)? {
                if self.env.targets(key, at)? {
                    sections.push(target.get("dependencies"));
                }
            }
        }
        let mut deps = Vec::new();
        for section in sections.into_iter().flatten() {
            for (key, spec) in table(section, "dependencies", at)? {
                deps.extend(self.dep(key, spec, dir, at)?);
            }
        }
        Ok(deps)
    }

    fn dep(&self, key: &str, spec: &toml::Value, dir: &Path, at: &Path) -> Result<Option<Dep>> {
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
        }))
    }
}

pub(crate) struct Resolution {
    pub(crate) features: BTreeMap<String, BTreeSet<String>>,
    activated: BTreeMap<String, BTreeSet<String>>,
}

impl Resolution {
    fn size(&self) -> usize {
        self.features.len()
            + self
                .features
                .values()
                .chain(self.activated.values())
                .map(BTreeSet::len)
                .sum::<usize>()
    }

    fn is_active(&self, krate: &Crate, dep: &Dep) -> bool {
        !dep.optional
            || self
                .activated
                .get(&krate.package)
                .is_some_and(|active| active.contains(&dep.key))
    }

    fn expand(&mut self, krate: &Crate, enabled: &BTreeSet<String>) {
        for feature in enabled {
            match krate.features.get(feature) {
                Some(entries) => entries.iter().for_each(|entry| self.apply(krate, entry)),
                None => self.activate(krate, feature),
            }
        }
        let active: Vec<&Dep> = krate
            .deps
            .iter()
            .filter(|dep| self.is_active(krate, dep))
            .collect();
        for dep in active {
            let features = self.features.entry(dep.package.clone()).or_default();
            features.extend(dep.features.iter().cloned());
            if dep.default_features {
                features.insert("default".to_owned());
            }
        }
    }

    fn activate(&mut self, krate: &Crate, key: &str) {
        if krate.deps.iter().any(|dep| dep.key == key && dep.optional) {
            self.activated
                .entry(krate.package.clone())
                .or_default()
                .insert(key.to_owned());
        }
    }

    fn apply(&mut self, krate: &Crate, entry: &str) {
        if let Some(key) = entry.strip_prefix("dep:") {
            self.activate(krate, key);
            return;
        }
        let Some((key, feature)) = entry.split_once('/') else {
            self.features
                .entry(krate.package.clone())
                .or_default()
                .insert(entry.to_owned());
            return;
        };
        let (key, weak) = key
            .strip_suffix('?')
            .map_or((key, false), |key| (key, true));
        if !weak {
            self.activate(krate, key);
        }
        let targets: Vec<String> = krate
            .deps
            .iter()
            .filter(|dep| dep.key == key && self.is_active(krate, dep))
            .map(|dep| dep.package.clone())
            .collect();
        for package in targets {
            self.features
                .entry(package)
                .or_default()
                .insert(feature.to_owned());
        }
    }
}
