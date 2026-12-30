use std::path::{Path, PathBuf};
use std::sync::Arc;
use utils::json::JsonRpcValue;

use crate::install_guard::{self, InstallOrigin};
use contract::RemoteExec;
use contract::config::{Config, OrcaEnv};
use plugin_toolkit::prelude::{Context, Result, ToolCtx, bail, orca_tool};
use plugin_toolkit::serde_json;

static INSTALLED_PLUGINS_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub async fn installed_plugins_changed() {
    INSTALLED_PLUGINS_CHANGED.notified().await;
}

#[derive::orca_struct]
pub struct CatalogEntry {
    pub name: String,
    pub target_software: String,
    pub repo_url: String,
    pub docs_url: String,
    pub status: String,
}

const CATALOG_TTL: std::time::Duration = std::time::Duration::from_mins(10);
const CATALOG_NEGATIVE_TTL: std::time::Duration = std::time::Duration::from_secs(30);
const CATALOG_EMPTY_RETRY: std::time::Duration = std::time::Duration::from_secs(2);
const CATALOG_ABORTED_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

const CATALOG_FIRST_FILL_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

static PLUGIN_LIST_IO: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn count_plugin_list_io() {
    PLUGIN_LIST_IO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Debug, Clone, Default)]
struct DiscoverySource {
    fixed: Option<Vec<system::plugin_source::PluginOrigin>>,
}

impl DiscoverySource {
    fn sources(&self) -> Vec<system::plugin_source::PluginOrigin> {
        self.fixed
            .clone()
            .unwrap_or_else(system::plugin_source::configured_or_defaults)
    }
}

#[derive(Debug, Default)]
enum CatalogSlot {
    #[default]
    Cold,
    Filling(Vec<CatalogEntry>),
    Filled {
        expires: std::time::Instant,
        entries: Vec<CatalogEntry>,
    },
}

#[derive(Debug, Clone)]
pub struct PluginCatalog {
    slot: Arc<std::sync::Mutex<CatalogSlot>>,
    filled: Arc<tokio::sync::watch::Sender<()>>,
    first_fill: Arc<tokio::sync::Mutex<()>>,
    findings: Arc<std::sync::Mutex<Vec<crate::plugin_discovery::DiscoveryFinding>>>,
    source: DiscoverySource,
}

enum CatalogState {
    Fresh(Vec<CatalogEntry>),
    Stale(Vec<CatalogEntry>),
    Filling(Vec<CatalogEntry>),
    Cold,
}

#[derive(Clone, Copy)]
enum FillNeed {
    AnyKnownCatalog,
    Discovered,
}

fn is_fresh(expires: std::time::Instant) -> bool {
    std::time::Instant::now() < expires
}

impl Default for PluginCatalog {
    fn default() -> Self {
        Self::with_discovery_source(DiscoverySource::default())
    }
}

impl PluginCatalog {
    fn with_discovery_source(source: DiscoverySource) -> Self {
        Self {
            slot: Arc::default(),
            filled: Arc::new(tokio::sync::watch::Sender::new(())),
            first_fill: Arc::default(),
            findings: Arc::default(),
            source,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn seeded(entries: Vec<CatalogEntry>) -> Self {
        let catalog = Self::default();
        *catalog.slot() = CatalogSlot::Filled {
            expires: std::time::Instant::now() + CATALOG_TTL,
            entries,
        };
        catalog
    }

    fn process() -> Self {
        static PROCESS: std::sync::OnceLock<PluginCatalog> = std::sync::OnceLock::new();
        PROCESS.get_or_init(Self::default).clone()
    }

    #[must_use]
    pub fn for_ctx(ctx: &ToolCtx) -> Self {
        ctx.service::<Self>().unwrap_or_else(|_| Self::process())
    }

    fn findings(
        &self,
    ) -> std::sync::MutexGuard<'_, Vec<crate::plugin_discovery::DiscoveryFinding>> {
        self.findings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, CatalogSlot> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cached_or_stale(&self) -> CatalogState {
        match &*self.slot() {
            CatalogSlot::Filled { expires, entries } if is_fresh(*expires) => {
                CatalogState::Fresh(entries.clone())
            }
            CatalogSlot::Filled { entries, .. } => CatalogState::Stale(entries.clone()),
            CatalogSlot::Filling(previous) => CatalogState::Filling(previous.clone()),
            CatalogSlot::Cold => CatalogState::Cold,
        }
    }
}

fn catalog_disk_path(app_dir: &Path) -> PathBuf {
    app_dir.join("cache").join("plugin-catalog.json")
}

#[derive::orca_struct(default, no_schema, verbatim)]
struct DiskCatalog {
    #[serde(default)]
    entries: Vec<CatalogEntry>,
    #[serde(default)]
    repos: std::collections::BTreeMap<String, crate::plugin_discovery::KnownRepo>,
}

fn read_disk_catalog(app_dir: &Path) -> DiskCatalog {
    count_plugin_list_io();
    std::fs::read(catalog_disk_path(app_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<DiskCatalog>(&b).ok())
        .unwrap_or_default()
}

fn load_disk_catalog(app_dir: &Path) -> Vec<CatalogEntry> {
    let sources = system::plugin_source::configured_or_defaults();
    read_disk_catalog(app_dir)
        .entries
        .into_iter()
        .filter(|entry| disk_entry_trusted(entry, &sources))
        .collect()
}

fn disk_entry_trusted(
    entry: &CatalogEntry,
    sources: &[system::plugin_source::PluginOrigin],
) -> bool {
    crate::plugin_discovery::is_allowed_plugin_id(&entry.name)
        && crate::plugin_discovery::is_allowed_plugin_id(&entry.target_software)
        && crate::plugin_discovery::is_trusted_repo_url(&entry.repo_url, sources)
}

fn save_disk_catalog(app_dir: &Path, catalog: &DiskCatalog) {
    let path = catalog_disk_path(app_dir);
    let write = (|| -> Result<()> {
        if let Some(dir) = path.parent() {
            files::ops::mkdir_p(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(catalog)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if let Err(e) = write {
        tracing::debug!(path = %path.display(), error = %format!("{e:#}"), "could not persist plugin catalog");
    }
}

async fn discover_into(
    catalog: &PluginCatalog,
    previous: Vec<CatalogEntry>,
    config: &Config,
) -> Vec<CatalogEntry> {
    count_plugin_list_io();
    let sources = catalog.source.sources();
    let github_token = system::update::resolve_github_token(&config.env);
    let app_dir = config.app_dir.clone();
    let known = tokio::task::spawn_blocking(move || read_disk_catalog(&app_dir).repos)
        .await
        .unwrap_or_default();
    let discovered = crate::plugin_discovery::discover_across(
        &sources,
        github_token.as_str(),
        system::update::build_target(),
        &previous,
        &known,
    )
    .await;
    if let Ok(d) = &discovered {
        catalog.findings().clone_from(&d.findings);
    }
    let (resolved, ttl) = match discovered {
        Ok(d) if !d.entries.is_empty() => {
            if d.complete {
                save_disk_catalog(
                    &config.app_dir,
                    &DiskCatalog {
                        entries: d.entries.clone(),
                        repos: d.repos,
                    },
                );
            }
            (d.entries, CATALOG_TTL)
        }
        Ok(_) => (previous, CATALOG_NEGATIVE_TTL),
        Err(e) => {
            tracing::debug!(
                error = %format!("{e:#}"),
                "plugin discovery failed; using last known catalog"
            );
            (previous, CATALOG_NEGATIVE_TTL)
        }
    };
    let ttl = if resolved.is_empty() {
        CATALOG_EMPTY_RETRY
    } else {
        ttl
    };
    *catalog.slot() = CatalogSlot::Filled {
        expires: std::time::Instant::now() + ttl,
        entries: resolved.clone(),
    };
    catalog.filled.send_replace(());
    resolved
}

async fn catalog_resolved(ctx: &ToolCtx) -> Vec<CatalogEntry> {
    let catalog = PluginCatalog::for_ctx(ctx);
    match catalog.cached_or_stale() {
        CatalogState::Fresh(cached) => cached,
        CatalogState::Stale(previous) => discover_into(&catalog, previous, &ctx.config).await,
        CatalogState::Filling(_) | CatalogState::Cold => tokio::time::timeout(
            CATALOG_FIRST_FILL_BUDGET,
            first_catalog_fill(&catalog, &ctx.config, FillNeed::Discovered),
        )
        .await
        .unwrap_or_default(),
    }
}

async fn catalog_current(ctx: &ToolCtx) -> Vec<CatalogEntry> {
    let catalog = PluginCatalog::for_ctx(ctx);
    match catalog.cached_or_stale() {
        CatalogState::Fresh(cached) => return cached,
        CatalogState::Stale(previous) => {
            discover_in_background(&catalog, previous.clone(), &ctx.config);
            return previous;
        }
        CatalogState::Filling(previous) if !previous.is_empty() => return previous,
        CatalogState::Filling(_) | CatalogState::Cold => {}
    }
    tokio::time::timeout(
        CATALOG_FIRST_FILL_BUDGET,
        first_catalog_fill(&catalog, &ctx.config, FillNeed::AnyKnownCatalog),
    )
    .await
    .unwrap_or_default()
}

async fn first_catalog_fill(
    catalog: &PluginCatalog,
    config: &Arc<Config>,
    need: FillNeed,
) -> Vec<CatalogEntry> {
    let mut filled = catalog.filled.subscribe();
    {
        let _starting = catalog.first_fill.lock().await;
        if matches!(catalog.cached_or_stale(), CatalogState::Cold) {
            let previous = load_disk_catalog_off_thread(config).await;
            discover_in_background(catalog, previous, config);
        }
    }
    loop {
        match (catalog.cached_or_stale(), need) {
            (CatalogState::Fresh(cached) | CatalogState::Stale(cached), _) => return cached,
            (CatalogState::Filling(previous), FillNeed::AnyKnownCatalog)
                if !previous.is_empty() =>
            {
                return previous;
            }
            (CatalogState::Filling(_), _) => {
                if filled.changed().await.is_err() {
                    return Vec::new();
                }
            }
            (CatalogState::Cold, _) => return Vec::new(),
        }
    }
}

fn discover_in_background(
    catalog: &PluginCatalog,
    previous: Vec<CatalogEntry>,
    config: &Arc<Config>,
) {
    let task_catalog = catalog.clone();
    let task_previous = previous.clone();
    let config = Arc::clone(config);
    fill_in_background(catalog, previous, async move {
        discover_into(&task_catalog, task_previous, &config).await;
    });
}

struct FillGuard {
    catalog: PluginCatalog,
    previous: Vec<CatalogEntry>,
}

impl Drop for FillGuard {
    fn drop(&mut self) {
        let mut slot = self.catalog.slot();
        if matches!(*slot, CatalogSlot::Filling(_)) {
            *slot = CatalogSlot::Filled {
                expires: std::time::Instant::now() + CATALOG_ABORTED_RETRY,
                entries: std::mem::take(&mut self.previous),
            };
            drop(slot);
            self.catalog.filled.send_replace(());
        }
    }
}

fn fill_in_background(
    catalog: &PluginCatalog,
    previous: Vec<CatalogEntry>,
    fill: impl Future<Output = ()> + Send + 'static,
) {
    {
        let mut slot = catalog.slot();
        match &*slot {
            CatalogSlot::Filling(_) => return,
            CatalogSlot::Filled { expires, .. } if is_fresh(*expires) => return,
            CatalogSlot::Filled { .. } | CatalogSlot::Cold => {}
        }
        *slot = CatalogSlot::Filling(previous.clone());
    }
    let guard = FillGuard {
        catalog: catalog.clone(),
        previous,
    };
    tokio::spawn(async move {
        let _guard = guard;
        fill.await;
    });
}

async fn load_disk_catalog_off_thread(config: &Config) -> Vec<CatalogEntry> {
    let app_dir = config.app_dir.clone();
    tokio::task::spawn_blocking(move || load_disk_catalog(&app_dir))
        .await
        .unwrap_or_default()
}

async fn rescan_installed_off_thread(dir: PathBuf) {
    if let Err(e) = tokio::task::spawn_blocking(move || rescan_installed(&dir)).await {
        tracing::debug!(error = %e, "installed plugin rescan did not complete");
    }
}

pub fn warm_plugin_list(config: &Config) {
    let config = Arc::new(config.clone());
    tokio::spawn(async move {
        rescan_installed_off_thread(install_dir_in(&config.app_dir)).await;
        let previous = load_disk_catalog_off_thread(&config).await;
        discover_in_background(&PluginCatalog::process(), previous, &config);
    });
}

pub async fn is_known_plugin(ctx: &ToolCtx, name: &str) -> bool {
    current_plugin_rows(ctx).await.iter().any(|r| {
        r.name == name
            || r.catalog
                .as_ref()
                .is_some_and(|c| c.target_software == name)
    })
}

pub async fn catalog_entry(ctx: &ToolCtx, name: &str) -> Option<CatalogEntry> {
    find_catalog_entry(catalog_resolved(ctx).await, name, false)
}

fn find_catalog_entry(
    catalog: Vec<CatalogEntry>,
    name: &str,
    synthesize: bool,
) -> Option<CatalogEntry> {
    let synthesize = synthesize || catalog.is_empty();
    catalog
        .into_iter()
        .find(|e| e.name == name || e.target_software == name)
        .or_else(|| {
            synthesize
                .then(|| crate::plugin_discovery::synthesized_entry(name))
                .flatten()
        })
}

fn recorded_entry(name: &str) -> Option<CatalogEntry> {
    crate::install_record::recorded_repo(name)
        .filter(|url| {
            crate::plugin_discovery::is_trusted_repo_url(
                url,
                &system::plugin_source::configured_or_defaults(),
            )
        })
        .and_then(|url| crate::plugin_discovery::entry_at(name, url))
}

fn install_entry(catalog: Vec<CatalogEntry>, name: &str) -> Option<CatalogEntry> {
    catalog
        .into_iter()
        .find(|e| e.name == name || e.target_software == name)
        .or_else(|| recorded_entry(name))
}

fn update_entry(catalog: Vec<CatalogEntry>, name: &str) -> Option<CatalogEntry> {
    find_catalog_entry(catalog, name, false).or_else(|| recorded_entry(name))
}

fn catalog_repo_url(catalog: &[CatalogEntry], name: &str) -> Result<String> {
    catalog
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.repo_url.clone())
        .ok_or_else(|| anyhow::anyhow!("plugin '{name}' is not in this host's plugin catalog"))
}

#[must_use]
pub fn install_dir_in(home: &Path) -> PathBuf {
    home.join(contract::config::APP_PLUGINS_SUBDIR)
}

fn install_filename(software: &str) -> String {
    software.to_owned()
}

fn restore_incumbent(backup: Option<&Path>, dest: &Path, software: &str, env: &OrcaEnv) -> String {
    let Some(backup) = backup else {
        return format!("{software} was not installed before; nothing to restore");
    };
    if let Err(e) = std::fs::rename(backup, dest) {
        tracing::error!(
            plugin = %software,
            backup = %backup.display(),
            dest = %dest.display(),
            error = %e,
            "FAILED to restore the previously installed plugin; host has no {software} plugin"
        );
        return format!(
            "WARNING: could not restore the previous {software} plugin from {} — \
             this host now has NO {software} plugin",
            backup.display()
        );
    }
    match plugin_loader::spawn_plugin(dest, software, env) {
        Ok(report) => {
            apply_plugin_schema(&report);
            tracing::info!(
                plugin = %software,
                version = %report.semver,
                "restored and re-registered the previously installed plugin after a rejected upgrade"
            );
            format!("previous version {} restored and live", report.semver)
        }
        Err(e) => {
            tracing::error!(
                plugin = %software,
                error = %e,
                "restored the previous plugin binary but it failed to re-register"
            );
            format!(
                "previous {software} binary restored on disk but it did not re-register; \
                 restart the daemon to reload it"
            )
        }
    }
}

fn commit_install_records(
    dir: &Path,
    dest: &Path,
    software: &str,
    minisig: Option<&str>,
    tool_calls: &plugin_loader::ToolCallPins,
) -> Result<()> {
    plugin_loader::stage_tool_call_pins(dest, tool_calls)?;
    save_signature(dir, software, minisig)
        .and_then(|()| plugin_loader::promote_tool_call_pins(dest))
        .inspect_err(|_| plugin_loader::discard_staged_tool_call_pins(dest))
}

fn rollback_install(
    incumbent: Option<&Path>,
    dest: &Path,
    software: &str,
    env: &OrcaEnv,
) -> String {
    plugin_loader::discard_staged_tool_call_pins(dest);
    if incumbent.is_some() {
        return restore_incumbent(incumbent, dest, software, env);
    }
    plugin_loader::unload_plugin(software);
    match std::fs::remove_file(dest) {
        Ok(()) => format!("{software} removed; it was not installed before"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            format!("{software} was not installed before; nothing to restore")
        }
        Err(e) => {
            tracing::error!(plugin = %software, path = %dest.display(), error = %e, "could not remove the rolled-back plugin binary");
            format!("WARNING: could not remove {}", dest.display())
        }
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

fn signature_filename(software: &str) -> String {
    format!("{}.minisig", install_filename(software))
}

fn save_signature(dir: &Path, software: &str, minisig: Option<&str>) -> Result<()> {
    let dest = dir.join(signature_filename(software));
    let Some(sig) = minisig else {
        match std::fs::remove_file(&dest) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(anyhow::Error::new(e)
                    .context(format!("remove stale signature {}", dest.display())));
            }
            _ => return Ok(()),
        }
    };
    let tmp = dir.join(format!(".{}.incoming", signature_filename(software)));
    std::fs::remove_file(&tmp).ok();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("create {}", tmp.display()))?;
    std::io::Write::write_all(&mut f, sig.as_bytes())
        .and_then(|()| f.sync_all())
        .with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, &dest).with_context(|| format!("install {}", dest.display()))
}

#[cfg(unix)]
async fn request_trust(software: &str) -> Result<()> {
    let call = utils::privileged::PrivilegedCall::helper(
        "plugin-trust-signed",
        software,
        utils::privileged::PLUGIN_TRUST_TIMEOUT,
    );
    let out = utils::privileged::run(call)
        .await
        .context("plugin-trust-signed")?;
    if !out.success {
        bail!(
            "plugin-trust-signed exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(unix)]
async fn record_trust(software: &str, sha256: &str) {
    if install_guard::trust_ledger().already_failed(software, sha256) {
        return;
    }
    match request_trust(software).await {
        Ok(()) => install_guard::trust_ledger().note_success(software),
        Err(e) => {
            if install_guard::trust_ledger().note_failure(software, sha256) {
                let detail =
                    format!("{software} installed but not trusted for privileged ops: {e:#}");
                tracing::warn!(plugin = %software, error = %format!("{e:#}"), "plugin installed but not recorded as trusted for privileged ops");
                raise_plugin_finding(
                    software,
                    install_guard::TRUST_FAILED_CODE,
                    &detail,
                    &install_guard::trust_failure_steps(software),
                );
            }
        }
    }
}

#[must_use]
pub fn scan_and_load(config: &Config) -> (Vec<String>, Vec<String>) {
    scan_and_load_in(&install_dir_in(&config.app_dir), &config.env)
}

fn scan_and_load_in(dir: &Path, env: &OrcaEnv) -> (Vec<String>, Vec<String>) {
    if !dir.exists() {
        return (Vec::new(), Vec::new());
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "cannot read plugin install dir");
            return (Vec::new(), Vec::new());
        }
    };
    let mut loaded = Vec::new();
    let mut failed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        #[cfg(not(unix))]
        let _ = (&path, fname);
        #[cfg(unix)]
        if is_executable_plugin(&path) {
            match plugin_loader::spawn_plugin(&path, fname, env) {
                Ok(report) => {
                    forget_load_failure(fname);
                    apply_plugin_schema(&report);
                    tracing::info!(
                        plugin = %report.software,
                        version = %report.semver,
                        tools = ?report.tools,
                        "spawned out-of-process plugin on startup"
                    );
                    loaded.push(report.software);
                }
                Err(e) => {
                    note_load_failure(&path, fname, &e);
                    failed.push(fname.to_owned());
                }
            }
        }
    }
    (loaded, failed)
}

fn handshake_failure(stage: &str, e: &anyhow::Error) -> anyhow::Error {
    let refusal = e
        .chain()
        .filter_map(|c| c.downcast_ref::<contract::OrcaError>())
        .find(|oe| {
            matches!(
                oe.kind,
                contract::ErrorKind::Forbidden | contract::ErrorKind::Unauthorized
            )
        });
    if let Some(oe) = refusal {
        return contract::OrcaError::new(oe.kind, oe.message.clone()).into();
    }
    let reference = uuid::Uuid::now_v7();
    tracing::warn!(
        correlation_id = %reference,
        "{}",
        scrub::scrub_line(&format!("{stage}: plugin handshake failed: {e:#}"))
    );
    e.downcast_ref::<plugin_loader::HandshakeReason>()
        .map_or_else(
            || anyhow::anyhow!("{stage}: failed the plugin handshake: see log ref {reference}"),
            |reason| {
                anyhow::anyhow!("{stage}: failed the plugin handshake: {reason} (ref {reference})")
            },
        )
}

#[cfg(unix)]
fn is_executable_plugin(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

fn apply_plugin_schema(report: &plugin_loader::LoadReport) {
    let Some(schema) = &report.declared_schema else {
        return;
    };
    if schema.tables.is_empty() {
        return;
    }
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(plugin = %report.software, error = %format!("{e:#}"),
                "could not open db to apply plugin schema");
            return;
        }
    };
    match db::plugin_tables::apply_decl(&conn, &report.software, schema) {
        Ok(reports) => tracing::info!(
            plugin = %report.software,
            namespace = %schema.namespace,
            tables = reports.len(),
            "applied plugin-declared SQL schema"
        ),
        Err(e) => {
            tracing::warn!(
                plugin = %report.software,
                error = %format!("{e:#}"),
                "plugin schema migration failed"
            );
            return;
        }
    }
    match secrets::plugin_columns::migrate_secret_columns(&conn, &report.software, schema, false) {
        Ok(m) if m.moved + m.already_stored + m.skipped > 0 => tracing::info!(
            plugin = %report.software,
            moved = m.moved,
            already_stored = m.already_stored,
            skipped = m.skipped,
            names = ?m.names,
            "moved plaintext plugin secret columns into the secrets store"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(
            plugin = %report.software,
            error = %format!("{e:#}"),
            "plugin secret column migration failed"
        ),
    }
}

#[derive::orca_struct(copy, eq, description = "Why an installed plugin did not load.")]
pub enum PluginLoadFailure {
    #[orca(description = "The plugin registered a backend under a name it does not own.")]
    BackendNameRefused,
    #[orca(description = "The plugin speaks a wire protocol this orca does not.")]
    ProtocolMismatch,
    #[orca(description = "The plugin declared an id other than its install-dir filename.")]
    IdMismatch,
    #[orca(description = "The plugin's declared SQL schema is invalid.")]
    SchemaInvalid,
    #[orca(description = "The plugin process exited before completing the handshake.")]
    CrashedOnStart,
    #[orca(description = "The executable could not be spawned or its declarations read.")]
    SpawnFailed,
}

impl PluginLoadFailure {
    fn of(e: &anyhow::Error) -> Self {
        e.downcast_ref::<plugin_loader::HandshakeReason>()
            .map_or(Self::SpawnFailed, |reason| match reason {
                plugin_loader::HandshakeReason::BackendNameRefused => Self::BackendNameRefused,
                plugin_loader::HandshakeReason::ProtocolMismatch => Self::ProtocolMismatch,
                plugin_loader::HandshakeReason::IdMismatch => Self::IdMismatch,
                plugin_loader::HandshakeReason::SchemaInvalid => Self::SchemaInvalid,
                plugin_loader::HandshakeReason::CrashedOnStart => Self::CrashedOnStart,
            })
    }
}

impl std::fmt::Display for PluginLoadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BackendNameRefused => "backend name not allowed",
            Self::ProtocolMismatch => "protocol mismatch",
            Self::IdMismatch => "plugin id mismatch",
            Self::SchemaInvalid => "invalid schema declaration",
            Self::CrashedOnStart => "plugin exited before completing the handshake",
            Self::SpawnFailed => "plugin could not be started",
        })
    }
}

