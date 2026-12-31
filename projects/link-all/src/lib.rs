mod cfg;
mod cond;
mod manifest;
mod source;
mod usage;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cfg::Cfg;
use cond::Cond;
use manifest::MemberGraph;

pub type LinkResult<T> = Result<T, String>;

#[derive(Debug)]
pub struct Generated {
    pub source: String,
    pub watched: Vec<PathBuf>,
}

pub fn generate(manifest_dir: &Path) -> LinkResult<Generated> {
    let workspace = MemberGraph::load(manifest_dir)?;
    let root = workspace.member_at(manifest_dir)?;
    let resolution = workspace.resolve(root)?;
    let nameable = workspace.nameable(root, &resolution)?;
    let mut links = Vec::new();
    let mut anchors = BTreeMap::new();
    let mut unnamed = Vec::new();
    let mut watched = vec![workspace.manifest.clone()];
    let none = BTreeMap::new();
    for (package, present) in &resolution.present {
        let krate = workspace.krate(package)?;
        watched.push(krate.manifest.clone());
        let Some(lib) = krate
            .lib_root
            .as_deref()
            .filter(|_| krate.package != root.package)
        else {
            continue;
        };
        let features = resolution.features.get(package).unwrap_or(&none);
        let scan = source::scan(
            lib,
            &Cfg::new(features),
            krate.orca_crates(),
            present.clone(),
        )?;
        watched.extend(scan.files.iter().cloned());
        let needed = scan
            .links
            .iter()
            .fold(scan.uses.clone(), |acc, (_, when)| acc.or(when));
        if needed.is_never() {
            continue;
        }
        let named = nameable
            .get(package)
            .filter(|(_, named)| needed.implies(named));
        let Some((name, _)) = named else {
            unnamed.push(format!("`{package}`"));
            continue;
        };
        if !scan.uses.is_never() {
            anchors.insert(name.clone(), scan.uses.clone());
        }
        links.extend(
            scan.links
                .iter()
                .map(|(link, when)| (format!("::{name}{link}"), when.clone())),
        );
    }
    if !unnamed.is_empty() {
        return Err(format!(
            "link-all: {list} use orca macros and are reachable from `{root}` only through other crates; add {list} as a direct dependency of `{root}`",
            list = unnamed.join(", "),
            root = root.package,
        ));
    }
    Ok(Generated {
        source: render(&anchors, &links),
        watched,
    })
}

fn gate(out: &mut String, indent: &str, when: &Cond) {
    if let Some(cfg) = when.render() {
        out.push_str(indent);
        out.push_str("#[cfg(");
        out.push_str(&cfg);
        out.push_str(")]\n");
    }
}

fn render(anchors: &BTreeMap<String, Cond>, links: &[(String, Cond)]) -> String {
    let mut out = String::new();
    for (lib, when) in anchors {
        gate(&mut out, "", when);
        out.push_str("use ::");
        out.push_str(lib);
        out.push_str(" as _;\n");
    }
    out.push_str("\n#[must_use]\npub fn link_all() -> Vec<&'static str> {\n");
    out.push_str("    let links: &[&[&'static str]] = &[\n");
    for (link, when) in links {
        gate(&mut out, "        ", when);
        out.push_str("        ");
        out.push_str(link);
        out.push_str(",\n");
    }
    out.push_str("    ];\n    links.concat()\n}\n");
    out
}

#[cfg(test)]
mod tests;
