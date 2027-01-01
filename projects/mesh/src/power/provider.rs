use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Result;
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NicWol {
    pub iface: String,
    pub mac: String,
    #[schemars(
        description = "ethtool letters: `g` magic packet, `d` disabled; null when unreadable."
    )]
    pub enabled: Option<String>,
    pub supported: Option<String>,
    #[schemars(description = "Only magic packets wake it; stray traffic cannot.")]
    pub magic_only: bool,
    #[schemars(description = "Why the modes could not be read.")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArmReport {
    pub iface: String,
    pub mac: String,
    #[schemars(
        description = "The mode now in effect, read back from the kernel; null when unreadable."
    )]
    pub enabled: Option<String>,
    #[schemars(description = "Why the mode could not be read back.")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "`systemd-link` once the `.link` file names this NIC.")]
    pub persisted_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persist_error: Option<String>,
}

/// Held for as long as orca must keep the machine awake; dropping it releases
/// the OS inhibitor.
pub struct Inhibitor(#[allow(dead_code)] Box<dyn Send + Sync>);

impl Inhibitor {
    pub fn new(token: impl Send + Sync + 'static) -> Self {
        Self(Box::new(token))
    }
}

#[derive(Debug)]
pub struct InhibitorDenied(pub String);

impl std::fmt::Display for InhibitorDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InhibitorDenied {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InhibitMode {
    /// Sleep waits until this is released.
    Block,
    /// Sleep waits a few seconds for this, so orca can announce it is going.
    Delay,
}

/// The `host.power` seam: one provider per OS.
#[async_trait::async_trait]
pub trait PowerProvider: Send + Sync {
    async fn wol(&self) -> Result<Vec<NicWol>>;
    async fn arm_wol(&self, iface: Option<&str>) -> Result<Vec<ArmReport>>;
    async fn suspend(&self) -> Result<()>;
    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor>;
    /// When the person at the machine last used it; `None` while they are.
    async fn idle_since(&self) -> Result<Option<SystemTime>>;
    /// `true` just before the machine suspends, `false` once it resumes.
    async fn sleep_events(&self) -> Result<BoxStream<'static, bool>>;
    /// logind's inhibitors and idle settings, for `system.power.inspect`.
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
