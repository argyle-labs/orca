pub mod history;
pub mod labels;
pub mod metrics;
pub mod system_type;

use crate::system_info_types::{GpuInfo, NetIfaceDto, SystemInfoReport};
use num_traits::ToPrimitive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use sysinfo::{Disks, Networks, Pid, ProcessRefreshKind, RefreshKind, System};
use utils::sync::LockExt;

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

const CLAIMS_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

const DEFAULT_RSS_CEILING_MB: u64 = 1024;

const RSS_WARN_INTERVAL: Duration = Duration::from_mins(5);

static RSS_ABOVE_CEILING: AtomicBool = AtomicBool::new(false);

fn rss_ceiling_mb(configured: Option<u64>) -> Option<u64> {
    let limit = configured.unwrap_or(DEFAULT_RSS_CEILING_MB);
    (limit > 0).then_some(limit)
}

const fn rss_exceeds(report: &SystemInfoReport, limit: u64) -> bool {
    matches!(report.process_rss_mb, Some(rss) if rss > limit)
}

fn rss_ceiling_watch(rss_mb: Option<u64>, above: bool, limit: u64) -> bool {
    const KEY: &str = "system:rss-ceiling";
    let was_above = RSS_ABOVE_CEILING.swap(above, Ordering::Relaxed);
    match (above, was_above) {
        (true, false) => {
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

#[must_use]
pub fn current() -> Option<Arc<SystemInfoReport>> {
    cache().locked().clone()
}

#[must_use]
pub fn current_or_collect() -> Arc<SystemInfoReport> {
    if let Some(s) = current() {
        return s;
    }
    let snap = Arc::new(collect_blocking());
    *cache().locked() = Some(Arc::clone(&snap));
    snap
}

#[derive(Default)]
struct Refresher {
    rss_ceiling: Option<u64>,
    claims: Vec<contract::TopologyClaim>,
    facts: contract::HostFacts,
    amd_gids: Vec<u32>,
    claims_refreshed: Option<tokio::time::Instant>,
}

impl Refresher {
    async fn refresh(&mut self) {
        let gpus = collect_gpus().await;
        if self
            .claims_refreshed
            .is_none_or(|t| t.elapsed() >= CLAIMS_REFRESH_INTERVAL)
        {
            self.claims = crate::topology::collect_claims().await;
            self.facts = contract::host_facts::collect().await;
            if self.facts.disks.is_empty() {
                self.facts.disks = probe_mounts();
            }
            self.amd_gids = amd_gpu_device_gids();
            self.claims_refreshed = Some(tokio::time::Instant::now());
        }
        let mut snap = sample(gpus);
        snap.amd_gpu_device_gids.clone_from(&self.amd_gids);
        snap.claims.clone_from(&self.claims);
        snap.cluster.clone_from(&self.facts.cluster);
        snap.disks.clone_from(&self.facts.disks);
        if let Some(limit) = rss_ceiling_mb(self.rss_ceiling) {
            rss_ceiling_watch(snap.process_rss_mb, rss_exceeds(&snap, limit), limit);
        }
        if let Some(point) = history::point_from(&snap) {
            history::append(&point);
        }
        snap.history = history::read_tail(720);
        *cache().locked() = Some(Arc::new(snap));
    }
}

fn refresh_tick(refresher: &mut Refresher) -> utils::BoxFuture<'_, anyhow::Result<()>> {
    Box::pin(async move {
        refresher.refresh().await;
        Ok(())
    })
}

pub fn spawn_refresher(rss_ceiling: Option<u64>) {
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if !crate::periodic::daemon_ready() || SPAWNED.set(()).is_err() {
        return;
    }
    drop(crate::periodic::spawn_stateful(
        crate::periodic::PeriodicSpec {
            name: "system.info.refresh",
            initial_delay: Duration::ZERO,
            interval: REFRESH_INTERVAL,
            record: crate::periodic::Record::FailuresAndChanges,
        },
        Refresher {
            rss_ceiling,
            ..Refresher::default()
        },
        refresh_tick,
    ));
}

#[must_use]
pub fn collect_blocking() -> SystemInfoReport {
    let mut report = sample(vec![]);
    report.disks = probe_mounts();
    report
}

fn process_refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .without_tasks()
}

fn sampler() -> &'static Mutex<System> {
    static SAMPLER: OnceLock<Mutex<System>> = OnceLock::new();
    SAMPLER.get_or_init(|| {
        sysinfo::set_open_files_limit(0);
        Mutex::new(System::new_with_specifics(
            RefreshKind::nothing()
                .with_memory(sysinfo::MemoryRefreshKind::everything())
                .with_cpu(sysinfo::CpuRefreshKind::everything())
                .with_processes(process_refresh_kind()),
        ))
    })
}

