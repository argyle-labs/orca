use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

struct Member {
    lib: String,
    src: PathBuf,
}

pub(crate) fn generate(manifest_dir: &Path, out_dir: &Path) -> std::io::Result<()> {
    let mut links = Vec::new();
    let mut anchors = BTreeSet::new();
    for member in linked_members(manifest_dir) {
        for file in rust_files(&member.src) {
            println!("cargo:rerun-if-changed={}", file.display());
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let module = module_path(&member.src, &file);
            for seam in seam_links(&text) {
                links.push(format!("::{}{module}::{seam}::link()", member.lib));
            }
            if declares_domain_link(&text) {
                links.push(format!("::{}{module}::link()", member.lib));
            }
            if submits_inventory(&text) {
                anchors.insert(member.lib.clone());
            }
        }
    }
    let mut out = String::new();
    for lib in anchors.difference(&anchored_by_hand(manifest_dir)) {
        writeln!(out, "use ::{lib} as _;").map_err(std::io::Error::other)?;
    }
    out.push_str("\n#[must_use]\npub fn link_all() -> Vec<&'static str> {\n    [\n");
    for link in &links {
        writeln!(out, "        {link},").map_err(std::io::Error::other)?;
    }
    out.push_str("    ]\n    .concat()\n}\n");
    fs::write(out_dir.join("link_all.rs"), out)
}

fn anchored_by_hand(manifest_dir: &Path) -> BTreeSet<String> {
    let path = manifest_dir.join("src/lib.rs");
    println!("cargo:rerun-if-changed={}", path.display());
    let lib = fs::read_to_string(path).unwrap_or_default();
    lib.lines()
        .filter_map(|line| line.strip_prefix("use ")?.strip_suffix(" as _;"))
        .map(|lib| lib.trim_start_matches("::").to_owned())
        .collect()
}

fn read_manifest(path: &Path) -> Option<toml::Table> {
    println!("cargo:rerun-if-changed={}", path.display());
    fs::read_to_string(path).ok()?.parse().ok()
}

fn workspace_paths(root: &Path) -> BTreeMap<String, PathBuf> {
    let Some(manifest) = read_manifest(&root.join("Cargo.toml")) else {
        return BTreeMap::new();
    };
    let deps = manifest
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table);
    deps.into_iter()
        .flatten()
        .filter_map(|(key, spec)| {
            let path = spec.get("path")?.as_str()?;
            Some((key.clone(), root.join(path)))
        })
        .collect()
}

fn linked_members(manifest_dir: &Path) -> Vec<Member> {
    let workspace = workspace_paths(&manifest_dir.join("../.."));
    let Some(manifest) = read_manifest(&manifest_dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    normal_dependencies(&manifest)
        .into_iter()
        .filter_map(|key| {
            let dir = workspace.get(&key)?;
            let dep = read_manifest(&dir.join("Cargo.toml"))?;
            has_lib(dir).then(|| Member {
                lib: lib_name(&dep, &key),
                src: dir.join("src"),
            })
        })
        .collect()
}

fn normal_dependencies(manifest: &toml::Table) -> Vec<String> {
    manifest
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter(|(_, spec)| spec.get("optional").and_then(toml::Value::as_bool) != Some(true))
        .filter(|(_, spec)| spec.get("workspace").and_then(toml::Value::as_bool) == Some(true))
        .map(|(key, _)| key.clone())
        .collect()
}

fn has_lib(dir: &Path) -> bool {
    dir.join("src/lib.rs").exists()
}

fn lib_name(manifest: &toml::Table, key: &str) -> String {
    manifest
        .get("lib")
        .and_then(|lib| lib.get("name"))
        .and_then(toml::Value::as_str)
        .map_or_else(|| key.replace('-', "_"), str::to_owned)
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn module_path(src: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(src).unwrap_or(file).with_extension("");
    relative
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .filter(|c| !matches!(*c, "lib" | "mod"))
        .fold(String::new(), |mut path, segment| {
            path.push_str("::");
            path.push_str(segment);
            path
        })
}

fn seam_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once("::seam(") {
        let Some((args, tail)) = split_attribute(after) else {
            break;
        };
        let registers = args.contains("bind(") || args.contains("register");
        if registers
            && !args.contains("feature")
            && let Some(name) = trait_name(tail)
        {
            links.push(format!("{}Seam", orca_macros_impl::base_name(name)));
        }
        rest = tail;
    }
    links
}

fn split_attribute(after: &str) -> Option<(&str, &str)> {
    let mut depth = 1usize;
    for (i, c) in after.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(after.split_at(i));
                }
            }
            _ => {}
        }
    }
    None
}

fn trait_name(tail: &str) -> Option<&str> {
    let (before, after) = tail.split_once("trait ")?;
    if before.contains("fn ") || before.contains("struct ") || before.contains("::seam(") {
        return None;
    }
    after
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .filter(|name| !name.is_empty())
}

fn declares_domain_link(text: &str) -> bool {
    text.lines().any(|line| {
        line.starts_with("pub const fn link() -> &'static [&'static str]")
            || line.starts_with("pub fn link() -> &'static [&'static str]")
    })
}

fn submits_inventory(text: &str) -> bool {
    [
        "inventory::submit!",
        "::object(",
        "::tool(",
        "::seam(",
        "::route(",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}
