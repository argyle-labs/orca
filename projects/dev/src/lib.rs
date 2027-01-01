#[cfg(test)]
use utils::sync::LockExt;

pub mod dev_serve;
pub mod mode;
pub mod sweep;

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.locked()
}