fn refresh(sys: &mut System) {
    sys.refresh_memory();
    sys.refresh_cpu_all();
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        process_refresh_kind(),
    );
}

fn sample(gpus: Vec<GpuInfo>) -> SystemInfoReport {
    let mut sys = sampler().locked();
    refresh(&mut sys);
    snapshot_from_sys(&sys, gpus)
}

fn snapshot_from_sys(sys: &System, gpus: Vec<GpuInfo>) -> SystemInfoReport {
    let (virt, dmi_vendor, dmi_product) = detect_virtualization();
    let mut report = SystemInfoReport {
        snapshot_at_unix: Some(utils::time::now().unix_seconds()),
        arch: Some(std::env::consts::ARCH.to_owned()),
        os_name: System::name(),
        os_version: System::os_version(),
        kernel_version: System::kernel_version(),
        distro: System::long_os_version().filter(|s| !s.is_empty()),
        hostname: System::host_name(),
        boot_time_unix: i64::try_from(System::boot_time()).ok(),
        system_uptime_secs: Some(System::uptime()),
        virtualization: virt,
        dmi_vendor,
        dmi_product,
        gpus,
        ..Default::default()
    };
    fill_cpu(&mut report, sys);
    fill_memory(&mut report, sys);
    fill_load_average(&mut report);
    fill_own_process(&mut report, sys);
    report.top_processes = top_processes(sys);
    fill_orca_dir(&mut report);
    fill_system_type(&mut report);
    report.mem_percent = metrics::mem_percent(&report);
    report.load_percent = metrics::load_percent(&report);
    if let Some(interfaces) = network_interfaces() {
        report.primary_ipv4 = first_address(&interfaces, |i| &i.ipv4);
        report.primary_ipv6 = first_address(&interfaces, |i| &i.ipv6);
        report.interfaces = interfaces;
    }
    fill_mesh(&mut report);
    report
}

fn fill_cpu(report: &mut SystemInfoReport, sys: &System) {
    report.cpu_logical = u32::try_from(sys.cpus().len()).ok();
    report.cpu_physical = System::physical_core_count().and_then(|c| u32::try_from(c).ok());
    if let Some(c) = sys.cpus().first() {
        report.cpu_model = Some(c.brand().to_owned());
    }
    let usage = sys.global_cpu_usage();
    if usage > 0.0 {
        report.cpu_usage_percent = Some(usage);
    }
}

fn fill_memory(report: &mut SystemInfoReport, sys: &System) {
    let total_mem = sys.total_memory();
    let avail_mem = sys.available_memory();
    report.mem_total_mb = Some(total_mem / 1024 / 1024);
    report.mem_used_mb = Some(total_mem.saturating_sub(avail_mem) / 1024 / 1024);
    report.mem_available_mb = Some(avail_mem / 1024 / 1024);

    let total_swap = sys.total_swap();
    report.swap_total_mb = Some(total_swap / 1024 / 1024);
    report.swap_used_mb = Some(total_swap.saturating_sub(sys.free_swap()) / 1024 / 1024);
}

fn fill_load_average(report: &mut SystemInfoReport) {
    let la = System::load_average();
    if la.one > 0.0 || la.five > 0.0 || la.fifteen > 0.0 {
        report.load_avg_1 = Some(la.one);
        report.load_avg_5 = Some(la.five);
        report.load_avg_15 = Some(la.fifteen);
    }
}

fn fill_own_process(report: &mut SystemInfoReport, sys: &System) {
    let pid = std::process::id();
    report.process_pid = Some(pid);
    if let Some(p) = sys.process(Pid::from_u32(pid)) {
        report.process_started_at_unix = i64::try_from(p.start_time()).ok();
        report.process_uptime_secs = Some(p.run_time());
        report.process_rss_mb = Some(p.memory() / 1024 / 1024);
        report.process_threads = own_thread_count(p);
    }
}