#[derive::orca_struct(
    eq,
    description = "The last load failure of an installed plugin on this system."
)]
pub struct PluginLoadError {
    pub reason: PluginLoadFailure,
    #[orca(description = "The loader's error, scrubbed of secrets.")]
    pub message: String,
}

impl PluginLoadError {
    fn of(e: &anyhow::Error) -> Self {
        Self {
            reason: PluginLoadFailure::of(e),
            message: scrub::scrub_line(&format!("{e:#}")).to_string(),
        }
    }
}

impl std::fmt::Display for PluginLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.message)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LoadFailures(std::collections::BTreeMap<String, PluginLoadError>);

impl LoadFailures {
    #[must_use]
    pub fn get(&self, software: &str) -> Option<&PluginLoadError> {
        self.0.get(software)
    }
}

fn load_failures() -> std::sync::MutexGuard<'static, LoadFailures> {
    static FAILURES: std::sync::Mutex<LoadFailures> =
        std::sync::Mutex::new(LoadFailures(std::collections::BTreeMap::new()));
    FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn record_load_failure(software: &str, error: PluginLoadError) {
    load_failures().0.insert(software.to_owned(), error);
}

fn forget_load_failure(software: &str) {
    load_failures().0.remove(software);
}

#[must_use]
pub fn load_failures_snapshot() -> LoadFailures {
    load_failures().clone()
}

const LOAD_FAILED_CODE: &str = "plugin.load_failed";

fn load_failure_steps(software: &str) -> contract::ManualSteps {
    contract::ManualSteps::new(format!(
        "{software} is installed but this orca could not load it"
    ))
    .step(
        "Reinstall the plugin",
        format!("Fetch a release of {software} built for this orca."),
    )
    .command(format!("orca plugin update {software}"))
    .step(
        "Restart orca",
        "The plugin install dir is loaded when the daemon starts.",
    )
    .step(
        "Confirm it loaded",
        format!("plugin.detail reports {software} as loaded."),
    )
    .command(format!("orca plugin detail {software}"))
    .unblocks(format!("{software}'s tools on this system"))
}

fn load_remedy(
    software: &str,
    sideloaded: bool,
    error: Option<&PluginLoadError>,
) -> contract::Remedy {
    let cause = error.map_or_else(
        || "installed on disk but not loaded since orca started".to_owned(),
        |e| format!("installed, failed to load: {e}"),
    );
    let remedy = contract::Remedy::new(
        LOAD_FAILED_CODE,
        format!("{software} is installed but not loaded"),
    )
    .cause(cause);
    let remedy = if sideloaded {
        remedy
    } else {
        remedy.action(contract::Remediation::Automatic {
            tool: "plugin.update".to_owned(),
            args: contract::JsonAny(serde_json::json!({ "name": software })),
        })
    };
    remedy.action(load_failure_steps(software))
}

fn note_load_failure(path: &Path, software: &str, e: &anyhow::Error) {
    let error = PluginLoadError::of(e);
    tracing::warn!(
        path = %path.display(),
        reason = %error.reason,
        error = %error.message,
        "skipping failed subprocess plugin on startup"
    );
    raise_load_failure(software, &error);
    record_load_failure(software, error);
}

fn raise_load_failure(software: &str, error: &PluginLoadError) {
    raise_plugin_finding(
        software,
        LOAD_FAILED_CODE,
        &format!("{software}: installed, failed to load: {error}"),
        &load_failure_steps(software),
    );
}

fn raise_plugin_finding(software: &str, code: &str, detail: &str, steps: &contract::ManualSteps) {
    let dedup_key = format!("{code}:{software}");
    let raised = db::open_default().and_then(|conn| {
        db::action_items::raise(
            &conn,
            db::action_items::Raise {
                dedup_key: &dedup_key,
                tool: "plugin.update",
                code: Some(code),
                detail,
                steps,
                caller: None,
            },
        )
    });
    if let Err(e) = raised {
        tracing::warn!(plugin = software, code, error = %format!("{e:#}"), "could not raise plugin action item");
    }
}

#[derive::orca_struct(
    copy,
    eq,
    description = "Per-plugin load status reported by `plugin.list`."
)]
pub enum PluginLoadStatus {
    #[orca(description = "Present on disk and currently loaded in-process.")]
    Loaded,
    #[orca(description = "In the catalog but neither installed nor loaded.")]
    NotInstalled,
    #[orca(
        description = "Installed on disk but not loaded — usually a failed compat gate, or installed after startup with no live registration yet."
    )]
    InstalledNotLoaded,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A tool a loaded plugin contributes; `id` is its committed UUIDv7 when the plugin declares one."
)]
pub struct PluginToolRef {
    pub id: Option<String>,
    pub name: String,
}

fn tool_refs(live: Option<&plugin_loader::LoadedPluginInfo>) -> Vec<PluginToolRef> {
    live.map(|l| {
        l.tools
            .iter()
            .map(|name| PluginToolRef {
                id: l.tool_ids.get(name).cloned(),
                name: name.clone(),
            })
            .collect()
    })
    .unwrap_or_default()
}

#[derive::orca_struct(
    description = "Full per-plugin record returned by `plugin.detail` — the heavy shape, incl. the plugin's full `tools` list and compat ranges. `plugin.list` returns the thin [`PluginListRow`] instead; call `plugin.detail <name>` for this."
)]
pub struct PluginDetailOutput {
    #[orca(description = "Plugin / target-software name.")]
    pub name: String,
    #[orca(
        description = "Catalog metadata, when this name is a known first-party plugin. Sideloaded third-party plugins not in the catalog have `None`."
    )]
    pub catalog: Option<CatalogEntry>,
    #[orca(description = "Loaded semver, when live in-process.")]
    pub installed_version: Option<String>,
    #[orca(description = "Target-software compat range, when loaded.")]
    pub target_compat: Option<String>,
    #[orca(description = "orca-version compat range the loaded plugin declared.")]
    pub orca_compat: Option<String>,
    #[orca(description = "Tools this plugin contributes, when loaded. (Heavy — detail only.)")]
    pub tools: Vec<PluginToolRef>,
    #[orca(
        description = "Whether the plugin is a known first-party catalog entry, sideloaded, or merely planned."
    )]
    pub status: PluginLoadStatus,
    #[orca(
        description = "True when this plugin is not in the catalog (a sideloaded third party)."
    )]
    pub sideloaded: bool,
    #[orca(
        optional,
        description = "Why an installed plugin failed to load, when it was tried."
    )]
    pub load_error: Option<PluginLoadError>,
    #[orca(
        optional,
        description = "Cause and fixes for an installed plugin that is not loaded."
    )]
    pub remedy: Option<contract::Remedy>,
}

#[derive::orca_struct(
    description = "One thin row in `plugin.list`: identity + status + a tool COUNT (never the full tool array — that lives on `plugin.detail`, keeping list thin + fast)."
)]
pub struct PluginListRow {
    #[orca(description = "Plugin / target-software name.")]
    pub name: String,
    #[orca(description = "Catalog metadata, when this name is a known first-party plugin.")]
    pub catalog: Option<CatalogEntry>,
    #[orca(description = "Loaded semver, when live in-process.")]
    pub installed_version: Option<String>,
    #[orca(
        description = "Number of tools this plugin contributes when loaded (0 otherwise). The tool NAMES are on `plugin.detail`."
    )]
    pub tool_count: usize,
    #[orca(
        description = "Whether the plugin is a known first-party catalog entry, sideloaded, or merely planned."
    )]
    pub status: PluginLoadStatus,
    #[orca(
        description = "True when this plugin is not in the catalog (a sideloaded third party)."
    )]
    pub sideloaded: bool,
    #[orca(
        optional,
        description = "Why an installed plugin failed to load, when it was tried."
    )]
    pub load_error: Option<PluginLoadError>,
    #[orca(
        optional,
        description = "Cause and fixes for an installed plugin that is not loaded."
    )]
    pub remedy: Option<contract::Remedy>,
}

impl PluginListRow {
    fn from_detail(d: &PluginDetailOutput) -> Self {
        Self {
            name: d.name.clone(),
            catalog: d.catalog.clone(),
            installed_version: d.installed_version.clone(),
            tool_count: d.tools.len(),
            status: d.status,
            sideloaded: d.sideloaded,
            load_error: d.load_error.clone(),
            remedy: d.remedy.clone(),
        }
    }
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginListArgs {
    #[arg(long)]
    #[orca(description = "Max plugins to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::orca_struct(no_clone)]
pub struct PluginListOutput {
    #[orca(
        description = "Thin rows for this page (catalog joined with installed + loaded state)."
    )]
    pub plugins: Vec<PluginListRow>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(
        skip_if_none,
        description = "Total plugins across all pages (catalog is small + fully known)."
    )]
    pub total: Option<u64>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Discovery problems keeping repos' plugin releases out of the catalog, each with its fix."
    )]
    pub findings: Vec<crate::plugin_discovery::DiscoveryFinding>,
}

#[orca_tool(
    id = "8ce5360c-ab9d-7d84-9677-e472c4859035",
    domain = "plugin",
    verb = "list",
    description = "List the first-party catalog joined with installed + loaded plugins — THIN + paginated. Each row carries a `tool_count`; call `plugin.detail <name>` for a plugin's full tool list and compat ranges."
)]
async fn plugin_list(args: PluginListArgs, ctx: &ToolCtx) -> PluginListOutput {
    let details = current_plugin_rows(ctx).await;
    let rows: Vec<PluginListRow> = details.iter().map(PluginListRow::from_detail).collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(rows, &params);
    PluginListOutput {
        plugins: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
        findings: PluginCatalog::for_ctx(ctx).findings().clone(),
    }
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct PluginDetailArgs {
    #[orca(description = "Plugin / target-software name to inspect.")]
    #[arg(help = "Plugin / target-software name to inspect")]
    pub name: String,
}

#[orca_tool(
    id = "7e678b5b-76bb-70ad-af32-a8ff63e7aef8",
    domain = "plugin",
    verb = "detail",
    description = "Full detail for ONE plugin — the heavy shape (full tool list + compat ranges). The fan-out companion to the thin `plugin.list`."
)]
async fn plugin_detail(args: PluginDetailArgs, ctx: &ToolCtx) -> Result<PluginDetailOutput> {
    let name = args.name;
    current_plugin_rows(ctx)
        .await
        .into_iter()
        .find(|d| d.name == name)
        .with_context(|| format!("no such plugin: {name}"))
}

async fn current_plugin_rows(ctx: &ToolCtx) -> Vec<PluginDetailOutput> {
    local_plugin_rows(&catalog_current(ctx).await, ctx)
}

fn local_plugin_rows(catalog: &[CatalogEntry], ctx: &ToolCtx) -> Vec<PluginDetailOutput> {
    build_plugin_list_rows(
        catalog,
        &plugin_loader::loaded_plugins(),
        &installed_software_cached(&install_dir_in(&ctx.config.app_dir)),
        &load_failures_snapshot(),
        &crate::install_record::InstalledVersions::load(),
    )
}

fn not_loaded_detail(
    software: &str,
    status: PluginLoadStatus,
    sideloaded: bool,
    failures: &LoadFailures,
) -> (Option<PluginLoadError>, Option<contract::Remedy>) {
    if status != PluginLoadStatus::InstalledNotLoaded {
        return (None, None);
    }
    let error = failures.get(software).cloned();
    let remedy = load_remedy(software, sideloaded, error.as_ref());
    (error, Some(remedy))
}

fn build_plugin_list_rows(
    catalog: &[CatalogEntry],
    loaded: &[plugin_loader::LoadedPluginInfo],
    installed_on_disk: &[String],
    failures: &LoadFailures,
    versions: &crate::install_record::InstalledVersions,
) -> Vec<PluginDetailOutput> {
    let installed_version =
        |software: &str, status, live: Option<&plugin_loader::LoadedPluginInfo>| {
            (status != PluginLoadStatus::NotInstalled)
                .then(|| versions.of(software, live.map(|l| l.semver.as_str())))
                .flatten()
        };
    let mut rows: Vec<PluginDetailOutput> = Vec::new();

    for entry in catalog {
        let live = loaded.iter().find(|l| l.software == entry.target_software);
        let on_disk = installed_on_disk.contains(&entry.target_software);
        let status = match (live.is_some(), on_disk) {
            (true, _) => PluginLoadStatus::Loaded,
            (false, true) => PluginLoadStatus::InstalledNotLoaded,
            (false, false) => PluginLoadStatus::NotInstalled,
        };
        let (load_error, remedy) =
            not_loaded_detail(&entry.target_software, status, false, failures);
        rows.push(PluginDetailOutput {
            name: entry.name.clone(),
            catalog: Some(entry.clone()),
            installed_version: installed_version(&entry.target_software, status, live),
            target_compat: live.map(|l| l.target_compat.clone()),
            orca_compat: live.map(|l| l.orca_compat.clone()),
            tools: tool_refs(live),
            status,
            sideloaded: false,
            load_error,
            remedy,
        });
    }

    let catalog_names: Vec<&str> = catalog.iter().map(|e| e.target_software.as_str()).collect();
    let mut extra: Vec<String> = loaded
        .iter()
        .map(|l| l.software.clone())
        .chain(installed_on_disk.iter().cloned())
        .filter(|s| !catalog_names.contains(&s.as_str()))
        .collect();
    extra.sort();
    extra.dedup();
    for software in extra {
        let live = loaded.iter().find(|l| l.software == software);
        let status = if live.is_some() {
            PluginLoadStatus::Loaded
        } else {
            PluginLoadStatus::InstalledNotLoaded
        };
        let (load_error, remedy) = not_loaded_detail(&software, status, true, failures);
        rows.push(PluginDetailOutput {
            name: software.clone(),
            catalog: None,
            installed_version: installed_version(&software, status, live),
            target_compat: live.map(|l| l.target_compat.clone()),
            orca_compat: live.map(|l| l.orca_compat.clone()),
            tools: tool_refs(live),
            status,
            sideloaded: true,
            load_error,
            remedy,
        });
    }

    rows
}

#[must_use]
pub fn installed_software_on_disk(app_dir: &Path) -> Vec<String> {
    installed_software_in(&install_dir_in(app_dir))
}

const INSTALLED_RESCAN: std::time::Duration = std::time::Duration::from_secs(30);

struct InstalledScan {
    dir: PathBuf,
    scanned_at: std::time::Instant,
    software: Vec<String>,
}

static INSTALLED: std::sync::Mutex<Option<InstalledScan>> = std::sync::Mutex::new(None);
static INSTALLED_RESCAN_FLIGHT: utils::single_flight::SingleFlight =
    utils::single_flight::SingleFlight::new();

fn installed_slot() -> std::sync::MutexGuard<'static, Option<InstalledScan>> {
    INSTALLED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn rescan_installed(dir: &Path) -> Vec<String> {
    count_plugin_list_io();
    let software = installed_software_in(dir);
    *installed_slot() = Some(InstalledScan {
        dir: dir.to_owned(),
        scanned_at: std::time::Instant::now(),
        software: software.clone(),
    });
    software
}

fn installed_software_cached(dir: &Path) -> Vec<String> {
    let cached = installed_slot()
        .as_ref()
        .filter(|scan| scan.dir == dir)
        .map(|scan| (scan.scanned_at, scan.software.clone()));
    let Some((scanned_at, software)) = cached else {
        return rescan_installed(dir);
    };
    if scanned_at.elapsed() >= INSTALLED_RESCAN
        && let Some(in_flight) = INSTALLED_RESCAN_FLIGHT.try_enter()
    {
        let dir = dir.to_owned();
        drop(tokio::task::spawn_blocking(move || {
            let _in_flight = in_flight;
            rescan_installed(&dir);
        }));
    }
    software
}

