use std::fs;

use tempfile::TempDir;

use crate::{Generated, LinkResult, generate};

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
members = ["server", "a", "b", "orca"]

[workspace.dependencies]
a = { path = "a" }
b = { path = "b" }
orca = { path = "orca" }
"#;

const SERVER_ON_A: &str =
    "[package]\nname = \"server\"\n\n[dependencies]\na = { workspace = true }\n";
const A_ON_ORCA: &str = "[package]\nname = \"a\"\n\n[dependencies]\norca = { workspace = true }\n";
const B_ON_ORCA: &str = "[package]\nname = \"b\"\n\n[dependencies]\norca = { workspace = true }\n";
const ORCA: &str = "[package]\nname = \"orca\"\n";

fn workspace(server: &str, a_manifest: &str, files: &[(&str, &str)]) -> TempDir {
    let mut all = vec![
        ("Cargo.toml", ROOT),
        ("server/Cargo.toml", server),
        ("server/src/lib.rs", ""),
        ("a/Cargo.toml", a_manifest),
        ("b/Cargo.toml", B_ON_ORCA),
        ("b/src/lib.rs", ""),
        ("orca/Cargo.toml", ORCA),
        ("orca/src/lib.rs", ""),
    ];
    all.extend_from_slice(files);
    fixture(&all)
}

fn run(dir: &TempDir) -> LinkResult<Generated> {
    generate(&dir.path().join("server"))
}

fn generated_with(a_manifest: &str, lib_a: &str) -> String {
    let dir = workspace(SERVER_ON_A, a_manifest, &[("a/src/lib.rs", lib_a)]);
    run(&dir).expect("generates").source
}

fn generated(lib_a: &str) -> String {
    generated_with(A_ON_ORCA, lib_a)
}

