//! Background-refreshed cross-platform system snapshot powering
//! `system.runtime-spec.system` (and therefore `system.list[].system`).
//!
//! Collection runs every 30s in a background task spawned at server start.
//! `current()` returns the most recent snapshot — fast (<1µs lock-free read),
//! never blocks on sysinfo. Bootstrapping callers that race the first refresh
//! get `None`; the first snapshot lands ~immediately after `spawn_refresher`.
//!
//! Relocated from `server::system_info` in slice A3.

pub mod history;
pub mod labels;
pub mod metrics;
pub mod system_type;

use crate::system_info_types::{GpuInfo, NetIfaceDto, SystemInfoReport};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use sysinfo::{Disks, Networks, Pid, ProcessRefreshKind, RefreshKind, System};

/// In-memory cache refresh interval. Tight enough that mount-state and
/// other LAN-visible changes reflect within the ≤2s bar set by
/// [[project-polling-rate-too-slow]] — LAN bandwidth is not the constraint
/// and a ~50-150ms scan at this cadence is <8% steady CPU. DB persistence
/// runs on its own cadence — see `server::host_status_writer`.
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Topology-claim refresh interval. Claims involve remote proxmox API
/// fan-out (one call per guest) so they can't run at REFRESH_INTERVAL —
/// that would hammer the API at ~20 calls/sec on a 40-guest fleet. VMs and
/// LXCs don't churn fast enough to need 2s freshness; 15s keeps the
/// inference tree fresh enough for the UI without overloading proxmox.
const CLAIMS_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

/// Default ceiling (MiB) for this process's own RSS. A breach is logged at
/// `warn` when RSS first crosses above the ceiling, then at most once per
/// [`RSS_WARN_INTERVAL`] while it stays above — never per tick — so a slow leak
/// in orca surfaces in the daemon log before it OOMs the box without burying
/// signal. Overridable via `ORCA_RSS_CEILING_MB`; set to `0` to disable.
const DEFAULT_RSS_CEILING_MB: u64 = 1024;

/// Re-warn cadence while RSS remains above the ceiling. The first crossing is
/// edge-triggered (immediate); subsequent warns are throttled to this interval.
const RSS_WARN_INTERVAL: Duration = Duration::from_secs(300);

/// Edge state for the RSS-ceiling warning: `true` while RSS is above the
/// ceiling. Flips false (with one INFO) when it drops back below, so the next
/// crossing warns immediately again.
static RSS_ABOVE_CEILING: AtomicBool = AtomicBool::new(false);

