use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

pub const CONFIG_NOUN: &str = "dev";
pub const CONFIG_NAME: &str = "search_roots";
pub const SOURCE_CHECKOUT_ROOT: &str = "orca";
pub const MAX_RESULTS_CEILING: u32 = 2000;
const VIRTUAL_FILESYSTEMS: [&str; 3] = ["/proc", "/sys", "/dev"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchRootRow {
    name: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    mount: Option<String>,
    #[serde(default)]
    network: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchRootsRow {
    roots: Vec<SearchRootRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootLocation {
    Local(PathBuf),
    Mount { id: String, by_default: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRoot {
    pub name: String,
    pub location: RootLocation,
}

impl SearchRoot {
    #[must_use]
    pub fn local(name: &str, path: &Path) -> Self {
        Self {
            name: name.to_owned(),
            location: RootLocation::Local(path.to_path_buf()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRoots(Vec<SearchRoot>);

impl SearchRoots {
    pub fn new(roots: Vec<SearchRoot>) -> Result<Self> {
        ensure!(
            !roots.is_empty(),
            "search roots: at least one root is required"
        );
        let mut names = HashSet::new();
        for root in &roots {
            ensure!(
                !root.name.trim().is_empty(),
                "search roots: a root has an empty name"
            );
            ensure!(
                names.insert(root.name.as_str()),
                "search roots: duplicate root name `{}`",
                root.name
            );
            match &root.location {
                RootLocation::Local(path) => ensure!(
                    path.is_absolute(),
                    "search roots: root `{}` path `{}` is not absolute",
                    root.name,
                    path.display()
                ),
                RootLocation::Mount { id, .. } => ensure!(
                    !id.trim().is_empty(),
                    "search roots: root `{}` has an empty mount id",
                    root.name
                ),
            }
        }
        Ok(Self(roots))
    }

    #[must_use]
    pub fn source_checkout() -> Self {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let checkout = manifest.ancestors().nth(2).unwrap_or(manifest);
        Self(vec![SearchRoot::local(SOURCE_CHECKOUT_ROOT, checkout)])
    }

    pub fn parse(json: &str) -> Result<Self> {
        let row: SearchRootsRow = serde_json::from_str(json).with_context(|| {
            format!("config {CONFIG_NOUN}/{CONFIG_NAME} is not a valid search roots row")
        })?;
        let roots = row
            .roots
            .into_iter()
            .map(root_from_row)
            .collect::<Result<Vec<_>>>()?;
        Self::new(roots)
    }

    pub fn load() -> Result<Self> {
        let row = db::pool::with_pooled_or_open(|conn| {
            db::config_store::get(conn, CONFIG_NOUN, CONFIG_NAME)
        })?;
        row.map_or_else(|| Ok(Self::source_checkout()), |r| Self::parse(&r.json))
    }

    pub fn select(&self, names: &[String]) -> Result<Vec<&SearchRoot>> {
        if names.is_empty() {
            return Ok(self.0.iter().collect());
        }
        names
            .iter()
            .map(|name| {
                self.0.iter().find(|r| &r.name == name).ok_or_else(|| {
                    let known: Vec<&str> = self.0.iter().map(|r| r.name.as_str()).collect();
                    anyhow::anyhow!(
                        "unknown search root `{name}`; known roots: {}",
                        known.join(", ")
                    )
                })
            })
            .collect()
    }
}

fn root_from_row(row: SearchRootRow) -> Result<SearchRoot> {
    let location = match (row.path, row.mount) {
        (Some(path), None) => {
            ensure!(
                !row.network,
                "search roots: `network` applies only to mount roots (`{}`)",
                row.name
            );
            RootLocation::Local(PathBuf::from(utils::path::expand_tilde(&path)))
        }
        (None, Some(id)) => RootLocation::Mount {
            id,
            by_default: row.network,
        },
        _ => bail!(
            "search roots: root `{}` needs exactly one of `path` or `mount`",
            row.name
        ),
    };
    Ok(SearchRoot {
        name: row.name,
        location,
    })
}

pub fn contain(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve `{}`: {e}", path.display()))?;
    if is_virtual(&canonical) {
        return Err(format!("`{}` is a virtual filesystem", canonical.display()));
    }
    if !canonical.is_dir() {
        return Err(format!("`{}` is not a directory", canonical.display()));
    }
    Ok(canonical)
}

fn is_virtual(path: &Path) -> bool {
    VIRTUAL_FILESYSTEMS.iter().any(|v| path.starts_with(v))
}

pub fn result_cap(requested: Option<u32>, default: u32) -> Result<usize> {
    let cap = requested.unwrap_or(default);
    if !(1..=MAX_RESULTS_CEILING).contains(&cap) {
        bail!("maxResults must be between 1 and {MAX_RESULTS_CEILING}, got {cap}");
    }
    usize::try_from(cap).context("maxResults does not fit this platform")
}

#[must_use]
pub fn relative_display(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[derive(Debug, Clone, Default)]
pub struct WalkSpec {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub deadline: Option<Instant>,
}

pub struct RootWalk {
    walk: ignore::Walk,
    include: Option<ignore::gitignore::Gitignore>,
    deadline: Option<Instant>,
    timed_out: bool,
}

impl std::fmt::Debug for RootWalk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootWalk")
            .field("include", &self.include)
            .field("timed_out", &self.timed_out)
            .finish_non_exhaustive()
    }
}

impl RootWalk {
    #[must_use]
    pub const fn timed_out(&self) -> bool {
        self.timed_out
    }

    fn included(&self, entry: &ignore::DirEntry) -> bool {
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        self.include.as_ref().is_none_or(|globs| {
            globs
                .matched_path_or_any_parents(entry.path(), is_dir)
                .is_ignore()
        })
    }
}

impl Iterator for RootWalk {
    type Item = ignore::DirEntry;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                self.timed_out = true;
                return None;
            }
            let Ok(entry) = self.walk.next()? else {
                continue;
            };
            if entry.depth() == 0 || entry.path_is_symlink() {
                continue;
            }
            if self.included(&entry) {
                return Some(entry);
            }
        }
    }
}

pub fn walk(root: &Path, spec: &WalkSpec) -> Result<RootWalk> {
    let mut overrides = ignore::overrides::OverrideBuilder::new(root);
    for glob in &spec.exclude {
        overrides
            .add(&format!("!{glob}"))
            .with_context(|| format!("invalid exclude glob `{glob}`"))?;
    }
    let overrides = overrides.build().context("build exclude globs")?;
    let include = if spec.include.is_empty() {
        None
    } else {
        let mut globs = ignore::gitignore::GitignoreBuilder::new(root);
        for glob in &spec.include {
            globs
                .add_line(None, glob)
                .with_context(|| format!("invalid include glob `{glob}`"))?;
        }
        Some(globs.build().context("build include globs")?)
    };
    let walk = ignore::WalkBuilder::new(root)
        .require_git(false)
        .follow_links(false)
        .overrides(overrides)
        .filter_entry(|e| !is_virtual(e.path()))
        .sort_by_file_path(Ord::cmp)
        .build();
    Ok(RootWalk {
        walk,
        include,
        deadline: spec.deadline,
        timed_out: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_row_is_validated_into_roots() -> Result<()> {
        let roots = SearchRoots::parse(
            r#"{"roots":[{"name":"a","path":"/srv/a"},{"name":"m","mount":"0190-id","network":true}]}"#,
        )?;
        let selected = roots.select(&[])?;
        assert_eq!(selected.len(), 2);
        assert_eq!(
            selected.get(1).map(|r| &r.location),
            Some(&RootLocation::Mount {
                id: "0190-id".into(),
                by_default: true
            })
        );
        for bad in [
            r#"{"roots":[]}"#,
            r#"{"roots":[{"name":"a","path":"rel"}]}"#,
            r#"{"roots":[{"name":"a","path":"/x"},{"name":"a","path":"/y"}]}"#,
            r#"{"roots":[{"name":"a"}]}"#,
            r#"{"roots":[{"name":"a","path":"/x","mount":"m"}]}"#,
            r#"{"roots":[{"name":"a","path":"/x","network":true}]}"#,
            r#"{"roots":[],"extra":1}"#,
        ] {
            assert!(SearchRoots::parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn selecting_an_unknown_root_names_the_known_ones() -> Result<()> {
        let roots = SearchRoots::new(vec![SearchRoot::local("orca", Path::new("/srv/orca"))])?;
        let err = roots
            .select(&["nope".to_owned()])
            .err()
            .map(|e| e.to_string());
        assert_eq!(
            err.as_deref(),
            Some("unknown search root `nope`; known roots: orca")
        );
        Ok(())
    }

    #[test]
    fn the_default_root_is_the_source_checkout() -> Result<()> {
        let roots = SearchRoots::source_checkout();
        let selected = roots.select(&[])?;
        let root = selected.first().context("one default root")?;
        assert_eq!(root.name, SOURCE_CHECKOUT_ROOT);
        let RootLocation::Local(path) = &root.location else {
            bail!("default root is local");
        };
        assert!(path.join("Cargo.toml").exists());
        Ok(())
    }

    #[test]
    fn containment_refuses_virtual_and_missing_roots() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(contain(dir.path()).is_ok());
        assert!(contain(&dir.path().join("missing")).is_err());
        assert!(contain(Path::new("/dev")).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_never_lead_out_of_a_root() -> Result<()> {
        let outside = tempfile::tempdir()?;
        std::fs::write(outside.path().join("secret.txt"), "s")?;
        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("inside.txt"), "i")?;
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape"))?;
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            root.path().join("link.txt"),
        )?;
        let canonical = contain(root.path()).map_err(anyhow::Error::msg)?;
        let found: Vec<String> = walk(&canonical, &WalkSpec::default())?
            .map(|e| relative_display(&canonical, e.path()))
            .collect();
        assert_eq!(found, vec!["inside.txt".to_owned()]);
        Ok(())
    }

    #[test]
    fn result_caps_are_bounded() {
        assert!(result_cap(Some(0), 10).is_err());
        assert!(result_cap(Some(MAX_RESULTS_CEILING + 1), 10).is_err());
        assert_eq!(result_cap(None, 10).ok(), Some(10));
    }
}