fn installed_software_in(dir: &Path) -> Vec<String> {
    #[cfg(not(unix))]
    {
        drop(dir);
        Vec::new()
    }
    #[cfg(unix)]
    {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| is_executable_plugin(&e.path()))
            .filter_map(|e| {
                e.path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .collect()
    }
}

#[derive::orca_struct(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `plugin.create` action."
)]
pub enum PluginCreateAction {
    #[orca(description = "Install a plugin (sideload `--file` or catalog `--name`).")]
    Install,
    #[orca(description = "Invoke a loaded plugin verb by name (the generic mesh seam).")]
    Invoke,
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct PluginCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run: `install` or `invoke`.")]
    #[arg(help = "Which create action to run: `install` or `invoke`")]
    pub action: PluginCreateAction,
    #[arg(long)]
    #[orca(
        default,
        description = "`install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed."
    )]
    #[arg(
        help = "`install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed."
    )]
    pub file: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "`install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake."
    )]
    #[arg(
        help = "`install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake"
    )]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "`install` with `--name`: explicit plugin version/tag. Omit for newest."
    )]
    #[arg(help = "`install` with `--name`: explicit plugin version/tag. Omit for newest.")]
    pub version: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "`install` with `--name`: the repo web URL to install from instead of the catalog entry; it must be covered by a plugin source."
    )]
    #[arg(help = "`install` with `--name`: repo web URL to install from instead of the catalog")]
    pub repo: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        default,
        description = "`install` with `--name` and no `--version`: include pre-release tags."
    )]
    #[arg(help = "`install` with `--name` and no `--version`: include pre-release tags")]
    pub prereleases: crate::plugin_fetch::Prereleases,
    #[arg(long, default_value_t = false)]
    #[orca(
        default,
        description = "`install` with `--file`: allow overwriting an already-installed plugin with the same name."
    )]
    #[arg(
        help = "`install` with `--file`: allow overwriting an already-installed plugin with the same name"
    )]
    pub replace: bool,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        default,
        description = "`install` with `--name`: accept a release published without a `.minisig` signature. Development builds only."
    )]
    #[arg(
        help = "`install` with `--name`: accept a release published without a `.minisig` signature. Development builds only."
    )]
    pub unsigned: crate::plugin_fetch::Unsigned,
    #[arg(long)]
    #[orca(
        default,
        description = "`invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    #[arg(
        help = "`invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    pub tool: Option<String>,
    #[orca(
        default,
        description = "`invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`)."
    )]
    #[arg(long, default_value = "{}", value_parser = parse_json_object)]
    #[arg(
        help = "`invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`)."
    )]
    pub args: JsonRpcValue,
}

#[derive::orca_struct(
    verbatim,
    no_clone,
    description = "`plugin.create` payload — one variant per `action`."
)]
#[orca(untagged)]
pub enum PluginCreateOutput {
    Install(PluginInstallOutput),
    Invoke(PluginInvokeOutput),
    Plan(Box<contract::plan::ExecutionPlan>),
}

fn mark_invoke_dry_run(args: &mut JsonRpcValue) {
    if let Some(obj) = args.as_object_mut() {
        obj.insert(
            contract::plan::DRY_RUN_FIELD.to_owned(),
            JsonRpcValue::Bool(true),
        );
    }
}

fn neutralize_plugin_create(args: &mut PluginCreateArgs) {
    mark_invoke_dry_run(&mut args.args);
}

#[orca_tool(
    id = "18542d87-6fff-78a8-aab9-af965a7d2699",
    domain = "plugin",
    verb = "create",
    core_planned = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_plugin_create,
    description = "Create a plugin artifact. `action=install` sideloads (`--file`) or catalog-installs (`--name`) a plugin, registering its tools live. `action=invoke` runs a loaded plugin verb by name — the static `remote_ok` core seam that makes any peer's dynamically-loaded plugin verbs reachable over the mesh: call it with `peer: <host>` and the universal peer-dispatch stanza relays it to the peer, which dispatches the named verb through its own loaded-plugin registry. Discover verb names with `plugin.detail`/`plugin.list`. `dryRun` returns an ExecutionPlan for `install` and forwards `dryRun` to the invoked verb."
)]
async fn plugin_create(args: PluginCreateArgs, ctx: &ToolCtx) -> Result<PluginCreateOutput> {
    match args.action {
        PluginCreateAction::Install if ctx.dry_run() => {
            let inputs = serde_json::to_value(&args)?;
            Ok(PluginCreateOutput::Plan(Box::new(
                contract::plan::ExecutionPlan::generic("plugin.create", inputs.into()),
            )))
        }
        PluginCreateAction::Install => {
            let install = PluginInstallArgs {
                file: args.file,
                name: args.name,
                version: args.version,
                repo: args.repo,
                prereleases: args.prereleases,
                replace: args.replace,
                unsigned: args.unsigned,
            };
            Ok(PluginCreateOutput::Install(
                plugin_install(install, ctx).await?,
            ))
        }
        PluginCreateAction::Invoke => {
            let tool = args
                .tool
                .ok_or_else(|| anyhow::anyhow!("`tool` is required for action=invoke"))?;
            let mut invoke = PluginInvokeArgs {
                tool,
                args: args.args,
            };
            if ctx.dry_run() {
                mark_invoke_dry_run(&mut invoke.args);
            }
            Ok(PluginCreateOutput::Invoke(
                plugin_invoke(invoke, ctx).await?,
            ))
        }
    }
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct PluginInvokeArgs {
    #[orca(
        description = "Fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    #[arg(help = "Fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`.")]
    pub tool: String,
    #[orca(
        default,
        description = "Argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`); defaults to `{}`."
    )]
    #[arg(long, default_value = "{}", value_parser = parse_json_object)]
    #[arg(
        help = "Argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`); defaults to `{}`."
    )]
    pub args: JsonRpcValue,
}

fn parse_json_object(s: &str) -> std::result::Result<JsonRpcValue, String> {
    let v: JsonRpcValue = serde_json::from_str(s).map_err(|e| format!("invalid JSON: {e}"))?;
    if !v.is_object() {
        return Err("expected a JSON object".to_owned());
    }
    Ok(v)
}

#[derive::orca_struct(no_clone)]
pub struct PluginInvokeOutput {
    #[orca(description = "The verb that was invoked.")]
    pub tool: String,
    #[orca(description = "The plugin verb's return value, verbatim.")]
    pub result: JsonRpcValue,
}

async fn plugin_invoke(args: PluginInvokeArgs, ctx: &ToolCtx) -> Result<PluginInvokeOutput> {
    let owned = plugin_loader::loaded_tool_defs()
        .iter()
        .any(|d| d["name"] == args.tool.as_str());
    if !owned {
        bail!(
            "no loaded plugin owns verb '{}' — run `plugin.list`/`plugin.detail` (optionally with `peer`) to see available verbs",
            args.tool
        );
    }
    let result = plugin_loader::dispatch(&args.tool, args.args, ctx).await?;
    Ok(PluginInvokeOutput {
        tool: args.tool,
        result,
    })
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginInstallArgs {
    #[arg(long)]
    #[orca(
        description = "Absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed. The plugin is spawned and handshaked before the file is accepted."
    )]
    pub file: Option<String>,
    #[arg(long)]
    #[orca(
        description = "The plugin's name: the catalog entry to fetch (alone — downloads the GitHub release asset matching this daemon's target triple), or the name a `file` sideload must declare in its handshake."
    )]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(
        description = "With `--name`: explicit plugin version/tag to install (e.g. `0.1.1-rc.2`). Omit for the newest release."
    )]
    pub version: Option<String>,
    #[arg(long)]
    #[orca(
        description = "With `--name`: the repo web URL to install from instead of the catalog entry; it must be covered by a plugin source. Recorded on the install so `plugin update` follows it."
    )]
    pub repo: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        description = "With `--name` and no `--version`: include pre-release (`-rc`) tags when picking the newest release. Off by default (stable only)."
    )]
    pub prereleases: crate::plugin_fetch::Prereleases,
    #[arg(long, default_value_t = false)]
    #[orca(
        description = "With `--file`: allow overwriting an already-installed plugin with the same name."
    )]
    pub replace: bool,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        description = "With `--name`: accept a release published without a `.minisig` signature. Development builds only."
    )]
    pub unsigned: crate::plugin_fetch::Unsigned,
}

#[derive::orca_struct(no_clone)]
pub struct PluginInstallOutput {
    #[orca(description = "The installed plugin's `target_software`.")]
    pub software: String,
    #[orca(description = "The installed plugin's semver.")]
    pub version: String,
    #[orca(description = "Tools registered live by the install.")]
    pub tools: Vec<String>,
    #[orca(description = "Absolute path the plugin executable was copied to in the install dir.")]
    pub installed_path: String,
    #[orca(description = "True — sideload registers tools immediately, no restart needed.")]
    pub loaded_live: bool,
    #[orca(
        default,
        description = "Whether the installed release carried a verified signature. An unsigned one is not trusted for privileged ops."
    )]
    pub signed: bool,
}

async fn plugin_install(args: PluginInstallArgs, ctx: &ToolCtx) -> Result<PluginInstallOutput> {
    if let (None, Some(name)) = (&args.file, &args.name) {
        return install_from_catalog(
            CatalogInstall {
                name,
                version: args.version.as_deref(),
                prereleases: args.prereleases,
                unsigned: args.unsigned,
                pinned: &[],
                repo_url: args.repo.as_deref(),
            },
            ctx,
        )
        .await;
    }

    let Some(file) = &args.file else {
        bail!(
            "provide --file <path> to sideload an executable plugin, or --name <catalog-name> to install from GitHub"
        );
    };

    let src = Path::new(file);
    if !src.is_file() {
        bail!("no such file: {file}");
    }

    #[cfg(not(unix))]
    {
        let _ = src;
        bail!("subprocess plugins require unix");
    }

    #[cfg(unix)]
    {
        let Some(name) = args.name.as_deref() else {
            let (declared, version) = plugin_loader::probe_plugin(src, &ctx.config.env)
                .map_err(|e| handshake_failure(&format!("probing {file}"), &e))?;
            bail!(
                "sideload requires an explicit plugin name; nothing was installed. \
                 {file} declares name '{declared}' version {version} (probed with no \
                 capabilities). To install it: \
                 orca plugin create --action install --file {file} --name {declared}"
            );
        };
        let dir = install_dir_in(&ctx.config.app_dir);
        check_sideload_name(&dir, name, args.replace)?;

        let report = plugin_loader::spawn_plugin_for_install(src, name, &ctx.config.env)
            .map_err(|e| handshake_failure(&format!("refusing to install {file}"), &e))?;
        apply_plugin_schema(&report);

        let dest = persist_sideload(&dir, src, &report.software)?;
        make_executable(&dest)
            .with_context(|| format!("failed to mark {} executable", dest.display()))?;
        if let Err(e) = plugin_loader::write_tool_call_pins(&dest, &report.tool_calls) {
            let restored = rollback_install(None, &dest, &report.software, &ctx.config.env);
            return Err(e.context(format!(
                "sideloaded {} but could not pin its tool_calls; rolled back ({restored})",
                report.software
            )));
        }

        if let Err(e) = crate::install_record::record_sideload(&report.software, &report.semver) {
            tracing::warn!(plugin = %report.software, version = %report.semver, "could not record the sideloaded plugin version: {e:#}");
        }
        tracing::info!(
            plugin = %report.software,
            version = %report.semver,
            path = %dest.display(),
            "sideloaded plugin (handshake passed, registered live)"
        );
        rescan_installed_off_thread(dir).await;
        INSTALLED_PLUGINS_CHANGED.notify_one();

        Ok(PluginInstallOutput {
            software: report.software,
            version: report.semver,
            tools: report.tools,
            installed_path: dest.display().to_string(),
            loaded_live: true,
            signed: false,
        })
    }
}

fn persist_sideload(dir: &Path, src: &Path, software: &str) -> Result<PathBuf> {
    files::ops::mkdir_p(dir)?;
    let dest = dir.join(install_filename(software));
    if src.canonicalize().ok() == dest.canonicalize().ok() {
        return Ok(dest);
    }
    let tmp = dir.join(format!(".{}.incoming", install_filename(software)));
    std::fs::copy(src, &tmp)
        .with_context(|| format!("failed to copy plugin into {}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        remove_temp_artifact(&tmp);
        return Err(anyhow::Error::new(e).context(format!(
            "failed to install plugin binary to {}",
            dest.display()
        )));
    }
    Ok(dest)
}

fn check_sideload_name(dir: &Path, name: &str, replace: bool) -> Result<()> {
    if !plugin_loader::is_valid_plugin_id(name) {
        bail!(
            "plugin name '{name}' must match ^[a-z][a-z0-9-]{{0,63}}$ without trailing or doubled `-`"
        );
    }
    if plugin_loader::is_reserved_plugin_id(name) {
        bail!("plugin name '{name}' is reserved for orca core; choose another name");
    }
    db::pool::with_pooled_or_open(|c| db::plugins::refuse_undotted_secret_collision(c, name))?;
    let on_disk = dir.join(install_filename(name)).exists();
    if !replace && (on_disk || plugin_loader::is_loaded(name)) {
        bail!("plugin '{name}' is already installed; pass --replace to overwrite it");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct CatalogInstall<'a> {
    pub name: &'a str,
    pub version: Option<&'a str>,
    pub prereleases: crate::plugin_fetch::Prereleases,
    pub unsigned: crate::plugin_fetch::Unsigned,
    pub pinned: &'a [system::update::AssetDigest],
    pub repo_url: Option<&'a str>,
}

pub async fn install_from_catalog(
    request: CatalogInstall<'_>,
    ctx: &ToolCtx,
) -> Result<PluginInstallOutput> {
    let origin = InstallOrigin::of(ctx);
    tracing::info!(plugin = %request.name, version = ?request.version, %origin, "plugin install requested");
    let installed = install_catalog_artifact(request, &origin, ctx).await;
    if installed.is_ok() {
        rescan_installed_off_thread(install_dir_in(&ctx.config.app_dir)).await;
    }
    announce_install(&installed, request.name, &origin);
    installed
}

fn announce_install(installed: &Result<PluginInstallOutput>, name: &str, origin: &InstallOrigin) {
    match installed {
        Ok(_) => INSTALLED_PLUGINS_CHANGED.notify_one(),
        Err(e) => {
            tracing::warn!(plugin = %name, %origin, error = %format!("{e:#}"), "plugin install failed");
        }
    }
}

fn reserve_reinstall(
    software: &str,
    sha256: &str,
    origin: &InstallOrigin,
) -> Result<install_guard::Reservation> {
    let reserved = install_guard::reinstall_ledger().reserve(
        software,
        sha256,
        origin,
        std::time::Instant::now(),
    );
    let tripped = match reserved {
        Ok(reservation) => return Ok(reservation),
        Err(tripped) => tripped,
    };
    raise_plugin_finding(
        software,
        install_guard::REINSTALL_LOOP_CODE,
        &tripped.detail(),
        &tripped.steps(),
    );
    Err(contract::OrcaError::conflict(tripped.detail())
        .with_code(install_guard::REINSTALL_LOOP_CODE)
        .into())
}

fn unchanged_install_output(
    dir: &Path,
    software: &str,
    fetched: &crate::plugin_fetch::FetchedPlugin,
) -> Option<PluginInstallOutput> {
    let dest = dir.join(install_filename(software));
    if !install_guard::artifact_unchanged(
        &dest,
        &dir.join(signature_filename(software)),
        &fetched.bytes,
        fetched.minisig.as_deref(),
    ) {
        return None;
    }
    let live = plugin_loader::loaded_plugins()
        .into_iter()
        .find(|p| p.software == software)?;
    record_installed_version(software, &fetched.version);
    Some(PluginInstallOutput {
        software: software.to_owned(),
        version: fetched.version.clone(),
        loaded_live: true,
        tools: live.tools,
        installed_path: dest.display().to_string(),
        signed: fetched.minisig.is_some(),
    })
}

fn requested_repo_entry(name: &str, repo_url: &str) -> Result<CatalogEntry> {
    let normalized = system::plugin_source::configured_or_defaults()
        .iter()
        .find_map(|s| s.covered_repo(repo_url).map(|repo| s.repo_url(&repo)))
        .ok_or_else(|| {
            contract::OrcaError::invalid(format!(
                "repo {repo_url} is not covered by any plugin source; add the source first"
            ))
            .with_code("args.invalid")
            .with_field("repo")
        })?;
    crate::plugin_discovery::entry_at(name, normalized)
        .with_context(|| format!("'{name}' is not a valid plugin name"))
}

fn link_install_repo(installed: &Result<PluginInstallOutput>, repo_url: &str) {
    let Ok(out) = installed else {
        return;
    };
    if let Err(e) = crate::install_record::link_repo(&out.software, repo_url) {
        tracing::warn!(plugin = %out.software, repo = %repo_url, "could not link the plugin install to its repo: {e:#}");
    }
}

async fn install_catalog_artifact(
    request: CatalogInstall<'_>,
    origin: &InstallOrigin,
    ctx: &ToolCtx,
) -> Result<PluginInstallOutput> {
    let name = request.name;
    let prereleases =
        crate::plugin_fetch::Prereleases::included(system::update_state::prerelease_for_this_host(
            request.prereleases == crate::plugin_fetch::Prereleases::Include,
        ));
    if !crate::plugin_discovery::is_allowed_plugin_id(name) {
        bail!("'{name}' is not a valid plugin name");
    }
    let entry = match request.repo_url {
        Some(url) => requested_repo_entry(name, url)?,
        None => install_entry(catalog_resolved(ctx).await, name).ok_or_else(|| {
            contract::OrcaError::not_found(format!(
                "plugin '{name}' is not in the catalog; see `plugin.list`, or pass `--repo` to install from a repo a plugin source covers"
            ))
            .with_code("plugin.not_found")
        })?,
    };
    if !crate::plugin_discovery::is_allowed_plugin_id(&entry.target_software) {
        bail!(
            "catalog entry '{name}' has an invalid plugin name '{}'",
            entry.target_software
        );
    }
    db::pool::with_pooled_or_open(|c| {
        db::plugins::refuse_undotted_secret_collision(c, &entry.target_software)
    })?;
    let fetched =
        fetch_catalog_plugin(&entry, request.version, prereleases, request.unsigned, ctx).await?;
    if !request.pinned.is_empty() && request.version.is_none() {
        bail!("pinned digests for '{name}' need an explicit version");
    }
    system::update::require_pinned(&fetched.bytes, request.pinned)?;
    let dir = install_dir_in(&ctx.config.app_dir);
    if let Some(unchanged) = unchanged_install_output(&dir, &entry.target_software, &fetched) {
        tracing::info!(plugin = %entry.target_software, asset = %fetched.asset, %origin, "installed artifact already matches the candidate digest; nothing to install");
        let unchanged = Ok(unchanged);
        link_install_repo(&unchanged, &entry.repo_url);
        return unchanged;
    }
    let reservation = reserve_reinstall(&entry.target_software, &fetched.sha256, origin)?;
    let installed = swap_and_activate(&dir, &entry.target_software, &fetched, origin, ctx).await;
    if installed.is_err() {
        install_guard::reinstall_ledger().release(&reservation);
    }
    link_install_repo(&installed, &entry.repo_url);
    installed
}

async fn swap_and_activate(
    dir: &Path,
    software: &str,
    fetched: &crate::plugin_fetch::FetchedPlugin,
    origin: &InstallOrigin,
    ctx: &ToolCtx,
) -> Result<PluginInstallOutput> {
    files::ops::mkdir_p(dir)?;
    let (dest, incumbent) = swap_in_candidate(dir, software, &fetched.bytes, &ctx.config.env)?;

    #[cfg(not(unix))]
    {
        drop((dest, incumbent, origin));
        bail!("subprocess plugins require unix");
    }

    #[cfg(unix)]
    activate_candidate(
        &SwappedArtifact {
            dest: &dest,
            incumbent: incumbent.as_deref(),
        },
        software,
        fetched,
        origin,
        ctx,
    )
    .await
}

#[cfg(unix)]
#[derive(Clone, Copy)]
struct SwappedArtifact<'a> {
    dest: &'a Path,
    incumbent: Option<&'a Path>,
}

fn record_installed_version(software: &str, version: &str) {
    if let Err(e) = crate::install_record::record(software, version) {
        tracing::warn!(plugin = %software, %version, "could not record the installed plugin version: {e:#}");
    }
}

async fn fetch_catalog_plugin(
    entry: &CatalogEntry,
    version: Option<&str>,
    prereleases: crate::plugin_fetch::Prereleases,
    unsigned: crate::plugin_fetch::Unsigned,
    ctx: &ToolCtx,
) -> Result<crate::plugin_fetch::FetchedPlugin> {
    let source = crate::plugin_fetch::PluginSource {
        name: &entry.target_software,
        repo_url: &entry.repo_url,
        version,
        prereleases,
        env: &ctx.config.env,
    };
    match crate::plugin_fetch::fetch(source, unsigned).await {
        Ok(f) => Ok(f),
        Err(e) if is_untrusted_signer(&e) => {
            raise_plugin_finding(
                &entry.target_software,
                crate::plugin_fetch::UNTRUSTED_SIGNER_CODE,
                &format!("{e:#}"),
                &untrusted_signer_steps(&entry.repo_url),
            );
            Err(e)
        }
        Err(e) if system::update::resolve_github_token(&ctx.config.env).is_empty() => {
            delegate_plugin_fetch(entry, version, prereleases, unsigned, ctx)
                .await
                .with_context(|| format!("direct plugin fetch failed ({e}); delegate"))
        }
        Err(e) => Err(e),
    }
}

fn is_untrusted_signer(e: &anyhow::Error) -> bool {
    e.downcast_ref::<contract::OrcaError>()
        .and_then(|o| o.code.as_deref())
        == Some(crate::plugin_fetch::UNTRUSTED_SIGNER_CODE)
}

fn untrusted_signer_steps(repo_url: &str) -> contract::ManualSteps {
    contract::ManualSteps::new(format!(
        "{repo_url} serves a plugin signed by a key its plugin source does not trust"
    ))
    .step(
        "Check the signing authority",
        format!(
            "Re-sign the release with the key pinned on the plugin source covering {repo_url}, or re-plan that source to pin the key it publishes."
        ),
    )
}

fn remove_temp_artifact(tmp: &Path) {
    if let Err(rm) = std::fs::remove_file(tmp) {
        tracing::warn!(path = %tmp.display(), error = %rm, "could not remove temp plugin artifact");
    }
}

fn swap_in_candidate(
    dir: &Path,
    software: &str,
    bytes: &[u8],
    env: &OrcaEnv,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let dest = dir.join(install_filename(software));
    let tmp = dir.join(format!(".{}.incoming", install_filename(software)));
    std::fs::write(&tmp, bytes)
        .with_context(|| format!("failed to write plugin to {}", tmp.display()))?;
    let backup = dir.join(format!(".{}.previous", install_filename(software)));
    let incumbent = if dest.exists() {
        if let Err(e) = std::fs::rename(&dest, &backup) {
            remove_temp_artifact(&tmp);
            return Err(anyhow::Error::new(e).context(format!(
                "refusing to upgrade {software}: could not preserve the installed plugin at {}",
                dest.display()
            )));
        }
        Some(backup)
    } else {
        None
    };
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        remove_temp_artifact(&tmp);
        restore_incumbent(incumbent.as_deref(), &dest, software, env);
        return Err(anyhow::Error::new(e).context(format!(
            "failed to install plugin binary to {}",
            dest.display()
        )));
    }
    Ok((dest, incumbent))
}

