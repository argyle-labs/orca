use std::fs;
use std::path::Path;

use tempfile::TempDir;

use crate::{BuildEnv, generate};

fn fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    dir
}

const ROOT: &str = r#"
[workspace]
members = ["server", "a", "b"]

[workspace.dependencies]
a = { path = "a" }
b = { path = "b" }
"#;

const SERVER_ON_A: &str =
    "[package]\nname = \"server\"\n\n[dependencies]\na = { workspace = true }\n";
const A_ON_B: &str = "[package]\nname = \"a\"\n\n[dependencies]\nb = { workspace = true }\n";
const B: &str = "[package]\nname = \"b\"\n";

fn generated(lib_a: &str) -> String {
    let dir = fixture(&[
        ("Cargo.toml", ROOT),
        ("server/Cargo.toml", SERVER_ON_A),
        ("server/src/lib.rs", ""),
        ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ("a/src/lib.rs", lib_a),
        ("b/Cargo.toml", B),
        ("b/src/lib.rs", ""),
    ]);
    generate(&dir.path().join("server"), &BuildEnv::default())
        .expect("generates")
        .source
}

#[test]
fn a_seam_inside_a_comment_or_string_is_ignored() {
    let source = generated(
        r##"
// #[orca::seam(domain = "x", register = r, deregister = d, path = p)] pub trait Commented {}
const TEXT: &str = "#[orca::seam(domain = \"x\", register = r, deregister = d, path = p)] pub trait Quoted {}";
"##,
    );
    assert!(!source.contains("Commented"), "{source}");
    assert!(!source.contains("Quoted"), "{source}");
    assert!(!source.contains("use ::a"), "{source}");
}

#[test]
fn a_seam_in_an_inline_mod_links_through_its_module_path() {
    let source = generated(
        r#"
pub mod inner {
    #[orca::seam(domain = "x", register = r, deregister = d, path = p)]
    pub trait GadgetSeam {}
}
#[cfg(test)]
mod tests {
    #[orca::seam(domain = "y", register = r, deregister = d, path = p)]
    pub trait Hidden {}
}
"#,
    );
    assert!(
        source.contains("::a::inner::GadgetSeam::link(),"),
        "{source}"
    );
    assert!(!source.contains("Hidden"), "{source}");
    assert!(source.contains("use ::a as _;"), "{source}");
}

#[test]
fn a_macro_crate_reachable_only_transitively_fails_the_build() {
    let dir = fixture(&[
        ("Cargo.toml", ROOT),
        ("server/Cargo.toml", SERVER_ON_A),
        ("server/src/lib.rs", ""),
        ("a/Cargo.toml", A_ON_B),
        ("a/src/lib.rs", ""),
        ("b/Cargo.toml", B),
        ("b/src/lib.rs", "#[orca::object]\npub struct Thing;\n"),
    ]);
    let err = generate(&dir.path().join("server"), &BuildEnv::default()).unwrap_err();
    assert!(
        err.contains("add `b` as a direct dependency of `server`"),
        "{err}"
    );
}

#[test]
fn a_missing_workspace_root_fails() {
    let dir = fixture(&[("lonely/Cargo.toml", B)]);
    let err = generate(&dir.path().join("lonely"), &BuildEnv::default()).unwrap_err();
    assert!(
        err.contains("no [workspace] Cargo.toml at or above"),
        "{err}"
    );
}

#[test]
fn watches_every_member_manifest_and_source_dir() {
    let dir = fixture(&[
        ("Cargo.toml", ROOT),
        ("server/Cargo.toml", SERVER_ON_A),
        ("server/src/lib.rs", ""),
        ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ("a/src/lib.rs", ""),
        ("b/Cargo.toml", B),
        ("b/src/lib.rs", ""),
    ]);
    let watched = generate(&dir.path().join("server"), &BuildEnv::default())
        .expect("generates")
        .watched;
    let root = dir.path().canonicalize().expect("canonical");
    for path in [Path::new("b/Cargo.toml"), Path::new("b/src")] {
        assert!(watched.contains(&root.join(path)), "{watched:?}");
    }
}
