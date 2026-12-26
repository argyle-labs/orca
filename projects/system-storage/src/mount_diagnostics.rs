use std::sync::Arc;

use anyhow::{Result, anyhow};
use contract::BoxFuture;
use contract::diagnostics::{
    DiagnoseArgs, DiagnosticsProvider, Finding, RepairArgs, RepairOutcome, Severity,
};
use plugin_toolkit::storage::mount_audit::{self, MountFinding, MountKind, MountSpec, Risk};

pub const PROVIDER_NAME: &str = "mounts";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMount {
    pub key: String,
    pub source: String,
    pub target: String,
    pub kind: MountKind,
    pub size_limit_bytes: Option<u64>,
    pub read_only: bool,
}

fn parse_size(v: &str) -> Option<u64> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    let last = v.chars().last()?;
    let without_unit = || v.strip_suffix(last).unwrap_or(v);
    let (digits, mult) = match last.to_ascii_uppercase() {
        'K' => (without_unit(), 1024u64),
        'M' => (without_unit(), 1024 * 1024),
        'G' => (without_unit(), 1024 * 1024 * 1024),
        'T' => (without_unit(), 1024u64.pow(4)),
        c if c.is_ascii_digit() => (v, 1),
        _ => return None,
    };
    digits.trim().parse::<u64>().ok()?.checked_mul(mult)
}

pub fn parse_pct_config(vmid: &str, text: &str) -> Vec<ParsedMount> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !key
            .strip_prefix("mp")
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let mut parts = rest.trim().split(',');
        let Some(source) = parts.next().map(str::trim) else {
            continue;
        };
        if source.is_empty() {
            continue;
        }
        let mut target = String::new();
        let mut size_limit_bytes = None;
        let mut read_only = false;
        for opt in parts {
            let Some((k, v)) = opt.split_once('=') else {
                continue;
            };
            match k.trim() {
                "mp" => v.trim().clone_into(&mut target),
                "size" => size_limit_bytes = parse_size(v),
                "ro" | "readonly" => read_only = matches!(v.trim(), "1" | "true" | "yes"),
                _ => {}
            }
        }
        out.push(ParsedMount {
            key: key.to_owned(),
            source: source.to_owned(),
            target,
            kind: if source.starts_with('/') {
                MountKind::Bind
            } else {
                MountKind::Volume
            },
            size_limit_bytes,
            read_only,
        });
        if let Some(last) = out.last_mut() {
            last.key = format!("{vmid}:{}", last.key);
        }
    }
    out
}

#[cfg(unix)]
fn on_host_root_fs(path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(here) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(root) = std::fs::metadata("/") else {
        return false;
    };
    here.dev() == root.dev()
}

#[cfg(not(unix))]
fn on_host_root_fs(_path: &str) -> bool {
    false
}

fn to_spec(p: &ParsedMount) -> MountSpec {
    MountSpec {
        id: p.key.clone(),
        source: p.source.clone(),
        target: p.target.clone(),
        kind: p.kind,
        size_limit_bytes: p.size_limit_bytes,
        read_only: p.read_only,
        on_host_root_fs: p.kind == MountKind::Bind && on_host_root_fs(&p.source),
        consumed: None,
    }
}

fn finding_for(f: &MountFinding) -> Finding {
    let (id, severity, title) = match f.risk {
        Risk::UnboundedOnHostRootFs => (
            "mount-unbounded-on-host-root",
            Severity::Crit,
            format!("{}: uncapped bind mount on the host root filesystem", f.id),
        ),
        Risk::UnboundedScratch => (
            "mount-unbounded-scratch",
            Severity::Warn,
            format!("{}: uncapped writable bind mount", f.id),
        ),
        Risk::UnusedProvisioned => (
            "mount-unused-provisioned",
            Severity::Info,
            format!("{}: provisioned mount with no known consumer", f.id),
        ),
    };
    Finding {
        id: id.to_owned(),
        provider: PROVIDER_NAME.to_owned(),
        severity,
        title,
        detail: f.detail.clone(),
        repair: None,
    }
}

const PCT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

