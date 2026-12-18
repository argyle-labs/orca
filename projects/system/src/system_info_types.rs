//! Cross-platform OS / hardware / process / network snapshot types.
//!
//! Pure data shapes — no collectors here. Collection logic lives in
//! `server::system_info` (sysinfo-based). Moved out of `fleet::lifecycle`
//! so domain crates can depend on the snapshot shape without pulling in
//! the full install-lifecycle module.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Cross-platform OS / hardware / process / network snapshot. Every field is optional so the same shape works on macOS, Linux, and (eventually) Windows — a collector failure leaves the field `None` rather than breaking the whole report."
)]
pub struct SystemInfoReport {
    // ── OS ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Linux distro long name (`Ubuntu 24.04.2 LTS`). `None` on macOS.")]
    pub distro: Option<String>,

    // ── Virtualization ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Hypervisor / container kind: `kvm`, `qemu`, `vmware`, `lxc`, `docker`, `none`, etc. Linux-only. Container signals (`container=` in `/proc/1/environ`, `/run/systemd/container`, `/.dockerenv`, `/proc/1/cgroup`, lxcfs mounted over `/proc`) win over DMI (`/sys/class/dmi/id/`), which inside a container describes the host. macOS reports `None`."
    )]
    pub virtualization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "DMI system vendor (`QEMU`, `Dell Inc.`, `LENOVO`, ...). Linux-only."
    )]
    pub dmi_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "DMI product name (`Standard PC (i440FX + PIIX, 1996)`, ...). Linux-only."
    )]
    pub dmi_product: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Cluster this host belongs to, when it is a member of one (e.g. the proxmox corosync `cluster_name` from `/etc/pve/corosync.conf`). Self-reported and mesh-propagated, so ANY daemon can group peers by cluster without the cluster's plugin loaded locally — the inventory layer buckets by this in addition to the local `ClusterRoster`. `None` for standalone hosts. NEVER set by user config."
    )]
    pub cluster: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Canonical system-type tag for this host. Exactly one value per host. Drives expected-capability lookup and service-discovery class selection. Values: `\"unraid\"`, `\"proxmox-ve\"`, `\"proxmox-backup-server\"`, `\"macos\"`, `\"debian\"`, `\"alpine\"`, `\"nixos\"`, `\"truenas-scale\"`, `\"truenas-core\"`, `\"linux\"` (fallback). `None` only when the detector failed to run."
    )]
    pub system_type: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Human-readable label for `system_type` (e.g. `\"Proxmox VE\"` for `\"proxmox-ve\"`). Server-owned so every surface renders identical text without re-implementing the switch per client. `None` when `system_type` is also `None`; unknown tags pass through verbatim."
    )]
    pub system_type_label: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Capabilities the detector observed on this host (e.g. `\"docker\"`, `\"vm-host\"`, `\"lxc-host\"`, `\"backup-target\"`, `\"gpu-nvidia\"`). Empty when none were detected. Compared against `expected_capabilities(system_type)` (a static table in the server crate) to produce anomaly badges in the UI."
    )]
    pub detected_capabilities: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Parallel-indexed human labels for `detected_capabilities`. Same length and ordering as `detected_capabilities`; empty when that vector is empty. Server-owned for the same reason as `system_type_label`."
    )]
    pub capability_labels: Vec<String>,

    // ── Hardware ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_logical: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_physical: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Aggregate CPU utilisation 0–100 %. Requires two sysinfo refreshes; always `None` on the very first CLI snapshot."
    )]
    pub cpu_usage_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Memory usage as a percent 0–100. Computed server-side as `min(100, mem_used_mb / mem_total_mb * 100)`. `None` when either numerator or denominator is missing, or when `mem_total_mb == 0`. Numerator: `mem_used_mb` (total − available). Denominator: `mem_total_mb`."
    )]
    pub mem_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "1-minute load average normalised against logical CPU count, expressed as a percent 0–100. Computed server-side as `min(100, load_avg_1 / cpu_logical * 100)`. `None` when either field is missing or `cpu_logical == 0` (no load average on Windows). Numerator: `load_avg_1`. Denominator: `cpu_logical`."
    )]
    pub load_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_available_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "GPUs detected on this host (NVIDIA via nvidia-smi; AMD via sysfs).")]
    pub gpus: Vec<GpuInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Host GIDs owning `/dev/kfd` and `/dev/dri/renderD*`, for AMD ROCm container `group_add`. Numeric because containers resolve group names against the image's `/etc/group`."
    )]
    pub amd_gpu_device_gids: Vec<u32>,

    // ── Host / uptime ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fqdn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_time_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Unix load averages (1/5/15 min). `None` on Windows.")]
    pub load_avg_1: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_avg_5: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_avg_15: Option<f64>,

    // ── This orca process ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_started_at_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_rss_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_threads: Option<u32>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Top processes by CPU usage at snapshot time. Capped at 10 entries (drawer renders them as a click-to-histogram table; widening the list is cheap server-side but wastes wire bytes the UI can't usefully render). Empty when sysinfo failed to enumerate."
    )]
    pub top_processes: Vec<TopProcess>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Rolling time-series — last N samples from this host's history ring (`~/.orca/history/system.jsonl`). Capped at ~720 points (≈1 h at the 5 s refresh cadence). Empty until the background refresher has written at least one tick."
    )]
    pub history: Vec<SystemHistoryPoint>,

    // ── Storage (filesystem hosting ~/.orca) ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_fs_total_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_fs_avail_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_fs_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_fs_avail_mb: Option<u64>,

    // ── Runtime / integrations ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_peer_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_paired_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Tier-2 secrets-storage permission (`secure`) for this host. `true` = this host is authorized to hold encrypted secrets replicated from other mesh members. Surfaced in the host drawer as a SECURE toggle, independent of cert trust."
    )]
    pub secure: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "`true` when this host's mesh accept loop (plugin host, default port 12002) currently holds a TCP listener. `false` when the bind failed at startup, the host was stopped, or it has not yet started. Surfaces silent mesh-port bind failures that previously rendered a host as \"healthy\" in `system_detail` while it was invisible to peers. See [[project-system-detail-hides-mesh-bind-failure]]."
    )]
    pub mesh_listening: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Port the mesh accept loop is configured to bind. Paired with `mesh_listening` so operators can see *which* port is (or isn't) open without cross-referencing config."
    )]
    pub mesh_port: Option<u16>,

    // ── Network interfaces ──
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interfaces: Vec<NetIfaceDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_ipv4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_ipv6: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Wall-clock when this snapshot was collected. Cached snapshots may be up to ~30s stale; consumers use this to decide whether to trust a metric like load average."
    )]
    pub snapshot_at_unix: Option<i64>,

    // ── Topology ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Inferred parent in the physical/virtual/container hierarchy. Set by the inference task (mac-match on peers' `claims`), never by user config. `None` until a claim matches one of this host's interface MACs."
    )]
    pub parent_peer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Kind of parent edge: `\"hypervisor\"` (VM under a host), `\"host\"` (container under its docker host), or `None`."
    )]
    pub parent_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Things this host claims to host (VMs it runs, containers under its docker socket, LXCs, etc.). Populated by colocated provider plugins (proxmox, unraid, docker, ...). Each entry's `macs` is the join key the inference layer matches against other peers' `interfaces[].mac`. `TopologyClaim` lives in `contract` so plugins can emit it without depending on `system`."
    )]
    pub claims: Vec<contract::TopologyClaim>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct NetIfaceDto {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ipv4: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ipv6: Vec<String>,
    #[serde(default)]
    #[schemars(description = "True for loopback interfaces (lo / lo0).")]
    pub loopback: bool,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One process in the host's top-N-by-CPU snapshot. Names are basenames (e.g. `plex-media-server`), not full argv. Memory is RSS in MiB."
)]
pub struct TopProcess {
    pub pid: u32,
    pub name: String,
    #[schemars(
        description = "Aggregate CPU% across all cores (0..=100*N_cores in sysinfo's units; the collector normalises to a 0..=100 single-core scale before emitting)."
    )]
    pub cpu_percent: f32,
    #[schemars(description = "Resident set size in MiB.")]
    pub mem_mb: u64,
}

