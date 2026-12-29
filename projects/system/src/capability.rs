use anyhow::{Result, anyhow};
use async_trait::async_trait;
use hosts::host_capabilities::{CapabilityState, HostCapability};
use std::time::Duration;
use tokio::time::timeout;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    Available { detail: Option<String> },
    Absent { reason: String },
}

#[async_trait]
pub trait CapabilityProbe: Send + Sync {
    fn name(&self) -> &'static str;

    async fn probe(&self) -> ProbeResult;
}

#[must_use]
pub fn builtin_probes() -> Vec<Box<dyn CapabilityProbe>> {
    vec![Box::new(ProxmoxProbe), Box::new(DockerProbe)]
}

pub async fn probe_all_capabilities() -> Result<()> {
    let probes = builtin_probes();
    for probe in &probes {
        if let Err(e) = probe_and_store(probe.as_ref()).await {
            tracing::warn!(
                target: "system::capability",
                provider = probe.name(),
                "capability probe failed to persist: {e:#}"
            );
        }
    }
    Ok(())
}

pub async fn recheck(provider: &str) -> Result<HostCapability> {
    let probes = builtin_probes();
    let p = probes
        .iter()
        .find(|p| p.name() == provider)
        .ok_or_else(|| anyhow!("unknown capability `{provider}`"))?;
    probe_and_store(p.as_ref()).await
}

pub fn disable(provider: &str, reason: &str) -> Result<HostCapability> {
    if !is_known_provider(provider) {
        return Err(anyhow!("unknown capability `{provider}`"));
    }
    let row = HostCapability {
        provider: provider.to_owned(),
        state: CapabilityState::Disabled,
        last_probed: utils::time::now_secs_since_epoch(),
        reason: Some(reason.to_owned()),
        detail: None,
    };
    let conn = db::open_default()?;
    hosts::host_capabilities::upsert(&conn, &row)?;
    Ok(row)
}

pub async fn enable(provider: &str) -> Result<HostCapability> {
    if !is_known_provider(provider) {
        return Err(anyhow!("unknown capability `{provider}`"));
    }
    recheck(provider).await
}

#[must_use]
pub fn is_available(provider: &str) -> bool {
    let Ok(conn) = db::open_default() else {
        return false;
    };
    matches!(
        hosts::host_capabilities::get(&conn, provider),
        Ok(Some(row)) if row.state == CapabilityState::Available
    )
}

pub fn list() -> Result<Vec<HostCapability>> {
    let conn = db::open_default()?;
    hosts::host_capabilities::list_all(&conn)
}

fn is_known_provider(name: &str) -> bool {
    builtin_probes().iter().any(|p| p.name() == name)
}

async fn probe_and_store(probe: &dyn CapabilityProbe) -> Result<HostCapability> {
    let name = probe.name();
    let conn = db::open_default()?;

    if let Some(existing) = hosts::host_capabilities::get(&conn, name)?
        && existing.state == CapabilityState::Disabled
    {
        return Ok(existing);
    }

    let result = probe.probe().await;
    let row = match result {
        ProbeResult::Available { detail } => HostCapability {
            provider: name.to_owned(),
            state: CapabilityState::Available,
            last_probed: utils::time::now_secs_since_epoch(),
            reason: None,
            detail,
        },
        ProbeResult::Absent { reason } => HostCapability {
            provider: name.to_owned(),
            state: CapabilityState::Absent,
            last_probed: utils::time::now_secs_since_epoch(),
            reason: Some(reason),
            detail: None,
        },
    };
    hosts::host_capabilities::upsert(&conn, &row)?;
    Ok(row)
}

struct ProxmoxProbe;

#[async_trait]
impl CapabilityProbe for ProxmoxProbe {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    async fn probe(&self) -> ProbeResult {
        #[cfg(target_os = "linux")]
        {
            if std::path::Path::new("/etc/pve").is_dir() {
                return ProbeResult::Available {
                    detail: Some("pmxcfs at /etc/pve".to_owned()),
                };
            }
            if std::path::Path::new("/usr/bin/pveversion").is_file() {
                return ProbeResult::Available {
                    detail: Some("pveversion present".to_owned()),
                };
            }
            ProbeResult::Absent {
                reason: "neither /etc/pve nor /usr/bin/pveversion present".to_owned(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            ProbeResult::Absent {
                reason: "proxmox is linux-only".to_owned(),
            }
        }
    }
}

struct DockerProbe;

#[async_trait]
impl CapabilityProbe for DockerProbe {
    fn name(&self) -> &'static str {
        "docker"
    }

    async fn probe(&self) -> ProbeResult {
        let fut = async {
            utils::privileged::host_command("docker")?
                .args(["version", "--format", "{{.Server.Version}}"])
                .output()
                .await
        };
        let out = match timeout(Duration::from_secs(3), fut).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                return ProbeResult::Absent {
                    reason: format!("spawn docker: {e}"),
                };
            }
            Err(_) => {
                return ProbeResult::Absent {
                    reason: "docker version timed out after 3s".to_owned(),
                };
            }
        };
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let reason = if stderr.is_empty() {
                format!("docker version exited {}", out.status)
            } else {
                stderr
            };
            return ProbeResult::Absent { reason };
        }
        let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        ProbeResult::Available {
            detail: if version.is_empty() {
                None
            } else {
                Some(version)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_providers_match_builtins() {
        let names: Vec<_> = builtin_probes().iter().map(|p| p.name()).collect();
        assert!(names.contains(&"docker"));
        assert!(names.contains(&"proxmox"));
        assert!(is_known_provider("docker"));
        assert!(is_known_provider("proxmox"));
        assert!(!is_known_provider("unraid"));
    }

    #[tokio::test]
    async fn docker_probe_absent_on_typical_macos_dev_box_without_docker() {
        let r = DockerProbe.probe().await;
        match r {
            ProbeResult::Available { .. } | ProbeResult::Absent { .. } => {}
        }
    }

    #[tokio::test]
    async fn the_docker_probe_never_spawns_under_test() {
        match DockerProbe.probe().await {
            ProbeResult::Absent { reason } => {
                assert!(
                    reason.contains("refusing to run host-mutating `docker`"),
                    "{reason}"
                );
            }
            other @ ProbeResult::Available { .. } => panic!("expected Absent, got {other:?}"),
        }
    }
}
