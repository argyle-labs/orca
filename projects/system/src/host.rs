//! Host addressing primitives.
//!
//! Reads (display_name / machine_id / addressing channels) surface as
//! fields on `system.detail`. Writes (hostname, fqdn, lan_v4, lan_v6,
//! tailscale_v4, tailscale_v6, force-refresh) are handled by
//! `system.update`. There is no `system.host.*` orca_tool — host
//! information is a detail of the system, not a separate resource.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
pub struct HostChannel {
    pub kind: String,
    pub value: String,
    pub source: String,
    pub last_seen_at: i64,
}

impl From<db::host_addressing::HostAddressingRow> for HostChannel {
    fn from(r: db::host_addressing::HostAddressingRow) -> Self {
        Self {
            kind: r.kind,
            value: r.value,
            source: r.source,
            last_seen_at: r.last_seen_at,
        }
    }
}

/// Best-effort OS hostname read. Used by `system.detail` to fill
/// `display_name` when no `display_name` channel has been set.
#[must_use]
pub fn os_hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Hook the server registers at startup so `system.update --refresh-host`
/// can drive `host_identity::refresh_and_persist` without this domain
/// crate depending on the server crate.
pub trait HostRefreshHook: Send + Sync {
    fn refresh(&self, conn: &db::Conn) -> anyhow::Result<()>;
}

pub trait ProvideHostRefresh {
    fn host_refresh(&self) -> std::sync::Arc<dyn HostRefreshHook + Send + Sync>;
}

pub fn register_host_refresh(ctx: &mut contract::ToolCtx, p: &impl ProvideHostRefresh) {
    ctx.register_service(p.host_refresh());
}

#[derive(Clone, Copy, Debug)]
pub struct LocalSummaryWarmer(
    pub for<'a> fn(&'a contract::ToolCtx) -> contract::BoxFuture<'a, anyhow::Result<()>>,
);

inventory::collect!(LocalSummaryWarmer);

pub async fn warm_local_summary(ctx: &contract::ToolCtx) -> anyhow::Result<()> {
    for warmer in inventory::iter::<LocalSummaryWarmer> {
        (warmer.0)(ctx).await?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Disk pressure tone: `ok` below warn, `warn` at or above warn, `critical` at or above crit."
)]
pub enum DiskTone {
    Ok,
    Warn,
    Critical,
}

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(description = "The fullest volume on a system.")]
pub struct DiskPressure {
    #[schemars(description = "Mount point of the fullest volume.")]
    pub path: String,
    pub used_pct: u8,
    pub tone: DiskTone,
}

#[derive(Clone, Debug, Default)]
pub struct ReportedHealth {
    pub disk: Option<DiskPressure>,
    pub alerts: u32,
    pub running: bool,
    pub uptime_seconds: Option<i64>,
}

#[derive(Clone, Copy, Debug)]
pub struct LocalHealthSource(pub fn() -> contract::BoxFuture<'static, Option<ReportedHealth>>);

inventory::collect!(LocalHealthSource);

pub async fn local_health() -> Option<ReportedHealth> {
    for source in inventory::iter::<LocalHealthSource> {
        if let Some(health) = (source.0)().await {
            return Some(health);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_channel_from_row_copies_fields() {
        let row = db::host_addressing::HostAddressingRow {
            kind: "lan_v4".to_owned(),
            value: "10.0.0.1".to_owned(),
            source: "manual".to_owned(),
            last_seen_at: 42,
        };
        let ch: HostChannel = row.into();
        assert_eq!(ch.kind, "lan_v4");
        assert_eq!(ch.value, "10.0.0.1");
        assert_eq!(ch.source, "manual");
        assert_eq!(ch.last_seen_at, 42);
    }

    #[test]
    fn os_hostname_returns_non_empty() {
        let h = os_hostname();
        assert!(!h.is_empty());
    }
}