/// Resolve the RSS ceiling, honoring `ORCA_RSS_CEILING_MB`. A value of `0`
/// (default or override) means "no ceiling" and yields `None`.
fn rss_ceiling_mb() -> Option<u64> {
    let limit = std::env::var("ORCA_RSS_CEILING_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_RSS_CEILING_MB);
    (limit > 0).then_some(limit)
}

/// Pure predicate: does the report's `process_rss_mb` exceed `limit`? Returns
/// `false` when RSS is unknown (no false alarm on a missing reading) — only a
/// concrete reading strictly above the limit trips it.
fn rss_exceeds(report: &SystemInfoReport, limit: u64) -> bool {
    matches!(report.process_rss_mb, Some(rss) if rss > limit)
}

/// Edge-triggered + throttled RSS-ceiling logging. Emits one WARN when RSS
/// first crosses above `limit`, then at most once per [`RSS_WARN_INTERVAL`]
/// while it stays above, and one INFO when it drops back below — never per
/// tick. `rss_mb` is the current reading (for the log fields), `above` whether
/// it currently exceeds `limit`. Returns whether a WARN was emitted (for tests).
fn rss_ceiling_watch(rss_mb: Option<u64>, above: bool, limit: u64) -> bool {
    const KEY: &str = "system:rss-ceiling";
    let was_above = RSS_ABOVE_CEILING.swap(above, Ordering::Relaxed);
    match (above, was_above) {
        (true, false) => {
            // Edge: prime the throttle timer, then warn immediately.
            plugin_toolkit::logging::should_warn_throttled(KEY, RSS_WARN_INTERVAL);
            tracing::warn!(
                rss_mb,
                ceiling_mb = limit,
                "orca process RSS exceeds ceiling — possible leak"
            );
            true
        }
        (true, true) => {
            if plugin_toolkit::logging::should_warn_throttled(KEY, RSS_WARN_INTERVAL) {
                tracing::warn!(
                    rss_mb,
                    ceiling_mb = limit,
                    "orca process RSS still above ceiling — possible leak"
                );
                true
            } else {
                false
            }
        }
        (false, true) => {
            tracing::info!(
                rss_mb,
                ceiling_mb = limit,
                "orca process RSS back below ceiling"
            );
            false
        }
        (false, false) => false,
    }
}

static CACHE: OnceLock<Mutex<Option<Arc<SystemInfoReport>>>> = OnceLock::new();

fn cache() -> &'static Mutex<Option<Arc<SystemInfoReport>>> {
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Most-recent snapshot. `None` only before the first refresh completes.
pub fn current() -> Option<Arc<SystemInfoReport>> {
    cache().lock().ok().and_then(|g| g.clone())
}

/// Cached snapshot if available; otherwise collect synchronously and cache.
/// Use for short-lived processes (CLI invocations) that don't run the
/// background refresher. Caches the first collection so repeated CLI calls
/// in the same process don't re-pay the ~50-150ms scan.
pub fn current_or_collect() -> Arc<SystemInfoReport> {
    if let Some(s) = current() {
        return s;
    }
    let snap = Arc::new(collect_blocking());
    if let Ok(mut g) = cache().lock() {
        *g = Some(snap.clone());
    }
    snap
}

/// Spawn the background refresher. Idempotent: subsequent calls do nothing.
///
/// Keeps a single `sysinfo::System` alive between ticks so CPU usage is
/// measured as a delta between refreshes rather than always returning 0 %.
pub fn spawn_refresher() {
    let Some(key) = crate::periodic::daemon_key() else {
        return;
    };
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    tokio::spawn(key.scope(async move {
        let mut sys = System::new_with_specifics(
            RefreshKind::new()
                .with_memory(sysinfo::MemoryRefreshKind::everything())
                .with_cpu(sysinfo::CpuRefreshKind::everything())
                .with_processes(ProcessRefreshKind::everything()),
        );
        // Prime first tick — CPU usage will be 0 on this pass.
        sys.refresh_memory();
        sys.refresh_cpu_all();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

        let shutdown = crate::periodic::shutdown_token();
        // Claim collection involves remote proxmox API calls; cache between
        // ticks and only refresh on its own slower cadence. Tracked as a
        // tokio Instant so the first iteration always populates.
        let mut cached_claims: Vec<contract::TopologyClaim> = Vec::new();
        // Host-facts (e.g. proxmox cluster membership) come from plugin
        // providers over their platform API — same cost profile as claims, so
        // refreshed on the same slower cadence and cached between ticks.
        let mut cached_facts = contract::HostFacts::default();
        let mut cached_amd_gids: Vec<u32> = Vec::new();
        let mut claims_last_refresh: Option<tokio::time::Instant> = None;
        loop {
            tokio::select! {
                _ = tokio::time::sleep(REFRESH_INTERVAL) => {}
                _ = shutdown.cancelled() => return,
            }
            sys.refresh_memory();
            sys.refresh_cpu_all();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

            let gpus = collect_gpus().await;
            let need_claims_refresh = claims_last_refresh
                .map(|t| t.elapsed() >= CLAIMS_REFRESH_INTERVAL)
                .unwrap_or(true);
            if need_claims_refresh {
                cached_claims = crate::topology::collect_claims().await;
                cached_facts = contract::host_facts::collect().await;
                refresh_cluster_roster().await;
                cached_amd_gids = amd_gpu_device_gids();
                claims_last_refresh = Some(tokio::time::Instant::now());
            }
            let mut snap = snapshot_from_sys(&sys, gpus);
            snap.amd_gpu_device_gids.clone_from(&cached_amd_gids);
            snap.claims = cached_claims.clone();
            snap.cluster = own_cluster(
                &crate::mesh::cached_cluster_roster(),
                &snap,
                cached_facts.cluster.as_deref(),
            );
            if let Some(limit) = rss_ceiling_mb() {
                rss_ceiling_watch(snap.process_rss_mb, rss_exceeds(&snap, limit), limit);
            }
            if let Some(point) = history::point_from(&snap) {
                history::append(&point);
            }
            snap.history = history::read_tail(720);
            if let Ok(mut g) = cache().lock() {
                *g = Some(Arc::new(snap));
            }
        }
    }));
}

async fn refresh_cluster_roster() {
    use contract::ClusterRoster;
    match contract::cluster_roster::AggregateClusterRoster
        .list_clusters()
        .await
    {
        Ok(clusters) => crate::mesh::cache_cluster_roster(clusters),
        Err(e) => tracing::debug!("cluster roster refresh failed: {e:#}"),
    }
}

fn own_cluster(
    roster: &[contract::ClusterEntry],
    snap: &SystemInfoReport,
    reported: Option<&str>,
) -> Option<String> {
    let ips: Vec<&str> = snap
        .interfaces
        .iter()
        .flat_map(|i| i.ipv4.iter().chain(i.ipv6.iter()))
        .map(String::as_str)
        .chain(snap.primary_ipv4.as_deref())
        .collect();
    if let Some(name) = crate::mesh::cluster_of_host(roster, snap.hostname.as_deref(), &ips) {
        return Some(name);
    }
    let reported = reported?;
    let roster_knows = roster.iter().any(|c| c.name.as_deref() == Some(reported));
    (!roster_knows).then(|| reported.to_owned())
}

/// Synchronously collect a fresh snapshot (no prior `System` state — CPU
/// usage will be 0). Used by tests and by `current_or_collect` for CLI paths.
pub fn collect_blocking() -> SystemInfoReport {
    let mut sys = System::new_with_specifics(
        RefreshKind::new()
            .with_memory(sysinfo::MemoryRefreshKind::everything())
            .with_cpu(sysinfo::CpuRefreshKind::everything())
            .with_processes(ProcessRefreshKind::everything()),
    );
    sys.refresh_memory();
    sys.refresh_cpu_all();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    snapshot_from_sys(&sys, vec![])
}

/// Build a `SystemInfoReport` from a live (already-refreshed) `System`.
/// `gpus` is pre-collected by the async caller so this stays sync.
fn snapshot_from_sys(sys: &System, gpus: Vec<GpuInfo>) -> SystemInfoReport {
    let (virt, dmi_vendor, dmi_product) = detect_virtualization();
    let mut report = SystemInfoReport {
        snapshot_at_unix: Some(utils::time::now().unix_seconds()),
        arch: Some(std::env::consts::ARCH.to_string()),
        os_name: System::name(),
        os_version: System::os_version(),
        kernel_version: System::kernel_version(),
        distro: System::long_os_version().filter(|s| !s.is_empty()),
        hostname: System::host_name(),
        boot_time_unix: Some(System::boot_time() as i64),
        system_uptime_secs: Some(System::uptime()),
        virtualization: virt,
        dmi_vendor,
        dmi_product,
        // `cluster` is filled asynchronously in the refresher from registered
        // host-fact providers (the proxmox plugin reports it via the API);
        // core does not read proxmox-specific files. Defaults to None here.
        gpus,
        ..Default::default()
    };

    report.cpu_logical = Some(sys.cpus().len() as u32);
    report.cpu_physical = sys.physical_core_count().map(|c| c as u32);
    if let Some(c) = sys.cpus().first() {
        report.cpu_model = Some(c.brand().to_string());
    }
    // global_cpu_usage() requires two refreshes (delta); first call → 0.
    let usage = sys.global_cpu_usage();
    if usage > 0.0 {
        report.cpu_usage_percent = Some(usage);
    }

    let total_mem = sys.total_memory();
    let avail_mem = sys.available_memory();
    report.mem_total_mb = Some(total_mem / 1024 / 1024);
    report.mem_used_mb = Some(total_mem.saturating_sub(avail_mem) / 1024 / 1024);
    report.mem_available_mb = Some(avail_mem / 1024 / 1024);

    let total_swap = sys.total_swap();
    report.swap_total_mb = Some(total_swap / 1024 / 1024);
    report.swap_used_mb = Some(total_swap.saturating_sub(sys.free_swap()) / 1024 / 1024);

    let la = System::load_average();
    // Windows reports zeros for the load average; treat that as "absent".
    if la.one > 0.0 || la.five > 0.0 || la.fifteen > 0.0 {
        report.load_avg_1 = Some(la.one);
        report.load_avg_5 = Some(la.five);
        report.load_avg_15 = Some(la.fifteen);
    }

    let pid = std::process::id();
    report.process_pid = Some(pid);
    if let Some(p) = sys.process(Pid::from_u32(pid)) {
        let start = p.start_time() as i64;
        report.process_started_at_unix = Some(start);
        report.process_uptime_secs = Some(p.run_time());
        report.process_rss_mb = Some(p.memory() / 1024 / 1024);
        report.process_threads = p.tasks().map(|t| t.len() as u32);
    }

    // Top 10 processes by CPU. sysinfo reports cpu_usage() as 0..=100 per
    // logical core (i.e. up to 100*N_cores total) — normalise to a single
    // 0..=100 scale for consistent rendering across hosts with different
    // core counts.
    let cores = sys.cpus().len().max(1) as f32;
    let mut procs: Vec<crate::system_info_types::TopProcess> = sys
        .processes()
        .values()
        .map(|p| crate::system_info_types::TopProcess {
            pid: p.pid().as_u32(),
            name: p.name().to_string_lossy().to_string(),
            cpu_percent: p.cpu_usage() / cores,
            mem_mb: p.memory() / 1024 / 1024,
        })
        .collect();
    procs.sort_by(|a, b| {
        b.cpu_percent
            .partial_cmp(&a.cpu_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    procs.truncate(10);
    report.top_processes = procs;

    let orca_dir = orca_dir();
    if let Some(ref dir) = orca_dir {
        report.orca_dir = Some(dir.display().to_string());
        if let Some(d) = probe_disk(dir) {
            report.orca_fs_total_gb = Some(d.total / GIB);
            report.orca_fs_avail_gb = Some(d.avail / GIB);
            report.orca_fs_total_mb = Some(d.total / MIB);
            report.orca_fs_avail_mb = Some(d.avail / MIB);
        }
    }

    // Canonical system_type + observed capabilities. The detector takes the
    // OS-name strings sysinfo already collected above so it sees the same
    // values the rest of the report does, and probes the filesystem +
    // PATH directly for capability markers.
    let host_fs = system_type::RealHostFs;
    let sys_type = system_type::detect(&host_fs);
    report.system_type_label = Some(labels::system_type_label(&sys_type));
    report.system_family = Some(system_type::family(&sys_type).to_owned());
    report.system_type = Some(sys_type);
    let caps = system_type::detect_capabilities(&host_fs);
    report.capability_labels = caps.iter().map(|c| labels::capability_label(c)).collect();
    report.detected_capabilities = caps;

    // Precomputed percent triple — see `system_info::metrics` for semantics.
    // Computed after the underlying fields are set so the math sees the same
    // values clients would otherwise see.
    report.mem_percent = metrics::mem_percent(&report);
    report.load_percent = metrics::load_percent(&report);

    // Network interfaces via if-addrs (already a dep). sysinfo exposes
    // interface stats but not MAC + ip list cleanly.
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        use std::collections::BTreeMap;
        let mut by_name: BTreeMap<String, NetIfaceDto> = BTreeMap::new();
        for i in ifs {
            let entry = by_name
                .entry(i.name.clone())
                .or_insert_with(|| NetIfaceDto {
                    name: i.name.clone(),
                    mac: None,
                    ipv4: Vec::new(),
                    ipv6: Vec::new(),
                    loopback: false,
                });
            entry.loopback = entry.loopback || i.is_loopback();
            match i.ip() {
                std::net::IpAddr::V4(v4) => entry.ipv4.push(v4.to_string()),
                std::net::IpAddr::V6(v6) => entry.ipv6.push(v6.to_string()),
            }
        }
        // Pull MACs from sysinfo's network view, then collapse.
        let nets = Networks::new_with_refreshed_list();
        for (name, n) in nets.iter() {
            if let Some(iface) = by_name.get_mut(name) {
                let mac = n.mac_address();
                if mac.0 != [0u8; 6] {
                    iface.mac = Some(format!(
                        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                        mac.0[0], mac.0[1], mac.0[2], mac.0[3], mac.0[4], mac.0[5]
                    ));
                }
            }
        }
        // sysinfo returns all-zero MACs on alpine/musl LXC (e.g. bravo),
        // leaving every iface unpinned. Fall back to /sys/class/net for any
        // iface still missing a MAC.
        #[cfg(target_os = "linux")]
        for iface in by_name.values_mut() {
            if iface.mac.is_some() || iface.loopback {
                continue;
            }
            let path = format!("/sys/class/net/{}/address", iface.name);
            if let Ok(s) = std::fs::read_to_string(&path) {
                let trimmed = s.trim();
                if !trimmed.is_empty() && trimmed != "00:00:00:00:00:00" {
                    iface.mac = Some(trimmed.to_ascii_lowercase());
                }
            }
        }
        report.interfaces = by_name.into_values().collect();
        // Primary IPs: first non-loopback v4/v6.
        report.primary_ipv4 = report
            .interfaces
            .iter()
            .find(|i| !i.loopback && !i.ipv4.is_empty())
            .and_then(|i| i.ipv4.first().cloned());
        report.primary_ipv6 = report
            .interfaces
            .iter()
            .find(|i| !i.loopback && !i.ipv6.is_empty())
            .and_then(|i| i.ipv6.first().cloned());
    }

    // Mesh / paired counts straight from the DB. Best-effort: a DB error
    // leaves the fields `None` rather than poisoning the whole snapshot.
    if let Ok(conn) = db::open_default()
        && let Ok(peers) = db::mesh::list_peer_summaries(&conn)
    {
        report.mesh_peer_count = Some(peers.len() as u32);
        report.mesh_paired_count =
            Some(peers.iter().filter(|p| p.status == "active").count() as u32);
    }
    if let Ok(conn) = db::open_default()
        && let Ok(v) = db::mesh::get_secure(&conn)
    {
        report.secure = Some(v);
    }

    report.mesh_listening = Some(utils::mesh_status::is_listening());
    report.mesh_port = Some(db::ports::mesh_port());

    report
}

/// Detect GPUs — NVIDIA via `nvidia-smi`, AMD via sysfs, Intel via sysfs.
/// Collects from all sources and merges results.
async fn collect_gpus() -> Vec<GpuInfo> {
    let mut gpus = Vec::new();
    if let Ok(nvidia) = collect_nvidia_gpus().await {
        gpus.extend(nvidia);
    }
    gpus.extend(collect_amd_gpus());
    gpus.extend(collect_intel_gpus());
    gpus
}

#[cfg(target_os = "linux")]
fn amd_gpu_device_gids() -> Vec<u32> {
    use std::os::unix::fs::MetadataExt;
    let render_nodes = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("renderD"))
        });
    let mut gids: Vec<u32> = std::iter::once(PathBuf::from("/dev/kfd"))
        .chain(render_nodes)
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.gid())
        .collect();
    gids.sort_unstable();
    gids.dedup();
    gids
}

