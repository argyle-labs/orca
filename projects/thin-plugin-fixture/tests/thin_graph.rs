use std::process::Command;

const FORBIDDEN: &[&str] = &[
    "reqwest",
    "hyper",
    "rustls",
    "ring",
    "url",
    "tikv-jemalloc-sys",
    "tikv-jemallocator",
    "utoipa",
    "rusqlite",
    "libsqlite3-sys",
    "mysql_async",
    "lettre",
    "openssl",
    "openssl-sys",
    "blake3",
    "orca-db",
    "orca-containers",
    "orca-notifications",
    "orca-secrets",
    "orca-dispatch",
];

const PLUGIN_PROFILES: &[&str] = &[
    "tools,db,delegated-http",
    "tools,db,containers,delegated-http",
];

fn cargo_tree(args: &[&str]) -> std::process::Output {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    Command::new(cargo)
        .arg("tree")
        .args(args)
        .args(["--prefix", "none", "--target", "all"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo tree")
}

fn forbidden_in(selector: &[&str]) -> Vec<String> {
    let out = cargo_tree(&[selector, &["-e", "normal"]].concat());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| FORBIDDEN.contains(name))
        .map(str::to_string)
        .collect()
}

#[test]
fn thin_toolkit_graph_excludes_heavy_crates() {
    let found = forbidden_in(&["-p", env!("CARGO_PKG_NAME")]);
    assert!(found.is_empty(), "thin plugin graph links {found:?}");
}

#[test]
fn plugin_feature_profiles_exclude_heavy_crates() {
    for features in PLUGIN_PROFILES {
        let found = forbidden_in(&[
            "-p",
            "orca-plugin-toolkit",
            "--no-default-features",
            "-F",
            features,
        ]);
        assert!(found.is_empty(), "toolkit [{features}] links {found:?}");
    }
}

fn features_reaching(krate: &str) -> String {
    let out = cargo_tree(&["-p", env!("CARGO_PKG_NAME"), "-e", "features", "-i", krate]);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn thin_toolkit_graph_has_no_clap_defaults() {
    assert!(
        !features_reaching("clap").contains("clap feature \"default\""),
        "thin plugin graph enables clap defaults"
    );
}