async fn pct(args: &[&str]) -> Result<String> {
    let out = tokio::time::timeout(
        PCT_TIMEOUT,
        utils::privileged::host_command("pct")?
            .args(args)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| anyhow!("pct {} timed out after {:?}", args.join(" "), PCT_TIMEOUT))??;
    if !out.status.success() {
        return Err(anyhow!(
            "pct {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn vmids() -> Result<Vec<String>> {
    let out = pct(&["list"]).await?;
    Ok(out
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .filter(|id| id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty())
        .map(str::to_owned)
        .collect())
}

#[derive(Clone, Copy, Debug)]
pub struct MountDiagnostics;

impl DiagnosticsProvider for MountDiagnostics {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        Box::pin(async move {
            let mut specs = Vec::new();
            for vmid in vmids().await? {
                let Ok(text) = pct(&["config", &vmid]).await else {
                    continue;
                };
                specs.extend(parse_pct_config(&vmid, &text).iter().map(to_spec));
            }
            Ok(mount_audit::audit(&specs).iter().map(finding_for).collect())
        })
    }

    fn repair(&self, args: RepairArgs) -> BoxFuture<'_, Result<RepairOutcome>> {
        Box::pin(async move {
            Err(anyhow!(
                "{PROVIDER_NAME} has no automatic repair for {:?}: capping a mount means \
                 moving its source to a dedicated volume or changing the writer's config, \
                 and both relocate a running service's data",
                args.repair_id
            ))
        })
    }
}

pub fn register() {
    if !system::capability::is_available("proxmox") {
        return;
    }
    contract::diagnostics::register_provider(Arc::new(MountDiagnostics));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pct_is_never_spawned_under_test() {
        let err = pct(&["list"]).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("refusing to run host-mutating `pct`"),
            "{err}"
        );
    }

    const CT113: &str = "\
arch: amd64
cores: 4
hostname: jellyfin
memory: 8192
mp0: /srv/jellyfin-transcode,mp=/transcode
mp1: local-lvm:vm-113-disk-1,mp=/var/lib/jellyfin,size=32G
mp2: /mnt/media,mp=/media,ro=1
net0: name=eth0,bridge=vmbr0
rootfs: local-lvm:vm-113-disk-0,size=16G
swap: 512
";

    #[test]
    fn the_transcode_mount_is_parsed_the_way_pct_writes_it() {
        let got = parse_pct_config("113", CT113);
        let mp0 = got.iter().find(|m| m.key == "113:mp0").expect("mp0");
        assert_eq!(mp0.source, "/srv/jellyfin-transcode");
        assert_eq!(mp0.target, "/transcode");
        assert_eq!(mp0.kind, MountKind::Bind);
        assert_eq!(mp0.size_limit_bytes, None);
        assert!(!mp0.read_only);
    }

    #[test]
    fn rootfs_and_non_mount_lines_are_not_mounts() {
        let got = parse_pct_config("113", CT113);
        let keys: Vec<&str> = got.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, vec!["113:mp0", "113:mp1", "113:mp2"]);
        assert!(!keys.iter().any(|k| k.contains("rootfs")));
        assert!(!keys.iter().any(|k| k.contains("net") || k.contains("mem")));
    }

    #[test]
    fn a_storage_volume_is_not_a_bind() {
        let got = parse_pct_config("113", CT113);
        let mp1 = got.iter().find(|m| m.key == "113:mp1").expect("mp1");
        assert_eq!(mp1.kind, MountKind::Volume);
        assert_eq!(mp1.size_limit_bytes, Some(32 * 1024 * 1024 * 1024));
    }

    #[test]
    fn a_read_only_bind_is_recognised_as_read_only() {
        let got = parse_pct_config("113", CT113);
        let mp2 = got.iter().find(|m| m.key == "113:mp2").expect("mp2");
        assert_eq!(mp2.kind, MountKind::Bind);
        assert!(mp2.read_only);
        assert!(
            mount_audit::audit(&[MountSpec {
                on_host_root_fs: true,
                ..to_spec(mp2)
            }])
            .is_empty()
        );
    }

    #[test]
    fn pve_size_units_parse_and_an_unknown_unit_does_not_invent_a_cap() {
        assert_eq!(parse_size("8G"), Some(8 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("512M"), Some(512 * 1024 * 1024));
        assert_eq!(parse_size("1024K"), Some(1024 * 1024));
        assert_eq!(parse_size("2T"), Some(2 * 1024u64.pow(4)));
        assert_eq!(parse_size("4096"), Some(4096));
        assert_eq!(parse_size("8Z"), None);
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("G"), None);
    }

    #[test]
    fn the_uncapped_host_root_bind_outranks_the_merely_uncapped_one() {
        let specs = vec![
            MountSpec {
                on_host_root_fs: false,
                ..to_spec(&parse_pct_config("100", "mp0: /mnt/other,mp=/scratch")[0])
            },
            MountSpec {
                on_host_root_fs: true,
                ..to_spec(&parse_pct_config("113", "mp0: /srv/jellyfin-transcode,mp=/transcode")[0])
            },
        ];
        let findings = mount_audit::audit(&specs);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].risk, Risk::UnboundedOnHostRootFs);
        assert_eq!(findings[0].id, "113:mp0");

        let f = finding_for(&findings[0]);
        assert_eq!(f.severity, Severity::Crit);
        assert_eq!(f.provider, PROVIDER_NAME);
        assert_eq!(finding_for(&findings[1]).severity, Severity::Warn);
    }

    #[test]
    fn a_mount_is_never_reported_as_unused() {
        let spec = to_spec(&parse_pct_config("113", "mp1: local-lvm:vol,mp=/x,size=8G")[0]);
        assert_eq!(spec.consumed, None);
        assert!(mount_audit::audit(&[spec]).is_empty());
    }

    #[test]
    fn host_root_membership_is_measured_not_guessed_from_the_path() {
        assert!(on_host_root_fs("/"));
        assert!(!on_host_root_fs("/definitely/not/a/real/path/orca-test"));
    }

    #[test]
    fn a_malformed_config_line_is_skipped_not_fatal() {
        let got = parse_pct_config("1", "mp0:\nmp1: ,mp=/x\nmp: /a,mp=/b\nmpX: /a,mp=/b\n");
        assert!(got.is_empty(), "{got:?}");
    }
}
