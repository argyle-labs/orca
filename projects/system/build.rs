fn main() {
    let target = resolve_build_target();
    println!("cargo:rustc-env=ORCA_BUILD_TARGET={target}");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=TARGET");
}

fn resolve_build_target() -> String {
    if let Some(t) = build_env("TARGET")
        && !t.trim().is_empty()
    {
        return t;
    }
    reconstruct_target_triple().map_or_else(
        || {
            println!(
                "cargo:warning=cannot determine build target triple (TARGET and \
                 CARGO_CFG_TARGET_* all unset); baking unknown-target — self-update and \
                 plugin-asset resolution by triple will NOT work for this binary"
            );
            "unknown-target".to_owned()
        },
        |t| {
            println!(
                "cargo:warning=TARGET env var missing; reconstructed build target triple as {t} \
                 from CARGO_CFG_TARGET_* — verify the build toolchain"
            );
            t
        },
    )
}

fn cargo_cfg(name: &str) -> Option<String> {
    build_env(&format!("CARGO_CFG_TARGET_{name}")).filter(|s| !s.is_empty())
}

fn reconstruct_target_triple() -> Option<String> {
    let arch = cargo_cfg("ARCH")?;
    let vendor = cargo_cfg("VENDOR").unwrap_or_else(|| "unknown".into());
    let os = cargo_cfg("OS")?;
    let os = if os == "macos" {
        "darwin".to_owned()
    } else {
        os
    };
    Some(cargo_cfg("ENV").map_or_else(
        || format!("{arch}-{vendor}-{os}"),
        |e| format!("{arch}-{vendor}-{os}-{e}"),
    ))
}

#[expect(clippy::disallowed_methods, reason = "cargo build-script env")]
fn build_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}