fn uses_macros(lib_a: &str) -> bool {
    generated(lib_a).contains("use ::a as _;")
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
fn a_prelude_glob_makes_a_bare_attribute_count() {
    assert!(uses_macros("use orca::prelude::*;\n#[tool]\nfn f() {}\n"));
}

#[test]
fn a_use_tree_import_makes_a_bare_attribute_count() {
    assert!(uses_macros(
        "use orca::{object, tool};\n#[object]\nstruct S;\n"
    ));
}

#[test]
fn an_imported_submit_counts() {
    let manifest = "[package]\nname = \"a\"\n\n[dependencies]\ninventory = \"0.3\"\n";
    let source = generated_with(manifest, "use inventory::submit;\nsubmit! { 1 }\n");
    assert!(source.contains("use ::a as _;"), "{source}");
}

#[test]
fn a_leading_colon_attribute_counts() {
    assert!(uses_macros("#[::orca::tool]\nfn f() {}\n"));
}

#[test]
fn a_renamed_orca_dependency_counts() {
    let manifest = "[package]\nname = \"a\"\n\n[dependencies]\nmy_orca = { path = \"../orca\", package = \"orca\" }\n";
    let source = generated_with(manifest, "#[my_orca::tool]\nfn f() {}\n");
    assert!(source.contains("use ::a as _;"), "{source}");
}

#[test]
fn a_cfg_attr_attribute_counts_only_when_its_condition_holds() {
    assert!(uses_macros(
        "#[cfg_attr(not(test), orca::tool)]\nfn f() {}\n"
    ));
    assert!(!uses_macros("#[cfg_attr(test, orca::tool)]\nfn f() {}\n"));
}

#[test]
fn a_macro_generated_item_counts() {
    assert!(uses_macros("make! { #[orca::tool] fn f() {} }\n"));
}

#[test]
fn a_nested_cfg_off_tool_does_not_count() {
    assert!(!uses_macros(
        "pub struct S;\nimpl S {\n    #[cfg(test)]\n    #[orca::tool]\n    fn f() {}\n}\npub fn g() {\n    #[cfg(test)]\n    #[orca::object]\n    struct T;\n}\n"
    ));
}

#[test]
fn a_cfg_attr_path_is_followed_and_watched() {
    let dir = workspace(
        SERVER_ON_A,
        A_ON_ORCA,
        &[
            (
                "a/src/lib.rs",
                "#[cfg_attr(not(test), path = \"../extra/moved.rs\")]\npub mod moved;\n",
            ),
            (
                "a/extra/moved.rs",
                "#[orca::seam(domain = \"x\", register = r, deregister = d, path = p)]\npub trait Moved {}\n",
            ),
        ],
    );
    let generated = run(&dir).expect("generates");
    assert!(
        generated.source.contains("::a::moved::MovedSeam::link(),"),
        "{}",
        generated.source
    );
    let root = dir.path().canonicalize().expect("canonical");
    assert!(
        generated
            .watched
            .contains(&root.join("a/src/../extra/moved.rs")),
        "{:?}",
        generated.watched
    );
    assert!(
        !generated.watched.contains(&root.join("a/src")),
        "{:?}",
        generated.watched
    );
    assert!(
        generated.watched.contains(&root.join("a/Cargo.toml")),
        "{:?}",
        generated.watched
    );
}

#[test]
fn a_macro_crate_reachable_only_transitively_fails_the_build() {
    let a = "[package]\nname = \"a\"\n\n[dependencies]\nb = { workspace = true }\n";
    let dir = workspace(
        SERVER_ON_A,
        a,
        &[
            ("a/src/lib.rs", ""),
            ("b/src/lib.rs", "#[orca::object]\npub struct Thing;\n"),
        ],
    );
    let err = run(&dir).unwrap_err();
    assert!(
        err.contains("add `b` as a direct dependency of `server`"),
        "{err}"
    );
}

#[test]
fn an_optional_dep_named_by_dep_syntax_is_gated_on_the_naming_feature() {
    let server = "[package]\nname = \"server\"\n\n[features]\nx = [\"dep:b\"]\n\n[dependencies]\nb = { workspace = true, optional = true }\n";
    let dir = workspace(
        server,
        A_ON_ORCA,
        &[
            ("a/src/lib.rs", ""),
            ("b/src/lib.rs", "#[orca::object]\npub struct Thing;\n"),
        ],
    );
    let source = run(&dir).expect("generates").source;
    assert!(
        source.contains("#[cfg(feature = \"x\")]\nuse ::b as _;"),
        "{source}"
    );
    assert!(!source.contains("feature = \"b\""), "{source}");
}

#[test]
fn a_target_gated_dep_is_gated_on_its_target() {
    let server = "[package]\nname = \"server\"\n\n[target.'cfg(unix)'.dependencies]\nb = { workspace = true }\n";
    let dir = workspace(
        server,
        A_ON_ORCA,
        &[
            ("a/src/lib.rs", ""),
            ("b/src/lib.rs", "#[orca::object]\npub struct Thing;\n"),
        ],
    );
    let source = run(&dir).expect("generates").source;
    assert!(source.contains("#[cfg(unix)]\nuse ::b as _;"), "{source}");
}

#[test]
fn a_dependency_feature_gate_maps_to_the_server_feature_enabling_it() {
    let server = "[package]\nname = \"server\"\n\n[features]\npdf = [\"a/render\"]\n\n[dependencies]\na = { workspace = true }\n";
    let a = "[package]\nname = \"a\"\n\n[features]\nrender = []\n\n[dependencies]\norca = { workspace = true }\n";
    let dir = workspace(
        server,
        a,
        &[(
            "a/src/lib.rs",
            "#[cfg(feature = \"render\")]\n#[orca::seam(domain = \"x\", register = r, deregister = d, path = p)]\npub trait Render {}\n#[cfg(all(not(feature = \"render\"), target_os = \"linux\"))]\n#[orca::tool]\nfn f() {}\n",
        )],
    );
    let source = run(&dir).expect("generates").source;
    assert!(
        source.contains("        #[cfg(feature = \"pdf\")]\n        ::a::RenderSeam::link(),"),
        "{source}"
    );
    assert!(
        source.contains("#[cfg(any(all(not(feature = \"pdf\"), target_os = \"linux\"), feature = \"pdf\"))]\nuse ::a as _;")
            || source.contains("#[cfg(any(feature = \"pdf\", all(not(feature = \"pdf\"), target_os = \"linux\")))]\nuse ::a as _;"),
        "{source}"
    );
}

#[test]
fn a_triple_target_key_is_rejected() {
    let server = "[package]\nname = \"server\"\n\n[target.x86_64-unknown-linux-gnu.dependencies]\na = { workspace = true }\n";
    let dir = workspace(server, A_ON_ORCA, &[("a/src/lib.rs", "")]);
    let err = run(&dir).unwrap_err();
    assert!(err.contains("names a triple"), "{err}");
}

#[test]
fn not_takes_exactly_one_predicate() {
    for lib in [
        "#[cfg(not())]\nfn f() {}\n",
        "#[cfg(not(unix, test))]\nfn f() {}\n",
    ] {
        let dir = workspace(SERVER_ON_A, A_ON_ORCA, &[("a/src/lib.rs", lib)]);
        let err = run(&dir).unwrap_err();
        assert!(err.contains("exactly one"), "{err}");
    }
}

#[test]
fn no_links_render_a_typed_empty_slice() {
    let source = generated("");
    assert!(
        source.contains("let links: &[&[&'static str]] = &[\n    ];\n    links.concat()"),
        "{source}"
    );
}

#[test]
fn a_missing_workspace_root_fails() {
    let dir = fixture(&[("lonely/Cargo.toml", ORCA)]);
    let err = generate(&dir.path().join("lonely")).unwrap_err();
    assert!(
        err.contains("no [workspace] Cargo.toml at or above"),
        "{err}"
    );
}

#[test]
fn generation_resolves_paths_from_the_given_manifest_dir() {
    let first = workspace(SERVER_ON_A, A_ON_ORCA, &[("a/src/lib.rs", "")]);
    let second = workspace(SERVER_ON_A, A_ON_ORCA, &[("a/src/lib.rs", "")]);
    let generated = run(&second).expect("generates");
    assert!(!generated.watched.is_empty());
    for path in &generated.watched {
        assert!(path.starts_with(second.path()), "{}", path.display());
        assert!(!path.starts_with(first.path()), "{}", path.display());
    }
}
