pub const INCREMENTAL_PAGES: u32 = 4096;

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "How `compact` reclaims disk space."
)]
pub enum Compaction {
    #[default]
    #[orca(description = "A full `VACUUM`.")]
    Full,
    #[orca(description = "An `incremental_vacuum` of a fixed page batch.")]
    Incremental,
}
