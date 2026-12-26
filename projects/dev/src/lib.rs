pub mod code_files;
pub mod code_search;
pub mod dev_serve;
pub mod file_filter;
pub mod file_kind;
pub mod mode;
pub mod root_scan;
pub mod search_roots;
pub mod searxng;
pub mod subscribe_tui;
pub mod sweep;
pub mod web_search;

#[cfg(test)]
mod surface_tests;

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