#[cfg(not(target_os = "linux"))]
const fn amd_gpu_device_gids() -> Vec<u32> {
    Vec::new()
}

async fn collect_nvidia_gpus() -> anyhow::Result<Vec<GpuInfo>> {
    let out = tokio::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .await?;
    if !out.status.success() {
        return Ok(vec![]);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_nvidia_smi_csv(&text))
}

/// Parse the CSV output of `nvidia-smi --query-gpu=...
/// --format=csv,noheader,nounits`. One `GpuInfo` per well-formed line
/// (`name,mem.total,mem.used,util,temp`); malformed lines are skipped.
fn parse_nvidia_smi_csv(text: &str) -> Vec<GpuInfo> {
    let mut gpus = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.splitn(5, ',').map(str::trim).collect();
        if parts.len() < 5 {
            continue;
        }
        gpus.push(GpuInfo {
            name: parts[0].to_string(),
            vendor: "nvidia".to_string(),
            vram_total_mb: parts[1].parse::<u64>().ok(),
            vram_used_mb: parts[2].parse::<u64>().ok(),
            utilization_percent: parts[3].parse::<f32>().ok(),
            temperature_c: parts[4].parse::<f32>().ok(),
            driver_status: Some("ok".to_string()),
            driver_install_hint: None,
        });
    }
    gpus
}

