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
    "mail-send",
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

fn cargo_tree(args: &[&str]) -> std::io::Result<plugin_toolkit::process::Output> {
    plugin_toolkit::reactor::block_on(
        plugin_toolkit::process::Command::new(env!("CARGO"))
            .arg("tree")
            .args(args)
            .args(["--prefix", "none", "--target", "all"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output(),
    )
}

fn forbidden_in(selector: &[&str]) -> std::io::Result<Vec<String>> {
    let out = cargo_tree(&[selector, &["-e", "normal"]].concat())?;
    assert!(
        out.status.success,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| FORBIDDEN.contains(name))
        .map(str::to_owned)
        .collect())
}

#[test]
fn thin_toolkit_graph_excludes_heavy_crates() -> std::io::Result<()> {
    let found = forbidden_in(&["-p", env!("CARGO_PKG_NAME")])?;
    assert!(found.is_empty(), "thin plugin graph links {found:?}");
    Ok(())
}

#[test]
fn plugin_feature_profiles_exclude_heavy_crates() -> std::io::Result<()> {
    for features in PLUGIN_PROFILES {
        let found = forbidden_in(&[
            "-p",
            "orca-plugin-toolkit",
            "--no-default-features",
            "-F",
            features,
        ])?;
        assert!(found.is_empty(), "toolkit [{features}] links {found:?}");
    }
    Ok(())
}

fn features_reaching(krate: &str) -> std::io::Result<String> {
    let out = cargo_tree(&["-p", env!("CARGO_PKG_NAME"), "-e", "features", "-i", krate])?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn thin_toolkit_graph_has_no_clap_defaults() -> std::io::Result<()> {
    assert!(
        !features_reaching("clap")?.contains("clap feature \"default\""),
        "thin plugin graph enables clap defaults"
    );
    Ok(())
}
