use system::system_info::history::SERIES;
use system::system_info_types::SystemHistoryPoint;

#[orca::object(args, copy)]
#[orca(default)]
pub struct SystemHistoryArgs {
    #[arg(long)]
    #[orca(description = "Max samples to return (clamped to [1, 5000]; default 200).")]
    pub limit: Option<usize>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor` (a `ts_ms` upper bound). Omit for the newest window; pass back to page older."
    )]
    pub cursor: Option<i64>,
    #[arg(long)]
    #[orca(
        description = "Lower bound: only samples at/after this unix-seconds time. Omit for the beginning of retained history."
    )]
    pub since: Option<i64>,
}

#[orca::object(no_clone)]
pub struct SystemHistoryOutput {
    #[orca(description = "Samples, newest-first.")]
    pub points: Vec<SystemHistoryPoint>,
    #[orca(
        skip_if_none,
        description = "Cursor for the next (older) page, or `None` when the window is exhausted. Pass back as `cursor`."
    )]
    pub next_cursor: Option<i64>,
}
