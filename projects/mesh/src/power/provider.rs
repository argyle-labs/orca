use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Result;
use futures::stream::BoxStream;

#[derive::orca_struct(eq, default)]
pub struct NicWol {
    pub iface: String,
    pub mac: String,
    #[orca(description = "ethtool letters: `g` magic packet, `d` disabled; null when unreadable.")]
    pub enabled: Option<String>,
    pub supported: Option<String>,
    #[orca(description = "Only magic packets wake it; stray traffic cannot.")]
    pub magic_only: bool,
    #[orca(skip_if_none, description = "Why the modes could not be read.")]
    pub read_error: Option<String>,
}

#[derive::orca_struct(eq, default)]
pub struct ArmReport {
    pub iface: String,
    pub mac: String,
    #[orca(
        description = "The mode now in effect, read back from the kernel; null when unreadable."
    )]
    pub enabled: Option<String>,
    #[orca(skip_if_none, description = "Why the mode could not be read back.")]
    pub read_error: Option<String>,
    #[orca(skip_if_none)]
    pub live_error: Option<String>,
    #[orca(
        skip_if_none,
        description = "`systemd-link` once the `.link` file names this NIC."
    )]
    pub persisted_by: Option<String>,
    #[orca(skip_if_none)]
    pub persist_error: Option<String>,
}

pub struct Inhibitor {
    _token: Box<dyn Send + Sync>,
}

impl Inhibitor {
    pub fn new(token: impl Send + Sync + 'static) -> Self {
        Self {
            _token: Box::new(token),
        }
    }
}

impl std::fmt::Debug for Inhibitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inhibitor").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InhibitMode {
    Block,
    Delay,
}

#[async_trait::async_trait]
pub trait PowerProvider: Send + Sync {
    async fn wol(&self) -> Result<Vec<NicWol>>;
    async fn arm_wol(&self, iface: Option<&str>) -> Result<Vec<ArmReport>>;
    async fn suspend(&self) -> Result<()>;
    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor>;
    async fn idle_since(&self) -> Result<Option<SystemTime>>;
    async fn sleep_events(&self) -> Result<BoxStream<'static, bool>>;
    async fn logind_state(&self) -> Result<crate::power_inspect_tools::LogindState>;
}

#[cfg(test)]
thread_local! {
    static TEST_PROVIDER: std::cell::RefCell<Option<Arc<dyn PowerProvider>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestProvider;

#[cfg(test)]
impl TestProvider {
    pub(crate) fn install(provider: Arc<impl PowerProvider + 'static>) -> Self {
        TEST_PROVIDER.set(Some(provider));
        Self
    }
}

#[cfg(test)]
impl Drop for TestProvider {
    fn drop(&mut self) {
        TEST_PROVIDER.set(None);
    }
}

#[must_use]
pub fn provider() -> Option<Arc<dyn PowerProvider>> {
    #[cfg(test)]
    if let Some(fake) = TEST_PROVIDER.with_borrow(Clone::clone) {
        return Some(fake);
    }
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(super::linux::LinuxPower))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub use wol::Ethernet;