#[cfg(target_os = "linux")]
fn own_thread_count(_process: &sysinfo::Process) -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_status_threads(&status)
}

#[cfg(not(target_os = "linux"))]
fn own_thread_count(process: &sysinfo::Process) -> Option<u32> {
    process.tasks().and_then(|t| u32::try_from(t.len()).ok())
}

#[cfg(any(target_os = "linux", test))]
fn parse_status_threads(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|count| count.trim().parse().ok())
}

fn top_processes(sys: &System) -> Vec<crate::system_info_types::TopProcess> {
    let cores = sys.cpus().len().max(1).to_f32().unwrap_or(1.0);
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
    procs
}

fn fill_orca_dir(report: &mut SystemInfoReport) {
    let Some(dir) = orca_dir() else {
        return;
    };
    report.orca_dir = Some(dir.display().to_string());
    if let Some(d) = probe_disk(&dir) {
        report.orca_fs_total_gb = Some(d.total / GIB);
        report.orca_fs_avail_gb = Some(d.avail / GIB);
        report.orca_fs_total_mb = Some(d.total / MIB);
        report.orca_fs_avail_mb = Some(d.avail / MIB);
    }
}

fn fill_system_type(report: &mut SystemInfoReport) {
    let host_fs = system_type::RealHostFs;
    let sys_type = system_type::detect(&host_fs);
    report.system_type_label = Some(labels::system_type_label(&sys_type));
    report.system_type = Some(sys_type);
    let caps = system_type::detect_capabilities(&host_fs);
    report.capability_labels = caps.iter().map(|c| labels::capability_label(c)).collect();
    report.detected_capabilities = caps;
}

fn network_interfaces() -> Option<Vec<NetIfaceDto>> {
    use std::collections::BTreeMap;
    let ifs = if_addrs::get_if_addrs().ok()?;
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
    let nets = Networks::new_with_refreshed_list();
    for (name, n) in &nets {
        if let Some(iface) = by_name.get_mut(name) {
            let mac = n.mac_address();
            if mac.0 != [0u8; 6] {
                iface.mac = Some(
                    mac.0
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<Vec<_>>()
                        .join(":"),
                );
            }
        }
    }
    #[cfg(target_os = "linux")]
    for iface in by_name.values_mut() {
        if iface.mac.is_none() && !iface.loopback {
            iface.mac = sysfs_mac(&iface.name);
        }
    }
    Some(by_name.into_values().collect())
}

#[cfg(target_os = "linux")]
fn sysfs_mac(iface: &str) -> Option<String> {
    let s = std::fs::read_to_string(format!("/sys/class/net/{iface}/address")).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty() && trimmed != "00:00:00:00:00:00").then(|| trimmed.to_ascii_lowercase())
}

fn first_address(
    interfaces: &[NetIfaceDto],
    addresses: impl Fn(&NetIfaceDto) -> &Vec<String>,
) -> Option<String> {
    interfaces
        .iter()
        .find(|i| !i.loopback && !addresses(i).is_empty())
        .and_then(|i| addresses(i).first().cloned())
}

fn fill_mesh(report: &mut SystemInfoReport) {
    if let Ok((peers, secure)) = db::pool::Db::process().read(|conn| {
        Ok((
            db::mesh::list_peer_summaries(conn).ok(),
            db::mesh::get_secure(conn).ok(),
        ))
    }) {
        if let Some(peers) = peers {
            report.mesh_peer_count = u32::try_from(peers.len()).ok();
            report.mesh_paired_count =
                u32::try_from(peers.iter().filter(|p| p.status == "active").count()).ok();
        }
        report.secure = secure;
    }
    report.mesh_listening = Some(crate::mesh_status::is_listening());
    report.mesh_port = Some(db::ports::mesh_port());
}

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
    let out = tokio::process::Command::from(utils::command::new("nvidia-smi"))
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

