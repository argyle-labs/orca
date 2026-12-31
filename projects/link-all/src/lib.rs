mod cfg;
mod manifest;
mod source;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub use cfg::BuildEnv;
use cfg::Cfg;
use manifest::Workspace;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug)]
pub struct Generated {
    pub source: String,
    pub watched: Vec<PathBuf>,
}

pub fn generate(manifest_dir: &Path, env: &BuildEnv) -> Result<Generated> {
    let workspace = Workspace::load(manifest_dir, env)?;
    let root = workspace.member_at(manifest_dir)?;
    let resolution = workspace.resolve(root, env)?;
    let nameable = workspace.nameable(root, &resolution)?;
    let mut links = Vec::new();
    let mut anchors = BTreeSet::new();
    let mut unnamed = Vec::new();
    for (package, features) in &resolution.features {
        let krate = workspace.krate(package)?;
        let Some(lib) = krate
            .lib_root
            .as_deref()
            .filter(|_| krate.package != root.package)
        else {
            continue;
        };
        let scan = source::scan(lib, &Cfg::new(env, features))?;
        if !scan.uses_macros && scan.links.is_empty() {
            continue;
        }
        let Some(name) = nameable.get(package) else {
            unnamed.push(format!("`{package}`"));
            continue;
        };
        if scan.uses_macros {
            anchors.insert(name.clone());
        }
        links.extend(scan.links.iter().map(|link| format!("::{name}{link}")));
    }
    if !unnamed.is_empty() {
        return Err(format!(
            "link-all: {list} use orca macros and are reachable from `{root}` only through other crates; add {list} as a direct dependency of `{root}`",
            list = unnamed.join(", "),
            root = root.package,
        ));
    }
    let by_hand: BTreeSet<String> = match root.lib_root.as_deref() {
        Some(lib) => source::anchored_by_hand(lib)?.into_iter().collect(),
        None => BTreeSet::new(),
    };
    Ok(Generated {
        source: render(anchors.difference(&by_hand), &links),
        watched: std::iter::once(workspace.manifest.clone())
            .chain(
                workspace
                    .members()
                    .flat_map(|krate| [krate.manifest.clone(), krate.dir.join("src")]),
            )
            .collect(),
    })
}

fn render<'a>(anchors: impl Iterator<Item = &'a String>, links: &[String]) -> String {
    let mut out = String::new();
    for lib in anchors {
        out.push_str("use ::");
        out.push_str(lib);
        out.push_str(" as _;\n");
    }
    out.push_str("\n#[must_use]\npub fn link_all() -> Vec<&'static str> {\n    [\n");
    for link in links {
        out.push_str("        ");
        out.push_str(link);
        out.push_str(",\n");
    }
    out.push_str("    ]\n    .concat()\n}\n");
    out
}

#[cfg(test)]
mod tests;