/// Read AMD GPU info from sysfs under `/sys/class/drm/card*/device/`.
fn collect_amd_gpus() -> Vec<GpuInfo> {
    #[cfg(not(target_os = "linux"))]
    return vec![];
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
            return vec![];
        };
        let mut gpus = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Only top-level card* (not renderD*, card*-*)
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let dev = path.join("device");
            // Must have amdgpu vendor marker
            let vendor_id = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
            if !vendor_id.trim().eq_ignore_ascii_case("0x1002") {
                continue;
            }
            let busy: Option<f32> = std::fs::read_to_string(dev.join("gpu_busy_percent"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            let vram_total: Option<u64> = std::fs::read_to_string(dev.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|b| b / 1024 / 1024);
            let vram_used: Option<u64> = std::fs::read_to_string(dev.join("mem_info_vram_used"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|b| b / 1024 / 1024);
            let card_name = std::fs::read_to_string(dev.join("product_name")).unwrap_or_default();
            let display_name = if card_name.trim().is_empty() {
                format!("AMD GPU ({})", name)
            } else {
                card_name.trim().to_string()
            };
            gpus.push(GpuInfo {
                name: display_name,
                vendor: "amd".to_string(),
                vram_total_mb: vram_total,
                vram_used_mb: vram_used,
                utilization_percent: busy,
                temperature_c: None,
                driver_status: Some("ok".to_string()),
                driver_install_hint: None,
            });
        }
        gpus
    }
}

