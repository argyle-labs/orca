fn main() {
    let version = build_env::release_version().unwrap_or_else(|| "0.0.0-dev".to_owned());
    println!("cargo:rustc-env=ORCA_PLUGIN_RELEASE_VERSION={version}");
    println!("cargo:rerun-if-env-changed={}", build_env::RELEASE_VERSION);
    println!("cargo:rerun-if-changed=build.rs");
}