#[cfg(unix)]
async fn activate_candidate(
    swapped: &SwappedArtifact<'_>,
    software: &str,
    fetched: &crate::plugin_fetch::FetchedPlugin,
    origin: &InstallOrigin,
    ctx: &ToolCtx,
) -> Result<PluginInstallOutput> {
    let SwappedArtifact { dest, incumbent } = *swapped;
    let dir = install_dir_in(&ctx.config.app_dir);
    let env = &ctx.config.env;
    make_executable(dest)
        .with_context(|| format!("failed to mark {} executable", dest.display()))?;
    let report = match plugin_loader::spawn_plugin_for_install(dest, software, env) {
        Ok(r) => r,
        Err(e) => {
            if let Err(rm) = std::fs::remove_file(dest) {
                tracing::warn!(path = %dest.display(), error = %rm, "could not remove rejected plugin artifact");
            }
            let restored = restore_incumbent(incumbent, dest, software, env);
            return Err(handshake_failure(
                &format!("downloaded {}; not installed ({restored})", fetched.asset),
                &e,
            ));
        }
    };
    if let Err(e) = commit_install_records(
        &dir,
        dest,
        software,
        fetched.minisig.as_deref(),
        &report.tool_calls,
    ) {
        let restored = rollback_install(incumbent, dest, software, env);
        return Err(e.context(format!(
            "installed {} but could not record its signature and tool_calls pins; rolled back ({restored})",
            fetched.asset
        )));
    }
    if fetched.minisig.is_some() {
        record_trust(software, &fetched.sha256).await;
    }
    if let Some(prev) = incumbent
        && let Err(rm) = std::fs::remove_file(prev)
    {
        tracing::warn!(path = %prev.display(), error = %rm, "could not remove superseded plugin artifact");
    }
    apply_plugin_schema(&report);
    record_installed_version(software, &fetched.version);
    tracing::info!(
        plugin = %report.software,
        version = %fetched.version,
        asset = %fetched.asset,
        path = %dest.display(),
        %origin,
        "installed plugin from catalog (handshake passed, registered live)"
    );
    Ok(PluginInstallOutput {
        software: report.software,
        version: fetched.version.clone(),
        tools: report.tools,
        installed_path: dest.display().to_string(),
        loaded_live: true,
        signed: fetched.minisig.is_some(),
    })
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginUpdateArgs {
    #[orca(
        optional,
        description = "Catalog / target-software name of the plugin to update. Omit to update every installed plugin."
    )]
    pub name: Option<String>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System to update plugins on. Omit for this system.")]
    pub id: Option<system::system_id::SystemId>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Update plugins on every system; each resolves its own versions.")]
    pub all_systems: Option<bool>,
    #[arg(long)]
    #[orca(
        description = "Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as `plugin.install`)."
    )]
    pub version: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        description = "Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only), mirroring `plugin.install`."
    )]
    pub prereleases: crate::plugin_fetch::Prereleases,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        description = "Accept a release published without a `.minisig` signature. Development builds only."
    )]
    pub unsigned: crate::plugin_fetch::Unsigned,
    #[arg(skip)]
    #[orca(
        description = "The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded plugin must match one of them."
    )]
    pub expected_digests: Vec<system::update::AssetDigest>,
}

#[derive::orca_struct(no_clone)]
pub struct PluginUpdateOutput {
    #[orca(description = "The plugin's `target_software`.")]
    pub name: String,
    #[orca(description = "Currently-installed semver, or `None` when not installed on this host.")]
    pub installed_version: Option<String>,
    #[orca(
        description = "The version an update would move to (newest, or the pinned tag). Empty when the plugin has no catalog release source."
    )]
    pub target_version: String,
    #[orca(
        description = "True when `target_version` is strictly newer than `installed_version` (or the plugin is not yet installed). Uses the same semver comparator as the daemon self-update."
    )]
    pub update_available: bool,
    #[orca(description = "False for a dry run; true when the install actually ran.")]
    pub executed: bool,
    #[orca(description = "Human-readable summary of what happened / would happen.")]
    pub note: String,
    #[orca(
        optional,
        description = "Set when the plugin is installed on this host but failed to load: `installedVersion` is then absent because nothing is running, not because nothing is installed."
    )]
    pub load_error: Option<PluginLoadError>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "One row per (system, plugin) when no `name` was given, or `id` / `allSystems` was."
    )]
    pub rows: Vec<system::fleet::FleetPluginResult>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Systems whose plugins could not be listed, with the reason."
    )]
    pub errors: Vec<String>,
}

#[must_use]
pub fn plugin_update_available(installed: Option<&str>, target: &str) -> bool {
    installed.is_none_or(|cur| {
        install_guard::is_release_version(cur)
            && system::update_state::is_update_available(cur, target)
    })
}

fn plugin_update_skip(installed: Option<&str>, target: &str, pinned: bool) -> Option<String> {
    let cur = installed.filter(|cur| install_guard::is_release_version(cur))?;
    if system::update_state::is_dev_build(cur) {
        return (!pinned).then(|| format!("installed {cur} is a dev build; not replacing it"));
    }
    if system::update_state::is_update_available(cur, target) {
        return None;
    }
    if system::update_state::is_newer_full(cur, target) {
        return (!pinned)
            .then(|| format!("installed {cur} is newer than catalog {target}; not downgrading"));
    }
    Some(format!("already up to date at {cur}"))
}

fn update_preview_note(
    installed: Option<&str>,
    target: &str,
    update_available: bool,
    skipped: Option<String>,
    load_error: Option<&PluginLoadError>,
) -> String {
    match (installed, skipped) {
        (_, Some(why)) => why,
        (Some(cur), None) if update_available => {
            format!("dry-run: update available {cur} → {target} (re-run without --dry-run to apply)")
        }
        (Some(cur), None) => {
            format!("dry-run: would install pinned {target} over {cur} (re-run without --dry-run to apply)")
        }
        (None, None) => load_error.map_or_else(
            || format!("dry-run: not installed; would install {target} (re-run without --dry-run to apply)"),
            |e| {
                format!(
                    "dry-run: installed, failed to load: {e}; would reinstall {target} (re-run without --dry-run to apply)"
                )
            },
        ),
    }
}

fn load_error_here(ctx: &ToolCtx, software: &str, running: bool) -> Option<PluginLoadError> {
    installed_but_failed(
        running,
        software,
        &installed_software_on_disk(&ctx.config.app_dir),
        &load_failures_snapshot(),
    )
}

fn previous_install(running: Option<&String>, load_error: Option<&PluginLoadError>) -> String {
    match (running, load_error) {
        (Some(v), _) => v.clone(),
        (None, Some(e)) => format!("installed, failed to load: {e}"),
        (None, None) => "<none>".to_owned(),
    }
}

fn installed_but_failed(
    running: bool,
    software: &str,
    on_disk: &[String],
    failures: &LoadFailures,
) -> Option<PluginLoadError> {
    if running || !on_disk.iter().any(|s| s == software) {
        return None;
    }
    Some(
        failures
            .get(software)
            .cloned()
            .unwrap_or_else(|| PluginLoadError {
                reason: PluginLoadFailure::SpawnFailed,
                message: "not loaded since orca started".to_owned(),
            }),
    )
}

fn sideloaded_update_output(name: &str, row: Option<&PluginDetailOutput>) -> PluginUpdateOutput {
    PluginUpdateOutput {
        name: name.to_owned(),
        target_version: String::new(),
        note: format!("sideloaded plugin '{name}' has no catalog release source; cannot update"),
        installed_version: row.and_then(|r| r.installed_version.clone()),
        update_available: false,
        executed: false,
        load_error: None,
        rows: Vec::new(),
        errors: Vec::new(),
    }
}

fn fleet_scope(args: &PluginUpdateArgs) -> Option<system::fleet::PluginFleetScope> {
    if args.all_systems == Some(true) {
        return Some(system::fleet::PluginFleetScope::AllSystems);
    }
    args.id
        .as_ref()
        .map(|id| system::fleet::PluginFleetScope::System(id.to_string()))
}

async fn update_many(
    args: PluginUpdateArgs,
    scope: system::fleet::PluginFleetScope,
    ctx: &ToolCtx,
) -> Result<PluginUpdateOutput> {
    if args.all_systems == Some(true) && args.id.is_some() {
        return Err(
            contract::OrcaError::invalid("pass `--id` or `--all-systems`, not both")
                .with_code("args.invalid")
                .into(),
        );
    }
    let hook = ctx
        .service::<Arc<dyn system::fleet::PluginFleetUpdateHook + Send + Sync>>()
        .map_err(|_| {
            contract::OrcaError::unavailable(
                "updating several plugins needs the daemon's mesh wiring; run it against a running orca daemon",
            )
            .with_code(PLUGIN_FLEET_UNWIRED_CODE)
        })?;
    let targeted = if let system::fleet::PluginFleetScope::System(id) = &scope {
        Some(id.clone())
    } else {
        None
    };
    let request = system::fleet::PluginFleetRequest {
        name: args.name.clone(),
        version: args.version.clone(),
        scope,
        execute: !ctx.dry_run(),
        prerelease: system::update_state::prerelease_for_this_host(
            args.prereleases == crate::plugin_fetch::Prereleases::Include,
        ),
    };
    let mut out = hook.plugin_update(request, ctx).await?;
    if let Some(id) = targeted {
        for row in out.rows.iter_mut().filter(|r| r.id.is_empty()) {
            row.id.clone_from(&id);
        }
    }
    Ok(PluginUpdateOutput {
        name: args.name.unwrap_or_default(),
        installed_version: None,
        target_version: String::new(),
        update_available: out
            .rows
            .iter()
            .any(|r| r.status == system::fleet::UpdateRowStatus::UpdateAvailable),
        executed: out
            .rows
            .iter()
            .any(|r| r.status == system::fleet::UpdateRowStatus::Updated),
        note: fleet_note(&out.rows),
        load_error: None,
        rows: out.rows,
        errors: out.errors,
    })
}

const PLUGIN_FLEET_UNWIRED_CODE: &str = "plugin.update.unwired";

fn fleet_note(rows: &[system::fleet::FleetPluginResult]) -> String {
    let count = |status| rows.iter().filter(|r| r.status == status).count();
    format!(
        "{} plugin row(s): {} updated, {} update available, {} pinned, {} failed",
        rows.len(),
        count(system::fleet::UpdateRowStatus::Updated),
        count(system::fleet::UpdateRowStatus::UpdateAvailable),
        count(system::fleet::UpdateRowStatus::Pinned),
        count(system::fleet::UpdateRowStatus::Failed),
    )
}

const fn neutralize_plugin_update(_args: &mut PluginUpdateArgs) {}

#[orca_tool(
    id = "70cc8d12-ff1c-7b7d-b877-6ed9ab64c208",
    domain = "plugin",
    verb = "update",
    core_planned = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_plugin_update,
    description = "Update ONE installed plugin to the newest release (or a pinned `--version`). Installs by default; `dryRun` resolves installed→target and reports whether an update is available without touching disk. Peer-dispatchable: call with `peer: <host>` to update the plugin on that host. The install path is the same catalog-fetch `plugin.install` uses."
)]
async fn plugin_update(args: PluginUpdateArgs, ctx: &ToolCtx) -> Result<PluginUpdateOutput> {
    if args.name.is_none() && args.version.is_some() {
        return Err(
            contract::OrcaError::invalid("`--version` needs a plugin `name`")
                .with_code("args.invalid")
                .into(),
        );
    }
    let scope = fleet_scope(&args);
    match args.name.clone().filter(|_| scope.is_none()) {
        Some(name) => update_one(&name, args, ctx).await,
        None => update_many(args, scope.unwrap_or_default(), ctx).await,
    }
}

async fn resolve_update_target(
    entry: &CatalogEntry,
    args: &PluginUpdateArgs,
    ctx: &ToolCtx,
) -> Result<String> {
    crate::plugin_fetch::resolve_version(crate::plugin_fetch::PluginSource {
        name: &entry.target_software,
        repo_url: &entry.repo_url,
        version: args.version.as_deref(),
        prereleases: crate::plugin_fetch::Prereleases::included(
            system::update_state::prerelease_for_this_host(
                args.prereleases == crate::plugin_fetch::Prereleases::Include,
            ),
        ),
        env: &ctx.config.env,
    })
    .await
}

async fn update_one(
    name: &str,
    args: PluginUpdateArgs,
    ctx: &ToolCtx,
) -> Result<PluginUpdateOutput> {
    let catalog = catalog_resolved(ctx).await;
    let rows = local_plugin_rows(&catalog, ctx);
    let Some(entry) = update_entry(catalog, name) else {
        return Ok(sideloaded_update_output(
            name,
            rows.iter().find(|r| r.name == name),
        ));
    };

    let running = rows
        .iter()
        .filter(|r| r.status == PluginLoadStatus::Loaded)
        .find(|r| [&entry.name, &entry.target_software].contains(&&r.name));
    let installed_version = running.and_then(|r| r.installed_version.clone());
    let load_error = load_error_here(ctx, &entry.target_software, running.is_some());

    let target_version = resolve_update_target(&entry, &args, ctx).await?;

    let update_available = plugin_update_available(installed_version.as_deref(), &target_version);

    let skip = plugin_update_skip(
        installed_version.as_deref(),
        &target_version,
        args.version.is_some(),
    );

    let execute = !ctx.dry_run();
    if !execute || skip.is_some() {
        let note = update_preview_note(
            installed_version.as_deref(),
            &target_version,
            update_available,
            skip.map(|why| {
                if execute {
                    why
                } else {
                    format!("dry-run: {why}")
                }
            }),
            load_error.as_ref(),
        );
        return Ok(PluginUpdateOutput {
            name: entry.target_software,
            installed_version,
            target_version,
            update_available,
            executed: false,
            note,
            load_error,
            rows: Vec::new(),
            errors: Vec::new(),
        });
    }

    let installed = install_from_catalog(
        CatalogInstall {
            name: &entry.name,
            version: args.version.as_deref(),
            prereleases: args.prereleases,
            unsigned: args.unsigned,
            pinned: &args.expected_digests,
            repo_url: None,
        },
        ctx,
    )
    .await?;
    let was = previous_install(installed_version.as_ref(), load_error.as_ref());
    let note = format!(
        "installed {} {} (was {was})",
        entry.target_software, installed.version
    );
    Ok(PluginUpdateOutput {
        name: entry.target_software,
        installed_version,
        target_version: installed.version,
        update_available,
        executed: true,
        note,
        load_error,
        rows: Vec::new(),
        errors: Vec::new(),
    })
}

#[derive::camel_aliases]
#[derive::orca_struct(
    args,
    verbatim,
    no_clone,
    description = "Args for [`plugin_serve_asset`]."
)]
pub struct PluginServeAssetArgs {
    #[arg(long)]
    #[orca(description = "Plugin name (also its `target_software` and release-asset prefix).")]
    pub name: String,
    #[arg(long)]
    #[orca(description = "Ignored: the holder resolves the repo from its own catalog by `name`.")]
    pub repo_url: String,
    #[arg(long)]
    #[orca(
        description = "Rust target triple of the REQUESTER (e.g. `x86_64-unknown-linux-musl`). The holder may be a different arch, so the caller MUST specify the asset it needs."
    )]
    pub target: String,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Explicit version/tag (leading `v` optional). Omit for the newest release."
    )]
    pub version: Option<String>,
    #[orca(default)]
    #[arg(long)]
    #[orca(description = "Include prerelease (`-rc`) tags when resolving the newest release.")]
    pub prerelease: bool,
}

#[derive::camel_aliases]
#[derive::orca_struct(
    default,
    verbatim,
    no_clone,
    description = "Result of [`plugin_serve_asset`]. `asset_b64` is base64-STANDARD of the raw plugin executable; `sha256` is the hex digest the holder verified (callers MUST re-verify after decode before installing)."
)]
pub struct PluginServeAssetOutput {
    pub asset_b64: String,
    pub sha256: String,
    pub version: String,
    #[orca(
        optional,
        description = "The release's `<asset>.minisig`, unchecked by the holder; the caller verifies it before installing. Absent from older holders."
    )]
    pub minisig: Option<String>,
}

#[orca_tool(
    id = "38b2ecf7-9e53-7898-ba43-32ca7430878b",
    domain = "plugin",
    verb = "serve_asset",
    remote_admin = true,
    description = "Serve a plugin release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Fetches the asset for the requested `target` using the holder's own token, then returns the verified bytes base64-encoded."
)]
async fn plugin_serve_asset(
    args: PluginServeAssetArgs,
    ctx: &ToolCtx,
) -> Result<PluginServeAssetOutput> {
    let repo_url = catalog_repo_url(&catalog_resolved(ctx).await, &args.name)?;
    let fetched = crate::plugin_fetch::fetch_for_target(
        crate::plugin_fetch::PluginSource {
            name: &args.name,
            repo_url: &repo_url,
            version: args.version.as_deref(),
            prereleases: crate::plugin_fetch::Prereleases::included(args.prerelease),
            env: &ctx.config.env,
        },
        &args.target,
    )
    .await?;
    Ok(PluginServeAssetOutput {
        asset_b64: utils::encoding::base64_encode(&fetched.bytes),
        sha256: fetched.sha256,
        version: fetched.version,
        minisig: fetched.minisig,
    })
}