fn parse_nvidia_smi_csv(text: &str) -> Vec<GpuInfo> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(5, ',').map(str::trim).collect();
            let [name, total, used, util, temp] = parts.as_slice() else {
                return None;
            };
            Some(GpuInfo {
                name: (*name).to_owned(),
                vendor: "nvidia".to_owned(),
                vram_total_mb: total.parse::<u64>().ok(),
                vram_used_mb: used.parse::<u64>().ok(),
                utilization_percent: util.parse::<f32>().ok(),
                temperature_c: temp.parse::<f32>().ok(),
                driver_status: Some("ok".to_owned()),
                driver_install_hint: None,
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn drm_card_devices(vendor: &str) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str())?.to_owned();
            if !name.starts_with("card") || name.contains('-') {
                return None;
            }
            let dev = path.join("device");
            let vendor_id = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
            vendor_id
                .trim()
                .eq_ignore_ascii_case(vendor)
                .then_some((name, dev))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn drm_card_display_name(dev: &Path, vendor_label: &str, card: &str) -> String {
    let card_name = std::fs::read_to_string(dev.join("product_name")).unwrap_or_default();
    if card_name.trim().is_empty() {
        format!("{vendor_label} GPU ({card})")
    } else {
        card_name.trim().to_owned()
    }
}

#[cfg(not(target_os = "linux"))]
const fn collect_amd_gpus() -> Vec<GpuInfo> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn collect_amd_gpus() -> Vec<GpuInfo> {
    let read_mib = |dev: &Path, file: &str| -> Option<u64> {
        std::fs::read_to_string(dev.join(file))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b / 1024 / 1024)
    };
    drm_card_devices("0x1002")
        .into_iter()
        .map(|(name, dev)| GpuInfo {
            name: drm_card_display_name(&dev, "AMD", &name),
            vendor: "amd".to_owned(),
            vram_total_mb: read_mib(&dev, "mem_info_vram_total"),
            vram_used_mb: read_mib(&dev, "mem_info_vram_used"),
            utilization_percent: std::fs::read_to_string(dev.join("gpu_busy_percent"))
                .ok()
                .and_then(|s| s.trim().parse().ok()),
            temperature_c: None,
            driver_status: Some("ok".to_owned()),
            driver_install_hint: None,
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
const fn collect_intel_gpus() -> Vec<GpuInfo> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn collect_intel_gpus() -> Vec<GpuInfo> {
    drm_card_devices("0x8086")
        .into_iter()
        .map(|(name, dev)| GpuInfo {
            name: drm_card_display_name(&dev, "Intel", &name),
            vendor: "intel".to_owned(),
            vram_total_mb: None,
            vram_used_mb: None,
            utilization_percent: None,
            temperature_c: None,
            driver_status: Some("no_metrics".to_owned()),
            driver_install_hint: Some("intel-gpu-tools".to_owned()),
        })
        .collect()
}

const MIB: u64 = utils::bytes::MIB;
const GIB: u64 = 1024 * MIB;
const MIN_USABLE_FS_BYTES: u64 = GIB;

pub(crate) struct MountCandidate<'a> {
    pub mount: &'a Path,
    pub total: u64,
    pub read_only: bool,
}

#[derive(Debug)]
pub struct DiskUsage {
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

#[must_use]
pub fn probe_disk(dir: &Path) -> Option<DiskUsage> {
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
    let d = list.get(pick_mount(dir, &candidates)?)?;
    Some(DiskUsage {
        mount: d.mount_point().to_path_buf(),
        total: d.total_space(),
        avail: d.available_space(),
    })
}

#[must_use]
pub fn is_measured_filesystem(fs: &str, read_only: bool) -> bool {
    !read_only && !matches!(fs, "composefs" | "squashfs" | "erofs" | "iso9660")
}

fn is_data_volume(mount: &str) -> bool {
    if cfg!(target_os = "macos") {
        mount == "/System/Volumes/Data" || mount.starts_with("/Volumes/")
    } else {
        true
    }
}

#[cfg(unix)]
fn posix_usage(mount: &Path) -> Option<(u64, u64)> {
    let st = rustix::fs::statvfs(mount).ok()?;
    let used = st.f_blocks.saturating_sub(st.f_bfree);
    Some((
        used.saturating_mul(st.f_frsize),
        st.f_bavail.saturating_mul(st.f_frsize),
    ))
}

#[cfg(not(unix))]
const fn posix_usage(_mount: &Path) -> Option<(u64, u64)> {
    None
}

#[must_use]
pub fn probe_mounts() -> Vec<contract::MountUsage> {
    let disks = Disks::new_with_refreshed_list();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in disks.list() {
        if d.is_removable()
            || !is_measured_filesystem(&d.file_system().to_string_lossy(), d.is_read_only())
        {
            continue;
        }
        let total = d.total_space();
        if total == 0 {
            continue;
        }
        let mount = d.mount_point().display().to_string();
        if !is_data_volume(&mount) || !seen.insert(mount.clone()) {
            continue;
        }
        let (used, free) = posix_usage(d.mount_point()).unwrap_or_else(|| {
            let free = d.available_space();
            (total.saturating_sub(free), free)
        });
        out.push(contract::MountUsage {
            mount,
            total,
            used,
            free,
        });
    }
    out
}

fn orca_dir() -> Option<PathBuf> {
    files::ops::orca_home()
}

#[cfg(not(target_os = "linux"))]
const fn detect_virtualization() -> (Option<String>, Option<String>, Option<String>) {
    (None, None, None)
}

#[cfg(target_os = "linux")]
fn detect_virtualization() -> (Option<String>, Option<String>, Option<String>) {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let vendor =
        Some(read("/sys/class/dmi/id/sys_vendor").trim().to_owned()).filter(|s| !s.is_empty());
    let product =
        Some(read("/sys/class/dmi/id/product_name").trim().to_owned()).filter(|s| !s.is_empty());
    let virt = classify_virtualization(&ContainerSignals {
        init_environ: &read("/proc/1/environ"),
        systemd_container: &read("/run/systemd/container"),
        cgroup: &read("/proc/1/cgroup"),
        mountinfo: &read("/proc/self/mountinfo"),
        dockerenv: Path::new("/.dockerenv").exists(),
        vendor: vendor.as_deref(),
        product: product.as_deref(),
    });
    (virt, vendor, product)
}

#[cfg(any(target_os = "linux", test))]
struct ContainerSignals<'a> {
    init_environ: &'a str,
    systemd_container: &'a str,
    cgroup: &'a str,
    mountinfo: &'a str,
    dockerenv: bool,
    vendor: Option<&'a str>,
    product: Option<&'a str>,
}

#[cfg(any(target_os = "linux", test))]
fn lxcfs_over_proc(mountinfo_line: &str) -> bool {
    let mount_point = mountinfo_line.split(' ').nth(4).unwrap_or_default();
    mount_point.starts_with("/proc/") && mountinfo_line.contains(" lxcfs ")
}

#[cfg(any(target_os = "linux", test))]
fn classify_virtualization(s: &ContainerSignals<'_>) -> Option<String> {
    let declared = s
        .init_environ
        .split('\0')
        .filter_map(|kv| kv.strip_prefix("container="))
        .map(str::trim)
        .find(|c| !c.is_empty())
        .or_else(|| Some(s.systemd_container.trim()))
        .filter(|c| !c.is_empty());
    if let Some(c) = declared {
        return Some(if c.starts_with("lxc") { "lxc" } else { c }.to_owned());
    }
    if s.dockerenv || s.cgroup.contains("/docker/") || s.cgroup.contains("docker-") {
        return Some("docker".to_owned());
    }
    if s.cgroup.contains("/lxc/")
        || s.cgroup.contains("lxc-")
        || s.mountinfo.lines().any(lxcfs_over_proc)
    {
        return Some("lxc".to_owned());
    }
    match s.vendor {
        Some("QEMU") => Some("kvm".to_owned()),
        Some("VMware, Inc.") => Some("vmware".to_owned()),
        Some("Microsoft Corporation") if s.product == Some("Virtual Machine") => {
            Some("hyperv".to_owned())
        }
        Some("Xen") => Some("xen".to_owned()),
        Some("innotek GmbH") => Some("virtualbox".to_owned()),
        Some(_) => Some("none".to_owned()),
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
        let root = Path::new("/");
        let candidates = [
            MountCandidate {
                mount: root,
                total: 0,
                read_only: true,
            },
            MountCandidate {
                mount: &real_var,
                total: 500 * GIB,
                read_only: false,
            },
        ];
        assert_eq!(pick_mount(&link, &candidates), Some(1));
    }

    #[test]
    fn pick_mount_falls_back_to_only_match_even_if_unusable() {
        let root = Path::new("/");
        let candidates = [MountCandidate {
            mount: root,
            total: 0,
            read_only: true,
        }];
        assert_eq!(pick_mount(Path::new("/nope/x"), &candidates), Some(0));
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
    fn parse_status_threads_reads_the_threads_line() {
        let status = "Name:\torca\nState:\tS (sleeping)\nThreads:\t42\nVmRSS:\t100 kB\n";
        assert_eq!(parse_status_threads(status), Some(42));
        assert_eq!(parse_status_threads("Name:\torca\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn repeated_refreshes_hold_no_proc_stat_fds() {
        for _ in 0..20 {
            refresh(&mut sampler().locked());
        }
        let stat_fds = std::fs::read_dir("/proc/self/fd")
            .expect("read /proc/self/fd")
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter(|target| target.starts_with("/proc") && target.ends_with("stat"))
            .count();
        assert_eq!(stat_fds, 0);
    }

    #[test]
    fn only_data_volumes_are_sampled_on_macos() {
        if cfg!(target_os = "macos") {
            assert!(is_data_volume("/System/Volumes/Data"));
            assert!(is_data_volume("/Volumes/ext"));
            assert!(!is_data_volume("/"));
            assert!(!is_data_volume("/System/Volumes/VM"));
        } else {
            assert!(is_data_volume("/"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn posix_free_space_is_what_the_volume_can_write_now() {
        let (_, free) = posix_usage(Path::new("/")).unwrap();
        assert!(free > 0);
    }

    #[test]
    fn read_only_and_image_roots_are_not_measured() {
        assert!(!is_measured_filesystem("composefs", false));
        assert!(!is_measured_filesystem("overlay", true));
        assert!(is_measured_filesystem("btrfs", false));
    }

    #[test]
    fn collect_blocking_populates_hardware_fields() {
        let snap = collect_blocking();
        assert!(snap.cpu_logical.is_some_and(|c| c > 0));
        assert!(snap.mem_total_mb.is_some_and(|m| m > 0));
        assert!(snap.mem_available_mb.is_some());
        let total = snap.mem_total_mb.unwrap();
        let used = snap.mem_used_mb.unwrap();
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
            RefreshKind::nothing()
                .with_memory(sysinfo::MemoryRefreshKind::everything())
                .with_cpu(sysinfo::CpuRefreshKind::everything()),
        );
        let snap = snapshot_from_sys(&sys, vec![gpu]);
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
        let text = "only, three, fields\nGPU B, 4096, 50, 5, 35\n";
        let gpus = parse_nvidia_smi_csv(text);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "GPU B");
    }

    #[test]
    fn parse_nvidia_smi_csv_unparseable_numbers_are_none() {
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

        assert!(!rss_exceeds(&report, 100));

        report.process_rss_mb = Some(100);
        assert!(!rss_exceeds(&report, 100));

        report.process_rss_mb = Some(101);
        assert!(rss_exceeds(&report, 100));
    }

    #[test]
    fn rss_ceiling_watch_is_edge_triggered_and_throttled() {
        RSS_ABOVE_CEILING.store(false, Ordering::Relaxed);

        assert!(rss_ceiling_watch(Some(2000), true, 1024));
        assert!(RSS_ABOVE_CEILING.load(Ordering::Relaxed));

        assert!(!rss_ceiling_watch(Some(2100), true, 1024));
        assert!(!rss_ceiling_watch(Some(2200), true, 1024));

        assert!(!rss_ceiling_watch(Some(500), false, 1024));
        assert!(!RSS_ABOVE_CEILING.load(Ordering::Relaxed));

        assert!(!rss_ceiling_watch(Some(400), false, 1024));

        assert!(rss_ceiling_watch(Some(3000), true, 1024));
    }

    #[test]
    fn parse_nvidia_smi_csv_ignores_blank_lines_between_gpus() {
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
    fn rss_ceiling_mb_honors_the_configured_ceiling() {
        assert_eq!(rss_ceiling_mb(Some(2048)), Some(2048));
        assert_eq!(rss_ceiling_mb(Some(0)), None);
        assert_eq!(rss_ceiling_mb(None), Some(DEFAULT_RSS_CEILING_MB));
    }
}
