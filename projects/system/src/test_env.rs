#[must_use]
pub fn fresh_home() -> std::path::PathBuf {
    let home = utils::home::test_sandbox_home();
    std::fs::remove_dir_all(&home).ok();
    std::fs::create_dir_all(&home).ok();
    home
}