async fn delegate_plugin_fetch(
    entry: &CatalogEntry,
    version: Option<&str>,
    prereleases: crate::plugin_fetch::Prereleases,
    unsigned: crate::plugin_fetch::Unsigned,
    ctx: &ToolCtx,
) -> Result<crate::plugin_fetch::FetchedPlugin> {
    let target = system::update::build_target().to_owned();
    if target == "unknown-target" {
        bail!("this daemon has no baked build target; cannot delegate a plugin fetch");
    }

    let conn = db::open_default().context("open orca.db for peer enumeration")?;
    let candidates: Vec<db::mesh::peerdb::PeerRow> = db::mesh::peerdb::list_peers(&conn)
        .context("list paired peers")?
        .into_iter()
        .filter(|p| p.departed_at.is_none())
        .collect();
    if candidates.is_empty() {
        bail!(system::update::no_peer_message());
    }

    ctx.service::<Arc<dyn RemoteExec>>()
        .context("no RemoteExec transport registered for delegate fetch")?;

    let mut errs: Vec<String> = Vec::new();
    for peer in &candidates {
        let args = PluginServeAssetArgs {
            name: entry.target_software.clone(),
            repo_url: entry.repo_url.clone(),
            target: target.clone(),
            version: version.map(str::to_owned),
            prerelease: prereleases == crate::plugin_fetch::Prereleases::Include,
        };
        let peered = ctx.clone().with_peer(peer.peer_id.clone());
        let out = match plugin_serve_asset(args, &peered).await {
            Ok(o) => o,
            Err(e) => {
                errs.push(format!("{}: {e}", peer.peer_hostname));
                continue;
            }
        };
        let bytes = match system::update::decode_verified_asset(&out.asset_b64, &out.sha256) {
            Ok(b) => b,
            Err(e) => {
                errs.push(format!("{}: {e:#}", peer.peer_hostname));
                continue;
            }
        };
        if let Err(e) = delegated_signature(entry, version, &bytes, &out, unsigned) {
            errs.push(format!("{}: signature: {e:#}", peer.peer_hostname));
            continue;
        }
        tracing::info!(
            plugin = %entry.target_software,
            peer = %peer.peer_hostname,
            version = %out.version,
            "fetched plugin asset via delegate-on-miss (token held by peer)"
        );
        return Ok(crate::plugin_fetch::FetchedPlugin {
            bytes,
            version: out.version,
            asset: asset_label(&entry.target_software, &target),
            sha256: out.sha256,
            minisig: out.minisig,
            manifest: None,
        });
    }
    bail!(
        "all {} delegate peers failed: {}",
        candidates.len(),
        errs.join("; ")
    );
}

fn delegated_signature(
    entry: &CatalogEntry,
    requested: Option<&str>,
    bytes: &[u8],
    out: &PluginServeAssetOutput,
    unsigned: crate::plugin_fetch::Unsigned,
) -> Result<()> {
    if let Some(v) = requested {
        anyhow::ensure!(
            v.trim_start_matches('v') == out.version.trim_start_matches('v'),
            "peer served version {}, not the requested {v}",
            out.version
        );
    }
    let signed = crate::plugin_fetch::check_signature(
        &entry.target_software,
        &entry.repo_url,
        bytes,
        out.minisig.as_deref(),
        unsigned == crate::plugin_fetch::Unsigned::Allow,
    )?;
    match signed {
        Some(signed) => {
            crate::plugin_fetch::ensure_signed_as(&signed, &entry.target_software, &out.version)
        }
        None => Ok(()),
    }
}

fn asset_label(name: &str, triple: &str) -> String {
    format!("{name}-<peer-served>-{triple}")
}

#[derive::orca_struct(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "The `plugin.delete` action."
)]
pub enum PluginDeleteAction {
    #[default]
    #[orca(description = "Remove a plugin: delete its executable and unregister its tools.")]
    Uninstall,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginUninstallArgs {
    #[arg(long, value_enum, default_value = "uninstall")]
    #[orca(default)]
    #[orca(description = "Which delete action to run. Defaults to `uninstall`.")]
    pub action: PluginDeleteAction,
    #[arg(long)]
    #[orca(description = "`target_software` name of the plugin to remove, e.g. `\"jellyfin\"`.")]
    pub name: String,
}

#[derive::orca_struct(no_clone)]
pub struct PluginUninstallOutput {
    #[orca(description = "The plugin removed.")]
    pub software: String,
    #[orca(description = "True if a file was deleted from the install dir.")]
    pub removed_from_disk: bool,
    #[orca(description = "True if the plugin was unregistered from the live tool registry.")]
    pub unloaded: bool,
    #[orca(
        default,
        description = "Secret grants held by the plugin, now revoked."
    )]
    pub revoked_grants: Vec<String>,
    #[orca(
        default,
        description = "The plugin's own `plug__<id>__*` tables, now dropped."
    )]
    pub dropped_tables: Vec<String>,
}

#[orca_tool(
    id = "cc066324-da54-7e17-a089-c2c9d919cc0e",
    domain = "plugin",
    verb = "delete",
    description = "Remove a plugin: delete its executable from the install dir and unregister its tools from the live registry. Idempotent — reports what it actually removed."
)]
fn plugin_uninstall(args: PluginUninstallArgs, ctx: &ToolCtx) -> Result<PluginUninstallOutput> {
    let PluginUninstallArgs {
        action: PluginDeleteAction::Uninstall,
        name,
    } = args;
    let software = name.trim();
    if software.is_empty() {
        bail!("--name is required");
    }

    let installed = Some(install_dir_in(&ctx.config.app_dir).join(install_filename(software)))
        .filter(|path| path.is_file());

    let unloaded = plugin_loader::unload_plugin(software) > 0;

    if installed.is_none() && !unloaded {
        bail!("plugin '{software}' is not installed or loaded");
    }

    let (revoked_grants, dropped_tables) = db::pool::Db::process()
        .write(|conn| purge_plugin_data(conn, software))
        .with_context(|| {
            format!("failed to purge data for plugin '{software}'; binary left in place, re-run uninstall")
        })?;

    let removed_from_disk = if let Some(path) = installed {
        std::fs::remove_file(&path).with_context(|| {
            format!(
                "purged data for plugin '{software}' but failed to remove {}; re-run uninstall",
                path.display()
            )
        })?;
        if let Some(dir) = path.parent() {
            let sig = dir.join(signature_filename(software));
            if let Err(e) = std::fs::remove_file(&sig)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %sig.display(), error = %e, "could not remove plugin signature");
            }
        }
        true
    } else {
        false
    };

    rescan_installed(&install_dir_in(&ctx.config.app_dir));
    tracing::info!(plugin = %software, removed_from_disk, unloaded, ?revoked_grants, ?dropped_tables, "uninstalled plugin");
    INSTALLED_PLUGINS_CHANGED.notify_one();

    Ok(PluginUninstallOutput {
        software: software.to_owned(),
        removed_from_disk,
        unloaded,
        revoked_grants,
        dropped_tables,
    })
}

fn purge_plugin_data(
    conn: &rusqlite::Connection,
    software: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let tx = conn.unchecked_transaction()?;
    let dropped = if db::plugin_tables::validate_principal(software).is_ok() {
        db::plugin_tables::drop_namespace(&tx, software)?
    } else {
        Vec::new()
    };
    let revoked = secrets::revoke_holder(&tx, software)?;
    db::plugin_installs::delete(&tx, db::plugin_installs::LOCAL_SYSTEM, software)?;
    tx.commit()?;
    Ok((revoked, dropped))
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct PluginFileFetchArgs {
    #[arg(long)]
    #[orca(
        description = "Plugin name, resolved via the catalog (same lookup as every other `plugin.*` tool)."
    )]
    pub name: String,
    #[arg(long, default_value = "compose.yml")]
    #[orca(description = "File path within the repo root.")]
    pub path: String,
    #[orca(rename = "ref", skip_if_none)]
    #[arg(long = "ref")]
    #[orca(description = "Explicit git ref/tag/branch. Omit for the repo's default branch.")]
    pub ref_: Option<String>,
}

#[derive::orca_struct(default, no_clone)]
pub struct PluginFileFetchOutput {
    #[orca(description = "The file's content, decoded to UTF-8.")]
    pub content: String,
    #[orca(
        skip_if_none,
        description = "The ref that was requested; absent when the repo's default branch was used."
    )]
    pub ref_requested: Option<String>,
    #[orca(
        skip_if_none,
        description = "Git blob sha of the file's content at the resolved ref, when the host reports one. This is the file's blob sha, not a commit sha."
    )]
    pub blob_sha: Option<String>,
}

