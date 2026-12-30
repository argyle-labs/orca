pub mod host_capabilities;
pub mod host_status;

static MIGRATIONS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

inventory::submit! {
    db::MigrationSet { owner: "hosts", dir: &MIGRATIONS }
}
