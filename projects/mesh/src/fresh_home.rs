pub(crate) fn with_fresh_home<T>(body: impl FnOnce(&tokio::runtime::Runtime) -> T) -> T {
    system::host_identity::init(&system::test_env::fresh_home()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    body(&rt)
}

pub(crate) fn with_fresh_home_db<T>(dir: &std::path::Path, body: impl Future<Output = T>) -> T {
    db::consistent::testing::solo();
    with_fresh_home(|rt| rt.block_on(db::with_db_path(dir.join("orca-test.db"), body)))
}