#[orca_tool(
    id = "0fa90759-6f38-7d69-b36f-791640de04b8",
    domain = "plugin",
    verb = "file_fetch",
    description = "Fetch a single file's raw content from a plugin's repo at a ref — e.g. a `compose.yml` the install flow needs but that never ships as a release asset. Reads the repo's hosting API directly (GitHub or Gitea, whichever `release_source_api` resolves to), not a release."
)]
async fn plugin_file_fetch(
    args: PluginFileFetchArgs,
    ctx: &ToolCtx,
) -> Result<PluginFileFetchOutput> {
    let name = args.name.trim();
    if name.is_empty() {
        bail!("--name is required");
    }
    let path = args.path.trim();
    if path.is_empty() {
        bail!("--path is required");
    }
    let repo_url = catalog_repo_url(&catalog_resolved(ctx).await, name)?;
    let fetched =
        crate::plugin_fetch::fetch_file(&repo_url, path, args.ref_.as_deref(), &ctx.config.env)
            .await?;
    Ok(PluginFileFetchOutput {
        content: fetched.content,
        ref_requested: fetched.ref_requested,
        blob_sha: fetched.blob_sha,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn handshake_failure_states_its_cause_and_keeps_refusals_typed() {
        let tagged = plugin_loader::HandshakeReason::BackendNameRefused
            .tag(&anyhow::anyhow!("secret-ish free text 'x'"))
            .context("plugin 'y' backend registration failed");
        let msg = handshake_failure("refusing to install y", &tagged).to_string();
        assert!(
            msg.starts_with(
                "refusing to install y: failed the plugin handshake: backend name not allowed (ref "
            ),
            "{msg}"
        );
        assert!(!msg.contains("free text"), "{msg}");

        let untagged = anyhow::anyhow!("free text from the plugin");
        let msg = handshake_failure("refusing to install y", &untagged).to_string();
        assert!(
            msg.starts_with("refusing to install y: failed the plugin handshake: see log ref "),
            "{msg}"
        );
        assert!(!msg.contains("free text"), "{msg}");

        let denied = anyhow::Error::from(contract::OrcaError::forbidden("permission denied"))
            .context("needs grant plugin.install");
        let out = handshake_failure("refusing to install y", &denied);
        assert!(!format!("{out:#}").contains("grant"), "{out:#}");
        assert_eq!(
            out.downcast_ref::<contract::OrcaError>().map(|oe| oe.kind),
            Some(contract::ErrorKind::Forbidden)
        );
    }

    use super::*;
    use crate::install_record::InstalledVersions;

    fn catalog_request(name: &str) -> CatalogInstall<'_> {
        CatalogInstall {
            name,
            version: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            pinned: &[],
            repo_url: None,
        }
    }

    #[test]
    fn plugin_update_available_gating() {
        assert!(plugin_update_available(None, "0.1.0"));
        assert!(plugin_update_available(Some("0.1.0"), "0.1.1"));
        assert!(!plugin_update_available(Some("0.1.1"), "0.1.1"));
        assert!(!plugin_update_available(Some("0.2.0"), "0.1.9"));
        assert!(!plugin_update_available(Some("0"), "0.3.0"));
        assert!(!plugin_update_available(Some("garbage"), "0.3.0"));
    }

    #[test]
    fn a_same_digest_install_that_is_not_loaded_re_activates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join(install_filename("p")), b"bin").expect("bin");
        std::fs::write(tmp.path().join(signature_filename("p")), b"sig").expect("sig");
        let fetched = crate::plugin_fetch::FetchedPlugin {
            bytes: b"bin".to_vec(),
            version: "0".to_owned(),
            asset: "p-asset".to_owned(),
            sha256: utils::hash::sha256_hex(b"bin"),
            minisig: Some("sig".to_owned()),
            manifest: None,
        };
        assert!(unchanged_install_output(tmp.path(), "p", &fetched).is_none());
    }

    #[test]
    fn a_zero_version_plugin_never_skips_to_a_version_driven_update() {
        assert!(!plugin_update_available(Some("0"), "0.3.0"));
        assert_eq!(plugin_update_skip(Some("0"), "0.3.0", false), None);
    }

    #[test]
    fn plugin_update_skip_never_reinstalls_or_downgrades() {
        assert_eq!(plugin_update_skip(None, "0.1.0", false), None);
        assert_eq!(plugin_update_skip(Some("0.1.0"), "0.1.1", false), None);
        assert!(plugin_update_skip(Some("0.1.1"), "0.1.1", false).is_some());
        assert!(plugin_update_skip(Some("0.0.0-dev"), "0.1.1", false).is_some());
        assert_eq!(plugin_update_skip(Some("0.0.0-dev"), "0.1.1", true), None);
        assert!(plugin_update_skip(Some("0.1.1"), "v0.1.1", true).is_some());
        let why = plugin_update_skip(Some("0.1.0"), "0.0.2-rc.3", false).expect("skipped");
        assert!(why.contains("newer than catalog"), "{why}");
        assert_eq!(plugin_update_skip(Some("0.1.0"), "0.0.2-rc.3", true), None);
    }

    fn loaded(software: &str) -> plugin_loader::LoadedPluginInfo {
        plugin_loader::LoadedPluginInfo {
            software: software.to_owned(),
            semver: "1.2.3".to_owned(),
            target_compat: ">=1.0.0".to_owned(),
            orca_compat: ">=0.1.0".to_owned(),
            tools: vec![format!("{software}.list"), format!("{software}.detail")],
            tool_ids: std::collections::HashMap::new(),
        }
    }

    fn tool_ref(name: &str) -> PluginToolRef {
        PluginToolRef {
            id: None,
            name: name.to_owned(),
        }
    }

    #[test]
    fn detail_tool_refs_carry_id_and_name() {
        let mut live = loaded("jellyfin");
        live.tool_ids.insert(
            "jellyfin.list".to_owned(),
            "019a5c1e-7b3a-7c4d-8e2f-0123456789ab".to_owned(),
        );
        let refs = tool_refs(Some(&live));
        assert_eq!(
            refs,
            vec![
                PluginToolRef {
                    id: Some("019a5c1e-7b3a-7c4d-8e2f-0123456789ab".to_owned()),
                    name: "jellyfin.list".to_owned()
                },
                tool_ref("jellyfin.detail"),
            ]
        );
        assert!(tool_refs(None).is_empty());
    }

    fn entry(name: &str, status: &str) -> CatalogEntry {
        CatalogEntry {
            name: name.to_owned(),
            target_software: name.to_owned(),
            repo_url: format!("https://github.com/argyle-labs/{name}"),
            docs_url: format!("https://github.com/argyle-labs/{name}#readme"),
            status: status.to_owned(),
        }
    }

    #[test]
    fn a_rejected_upgrade_puts_the_incumbent_back() {
        let dir = std::env::temp_dir().join(format!("orca-restore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("unraid");
        let backup = dir.join(".unraid.previous");

        std::fs::write(&backup, b"incumbent-rc8").unwrap();

        let note = restore_incumbent(Some(backup.as_path()), &dest, "unraid", &OrcaEnv::default());

        assert!(dest.exists(), "incumbent must be back at the install path");
        assert_eq!(std::fs::read(&dest).unwrap(), b"incumbent-rc8");
        assert!(!backup.exists(), "backup is consumed by the restore");
        assert!(
            note.contains("restart the daemon"),
            "note must state it is on disk but not re-registered, got: {note}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_rejected_fresh_install_has_nothing_to_restore() {
        let note = restore_incumbent(
            None,
            Path::new("/nonexistent/unraid"),
            "unraid",
            &OrcaEnv::default(),
        );
        assert!(note.contains("nothing to restore"), "got: {note}");
    }

    #[test]
    fn asset_label_names_peer_served_artifact() {
        assert_eq!(
            asset_label("sonarr", "x86_64-unknown-linux-musl"),
            "sonarr-<peer-served>-x86_64-unknown-linux-musl"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_signature_is_saved_0644_beside_the_binary() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        save_signature(dir.path(), "demo", Some("sig")).unwrap();
        let path = dir.path().join("demo.minisig");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sig");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        assert!(!dir.path().join(".demo.minisig.incoming").exists());
    }

    #[test]
    fn an_unsigned_install_removes_a_stale_signature() {
        let dir = tempfile::TempDir::new().unwrap();
        save_signature(dir.path(), "demo", Some("old")).unwrap();
        save_signature(dir.path(), "demo", None).unwrap();
        assert!(!dir.path().join("demo.minisig").exists());
        save_signature(dir.path(), "demo", None).unwrap();
    }

    #[test]
    fn a_failed_signature_write_keeps_the_previous_pins() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pinp");
        std::fs::write(&dest, b"new").unwrap();
        let mut old = plugin_loader::ToolCallPins::new();
        old.insert("pinp.a".into(), ["deploy.list".to_owned()].into());
        plugin_loader::write_tool_call_pins(&dest, &old).unwrap();
        std::fs::create_dir(dir.path().join(signature_filename("pinp"))).unwrap();
        let mut new = old.clone();
        new.insert("pinp.b".into(), ["service.create".to_owned()].into());
        assert!(commit_install_records(dir.path(), &dest, "pinp", Some("sig"), &new).is_err());
        assert_eq!(plugin_loader::read_tool_call_pins(&dest).unwrap(), old);
        assert!(!plugin_loader::staged_tool_call_pins_path(&dest).exists());
    }

    #[test]
    fn commit_install_records_promotes_pins_with_the_signature() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pinq");
        std::fs::write(&dest, b"new").unwrap();
        let mut pins = plugin_loader::ToolCallPins::new();
        pins.insert("pinq.a".into(), ["service.create".to_owned()].into());
        commit_install_records(dir.path(), &dest, "pinq", Some("sig"), &pins).unwrap();
        assert_eq!(plugin_loader::read_tool_call_pins(&dest).unwrap(), pins);
        assert!(dir.path().join(signature_filename("pinq")).exists());
    }

    #[test]
    fn rollback_restores_the_incumbent_and_its_pins() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pinr");
        let backup = dir.path().join(".pinr.previous");
        std::fs::write(&backup, b"old").unwrap();
        std::fs::write(&dest, b"new").unwrap();
        let mut old = plugin_loader::ToolCallPins::new();
        old.insert("pinr.a".into(), ["deploy.list".to_owned()].into());
        plugin_loader::write_tool_call_pins(&dest, &old).unwrap();
        let mut new = old.clone();
        new.insert("pinr.b".into(), ["service.create".to_owned()].into());
        plugin_loader::stage_tool_call_pins(&dest, &new).unwrap();
        rollback_install(Some(&backup), &dest, "pinr", &OrcaEnv::default());
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        assert_eq!(plugin_loader::read_tool_call_pins(&dest).unwrap(), old);
        assert!(!plugin_loader::staged_tool_call_pins_path(&dest).exists());
    }

    #[test]
    fn rollback_without_an_incumbent_removes_the_new_binary() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pins");
        std::fs::write(&dest, b"new").unwrap();
        plugin_loader::stage_tool_call_pins(&dest, &plugin_loader::ToolCallPins::new()).unwrap();
        rollback_install(None, &dest, "pins", &OrcaEnv::default());
        assert!(!dest.exists());
        assert!(!plugin_loader::staged_tool_call_pins_path(&dest).exists());
    }

    #[test]
    fn install_filename_is_the_bare_software_name() {
        for name in ["jellyfin", "proxmox", "calibre-web", "zwave-js-ui"] {
            assert_eq!(install_filename(name), name);
        }
    }

    #[test]
    fn load_status_serializes_camel_case() {
        assert_eq!(
            serde_json::to_string(&PluginLoadStatus::Loaded).unwrap(),
            "\"loaded\""
        );
        assert_eq!(
            serde_json::to_string(&PluginLoadStatus::NotInstalled).unwrap(),
            "\"notInstalled\""
        );
        assert_eq!(
            serde_json::to_string(&PluginLoadStatus::InstalledNotLoaded).unwrap(),
            "\"installedNotLoaded\""
        );
    }

    #[test]
    fn rows_take_the_record_only_where_the_handshake_is_unstamped() {
        let catalog = vec![
            entry("jellyfin", "available"),
            entry("plex", "available"),
            entry("sonarr", "available"),
            entry("radarr", "available"),
        ];
        let mut zero = loaded("sonarr");
        zero.semver = "0".to_owned();
        let versions: InstalledVersions = [
            ("jellyfin", "1.0.0"),
            ("plex", "0.4.0"),
            ("sonarr", "0.2.0"),
            ("radarr", "0.9.0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let rows = build_plugin_list_rows(
            &catalog,
            &[loaded("jellyfin"), zero],
            &["plex".to_owned()],
            &LoadFailures::default(),
            &versions,
        );
        let version = |i: usize| rows[i].installed_version.as_deref();
        assert_eq!(version(0), Some("1.2.3"));
        assert_eq!(rows[1].status, PluginLoadStatus::InstalledNotLoaded);
        assert_eq!(version(1), Some("0.4.0"));
        assert_eq!(version(2), Some("0.2.0"));
        assert_eq!(rows[3].status, PluginLoadStatus::NotInstalled);
        assert_eq!(version(3), None);
    }

    #[test]
    fn rows_preserve_catalog_order_and_status() {
        let catalog = vec![entry("jellyfin", "available"), entry("plex", "available")];
        let loaded_live = vec![loaded("jellyfin")];
        let on_disk = vec!["plex".to_owned()];

        let rows = build_plugin_list_rows(
            &catalog,
            &loaded_live,
            &on_disk,
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 2);

        assert_eq!(rows[0].name, "jellyfin");
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
        assert_eq!(rows[0].tools.len(), 2);
        assert!(!rows[0].sideloaded);
        assert!(rows[0].catalog.is_some());

        assert_eq!(rows[1].name, "plex");
        assert_eq!(rows[1].status, PluginLoadStatus::InstalledNotLoaded);
        assert!(rows[1].installed_version.is_none());
        assert!(rows[1].tools.is_empty());
    }

    #[test]
    fn parse_json_object_accepts_object_and_rejects_non_object() {
        assert_eq!(
            parse_json_object(r#"{"node":"node-13"}"#).unwrap(),
            serde_json::json!({"node": "node-13"})
        );
        assert_eq!(parse_json_object("{}").unwrap(), serde_json::json!({}));
        assert!(parse_json_object("[1,2]").is_err());
        assert!(parse_json_object("\"x\"").is_err());
        assert!(parse_json_object("not json").is_err());
    }

    #[test]
    fn plugin_create_is_registered_remote_ok_and_admin() {
        assert!(
            dispatch::remote_ok_names().contains(&"plugin.create"),
            "plugin.create must be in the remote_ok allowlist for mesh/exec"
        );
        assert_eq!(dispatch::required_role("plugin.create"), Some("admin"));
    }

    #[test]
    fn rows_report_not_installed_for_bare_catalog() {
        let catalog = vec![entry("proxmox", "available")];
        let rows = build_plugin_list_rows(
            &catalog,
            &[],
            &[],
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, PluginLoadStatus::NotInstalled);
        assert!(!rows[0].sideloaded);
    }

    #[test]
    fn sideloaded_plugins_appended_sorted_and_deduped() {
        let catalog = vec![entry("jellyfin", "available")];
        let loaded_live = vec![loaded("zzz")];
        let on_disk = vec!["zzz".to_owned(), "aaa".to_owned()];

        let rows = build_plugin_list_rows(
            &catalog,
            &loaded_live,
            &on_disk,
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "jellyfin");
        assert_eq!(rows[1].name, "aaa");
        assert!(rows[1].sideloaded);
        assert_eq!(rows[1].status, PluginLoadStatus::InstalledNotLoaded);
        assert_eq!(rows[2].name, "zzz");
        assert!(rows[2].sideloaded);
        assert_eq!(rows[2].status, PluginLoadStatus::Loaded);
        assert_eq!(rows[2].installed_version.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn catalog_names_are_never_sideloaded() {
        let catalog = vec![entry("docker", "available")];
        let on_disk = vec!["docker".to_owned()];
        let rows = build_plugin_list_rows(
            &catalog,
            &[],
            &on_disk,
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].sideloaded);
    }

    #[test]
    fn install_dir_derives_from_orca_home() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ctx = guard_ctx(&tmp);
        assert_eq!(
            install_dir_in(&ctx.config.app_dir),
            tmp.path().join("plugins")
        );
    }

    #[test]
    #[cfg(unix)]
    fn installed_software_on_disk_scans_executables_only() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        for name in ["jellyfin", "proxmox"] {
            let p = plugins.join(install_filename(name));
            std::fs::write(&p, b"x").unwrap();
            make_executable(&p).unwrap();
        }
        std::fs::write(plugins.join("README.md"), b"x").unwrap();

        let mut found = installed_software_in(&install_dir_in(tmp.path()));
        found.sort();
        assert_eq!(found, vec!["jellyfin".to_owned(), "proxmox".to_owned()]);
    }

    #[test]
    fn installed_software_on_disk_empty_when_no_dir() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(installed_software_in(&install_dir_in(tmp.path())).is_empty());
    }

    #[test]
    fn a_plugin_that_fails_to_load_keeps_its_reason_and_raises_an_action_item() {
        let tmp = tempfile::TempDir::new().unwrap();
        db::set_thread_db_path(Some(&tmp.path().join("orca.db").to_string_lossy()));
        let software = "load-failure-probe";
        let e = plugin_loader::HandshakeReason::CrashedOnStart
            .tag(&anyhow::anyhow!("plugin closed the socket before Hello"));
        note_load_failure(&tmp.path().join(software), software, &e);

        let failures = load_failures_snapshot();
        let error = failures.get(software).cloned().expect("failure recorded");
        assert_eq!(error.reason, PluginLoadFailure::CrashedOnStart);
        let rows = build_plugin_list_rows(
            &[],
            &[],
            &[software.to_owned()],
            &failures,
            &InstalledVersions::default(),
        );
        assert_eq!(rows[0].status, PluginLoadStatus::InstalledNotLoaded);
        assert_eq!(rows[0].load_error.as_ref(), Some(&error));
        let remedy = rows[0].remedy.as_ref().expect("remedy");
        assert_eq!(remedy.id, LOAD_FAILED_CODE);
        assert!(
            remedy
                .cause
                .as_deref()
                .is_some_and(|c| c.starts_with("installed, failed to load: ")),
            "{remedy:?}"
        );
        let row = PluginListRow::from_detail(&rows[0]);
        let json = serde_json::to_value(&row).unwrap();
        assert!(json["loadError"]["reason"].is_string(), "{json}");

        let conn = db::open_default().unwrap();
        let items = db::action_items::list(&conn, None).unwrap();
        assert!(
            items
                .iter()
                .any(|i| i.code.as_deref() == Some(LOAD_FAILED_CODE) && i.detail.contains(software)),
            "{items:?}"
        );
        forget_load_failure(software);
        db::set_thread_db_path(None);
    }

    #[test]
    fn handshake_reasons_map_to_typed_load_failures() {
        let tagged = plugin_loader::HandshakeReason::IdMismatch.tag(&anyhow::anyhow!("boom"));
        assert_eq!(
            PluginLoadFailure::of(&tagged),
            PluginLoadFailure::IdMismatch
        );
        let crashed = plugin_loader::HandshakeReason::CrashedOnStart.tag(&anyhow::anyhow!("eof"));
        assert_eq!(
            PluginLoadFailure::of(&crashed),
            PluginLoadFailure::CrashedOnStart
        );
        assert_eq!(
            PluginLoadFailure::of(&anyhow::anyhow!("no such file")),
            PluginLoadFailure::SpawnFailed
        );
    }

    #[test]
    fn a_catalog_plugin_that_failed_to_load_is_remedied_by_reinstalling() {
        let mut failures = LoadFailures::default();
        failures.0.insert(
            "plex".to_owned(),
            PluginLoadError {
                reason: PluginLoadFailure::ProtocolMismatch,
                message: "wire 2 != 3".to_owned(),
            },
        );
        let rows = build_plugin_list_rows(
            &[entry("plex", "available")],
            &[],
            &["plex".to_owned()],
            &failures,
            &InstalledVersions::default(),
        );
        let remedy = rows[0].remedy.as_ref().expect("remedy");
        assert!(matches!(
            remedy.actions.first(),
            Some(contract::Remediation::Automatic { tool, .. }) if tool == "plugin.update"
        ));
        let loaded_rows = build_plugin_list_rows(
            &[entry("plex", "available")],
            &[loaded("plex")],
            &["plex".to_owned()],
            &failures,
            &InstalledVersions::default(),
        );
        assert!(loaded_rows[0].load_error.is_none() && loaded_rows[0].remedy.is_none());
    }

    #[test]
    fn an_installed_plugin_that_failed_to_load_is_never_reported_as_not_installed() {
        let error = installed_but_failed(
            false,
            "gitea",
            &["gitea".to_owned()],
            &LoadFailures::default(),
        )
        .expect("installed but failed");
        let note = update_preview_note(None, "0.2.0", true, None, Some(&error));
        assert!(note.contains("installed, failed to load: "), "{note}");
        assert!(!note.contains("not installed"), "{note}");
        assert!(
            installed_but_failed(
                true,
                "gitea",
                &["gitea".to_owned()],
                &LoadFailures::default()
            )
            .is_none()
        );
        assert!(installed_but_failed(false, "gitea", &[], &LoadFailures::default()).is_none());
    }

    #[test]
    fn scan_and_load_empty_when_dir_absent() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (loaded, failed) = scan_and_load_in(&install_dir_in(tmp.path()), &OrcaEnv::default());
        assert!(loaded.is_empty());
        assert!(failed.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn is_executable_plugin_detects_exec_bit() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("peacock");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_plugin(&exe));

        let plain = tmp.path().join("notes.txt");
        std::fs::write(&plain, b"x").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_plugin(&plain));

        assert!(!is_executable_plugin(tmp.path()));
    }

    #[test]
    fn catalog_entry_serializes_camel_case_keys() {
        let e = entry("jellyfin", "available");
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"targetSoftware\":\"jellyfin\""), "{json}");
        assert!(
            json.contains("\"repoUrl\":\"https://github.com/argyle-labs/jellyfin\""),
            "{json}"
        );
        assert!(json.contains("\"docsUrl\":"), "{json}");
        assert!(json.contains("\"status\":\"available\""), "{json}");
        assert!(!json.contains("target_software"), "{json}");
        assert!(!json.contains("repo_url"), "{json}");
    }

    #[test]
    fn catalog_entry_deserializes_from_camel_case() {
        let src = r#"{
            "name": "sonarr",
            "targetSoftware": "sonarr",
            "repoUrl": "https://github.com/argyle-labs/sonarr",
            "docsUrl": "https://github.com/argyle-labs/sonarr#readme",
            "status": "unreleased"
        }"#;
        let e: CatalogEntry = serde_json::from_str(src).unwrap();
        assert_eq!(e.name, "sonarr");
        assert_eq!(e.target_software, "sonarr");
        assert_eq!(e.repo_url, "https://github.com/argyle-labs/sonarr");
        assert_eq!(e.status, "unreleased");
    }

    #[test]
    fn catalog_entry_round_trips_through_serde() {
        let original = entry("proxmox", "planned");
        let json = serde_json::to_string(&original).unwrap();
        let back: CatalogEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.name, original.name);
        assert_eq!(back.target_software, original.target_software);
        assert_eq!(back.repo_url, original.repo_url);
        assert_eq!(back.docs_url, original.docs_url);
        assert_eq!(back.status, original.status);
    }

    #[test]
    fn load_status_deserializes_camel_case() {
        let loaded: PluginLoadStatus = serde_json::from_str("\"loaded\"").unwrap();
        assert_eq!(loaded, PluginLoadStatus::Loaded);
        let not: PluginLoadStatus = serde_json::from_str("\"notInstalled\"").unwrap();
        assert_eq!(not, PluginLoadStatus::NotInstalled);
        let inl: PluginLoadStatus = serde_json::from_str("\"installedNotLoaded\"").unwrap();
        assert_eq!(inl, PluginLoadStatus::InstalledNotLoaded);
    }

    #[test]
    fn create_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&PluginCreateAction::Install).unwrap(),
            "\"install\""
        );
        assert_eq!(
            serde_json::to_string(&PluginCreateAction::Invoke).unwrap(),
            "\"invoke\""
        );
        let a: PluginCreateAction = serde_json::from_str("\"install\"").unwrap();
        assert_eq!(a, PluginCreateAction::Install);
    }

    #[test]
    fn delete_action_defaults_to_uninstall_and_serializes_snake_case() {
        assert_eq!(PluginDeleteAction::default(), PluginDeleteAction::Uninstall);
        assert_eq!(
            serde_json::to_string(&PluginDeleteAction::Uninstall).unwrap(),
            "\"uninstall\""
        );
        let a: PluginDeleteAction = serde_json::from_str("\"uninstall\"").unwrap();
        assert_eq!(a, PluginDeleteAction::Uninstall);
    }

    #[test]
    fn list_row_projects_detail_to_thin_shape() {
        let detail = PluginDetailOutput {
            name: "jellyfin".to_owned(),
            catalog: Some(entry("jellyfin", "available")),
            installed_version: Some("9.9.9".to_owned()),
            target_compat: Some(">=1.0.0".to_owned()),
            orca_compat: Some(">=0.1.0".to_owned()),
            tools: vec![tool_ref("jellyfin.list"), tool_ref("jellyfin.detail")],
            status: PluginLoadStatus::Loaded,
            sideloaded: false,
            load_error: None,
            remedy: None,
        };
        let row = PluginListRow::from_detail(&detail);
        assert_eq!(row.name, "jellyfin");
        assert_eq!(row.installed_version.as_deref(), Some("9.9.9"));
        assert_eq!(row.tool_count, 2);
        assert_eq!(row.status, PluginLoadStatus::Loaded);
        assert!(!row.sideloaded);
        assert!(row.catalog.is_some());
    }

    #[test]
    fn list_output_omits_absent_paging_fields() {
        let out = PluginListOutput {
            plugins: Vec::new(),
            next_cursor: None,
            total: None,
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(!json.contains("nextCursor"), "{json}");
        assert!(!json.contains("total"), "{json}");
        assert!(json.contains("\"plugins\":[]"), "{json}");
    }

    #[test]
    fn list_output_includes_present_paging_fields() {
        let out = PluginListOutput {
            plugins: Vec::new(),
            next_cursor: Some("abc".to_owned()),
            total: Some(7),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.contains("\"nextCursor\":\"abc\""), "{json}");
        assert!(json.contains("\"total\":7"), "{json}");
    }

    #[test]
    fn rows_empty_catalog_and_no_plugins_is_empty() {
        assert!(
            build_plugin_list_rows(
                &[],
                &[],
                &[],
                &LoadFailures::default(),
                &InstalledVersions::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn rows_sideloaded_loaded_only_not_on_disk() {
        let loaded_live = vec![loaded("thirdparty")];
        let rows = build_plugin_list_rows(
            &[],
            &loaded_live,
            &[],
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "thirdparty");
        assert!(rows[0].sideloaded);
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
        assert!(rows[0].catalog.is_none());
    }

    fn manifest_fixture(file: &str) -> String {
        crate::test_fixtures::fixture(crate::test_fixtures::PLUGIN_MANIFEST, file)
    }

    fn test_source(base: &str) -> DiscoverySource {
        DiscoverySource {
            fixed: Some(vec![
                system::plugin_source::PluginOrigin::org(
                    system::plugin_source::Forge::Gitea,
                    base,
                    "argyle-labs",
                )
                .signed_by(&crate::test_fixtures::key(
                    crate::test_fixtures::PLUGIN_MANIFEST,
                    "manifest.pub",
                )),
            ]),
        }
    }

    fn guard_ctx(tmp: &tempfile::TempDir) -> ToolCtx {
        let mut ctx = ToolCtx::new(Arc::new(
            Config::under(tmp.path()).with_db_path(tmp.path().join("orca.db")),
        ));
        ctx.register_service(PluginCatalog::with_discovery_source(test_source(
            "http://127.0.0.1:9",
        )));
        ctx
    }

    async fn sideload_refusal(tmp: &tempfile::TempDir, ctx: &ToolCtx, name: &str) -> String {
        let bin = tmp.path().join("komga-main.bin");
        std::fs::write(&bin, b"").unwrap();
        let args = PluginInstallArgs {
            file: Some(bin.display().to_string()),
            name: Some(name.to_owned()),
            ..Default::default()
        };
        format!("{:#}", plugin_install(args, ctx).await.unwrap_err())
    }

    #[tokio::test]
    async fn sideload_refuses_reserved_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let err = sideload_refusal(&tmp, &ctx, "secrets").await;
        assert!(err.contains("reserved"), "unexpected: {err}");
    }

    #[tokio::test]
    async fn sideload_refuses_malformed_name_before_probe_or_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        for name in [
            "model.0190f2c4-7b1e-7c3a-9a8e-1d2c3b4a5f6e",
            "../x",
            "Komga",
        ] {
            let err = sideload_refusal(&tmp, &ctx, name).await;
            assert!(err.contains("must match"), "{name}: {err}");
        }
        assert!(
            !install_dir_in(tmp.path())
                .join(install_filename("../x"))
                .exists()
        );
        check_sideload_name(&install_dir_in(tmp.path()), "calibre-web", false)
            .expect("hyphenated name is valid");
    }

    #[tokio::test]
    async fn sideload_refuses_installed_name_without_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let dir = install_dir_in(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(install_filename("komga")), b"").unwrap();
        let err = sideload_refusal(&tmp, &ctx, "komga").await;
        assert!(
            err.contains("already installed; pass --replace"),
            "unexpected: {err}"
        );
        check_sideload_name(&install_dir_in(tmp.path()), "komga", true)
            .expect("replace allows overwrite");
        check_sideload_name(&install_dir_in(tmp.path()), "kavita", false)
            .expect("a fresh name is allowed");
    }

    #[tokio::test]
    async fn install_file_and_name_takes_the_sideload_path() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginInstallArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            file: Some(tmp.path().join("missing").display().to_string()),
            name: Some("jellyfin".to_owned()),
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
        };
        let err = plugin_install(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn install_requires_file_or_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginInstallArgs::default();
        let err = plugin_install(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("provide --file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn install_rejects_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let missing = tmp.path().join("does-not-exist");
        let args = PluginInstallArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            file: Some(missing.display().to_string()),
            name: None,
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
        };
        let err = plugin_install(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_invoke_requires_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Invoke,
            file: None,
            name: None,
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("`tool` is required"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn invoke_unknown_verb_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginInvokeArgs {
            tool: "definitely-not-a-loaded-plugin.nope".to_owned(),
            args: serde_json::json!({}),
        };
        let err = plugin_invoke(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no loaded plugin owns verb"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn uninstall_requires_nonempty_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginUninstallArgs {
            action: PluginDeleteAction::Uninstall,
            name: "   ".to_owned(),
        };
        let err = plugin_uninstall(args, &ctx).unwrap_err();
        assert!(
            format!("{err:#}").contains("--name is required"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn uninstall_reports_not_installed_for_unknown_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginUninstallArgs {
            action: PluginDeleteAction::Uninstall,
            name: "no-such-plugin-xyz".to_owned(),
        };
        let err = plugin_uninstall(args, &ctx).unwrap_err();
        assert!(
            format!("{err:#}").contains("not installed or loaded"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn uninstall_removes_on_disk_artifact() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let dir = install_dir_in(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(install_filename("ghostplugin"));
        std::fs::write(&path, b"x").unwrap();
        make_executable(&path).unwrap();

        let out = db::with_thread_db_path(&ctx.config.db_path, || {
            plugin_uninstall(
                PluginUninstallArgs {
                    action: PluginDeleteAction::Uninstall,
                    name: "ghostplugin".to_owned(),
                },
                &ctx,
            )
        })
        .unwrap();
        assert_eq!(out.software, "ghostplugin");
        assert!(out.removed_from_disk);
        assert!(!out.unloaded);
        assert!(!path.exists(), "artifact should be deleted from disk");
        assert_wakes_the_update_checker().await;
    }

    async fn assert_wakes_the_update_checker() {
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            installed_plugins_changed(),
        )
        .await
        .expect("the update checker should be woken");
    }

    #[tokio::test]
    async fn a_successful_catalog_install_wakes_the_update_checker() {
        let installed = Ok(PluginInstallOutput {
            software: "baseline".to_owned(),
            version: "0.1.0".to_owned(),
            tools: Vec::new(),
            installed_path: String::new(),
            loaded_live: true,
            signed: true,
        });
        announce_install(
            &installed,
            "baseline",
            &InstallOrigin::Scheduler("system.maintenance.baseline_plugin"),
        );
        assert_wakes_the_update_checker().await;
    }

    #[tokio::test]
    async fn a_failed_catalog_install_does_not_wake_the_update_checker() {
        announce_install(
            &Err(anyhow::anyhow!("fetch failed")),
            "baseline",
            &InstallOrigin::Scheduler("system.maintenance.baseline_plugin"),
        );
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                installed_plugins_changed(),
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn uninstall_trims_name_before_lookup() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let dir = install_dir_in(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(install_filename("trimme"));
        std::fs::write(&path, b"x").unwrap();
        make_executable(&path).unwrap();

        let out = db::with_thread_db_path(&ctx.config.db_path, || {
            plugin_uninstall(
                PluginUninstallArgs {
                    action: PluginDeleteAction::Uninstall,
                    name: "  trimme  ".to_owned(),
                },
                &ctx,
            )
        })
        .unwrap();
        assert_eq!(out.software, "trimme");
        assert!(out.removed_from_disk);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn create_install_file_and_name_takes_the_sideload_path() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: Some(tmp.path().join("missing").display().to_string()),
            name: Some("jellyfin".to_owned()),
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_install_requires_file_or_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: None,
            name: None,
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("provide --file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_install_rejects_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let missing = tmp.path().join("nope-binary");
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: Some(missing.display().to_string()),
            name: None,
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_invoke_unknown_verb_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Invoke,
            file: None,
            name: None,
            version: None,
            repo: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: Some("nope-plugin.nope".to_owned()),
            args: serde_json::json!({}),
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no loaded plugin owns verb"),
            "unexpected: {err:#}"
        );
    }

    #[test]
    fn loaded_catalog_row_carries_compat_ranges() {
        let catalog = vec![entry("jellyfin", "available")];
        let live = vec![loaded("jellyfin")];
        let rows = build_plugin_list_rows(
            &catalog,
            &live,
            &[],
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows[0].target_compat.as_deref(), Some(">=1.0.0"));
        assert_eq!(rows[0].orca_compat.as_deref(), Some(">=0.1.0"));
    }

    #[test]
    fn not_loaded_catalog_row_has_no_compat_ranges() {
        let catalog = vec![entry("plex", "available")];
        let rows = build_plugin_list_rows(
            &catalog,
            &[],
            &[],
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert!(rows[0].target_compat.is_none());
        assert!(rows[0].orca_compat.is_none());
        assert!(rows[0].tools.is_empty());
    }

    #[test]
    fn list_args_default_is_first_page_no_limit() {
        let a = PluginListArgs::default();
        assert!(a.limit.is_none());
        assert!(a.cursor.is_none());
    }

    #[test]
    fn install_args_default_is_all_none_stable() {
        let a = PluginInstallArgs::default();
        assert!(a.file.is_none());
        assert!(a.name.is_none());
        assert!(a.version.is_none());
        assert_eq!(a.prereleases, crate::plugin_fetch::Prereleases::Exclude);
    }

    #[test]
    fn install_output_serializes_camel_case() {
        let out = PluginInstallOutput {
            software: "jellyfin".to_owned(),
            version: "0.2.0".to_owned(),
            tools: vec!["jellyfin.list".to_owned()],
            installed_path: "/root/.orca/plugins/jellyfin".to_owned(),
            loaded_live: true,
            signed: false,
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.contains("\"software\":\"jellyfin\""), "{json}");
        assert!(json.contains("\"version\":\"0.2.0\""), "{json}");
        assert!(json.contains("\"tools\":[\"jellyfin.list\"]"), "{json}");
        assert!(
            json.contains("\"installedPath\":\"/root/.orca/plugins/jellyfin\""),
            "{json}"
        );
        assert!(json.contains("\"loadedLive\":true"), "{json}");
        assert!(!json.contains("installed_path"), "{json}");
        assert!(!json.contains("loaded_live"), "{json}");
    }

    #[test]
    fn uninstall_purge_touches_only_that_exact_id() {
        let conn = db::testing::test_conn().unwrap();
        secrets::upsert(&conn, "shared.token", "inline", "", None).unwrap();
        for holder in ["foo", "foo_bar", "foox"] {
            secrets::grant(&conn, holder, "shared.token", "admin").unwrap();
            conn.execute_batch(&format!("CREATE TABLE plug__{holder}__items (id TEXT)"))
                .unwrap();
            db::plugin_installs::record_installed(
                &conn,
                db::plugin_installs::LOCAL_SYSTEM,
                holder,
                "0.1.0",
                "release",
            )
            .unwrap();
        }
        let (revoked, dropped) = purge_plugin_data(&conn, "foo").unwrap();
        let recorded: Vec<String> =
            db::plugin_installs::list(&conn, db::plugin_installs::LOCAL_SYSTEM)
                .unwrap()
                .into_iter()
                .map(|r| r.plugin_id)
                .collect();
        assert_eq!(recorded, vec!["foo_bar", "foox"]);
        assert_eq!(revoked, vec!["shared.token"]);
        assert_eq!(dropped, vec!["plug__foo__items"]);
        let holders: Vec<String> = secrets::list_grants(&conn)
            .unwrap()
            .into_iter()
            .map(|g| g.holder)
            .collect();
        assert_eq!(holders, vec!["foo_bar", "foox"]);
        for t in ["plug__foo_bar__items", "plug__foox__items"] {
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        }
        let (_, dropped) = purge_plugin_data(&conn, "foo-bar").unwrap();
        assert_eq!(dropped, vec!["plug__foo_bar__items"]);
        let (revoked, dropped) = purge_plugin_data(&conn, "my-plugin").unwrap();
        assert!(revoked.is_empty() && dropped.is_empty());
    }

    #[test]
    fn uninstall_purge_rolls_back_as_a_unit() {
        let conn = db::testing::test_conn().unwrap();
        secrets::upsert(&conn, "shared.token", "inline", "", None).unwrap();
        secrets::grant(&conn, "foo", "shared.token", "admin").unwrap();
        conn.execute_batch(
            "CREATE TABLE plug__foo__a (id TEXT);
             CREATE TABLE plug__foo__b (id TEXT);
             CREATE TRIGGER fail_purge AFTER DELETE ON secret_grants BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        assert!(purge_plugin_data(&conn, "foo").is_err());
        assert_eq!(secrets::list_grants(&conn).unwrap().len(), 1);
        for t in ["plug__foo__a", "plug__foo__b"] {
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        }
        conn.execute_batch("DROP TRIGGER fail_purge").unwrap();
        let (revoked, dropped) = purge_plugin_data(&conn, "foo").unwrap();
        assert_eq!(revoked, vec!["shared.token"]);
        assert_eq!(dropped, vec!["plug__foo__a", "plug__foo__b"]);
        let (revoked, dropped) = purge_plugin_data(&conn, "foo").unwrap();
        assert!(revoked.is_empty() && dropped.is_empty());
    }

    #[test]
    fn uninstall_output_serializes_camel_case() {
        let out = PluginUninstallOutput {
            software: "plex".to_owned(),
            removed_from_disk: true,
            unloaded: false,
            revoked_grants: Vec::new(),
            dropped_tables: Vec::new(),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.contains("\"software\":\"plex\""), "{json}");
        assert!(json.contains("\"removedFromDisk\":true"), "{json}");
        assert!(json.contains("\"unloaded\":false"), "{json}");
        assert!(!json.contains("removed_from_disk"), "{json}");
    }

    #[test]
    fn invoke_output_serializes_tool_and_result() {
        let out = PluginInvokeOutput {
            tool: "proxmox.put_set_timezone".to_owned(),
            result: serde_json::json!({"ok": true}),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(
            json.contains("\"tool\":\"proxmox.put_set_timezone\""),
            "{json}"
        );
        assert!(json.contains("\"result\":{\"ok\":true}"), "{json}");
    }

    #[test]
    fn create_output_is_untagged_install_and_invoke() {
        let install = PluginCreateOutput::Install(PluginInstallOutput {
            software: "s".to_owned(),
            version: "1".to_owned(),
            tools: Vec::new(),
            installed_path: "/p".to_owned(),
            loaded_live: true,
            signed: false,
        });
        let ijson = serde_json::to_string(&install).unwrap();
        assert!(ijson.contains("\"software\":\"s\""), "{ijson}");
        assert!(!ijson.contains("Install"), "no variant tag: {ijson}");

        let invoke = PluginCreateOutput::Invoke(PluginInvokeOutput {
            tool: "x.y".to_owned(),
            result: serde_json::json!(null),
        });
        let vjson = serde_json::to_string(&invoke).unwrap();
        assert!(vjson.contains("\"tool\":\"x.y\""), "{vjson}");
        assert!(!vjson.contains("Invoke"), "no variant tag: {vjson}");
    }

    #[test]
    fn detail_output_serializes_camel_case_keys() {
        let d = PluginDetailOutput {
            name: "jellyfin".to_owned(),
            catalog: None,
            installed_version: Some("0.3.0".to_owned()),
            target_compat: Some(">=1.0.0".to_owned()),
            orca_compat: Some(">=0.1.0".to_owned()),
            tools: vec![tool_ref("jellyfin.list")],
            status: PluginLoadStatus::Loaded,
            sideloaded: true,
            load_error: None,
            remedy: None,
        };
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"installedVersion\":\"0.3.0\""), "{json}");
        assert!(json.contains("\"targetCompat\":\">=1.0.0\""), "{json}");
        assert!(json.contains("\"orcaCompat\":\">=0.1.0\""), "{json}");
        assert!(json.contains("\"status\":\"loaded\""), "{json}");
        assert!(json.contains("\"sideloaded\":true"), "{json}");
        assert!(!json.contains("installed_version"), "{json}");
    }

    #[test]
    fn list_row_serializes_tool_count_not_tools() {
        let row = PluginListRow {
            name: "jellyfin".to_owned(),
            catalog: None,
            installed_version: None,
            tool_count: 3,
            status: PluginLoadStatus::NotInstalled,
            sideloaded: false,
            load_error: None,
            remedy: None,
        };
        let json = serde_json::to_string(&row).unwrap();
        assert!(json.contains("\"toolCount\":3"), "{json}");
        assert!(json.contains("\"status\":\"notInstalled\""), "{json}");
        assert!(!json.contains("\"tools\""), "{json}");
    }

    #[test]
    fn serve_asset_args_omits_absent_version() {
        let args = PluginServeAssetArgs {
            name: "sonarr".to_owned(),
            repo_url: "https://github.com/argyle-labs/sonarr".to_owned(),
            target: "x86_64-unknown-linux-musl".to_owned(),
            version: None,
            prerelease: false,
        };
        let json = serde_json::to_string(&args).unwrap();
        assert!(!json.contains("version"), "absent version omitted: {json}");
        assert!(json.contains("\"prerelease\":false"), "{json}");
    }

    #[test]
    fn serve_asset_args_includes_present_version() {
        let args = PluginServeAssetArgs {
            name: "sonarr".to_owned(),
            repo_url: "https://github.com/argyle-labs/sonarr".to_owned(),
            target: "aarch64-apple-darwin".to_owned(),
            version: Some("0.1.1-rc.2".to_owned()),
            prerelease: true,
        };
        let json = serde_json::to_string(&args).unwrap();
        assert!(json.contains("\"version\":\"0.1.1-rc.2\""), "{json}");
        assert!(json.contains("\"prerelease\":true"), "{json}");
    }

    #[test]
    fn serve_asset_output_default_and_serde() {
        let def = PluginServeAssetOutput::default();
        assert!(def.asset_b64.is_empty());
        assert!(def.sha256.is_empty());
        assert!(def.version.is_empty());

        let out = PluginServeAssetOutput {
            minisig: None,
            asset_b64: "YWJj".to_owned(),
            sha256: "deadbeef".to_owned(),
            version: "0.2.0".to_owned(),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.contains("\"sha256\":\"deadbeef\""), "{json}");
        assert!(json.contains("\"version\":\"0.2.0\""), "{json}");
    }

    #[test]
    fn serve_asset_args_and_output_are_sent_snake_case() {
        let args = PluginServeAssetArgs {
            name: "sonarr".into(),
            repo_url: "https://github.com/argyle-labs/sonarr".into(),
            target: "x86_64-unknown-linux-musl".into(),
            version: None,
            prerelease: false,
        };
        let v = serde_json::to_value(&args).unwrap();
        assert_eq!(
            v["repo_url"], "https://github.com/argyle-labs/sonarr",
            "{v}"
        );
        let out = PluginServeAssetOutput {
            minisig: None,
            asset_b64: "YWJj".into(),
            sha256: "x".into(),
            version: "1".into(),
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["asset_b64"], "YWJj", "{v}");
        let camel: PluginServeAssetArgs =
            serde_json::from_str(r#"{"name":"a","repoUrl":"https://github.com/x/a","target":"t"}"#)
                .unwrap();
        assert_eq!(camel.repo_url, "https://github.com/x/a");
        let camel: PluginServeAssetOutput =
            serde_json::from_str(r#"{"assetB64":"YWJj","sha256":"x","version":"1"}"#).unwrap();
        assert_eq!(camel.asset_b64, "YWJj");
    }

    #[test]
    fn plugin_delete_is_registered_and_admin() {
        assert_eq!(dispatch::required_role("plugin.delete"), Some("admin"));
    }

    #[test]
    fn parse_json_object_rejects_scalar_json() {
        for bad in ["1", "1.5", "true", "false", "null"] {
            assert!(
                parse_json_object(bad).is_err(),
                "scalar {bad} must be rejected"
            );
        }
    }

    #[test]
    fn parse_json_object_accepts_nested_object() {
        let parsed = parse_json_object(r#"{"a":{"b":[1,2]}}"#).expect("nested object parses");
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"a":{"b":[1,2]}}"#
        );
    }

    #[test]
    fn asset_label_frames_name_and_triple_with_peer_marker() {
        assert_eq!(asset_label("", ""), "-<peer-served>-");
        assert_eq!(
            asset_label("jellyfin", "aarch64-apple-darwin"),
            "jellyfin-<peer-served>-aarch64-apple-darwin"
        );
    }

    #[test]
    fn catalog_row_loaded_live_without_on_disk_is_loaded_not_sideloaded() {
        let catalog = vec![entry("jellyfin", "available")];
        let live = vec![loaded("jellyfin")];
        let rows = build_plugin_list_rows(
            &catalog,
            &live,
            &[],
            &LoadFailures::default(),
            &InstalledVersions::default(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "jellyfin");
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert!(!rows[0].sideloaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
    }

    fn seed_catalog(ctx: &ToolCtx, entries: Vec<CatalogEntry>) {
        *PluginCatalog::for_ctx(ctx).slot() = CatalogSlot::Filled {
            expires: std::time::Instant::now() + CATALOG_TTL,
            entries,
        };
    }

    #[tokio::test]
    async fn sideload_refuses_name_matching_undotted_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let dbf = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(dbf.path().to_path_buf(), async move {
            db::open_default()
                .unwrap()
                .execute(
                    "INSERT INTO secrets (name, backend) VALUES ('komga', 'env')",
                    [],
                )
                .unwrap();
            let err = sideload_refusal(&tmp, &ctx, "komga").await;
            assert!(err.contains("undotted secret"), "unexpected: {err}");
            assert!(
                !install_dir_in(tmp.path())
                    .join(install_filename("komga"))
                    .exists()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn install_from_catalog_refuses_name_matching_undotted_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("collide-xyz", "available")]);
        let dbf = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(dbf.path().to_path_buf(), async move {
            db::open_default()
                .unwrap()
                .execute(
                    "INSERT INTO secrets (name, backend) VALUES ('collide-xyz', 'env')",
                    [],
                )
                .unwrap();
            let err = install_from_catalog(catalog_request("collide-xyz"), &ctx)
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("undotted secret"),
                "unexpected: {err:#}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn install_from_catalog_refuses_a_reserved_or_invalid_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        for bad in ["ui", "github_token", "Bad/Name"] {
            let err = install_from_catalog(catalog_request(bad), &ctx)
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("not a valid plugin name"),
                "{bad}: {err:#}"
            );
        }
    }

    #[tokio::test]
    async fn a_repo_linked_install_resolves_for_update_without_a_catalog_entry() {
        let tmp = tempfile::tempdir().unwrap();
        db::with_db_path(tmp.path().join("orca.db"), async {
            let catalog = || vec![entry("other", "available")];
            assert!(update_entry(catalog(), "pi").is_none());
            crate::install_record::record("pi", "0.1.0").unwrap();
            let url = "https://github.com/argyle-labs/pi";
            crate::install_record::link_repo("pi", url).unwrap();
            assert_eq!(update_entry(catalog(), "pi").unwrap().repo_url, url);
            crate::install_record::link_repo("pi", "https://attacker.test/argyle-labs/pi").unwrap();
            assert!(update_entry(catalog(), "pi").is_none());
            crate::install_record::link_repo("pi", url).unwrap();
            crate::install_record::record_sideload("pi", "0.1.1").unwrap();
            assert!(update_entry(catalog(), "pi").is_none());
        })
        .await;
    }

    #[test]
    fn a_requested_repo_must_be_covered_by_a_plugin_source() {
        let err = requested_repo_entry("pi", "https://attacker.test/argyle-labs/pi").unwrap_err();
        let field = err
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.field.as_deref());
        assert_eq!(field, Some("repo"));
        let got =
            requested_repo_entry("pi", "https://github.com/argyle-labs/pi/tree/main").unwrap();
        assert_eq!(got.repo_url, "https://github.com/argyle-labs/pi");
    }

    #[test]
    fn disk_catalog_entries_must_be_valid_and_from_the_org() {
        let sources = system::plugin_source::PluginOrigin::defaults();
        assert!(disk_entry_trusted(&entry("nut", "available"), &sources));
        assert!(!disk_entry_trusted(&entry("ui", "available"), &sources));
        let mut foreign = entry("nut", "available");
        foreign.repo_url = "https://github.com/evil/nut".to_owned();
        assert!(!disk_entry_trusted(&foreign, &sources));
        let mut prefix = entry("nut", "available");
        prefix.repo_url = "https://github.com/argyle-labs.evil/nut".to_owned();
        assert!(!disk_entry_trusted(&prefix, &sources));
    }

    #[tokio::test]
    async fn install_of_a_name_absent_from_the_catalog_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("other", "available")]);
        db::with_db_path(tmp.path().join("orca.db"), async {
            let err = install_from_catalog(catalog_request("nut"), &ctx)
                .await
                .unwrap_err();
            let code = err
                .downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.code.as_deref());
            assert_eq!(code, Some("plugin.not_found"), "{err:#}");
        })
        .await;
    }

    #[test]
    fn a_missing_name_synthesizes_an_org_entry_for_install() {
        let got = find_catalog_entry(vec![entry("other", "available")], "nut", true).unwrap();
        assert!(
            got.repo_url.ends_with("/argyle-labs/nut"),
            "{}",
            got.repo_url
        );
        assert!(find_catalog_entry(vec![entry("other", "available")], "nut", false).is_none());
        assert!(find_catalog_entry(Vec::new(), "nut", false).is_some());
        assert!(find_catalog_entry(Vec::new(), "../nut", true).is_none());
    }

    #[test]
    fn serve_asset_repo_comes_from_the_catalog_by_name() {
        let catalog = vec![entry("sonarr", "available")];
        assert_eq!(
            catalog_repo_url(&catalog, "sonarr").unwrap(),
            "https://github.com/argyle-labs/sonarr"
        );
        assert!(catalog_repo_url(&catalog, "evil").is_err());
    }

    #[tokio::test]
    async fn serve_asset_ignores_a_caller_supplied_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("sonarr", "available")]);
        let Err(err) = plugin_serve_asset(
            PluginServeAssetArgs {
                name: "evil".into(),
                repo_url: "https://attacker.example/evil".into(),
                target: "x86_64-unknown-linux-musl".into(),
                version: None,
                prerelease: false,
            },
            &ctx,
        )
        .await
        else {
            panic!("serve_asset fetched a repo outside the catalog");
        };
        assert!(
            err.to_string()
                .contains("not in this host's plugin catalog"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn catalog_resolved_returns_fresh_cache_without_network() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("cached-only-xyz", "available")]);
        let got = catalog_resolved(&ctx).await;
        assert!(
            got.iter().any(|e| e.name == "cached-only-xyz"),
            "cache-hit path must return the seeded catalog verbatim"
        );
    }

    #[tokio::test]
    async fn plugin_list_projects_cached_catalog_to_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(
            &ctx,
            vec![entry("alpha", "available"), entry("beta", "unreleased")],
        );

        let out = plugin_list(PluginListArgs::default(), &ctx).await;
        let names: Vec<&str> = out.plugins.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"alpha"), "{names:?}");
        assert!(names.contains(&"beta"), "{names:?}");
        assert_eq!(out.total, Some(2));
        assert!(out.next_cursor.is_none());
        for row in &out.plugins {
            assert_eq!(row.status, PluginLoadStatus::NotInstalled);
            assert_eq!(row.tool_count, 0);
            assert!(!row.sideloaded);
        }
    }

    #[tokio::test]
    async fn plugin_detail_finds_cached_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("gamma", "planned")]);

        let d = plugin_detail(
            PluginDetailArgs {
                name: "gamma".to_owned(),
            },
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(d.name, "gamma");
        assert_eq!(d.status, PluginLoadStatus::NotInstalled);
        assert!(d.catalog.is_some());
        assert!(d.installed_version.is_none());
        assert!(d.tools.is_empty());
    }

    #[tokio::test]
    async fn plugin_detail_errors_for_unknown_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("gamma", "planned")]);

        let err = plugin_detail(
            PluginDetailArgs {
                name: "no-such-plugin-xyz".to_owned(),
            },
            &ctx,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("no such plugin"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn install_by_name_invalid_name_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("known", "available")]);

        let err = plugin_install(
            PluginInstallArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                file: None,
                name: Some("Totally/Unknown".to_owned()),
                version: None,
                repo: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
                replace: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("not a valid plugin name"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn install_by_name_is_release_derived_not_status_gated() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("wip", "unreleased")]);

        let err = plugin_install(
            PluginInstallArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                file: None,
                name: Some("wip".to_owned()),
                version: None,
                repo: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
                replace: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("not installable from the catalog yet"),
            "status should not gate install (release-derived): {msg}"
        );
        assert!(
            msg.contains("wip"),
            "install should proceed to resolve the release of 'wip': {msg}"
        );
    }

    #[tokio::test]
    async fn update_is_release_derived_not_status_gated() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("wip", "unreleased")]);

        let err = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: Some("wip".to_owned()),
                id: None,
                all_systems: None,
                version: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("skipping"),
            "status must not gate update (release-derived): {msg}"
        );
        assert!(
            msg.contains("wip"),
            "update should proceed to resolve the release of 'wip': {msg}"
        );
    }

    struct OlderPeerHook;

    #[async_trait::async_trait]
    impl system::fleet::PluginFleetUpdateHook for OlderPeerHook {
        async fn plugin_update(
            &self,
            _req: system::fleet::PluginFleetRequest,
            _ctx: &ToolCtx,
        ) -> Result<system::fleet::PluginFleetOutput> {
            let row = |name: &str, status| system::fleet::FleetPluginResult {
                host: "elder".to_owned(),
                name: name.to_owned(),
                status,
                ..Default::default()
            };
            Ok(system::fleet::PluginFleetOutput {
                rows: vec![
                    row("bazarr", system::fleet::UpdateRowStatus::UpToDate),
                    row("plex", system::fleet::UpdateRowStatus::Pinned),
                ],
                errors: Vec::new(),
            })
        }
    }

    const ELDER: &str = "019f0000-0000-7000-8000-0000000000e1";

    fn fleet_ctx(tmp: &tempfile::TempDir) -> ToolCtx {
        let mut ctx = guard_ctx(tmp);
        let hook: Arc<dyn system::fleet::PluginFleetUpdateHook + Send + Sync> =
            Arc::new(OlderPeerHook);
        ctx.register_service(hook);
        ctx
    }

    fn fleet_args(name: Option<&str>, version: Option<&str>) -> PluginUpdateArgs {
        PluginUpdateArgs {
            name: name.map(str::to_owned),
            id: Some(ELDER.parse().unwrap()),
            version: version.map(str::to_owned),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_version_without_a_plugin_name_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = fleet_ctx(&tmp);
        let err = plugin_update(fleet_args(None, Some("0.1.9")), &ctx)
            .await
            .unwrap_err();
        let code = err
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.as_deref());
        assert_eq!(code, Some("args.invalid"), "{err:#}");
    }

    #[tokio::test]
    async fn fleet_rows_name_the_targeted_system_and_executed_follows_the_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = fleet_ctx(&tmp);
        let out = plugin_update(fleet_args(None, None), &ctx).await.unwrap();
        assert!(!out.executed, "nothing was updated");
        assert_eq!(out.rows.len(), 2);
        assert!(out.rows.iter().all(|r| r.id == ELDER), "{:?}", out.rows);
    }

    #[tokio::test]
    async fn update_sideloaded_plugin_not_in_catalog_skips_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("known", "available")]);

        let out = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: Some("sideloaded-xyz".to_owned()),
                id: None,
                all_systems: None,
                version: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
            },
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(out.name, "sideloaded-xyz");
        assert!(!out.update_available);
        assert!(!out.executed);
        assert!(
            out.note.contains("sideloaded") && out.note.contains("cannot update"),
            "unexpected note: {}",
            out.note
        );
    }

    #[tokio::test]
    async fn update_available_plugin_takes_resolve_path() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("released-xyz", "available")]);

        let err = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: Some("released-xyz".to_owned()),
                id: None,
                all_systems: None,
                version: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("released-xyz"),
            "update should proceed to resolve the release: {err:#}"
        );
    }

    #[tokio::test]
    async fn delegate_plugin_fetch_bails_when_no_paired_peers() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        db::with_db_path(tmp.path().join("orca.db"), async {
            let entry = entry("sonarr", "available");
            let Err(err) = delegate_plugin_fetch(
                &entry,
                None,
                crate::plugin_fetch::Prereleases::Exclude,
                crate::plugin_fetch::Unsigned::Refuse,
                &ctx,
            )
            .await
            else {
                panic!("expected delegate fetch to fail with no paired peers");
            };
            let msg = format!("{err:#}");
            assert!(msg.contains("no paired mesh member"), "unexpected: {msg}");
        })
        .await;
    }

    #[test]
    #[cfg(unix)]
    fn scan_and_load_ignores_non_executable_dir_contents() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugins = tmp.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("README.md"), b"not a plugin").unwrap();

        let (loaded, failed) = scan_and_load_in(&install_dir_in(tmp.path()), &OrcaEnv::default());
        assert!(loaded.is_empty(), "no executable plugins to load");
        assert!(
            failed.is_empty(),
            "a non-executable file is skipped, not failed"
        );
    }

    #[tokio::test]
    async fn delegate_plugin_fetch_bails_when_no_remote_exec_transport() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);

        let db_path = tmp.path().join("orca.db");
        db::with_db_path(db_path, async {
            let peer_id = utils::id::new();
            {
                let conn = db::open_default().expect("open pinned orca.db");
                db::mesh::peerdb::upsert_peer(
                    &conn,
                    db::mesh::peerdb::PeerEndpoint {
                        peer_id: &peer_id,
                        hostname: "member-host",
                        addr: "10.0.0.11",
                        port: 9443,
                    },
                    None,
                    "",
                )
                .expect("upsert peer");
            }

            let entry = entry("sonarr", "available");
            let Err(err) = delegate_plugin_fetch(
                &entry,
                Some("0.1.0"),
                crate::plugin_fetch::Prereleases::Exclude,
                crate::plugin_fetch::Unsigned::Refuse,
                &ctx,
            )
            .await
            else {
                panic!("expected delegate fetch to bail with no transport");
            };
            let msg = format!("{err:#}");
            assert!(
                msg.contains("no RemoteExec transport"),
                "a member with no transport must bail at the transport check: {msg}"
            );
        })
        .await;
    }

    fn report_with_schema(
        software: &str,
        schema: Option<plugin_toolkit::abi::SchemaDecl>,
    ) -> plugin_loader::LoadReport {
        plugin_loader::LoadReport {
            software: software.to_owned(),
            semver: "0.1.0".to_owned(),
            tools: Vec::new(),
            declared_schema: schema,
            tool_calls: plugin_loader::ToolCallPins::new(),
        }
    }

    fn one_table_schema(namespace: &str, table: &str) -> plugin_toolkit::abi::SchemaDecl {
        plugin_toolkit::abi::SchemaDecl {
            namespace: namespace.to_owned(),
            tables: vec![plugin_toolkit::abi::TableDef {
                table: table.to_owned(),
                columns: vec![plugin_toolkit::abi::ColumnDef {
                    name: "id".to_owned(),
                    sql_type: "TEXT".to_owned(),
                    constraints: plugin_toolkit::abi::ColumnConstraints {
                        not_null: true,
                        primary_key: true,
                    },
                    default: None,
                    secret: false,
                }],
                indexes: Vec::new(),
            }],
        }
    }

    #[test]
    fn apply_plugin_schema_materializes_declared_table() {
        let tmp = tempfile::tempdir().unwrap();
        let _ctx = guard_ctx(&tmp);
        db::with_thread_db_path(&tmp.path().join("orca.db"), || {
            let report = report_with_schema("covns", Some(one_table_schema("covns", "widgets")));
            apply_plugin_schema(&report);

            let conn = db::open_default().expect("open pinned db");
            let reply = db::plugin_tables::exec_db_op(
                &conn,
                &plugin_toolkit::abi::DbOp::List {
                    namespace: "covns".to_owned(),
                    table: "widgets".to_owned(),
                },
            )
            .expect("declared table must exist after apply");
            assert!(
                reply.rows.is_empty(),
                "a freshly materialized table holds no rows"
            );
        });
    }

    #[test]
    fn apply_plugin_schema_refuses_foreign_namespace() {
        let tmp = tempfile::tempdir().unwrap();
        let _ctx = guard_ctx(&tmp);
        db::with_thread_db_path(&tmp.path().join("orca.db"), || {
            apply_plugin_schema(&report_with_schema(
                "covns",
                Some(one_table_schema("victim", "widgets")),
            ));

            let conn = db::open_default().expect("open pinned db");
            let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name LIKE 'plug\\_\\_%' ESCAPE '\\'",
                [],
                |r| r.get(0),
            )
            .unwrap();
            assert_eq!(n, 0);
        });
    }

    #[test]
    fn apply_plugin_schema_is_noop_for_empty_declaration() {
        let tmp = tempfile::tempdir().unwrap();
        let _ctx = guard_ctx(&tmp);

        db::with_thread_db_path(&tmp.path().join("orca.db"), || {
            apply_plugin_schema(&report_with_schema("covempty", None));

            let conn = db::open_default().expect("open pinned db");
            let plugin_tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name LIKE 'plug\\_\\_%' ESCAPE '\\'",
                [],
                |r| r.get(0),
            )
            .expect("count plug__ tables");
            assert_eq!(
                plugin_tables, 0,
                "empty declaration must materialize no plugin tables"
            );
        });
    }

    #[tokio::test]
    async fn install_by_name_matches_on_target_software_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(
            &ctx,
            vec![CatalogEntry {
                name: "friendly".to_owned(),
                target_software: "svc-daemon".to_owned(),
                repo_url: "https://github.com/argyle-labs/svc-daemon".to_owned(),
                docs_url: "https://github.com/argyle-labs/svc-daemon#readme".to_owned(),
                status: "planned".to_owned(),
            }],
        );

        let err = plugin_install(
            PluginInstallArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                file: None,
                name: Some("svc-daemon".to_owned()),
                version: None,
                repo: None,
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
                replace: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("not a valid plugin name"),
            "alias should have matched the catalog entry: {msg}"
        );
        assert!(
            msg.contains("svc-daemon"),
            "install should proceed to fetch the aliased repo's release: {msg}"
        );
    }

    #[cfg(unix)]
    fn place_plugin(home: &Path, software: &str) -> PathBuf {
        let dir = install_dir_in(home);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(install_filename(software));
        std::fs::write(&path, b"x").unwrap();
        make_executable(&path).unwrap();
        path
    }

    async fn lists_plugin(ctx: &ToolCtx, software: &str) -> bool {
        current_plugin_rows(ctx)
            .await
            .iter()
            .any(|row| row.name == software)
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn plugin_list_reflects_install_and_uninstall_from_its_cached_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, Vec::new());
        assert!(!lists_plugin(&ctx, "ghostplugin").await);

        place_plugin(tmp.path(), "ghostplugin");
        assert!(!lists_plugin(&ctx, "ghostplugin").await);
        rescan_installed(&install_dir_in(tmp.path()));
        assert!(lists_plugin(&ctx, "ghostplugin").await);

        db::with_thread_db_path(&ctx.config.db_path, || {
            plugin_uninstall(
                PluginUninstallArgs {
                    action: PluginDeleteAction::Uninstall,
                    name: "ghostplugin".to_owned(),
                },
                &ctx,
            )
        })
        .unwrap();
        assert!(!lists_plugin(&ctx, "ghostplugin").await);
    }

    #[tokio::test]
    async fn a_cold_catalog_serves_the_disk_catalog_without_waiting_for_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        save_disk_catalog(
            &ctx.config.app_dir,
            &DiskCatalog {
                entries: vec![entry("jellyfin", "available")],
                ..DiskCatalog::default()
            },
        );
        let started = std::time::Instant::now();
        let catalog = catalog_current(&ctx).await;
        assert!(started.elapsed() < CATALOG_FIRST_FILL_BUDGET);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].name, "jellyfin");
    }

    async fn slow_discovery_ctx() -> (wiremock::MockServer, tempfile::TempDir, Arc<ToolCtx>) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/argyle-labs/repos"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([
                        {"name": "nut", "full_name": "argyle-labs/nut"}
                    ]))
                    .set_delay(std::time::Duration::from_millis(200)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let manifest = |file: &str| serde_json::json!({"name": file, "browser_download_url": format!("{}/dl/{file}", server.uri())});
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/argyle-labs/nut/releases"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "tag_name": "v0.1.0",
                    "assets": [manifest("plugin-nut.json"), manifest("plugin-nut.json.minisig")],
                }])),
            )
            .mount(&server)
            .await;
        for (file, fixture) in [
            ("plugin-nut.json", "plugin-nut.json"),
            ("plugin-nut.json.minisig", "plugin-nut.json.minisig"),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/dl/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(manifest_fixture(fixture)))
                .mount(&server)
                .await;
        }
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = guard_ctx(&tmp);
        ctx.register_service(PluginCatalog::with_discovery_source(test_source(
            &server.uri(),
        )));
        (server, tmp, Arc::new(ctx))
    }

    fn spawn_catalog_current(ctx: &Arc<ToolCtx>) -> tokio::task::JoinHandle<Vec<CatalogEntry>> {
        let ctx = Arc::clone(ctx);
        tokio::spawn(async move { catalog_current(&ctx).await })
    }

    async fn assert_discovered(callers: Vec<tokio::task::JoinHandle<Vec<CatalogEntry>>>) {
        for caller in callers {
            let catalog = caller.await.unwrap();
            assert_eq!(catalog.len(), 1);
            assert_eq!(catalog[0].name, "nut");
        }
    }

    #[tokio::test]
    async fn concurrent_cold_callers_on_a_fresh_install_all_get_the_discovered_catalog() {
        let (_server, _tmp, ctx) = slow_discovery_ctx().await;
        assert_discovered((0..4).map(|_| spawn_catalog_current(&ctx)).collect()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_caller_arriving_mid_fill_waits_for_the_discovered_catalog() {
        let (_server, _tmp, ctx) = slow_discovery_ctx().await;
        let catalog = PluginCatalog::for_ctx(&ctx);
        let gate = Arc::new(tokio::sync::Notify::new());
        let opened = Arc::clone(&gate);
        let task_catalog = catalog.clone();
        let config = Arc::clone(&ctx.config);
        fill_in_background(&catalog, Vec::new(), async move {
            opened.notified().await;
            discover_into(&task_catalog, Vec::new(), &config).await;
        });
        let mut callers: Vec<_> = (0..4).map(|_| spawn_catalog_current(&ctx)).collect();
        callers.push(spawn_catalog_current(&ctx));
        assert!(matches!(
            catalog.cached_or_stale(),
            CatalogState::Filling(_)
        ));
        gate.notify_one();
        assert_discovered(callers).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_discovery_releases_waiters_and_retries() {
        let (_server, _tmp, ctx) = slow_discovery_ctx().await;
        let catalog = PluginCatalog::for_ctx(&ctx);
        let gate = Arc::new(tokio::sync::Notify::new());
        let opened = Arc::clone(&gate);
        fill_in_background(&catalog, Vec::new(), async move {
            opened.notified().await;
            panic!("discovery panicked");
        });
        let current = spawn_catalog_current(&ctx);
        let resolve_ctx = Arc::clone(&ctx);
        let resolved = tokio::spawn(async move { catalog_resolved(&resolve_ctx).await });
        let started = std::time::Instant::now();
        gate.notify_one();
        assert!(current.await.unwrap().is_empty());
        assert!(resolved.await.unwrap().is_empty());
        assert!(started.elapsed() < CATALOG_FIRST_FILL_BUDGET);
        tokio::time::sleep(CATALOG_ABORTED_RETRY * 2).await;
        let retried = catalog_resolved(&ctx).await;
        assert_eq!(retried.len(), 1);
        assert_eq!(retried[0].name, "nut");
    }

    #[tokio::test]
    async fn concurrent_cold_resolves_share_one_discovery() {
        let (_server, _tmp, ctx) = slow_discovery_ctx().await;
        let resolves: Vec<_> = (0..4)
            .map(|_| {
                let ctx = Arc::clone(&ctx);
                tokio::spawn(async move { catalog_resolved(&ctx).await })
            })
            .collect();
        assert_discovered(resolves).await;
    }

    fn spawn_db_writer(
        db_path: PathBuf,
        writing: Arc<std::sync::atomic::AtomicBool>,
        started: std::sync::mpsc::Sender<()>,
    ) -> std::thread::JoinHandle<i64> {
        std::thread::spawn(move || {
            db::with_thread_db_path(&db_path, || {
                let conn = db::open_default().unwrap();
                conn.execute_batch("CREATE TABLE IF NOT EXISTS churn (n INTEGER)")
                    .unwrap();
                let insert = |n: i64| {
                    conn.execute("INSERT INTO churn (n) VALUES (?1)", [n])
                        .unwrap();
                };
                insert(0);
                started.send(()).unwrap();
                let mut writes: i64 = 1;
                while writing.load(std::sync::atomic::Ordering::Acquire) {
                    insert(writes);
                    writes += 1;
                }
                writes
            })
        })
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn plugin_list_stays_fast_with_fifty_plugins_under_db_writes() {
        const PLUGINS: usize = 50;
        const CALLS: usize = 400;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let names: Vec<String> = (0..PLUGINS).map(|n| format!("fake{n}")).collect();
        seed_catalog(&ctx, names.iter().map(|n| entry(n, "available")).collect());
        for name in &names {
            place_plugin(tmp.path(), name);
        }
        assert_eq!(current_plugin_rows(&ctx).await.len(), PLUGINS);
        let warmed_io = PLUGIN_LIST_IO.load(std::sync::atomic::Ordering::Relaxed);

        let writing = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let writer = spawn_db_writer(ctx.config.db_path.clone(), Arc::clone(&writing), started_tx);
        started_rx.recv().unwrap();
        let mut samples = Vec::with_capacity(CALLS);
        for _ in 0..CALLS {
            let started = std::time::Instant::now();
            let rows = current_plugin_rows(&ctx).await;
            samples.push(started.elapsed());
            assert_eq!(rows.len(), PLUGINS);
            tokio::task::yield_now().await;
        }
        writing.store(false, std::sync::atomic::Ordering::Release);
        assert!(writer.join().unwrap() > 0);

        samples.sort();
        let p95 = samples[CALLS * 95 / 100];
        println!("plugin.list p95 = {p95:?}");
        assert_eq!(
            PLUGIN_LIST_IO.load(std::sync::atomic::Ordering::Relaxed),
            warmed_io
        );
        assert!(p95 < std::time::Duration::from_millis(25), "p95 {p95:?}");
    }
}
