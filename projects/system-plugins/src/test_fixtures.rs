pub const PLUGIN_SIG: &str = "plugin_sig";
pub const PLUGIN_MANIFEST: &str = "plugin_manifest";

pub fn fixture(dir: &str, file: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{dir}/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

pub fn key(dir: &str, file: &str) -> String {
    fixture(dir, file).lines().nth(1).unwrap().to_owned()
}