/// Read Intel GPU info from sysfs under `/sys/class/drm/card*/device/`.
/// iGPUs and Intel Arc discrete GPUs both use vendor `0x8086`. Utilization
/// is not available via stable sysfs — we report the name only.
fn collect_intel_gpus() -> Vec<GpuInfo> {
    #[cfg(not(target_os = "linux"))]
    return vec![];
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
            return vec![];
        };
        let mut gpus = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let dev = path.join("device");
            let vendor_id = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
            if !vendor_id.trim().eq_ignore_ascii_case("0x8086") {
                continue;
            }
            // Intel GPUs may expose gt_act_freq_mhz but not gpu_busy_percent;
            // skip utilization rather than report misleading data.
            let card_name = std::fs::read_to_string(dev.join("product_name")).unwrap_or_default();
            let display_name = if card_name.trim().is_empty() {
                format!("Intel GPU ({})", name)
            } else {
                card_name.trim().to_string()
            };
            gpus.push(GpuInfo {
                name: display_name,
                vendor: "intel".to_string(),
                // iGPUs use shared system RAM; discrete Arc has VRAM but it's
                // not easily readable from stable sysfs without lspci or i915 debugfs.
                vram_total_mb: None,
                vram_used_mb: None,
                utilization_percent: None,
                temperature_c: None,
                // Utilization needs intel-gpu-tools (intel_gpu_top); available
                // via apt install intel-gpu-tools on Debian/Ubuntu.
                driver_status: Some("no_metrics".to_string()),
                driver_install_hint: Some("intel-gpu-tools".to_string()),
            });
        }
        gpus
    }
}

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const MIN_USABLE_FS_BYTES: u64 = GIB;

pub(crate) struct MountCandidate<'a> {
    pub mount: &'a Path,
    pub total: u64,
    pub read_only: bool,
}

pub(crate) struct DiskUsage {
    pub mount: PathBuf,
    pub total: u64,
    pub avail: u64,
}

pub(crate) fn pick_mount(dir: &Path, candidates: &[MountCandidate<'_>]) -> Option<usize> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let longest = |usable_only: bool| {
        candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| dir.starts_with(c.mount))
            .filter(|(_, c)| !usable_only || (!c.read_only && c.total >= MIN_USABLE_FS_BYTES))
            .max_by_key(|(_, c)| c.mount.as_os_str().len())
            .map(|(i, _)| i)
    };
    longest(true).or_else(|| longest(false))
}

pub(crate) fn probe_disk(dir: &Path) -> Option<DiskUsage> {
    let disks = Disks::new_with_refreshed_list();
    let list = disks.list();
    let candidates: Vec<MountCandidate<'_>> = list
        .iter()
        .map(|d| MountCandidate {
            mount: d.mount_point(),
            total: d.total_space(),
            read_only: d.is_read_only(),
        })
        .collect();
    let d = &list[pick_mount(dir, &candidates)?];
    Some(DiskUsage {
        mount: d.mount_point().to_path_buf(),
        total: d.total_space(),
        avail: d.available_space(),
    })
}

fn orca_dir() -> Option<PathBuf> {
    files::ops::orca_home()
}

/// Returns `(virtualization, dmi_vendor, dmi_product)`.
///
/// Linux: reads `/sys/class/dmi/id/sys_vendor` + `product_name` (KVM/QEMU
/// guests under Proxmox/libvirt show `QEMU` + a generic PC product), plus the
/// container signals [`classify_virtualization`] weighs. macOS: all `None`.
fn detect_virtualization() -> (Option<String>, Option<String>, Option<String>) {
    #[cfg(not(target_os = "linux"))]
    {
        (None, None, None)
    }
    #[cfg(target_os = "linux")]
    {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let vendor =
            Some(read("/sys/class/dmi/id/sys_vendor").trim().to_string()).filter(|s| !s.is_empty());
        let product = Some(read("/sys/class/dmi/id/product_name").trim().to_string())
            .filter(|s| !s.is_empty());
        let virt = classify_virtualization(&ContainerSignals {
            // Unreadable without root; the other signals cover that case.
            init_environ: &read("/proc/1/environ"),
            systemd_container: &read("/run/systemd/container"),
            cgroup: &read("/proc/1/cgroup"),
            mountinfo: &read("/proc/self/mountinfo"),
            dockerenv: std::path::Path::new("/.dockerenv").exists(),
            vendor: vendor.as_deref(),
            product: product.as_deref(),
        });
        (virt, vendor, product)
    }
}

/// Raw evidence for [`classify_virtualization`], kept separate from the reads
/// so the classification is testable.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct ContainerSignals<'a> {
    /// `/proc/1/environ`: NUL-separated; LXC and most runtimes set `container=`.
    init_environ: &'a str,
    /// `/run/systemd/container`, written by systemd inside a container.
    systemd_container: &'a str,
    cgroup: &'a str,
    mountinfo: &'a str,
    dockerenv: bool,
    vendor: Option<&'a str>,
    product: Option<&'a str>,
}