// Persisted snake_case in the local metrics db so a v0.2.1-rc.11 daemon can
// still read the history after a downgrade.
#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "One sample in the per-host rolling history ring. Written every refresh tick by the daemon, read back as `SystemInfoReport.history`."
)]
pub struct SystemHistoryPoint {
    #[schemars(description = "Unix seconds at sample time.")]
    pub ts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_total_mb: Option<u64>,
    #[serde(default)]
    #[schemars(
        description = "RSS of this orca process at sample time, in MiB. Lets the history ring carry the daemon's own memory footprint alongside host memory so a leak in orca is distinguishable from host-wide pressure."
    )]
    pub process_rss_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Capacity of the filesystem hosting `~/.orca`, in GiB. Sampled into the ring so capacity can be judged by TREND rather than by a current-level threshold — see [`utils::capacity_trend`]. Without a series there is nothing to fit, and \"85% and climbing fast\" is indistinguishable from \"85% for two years\"."
    )]
    pub fs_total_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Used space on that filesystem, in GiB (`total - avail`). Stored as used rather than avail so it shares the monotonic-growth orientation of every other `*_used_*` field in this struct."
    )]
    pub fs_used_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuPoint>,
}

// Persisted inside [`SystemHistoryPoint`]; snake_case for the same reason.
#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "One GPU's reading inside a `SystemHistoryPoint`. Matched to a live `GpuInfo` by `name` (driver-stable across ticks)."
)]
pub struct GpuPoint {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_c: Option<f32>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One GPU detected on the host.")]
pub struct GpuInfo {
    #[schemars(description = "Display name from driver (e.g. `NVIDIA GeForce RTX 4090`).")]
    pub name: String,
    #[schemars(description = "Source driver: `\"nvidia\"`, `\"amd\"`, `\"intel\"`.")]
    pub vendor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_used_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "GPU core utilisation 0–100 %.")]
    pub utilization_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "GPU temperature in °C.")]
    pub temperature_c: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Driver/tool availability: `\"ok\"` when metrics are live, `\"no_driver\"` when the GPU was detected via sysfs/PCI but the user-space driver or query tool is absent, `\"no_metrics\"` when the driver is loaded but doesn't expose utilization (e.g. Intel iGPU without `intel_gpu_top`)."
    )]
    pub driver_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Suggested package to install to get full metrics. Distro-specific; only populated when `driver_status = \"no_driver\"` or `\"no_metrics\"`."
    )]
    pub driver_install_hint: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_point_serializes_snake_case() {
        let p = SystemHistoryPoint {
            ts: 1,
            cpu_percent: Some(12.5),
            mem_used_mb: Some(100),
            process_rss_mb: Some(7),
            fs_used_gb: Some(3),
            gpus: vec![GpuPoint {
                name: "g".into(),
                vram_used_mb: Some(9),
                ..Default::default()
            }],
            ..Default::default()
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["cpu_percent"], 12.5);
        assert_eq!(v["mem_used_mb"], 100);
        assert_eq!(v["process_rss_mb"], 7);
        assert_eq!(v["fs_used_gb"], 3);
        assert_eq!(v["gpus"][0]["vram_used_mb"], 9);
        assert!(v.get("cpuPercent").is_none(), "{v}");
        assert!(v["gpus"][0].get("vramUsedMb").is_none(), "{v}");
    }

    #[test]
    fn history_point_decodes_snake_and_camel_case() {
        for json in [
            r#"{"ts":1,"cpu_percent":12.5,"mem_used_mb":100,"process_rss_mb":7,"fs_used_gb":3,"gpus":[{"name":"g","vram_used_mb":9,"temperature_c":40.0}]}"#,
            r#"{"ts":1,"cpuPercent":12.5,"memUsedMb":100,"processRssMb":7,"fsUsedGb":3,"gpus":[{"name":"g","vramUsedMb":9,"temperatureC":40.0}]}"#,
        ] {
            let p: SystemHistoryPoint = serde_json::from_str(json).unwrap();
            assert_eq!(p.cpu_percent, Some(12.5), "{json}");
            assert_eq!(p.mem_used_mb, Some(100), "{json}");
            assert_eq!(p.process_rss_mb, Some(7), "{json}");
            assert_eq!(p.fs_used_gb, Some(3), "{json}");
            assert_eq!(p.gpus[0].vram_used_mb, Some(9), "{json}");
            assert_eq!(p.gpus[0].temperature_c, Some(40.0), "{json}");
        }
    }
}

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[schemars(
    description = "Lean topology facts surfaced on the roster's `system.detail` and carried through the mesh roster (`MeshPeerDto`/`MeshInstance`) so parent-inference, cluster grouping, and host-card rendering work without fetching the fat `SystemInfoReport`. Every field here is one the roster/topology consumers actually read — the heavy host facts (hardware, processes, interfaces, history, charts) live on `system.info.detail` and are never dialed on a read path. Projected from a collected `SystemInfoReport` via `From`."
)]
pub struct TopologyFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "OS hostname (`System::host_name`).")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fqdn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Canonical system-type tag (`proxmox-ve`, `unraid`, `macos`, ...).")]
    pub system_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Human label for `system_type` (server-owned).")]
    pub system_type_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Cluster membership (self-reported, mesh-propagated).")]
    pub cluster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Hypervisor / container kind (`kvm`, `lxc`, `docker`, `none`, ...).")]
    pub virtualization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Inferred parent peer id (mac-match on claims). Written by the mesh inference pass."
    )]
    pub parent_peer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Kind of parent edge (`hypervisor` / `host`).")]
    pub parent_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_ipv4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_ipv6: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "This host's interface MACs — the join key inference matches against other peers' claims."
    )]
    pub macs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Things this host claims to run (VMs/containers/LXCs). Each claim's `macs` is matched against peers' `macs` to build the topology tree. Absent when the answering verb does not report claims (`system.list`); an empty list means the host reported none."
    )]
    pub claims: Option<Vec<contract::TopologyClaim>>,
}

impl From<&SystemInfoReport> for TopologyFacts {
    fn from(r: &SystemInfoReport) -> Self {
        TopologyFacts {
            hostname: r.hostname.clone(),
            fqdn: r.fqdn.clone(),
            system_type: r.system_type.clone(),
            system_type_label: r.system_type_label.clone(),
            cluster: r.cluster.clone(),
            virtualization: r.virtualization.clone(),
            parent_peer_id: r.parent_peer_id.clone(),
            parent_kind: r.parent_kind.clone(),
            primary_ipv4: r.primary_ipv4.clone(),
            primary_ipv6: r.primary_ipv6.clone(),
            macs: r
                .interfaces
                .iter()
                .filter_map(|i| i.mac.clone())
                .filter(|m| !m.is_empty())
                .collect(),
            claims: Some(r.claims.clone()),
        }
    }
}
