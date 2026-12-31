fn main() {
    let kind = build_env::build_kind();
    let suffix = kind.version_suffix(build_env::build_sha().as_deref());
    println!("cargo:rustc-env=ORCA_PLUGIN_VERSION_SUFFIX={suffix}");
    println!("cargo:rerun-if-env-changed={}", build_env::BUILD_KIND);
    println!("cargo:rerun-if-env-changed={}", build_env::BUILD_SHA);
    println!("cargo:rerun-if-changed=build.rs");
}