/// Container signals are checked before DMI: inside a container DMI describes
/// the host, so a Proxmox LXC would otherwise read as bare metal (`none`).
/// cgroup v2 namespaces hide the `/lxc/` path, and Alpine (OpenRC) writes no
/// `/run/systemd/container`, so the lxcfs mounts Proxmox puts over `/proc` are
/// the signal that survives an unprivileged read.
/// A Proxmox host mounts lxcfs too (at `/var/lib/lxcfs`); only a container
/// has it mounted OVER `/proc`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn lxcfs_over_proc(mountinfo_line: &str) -> bool {
    let mount_point = mountinfo_line.split(' ').nth(4).unwrap_or_default();
    mount_point.starts_with("/proc/") && mountinfo_line.contains(" lxcfs ")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn classify_virtualization(s: &ContainerSignals) -> Option<String> {
    let declared = s
        .init_environ
        .split('\0')
        .filter_map(|kv| kv.strip_prefix("container="))
        .map(str::trim)
        .find(|c| !c.is_empty())
        .or(Some(s.systemd_container.trim()))
        .filter(|c| !c.is_empty());
    if let Some(c) = declared {
        return Some(if c.starts_with("lxc") { "lxc" } else { c }.to_string());
    }
    if s.dockerenv || s.cgroup.contains("/docker/") || s.cgroup.contains("docker-") {
        return Some("docker".to_string());
    }
    if s.cgroup.contains("/lxc/")
        || s.cgroup.contains("lxc-")
        || s.mountinfo.lines().any(lxcfs_over_proc)
    {
        return Some("lxc".to_string());
    }
    match s.vendor {
        Some("QEMU") => Some("kvm".to_string()),
        Some("VMware, Inc.") => Some("vmware".to_string()),
        Some("Microsoft Corporation") if s.product == Some("Virtual Machine") => {
            Some("hyperv".to_string())
        }
        Some("Xen") => Some("xen".to_string()),
        Some("innotek GmbH") => Some("virtualbox".to_string()),
        Some(_) => Some("none".to_string()),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pick_mount_resolves_symlinked_dir_past_tiny_read_only_root() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path();
        let real = tmp.join("var").join("home");
        std::fs::create_dir_all(&real).unwrap();
        let link = tmp.join("home");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let real_var = std::fs::canonicalize(tmp.join("var")).unwrap();
        let root = std::path::Path::new("/");
        let candidates = [
            super::MountCandidate {
                mount: root,
                total: 0,
                read_only: true,
            },
            super::MountCandidate {
                mount: &real_var,
                total: 500 * super::GIB,
                read_only: false,
            },
        ];
        assert_eq!(super::pick_mount(&link, &candidates), Some(1));
    }

    #[test]
    fn pick_mount_falls_back_to_only_match_even_if_unusable() {
        let root = std::path::Path::new("/");
        let candidates = [super::MountCandidate {
            mount: root,
            total: 0,
            read_only: true,
        }];
        assert_eq!(
            super::pick_mount(std::path::Path::new("/nope/x"), &candidates),
            Some(0)
        );
    }

    use super::*;

    fn signals<'a>() -> ContainerSignals<'a> {
        ContainerSignals {
            init_environ: "",
            systemd_container: "",
            cgroup: "0::/\n",
            mountinfo: "",
            dockerenv: false,
            vendor: Some("Dell Inc."),
            product: Some("PowerEdge R730"),
        }
    }

    #[test]
    fn an_alpine_lxc_on_cgroup_v2_is_lxc_not_bare_metal() {
        // Proxmox LXC, cgroup v2, OpenRC, unprivileged read of /proc/1/environ:
        // the lxcfs mounts are the only evidence, and DMI names the host.
        let s = ContainerSignals {
            mountinfo: "120 98 0:52 /proc/meminfo /proc/meminfo rw,nosuid shared:40 - fuse.lxcfs lxcfs rw\n",
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("lxc"));
    }

    #[test]
    fn an_empty_container_var_falls_through_to_systemd() {
        let s = ContainerSignals {
            init_environ: "container=\0PATH=/bin\0",
            systemd_container: "docker\n",
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("docker"));
    }

    #[test]
    fn a_proxmox_host_running_lxcfs_is_not_an_lxc() {
        let s = ContainerSignals {
            mountinfo: "50 25 0:44 / /var/lib/lxcfs rw,nosuid shared:26 - fuse.lxcfs lxcfs rw\n",
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("none"));
    }

    #[test]
    fn a_declared_container_wins_over_dmi() {
        let s = ContainerSignals {
            init_environ: "PATH=/bin\0container=lxc\0",
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("lxc"));
        let s = ContainerSignals {
            systemd_container: "lxc-libvirt\n",
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("lxc"));
        let s = ContainerSignals {
            dockerenv: true,
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("docker"));
    }

    #[test]
    fn bare_metal_and_vms_still_classify_from_dmi() {
        assert_eq!(classify_virtualization(&signals()).as_deref(), Some("none"));
        let s = ContainerSignals {
            vendor: Some("QEMU"),
            ..signals()
        };
        assert_eq!(classify_virtualization(&s).as_deref(), Some("kvm"));
    }

    #[test]
    fn collect_blocking_populates_hardware_fields() {
        let snap = collect_blocking();
        assert!(snap.cpu_logical.is_some_and(|c| c > 0));
        assert!(snap.mem_total_mb.is_some_and(|m| m > 0));
        // Integer-divided to MB — under memory pressure this may round to 0;
        // assert presence, not magnitude.
        assert!(snap.mem_available_mb.is_some());
        // mem_used = total - available; must be non-negative
        let total = snap.mem_total_mb.unwrap();
        let used = snap.mem_used_mb.unwrap();
        // Integer division means used may differ from (total - avail) by 1 MiB.
        assert!(
            used <= total + 1,
            "mem_used_mb ({used}) > mem_total_mb ({total})"
        );
    }

    #[test]
    fn collect_blocking_swap_fields_consistent() {
        let snap = collect_blocking();
        let total = snap.swap_total_mb.unwrap_or(0);
        let used = snap.swap_used_mb.unwrap_or(0);
        assert!(
            used <= total,
            "swap_used_mb ({used}) > swap_total_mb ({total})"
        );
    }

    #[test]
    fn collect_blocking_os_fields_present() {
        let snap = collect_blocking();
        assert!(snap.os_name.is_some());
        assert!(snap.snapshot_at_unix.is_some_and(|t| t > 0));
        assert!(snap.arch.is_some());
    }

    #[test]
    fn collect_blocking_cpu_usage_reasonable() {
        // First call on a fresh System: most platforms return 0 (no delta) so
        // the field is None. macOS may return a non-zero value immediately.
        // Either way, when present the value must be in [0, 100].
        let snap = collect_blocking();
        if let Some(pct) = snap.cpu_usage_percent {
            assert!(
                (0.0..=100.0).contains(&pct),
                "cpu_usage_percent out of range: {pct}"
            );
        }
    }

    #[test]
    fn snapshot_from_sys_with_gpus_propagates() {
        let gpu = GpuInfo {
            name: "Test GPU".into(),
            vendor: "test".into(),
            vram_total_mb: Some(8192),
            vram_used_mb: Some(1024),
            utilization_percent: Some(42.0),
            temperature_c: Some(65.0),
            driver_status: Some("ok".into()),
            driver_install_hint: None,
        };
        let sys = System::new_with_specifics(
            RefreshKind::new()
                .with_memory(sysinfo::MemoryRefreshKind::everything())
                .with_cpu(sysinfo::CpuRefreshKind::everything()),
        );
        let snap = snapshot_from_sys(&sys, vec![gpu.clone()]);
        assert_eq!(snap.gpus.len(), 1);
        assert_eq!(snap.gpus[0].name, "Test GPU");
        assert_eq!(snap.gpus[0].vram_total_mb, Some(8192));
    }

    #[test]
    fn parse_nvidia_smi_csv_one_gpu() {
        let text = "NVIDIA GeForce RTX 4090, 24564, 1234, 42, 55\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 1);
        let g = &gpus[0];
        assert_eq!(g.name, "NVIDIA GeForce RTX 4090");
        assert_eq!(g.vendor, "nvidia");
        assert_eq!(g.vram_total_mb, Some(24564));
        assert_eq!(g.vram_used_mb, Some(1234));
        assert_eq!(g.utilization_percent, Some(42.0));
        assert_eq!(g.temperature_c, Some(55.0));
        assert_eq!(g.driver_status.as_deref(), Some("ok"));
    }

    #[test]
    fn parse_nvidia_smi_csv_multiple_and_trims() {
        let text = "GPU A, 8192, 100, 10, 40\nGPU B, 4096, 50, 5, 35\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "GPU A");
        assert_eq!(gpus[1].name, "GPU B");
    }

    #[test]
    fn parse_nvidia_smi_csv_skips_short_lines() {
        // Fewer than 5 fields → skipped.
        let text = "only, three, fields\nGPU B, 4096, 50, 5, 35\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "GPU B");
    }

    #[test]
    fn parse_nvidia_smi_csv_unparseable_numbers_are_none() {
        // `[N/A]` (nvidia-smi's sentinel) → None on the numeric fields, but the
        // GPU still appears with its name.
        let text = "GPU X, [N/A], [N/A], [N/A], [N/A]\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "GPU X");
        assert_eq!(gpus[0].vram_total_mb, None);
        assert_eq!(gpus[0].utilization_percent, None);
    }

    #[test]
    fn parse_nvidia_smi_csv_empty_is_empty() {
        assert!(parse_nvidia_smi_csv("").is_empty());
    }

    #[test]
    fn rss_exceeds_only_trips_above_limit() {
        let mut report = SystemInfoReport::default();

        // Unknown RSS never trips — no false alarm on a missing reading.
        assert!(!rss_exceeds(&report, 100));

        report.process_rss_mb = Some(100);
        // Equal to the limit is not over it (strict `>`).
        assert!(!rss_exceeds(&report, 100));

        report.process_rss_mb = Some(101);
        assert!(rss_exceeds(&report, 100));
    }

    #[test]
    fn rss_ceiling_watch_is_edge_triggered_and_throttled() {
        // Start from a known below-ceiling state so the first crossing edges.
        RSS_ABOVE_CEILING.store(false, Ordering::Relaxed);

        // First crossing above → edge WARN.
        assert!(rss_ceiling_watch(Some(2000), true, 1024));
        assert!(RSS_ABOVE_CEILING.load(Ordering::Relaxed));

        // Still above within the throttle interval → suppressed.
        assert!(!rss_ceiling_watch(Some(2100), true, 1024));
        assert!(!rss_ceiling_watch(Some(2200), true, 1024));

        // Drops back below → INFO, no WARN, edge state clears.
        assert!(!rss_ceiling_watch(Some(500), false, 1024));
        assert!(!RSS_ABOVE_CEILING.load(Ordering::Relaxed));

        // Below stays quiet.
        assert!(!rss_ceiling_watch(Some(400), false, 1024));

        // A fresh crossing edges (WARNs) again.
        assert!(rss_ceiling_watch(Some(3000), true, 1024));
    }

    #[test]
    fn parse_nvidia_smi_csv_ignores_blank_lines_between_gpus() {
        // Blank lines split to a single empty field → skipped; real rows survive.
        let text = "GPU A, 8192, 100, 10, 40\n\n\nGPU B, 4096, 50, 5, 35\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, "nvidia");
        assert_eq!(gpus[1].name, "GPU B");
    }

    #[test]
    fn parse_nvidia_smi_csv_extra_commas_kept_in_name() {
        let text = "Name, 1, 2, 3, 4, 5, 6\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "Name");
        assert_eq!(gpus[0].vram_total_mb, Some(1));
        assert_eq!(gpus[0].temperature_c, None);
    }

    #[test]
    fn current_or_collect_populates_and_caches() {
        let snap = current_or_collect();
        assert!(snap.cpu_logical.is_some_and(|c| c > 0));
        assert!(snap.mem_total_mb.is_some_and(|m| m > 0));
        let cur = current().expect("cache populated after current_or_collect");
        assert!(Arc::ptr_eq(&snap, &cur));
        let snap2 = current_or_collect();
        assert!(Arc::ptr_eq(&snap, &snap2));
    }

    #[tokio::test]
    async fn collect_gpus_returns_a_vec() {
        let gpus = collect_gpus().await;
        for g in &gpus {
            assert!(!g.vendor.is_empty(), "gpu vendor must be populated");
            assert!(!g.name.is_empty(), "gpu name must be populated");
        }
    }

    #[test]
    fn collect_amd_and_intel_gpus_are_well_formed() {
        for g in collect_amd_gpus() {
            assert_eq!(g.vendor, "amd");
            assert!(!g.name.is_empty());
        }
        for g in collect_intel_gpus() {
            assert_eq!(g.vendor, "intel");
            assert!(!g.name.is_empty());
            assert_eq!(g.utilization_percent, None);
            assert_eq!(g.driver_status.as_deref(), Some("no_metrics"));
        }
    }

    #[test]
    #[serial_test::serial(env)]
    fn rss_ceiling_mb_honors_env_override() {
        let _env = crate::test_env::snapshot();
        // `ORCA_RSS_CEILING_MB` is used only by this function, so mutating it
        // in one serial test is safe. Save/restore to leave the env pristine.
        let saved = std::env::var_os("ORCA_RSS_CEILING_MB");

        // A concrete positive override is parsed and returned.
        unsafe {
            std::env::set_var("ORCA_RSS_CEILING_MB", "2048");
        }
        assert_eq!(rss_ceiling_mb(), Some(2048));

        // Explicit `0` disables the ceiling → None.
        unsafe {
            std::env::set_var("ORCA_RSS_CEILING_MB", "0");
        }
        assert_eq!(rss_ceiling_mb(), None);

        // Whitespace is trimmed before parsing.
        unsafe {
            std::env::set_var("ORCA_RSS_CEILING_MB", "  512  ");
        }
        assert_eq!(rss_ceiling_mb(), Some(512));

        // Unparseable → falls back to the default ceiling.
        unsafe {
            std::env::set_var("ORCA_RSS_CEILING_MB", "not-a-number");
        }
        assert_eq!(rss_ceiling_mb(), Some(DEFAULT_RSS_CEILING_MB));

        // Absent → default.
        unsafe {
            std::env::remove_var("ORCA_RSS_CEILING_MB");
        }
        assert_eq!(rss_ceiling_mb(), Some(DEFAULT_RSS_CEILING_MB));

        match saved {
            Some(v) => unsafe { std::env::set_var("ORCA_RSS_CEILING_MB", v) },
            None => unsafe { std::env::remove_var("ORCA_RSS_CEILING_MB") },
        }
    }

    use super::{SystemInfoReport, own_cluster};

    fn roster() -> Vec<contract::ClusterEntry> {
        vec![contract::ClusterEntry {
            endpoint: "p1".into(),
            name: Some("cluster-1".into()),
            quorate: Some(true),
            nodes: vec![contract::ClusterNode {
                name: "node-1".into(),
                ip: Some("192.0.2.11".into()),
                online: Some(true),
            }],
        }]
    }

    fn snap(hostname: &str, ip: &str) -> SystemInfoReport {
        SystemInfoReport {
            hostname: Some(hostname.into()),
            primary_ipv4: Some(ip.into()),
            ..Default::default()
        }
    }

    #[test]
    fn own_cluster_tags_a_roster_node() {
        let got = own_cluster(&roster(), &snap("node-1", "192.0.2.11"), None);
        assert_eq!(got.as_deref(), Some("cluster-1"));
    }

    #[test]
    fn own_cluster_rejects_a_connection_holder_that_is_not_a_node() {
        let got = own_cluster(&roster(), &snap("laptop", "192.0.2.50"), Some("cluster-1"));
        assert_eq!(got, None);
    }

    #[test]
    fn own_cluster_keeps_a_reported_cluster_the_roster_does_not_know() {
        let got = own_cluster(&[], &snap("node-1", "192.0.2.11"), Some("cluster-1"));
        assert_eq!(got.as_deref(), Some("cluster-1"));
    }
}
