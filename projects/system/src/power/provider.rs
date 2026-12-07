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
    /// ethtool letters: `g` magic packet, `d` disabled.
    pub enabled: String,
    pub supported: String,
    /// Only magic packets wake it; stray traffic cannot.
    pub magic_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArmReport {
    pub iface: String,
    pub mac: String,
    /// The mode now in effect, read back from the kernel.
    pub enabled: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_error: Option<String>,
    /// `systemd-link` once the `.link` file names this NIC.
    #[serde(skip_serializing_if = "Option::is_none")]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InhibitMode {
    /// Sleep waits until this is released.
    Block,
    /// Sleep and shutdown wait a few seconds for this, so orca can record and
    /// announce what is happening.
    Delay,
}

/// A power transition the OS announces before it happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    /// `true` just before the machine suspends, `false` once it resumes.
    Sleep(bool),
    /// `true` just before the machine powers off or reboots.
    Shutdown(bool),
}

/// What the OS says about a coming shutdown or sleep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShutdownView {
    pub preparing_for_shutdown: bool,
    pub preparing_for_sleep: bool,
    /// Unix seconds a scheduled shutdown fires; `None` when none is scheduled.
    pub scheduled_at: Option<i64>,
    /// Block inhibitors on shutdown or sleep: `(who, why)`.
    pub blockers: Vec<(String, String)>,
}

/// The `host.power` seam: one provider per OS.
#[async_trait::async_trait]
pub trait PowerProvider: Send + Sync {
    async fn wol(&self) -> Result<Vec<NicWol>>;
    async fn arm_wol(&self, iface: Option<&str>) -> Result<Vec<ArmReport>>;
    async fn suspend(&self) -> Result<()>;
    async fn power_off(&self) -> Result<()>;
    async fn reboot(&self) -> Result<()>;
    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor>;
    /// When the person at the machine last used it; `None` while they are.
    async fn idle_since(&self) -> Result<Option<SystemTime>>;
    async fn power_events(&self) -> Result<BoxStream<'static, PowerEvent>>;
    async fn shutdown_view(&self) -> Result<ShutdownView>;
    /// logind's inhibitors and idle settings, for `system.power.inspect`.
    async fn logind_state(&self) -> Result<crate::power_inspect_tools::LogindState>;
}

pub fn provider() -> Option<Arc<dyn PowerProvider>> {
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(super::linux::LinuxPower))
    }
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(super::macos::MacPower))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

pub use wol::Ethernet;
