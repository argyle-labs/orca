use std::path::{Path, PathBuf};
use std::sync::Arc;
use utils::sync::LockExt;

use crate::install_guard::{self, InstallOrigin};
use contract::RemoteExec;
use contract::config::{Config, OrcaEnv};
use plugin_toolkit::prelude::{Context, Result, ToolCtx, bail};
use plugin_toolkit::serde_json;

static INSTALLED_PLUGINS_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub async fn installed_plugins_changed() {
    INSTALLED_PLUGINS_CHANGED.notified().await;
}

#[orca::object]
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
    fixed: Option<Vec<system::release_source::ReleaseSource>>,
}

impl DiscoverySource {
    fn hosts(&self) -> Vec<system::release_source::ReleaseSource> {
        self.fixed
            .clone()
            .unwrap_or_else(system::release_source::configured_or_defaults)
            .iter()
            .map(system::release_source::ReleaseSource::host)
            .collect()
    }
}

#[derive(Debug, Default)]
enum CatalogSlot {
    #[default]
    Cold,
    Filling(Vec<CatalogEntry>),
    Filled {
        expires: tokio::time::Instant,
        entries: Vec<CatalogEntry>,
    },
}

#[derive(Debug, Clone)]
pub struct PluginCatalog {
    slot: Arc<std::sync::Mutex<CatalogSlot>>,
    filled: Arc<tokio::sync::watch::Sender<()>>,
    first_fill: Arc<tokio::sync::Mutex<()>>,
    source: DiscoverySource,
    fill_budget: std::time::Duration,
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

fn is_fresh(expires: tokio::time::Instant) -> bool {
    tokio::time::Instant::now() < expires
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
            source,
            fill_budget: CATALOG_FIRST_FILL_BUDGET,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn seeded(entries: Vec<CatalogEntry>) -> Self {
        let catalog = Self::default();
        *catalog.slot() = CatalogSlot::Filled {
            expires: tokio::time::Instant::now() + CATALOG_TTL,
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

    fn slot(&self) -> std::sync::MutexGuard<'_, CatalogSlot> {
        self.slot.locked()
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

fn load_disk_catalog(app_dir: &Path) -> Vec<CatalogEntry> {
    count_plugin_list_io();
    std::fs::read(catalog_disk_path(app_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<CatalogEntry>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(disk_entry_trusted)
        .collect()
}

fn disk_entry_trusted(entry: &CatalogEntry) -> bool {
    crate::plugin_discovery::is_allowed_plugin_id(&entry.name)
        && crate::plugin_discovery::is_allowed_plugin_id(&entry.target_software)
        && entry.repo_url.starts_with(&format!(
            "https://github.com/{}/",
            crate::plugin_discovery::PLUGIN_ORG
        ))
}

fn save_disk_catalog(app_dir: &Path, entries: &[CatalogEntry]) {
    let path = catalog_disk_path(app_dir);
    let write = serde_json::to_vec(entries)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| utils::atomic::write_mode(&path, &bytes, 0o644));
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
    let hosts = catalog.source.hosts();
    let github_token = system::update::resolve_github_token(&config.env);
    let github_token = github_token.as_str();
    let previous_ref = &previous;
    let discovered = system::release_source::SourceAttempt::live(&hosts)
        .first_success(|host| async move {
            crate::plugin_discovery::discover_from(
                host.api(),
                host.token(github_token),
                system::update::build_target(),
                previous_ref,
            )
            .await
        })
        .await;
    let (resolved, ttl) = match discovered {
        Ok(d) if !d.entries.is_empty() => {
            if d.complete {
                save_disk_catalog(&config.app_dir, &d.entries);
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
        expires: tokio::time::Instant::now() + ttl,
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
            catalog.fill_budget,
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
        catalog.fill_budget,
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
                expires: tokio::time::Instant::now() + CATALOG_ABORTED_RETRY,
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

pub(crate) fn uninstall(software: &str, ctx: &ToolCtx) -> Result<()> {
    let installed = Some(install_dir_in(&ctx.config.app_dir).join(install_filename(software)))
        .filter(|path| path.is_file());
    let unloaded = plugin_loader::unload_plugin(software) > 0;
    if installed.is_none() && !unloaded {
        bail!("plugin '{software}' is not installed or loaded");
    }
    db::pool::Db::process()
        .write(|conn| purge_plugin_data(conn, software))
        .with_context(|| {
            format!("failed to purge data for plugin '{software}'; binary left in place, delete it again")
        })?;
    if let Some(path) = installed {
        std::fs::remove_file(&path).with_context(|| {
            format!(
                "purged data for plugin '{software}' but failed to remove {}; delete it again",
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
    }
    rescan_installed(&install_dir_in(&ctx.config.app_dir));
    tracing::info!(plugin = %software, unloaded, "uninstalled plugin");
    INSTALLED_PLUGINS_CHANGED.notify_one();
    Ok(())
}

fn purge_plugin_data(conn: &db::Conn, software: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if db::plugin_tables::validate_principal(software).is_ok() {
        db::plugin_tables::drop_namespace(&tx, software)?;
    }
    db::plugin_store::purge(&tx, software)?;
    secrets::revoke_holder(&tx, software)?;
    db::plugin_installs::delete(&tx, db::plugin_installs::LOCAL_SYSTEM, software)?;
    tx.commit()?;
    Ok(())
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
    let unloaded = plugin_loader::unload_plugin(software);
    tracing::debug!(
        count = unloaded,
        software,
        "unloaded plugin surfaces after a failed install"
    );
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
    if let Some(instance_config) = &schema.instance_config {
        register_instance_schema(&report.software, instance_config);
    }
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

fn register_instance_schema(plugin: &str, schema_json: &str) {
    let registered = db::pool::Db::process().write(|conn| {
        db::config_store::register_schema(
            conn,
            &crate::instances::schema_noun(plugin),
            schema_json,
            &[],
            contract::config_format::RequiredAuthority::Admin,
        )
    });
    if let Err(e) = registered {
        tracing::warn!(plugin = %plugin, error = %format!("{e:#}"),
            "could not register the plugin's instance config schema");
    }
}

#[orca::object(copy, eq, description = "Why an installed plugin did not load.")]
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

    const fn summary(self) -> &'static str {
        match self {
            Self::BackendNameRefused => "backend name not allowed",
            Self::ProtocolMismatch => "protocol mismatch",
            Self::IdMismatch => "plugin id mismatch",
            Self::SchemaInvalid => "invalid schema declaration",
            Self::CrashedOnStart => "plugin exited before completing the handshake",
            Self::SpawnFailed => "plugin could not be started",
        }
    }
}

#[orca::object(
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
        write!(f, "{}: {}", self.reason.summary(), self.message)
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
    FAILURES.locked()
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

pub(crate) const UPDATE_TOOL: &str = "plugins.updates.create";

fn load_failure_steps(software: &str) -> contract::ManualSteps {
    contract::ManualSteps::new(format!(
        "{software} is installed but this orca could not load it"
    ))
    .step(
        "Reinstall the plugin",
        format!("Fetch a release of {software} built for this orca."),
    )
    .command(format!(
        "orca plugins updates create --id <the id `orca plugins list --name {software}` shows>"
    ))
    .step(
        "Restart orca",
        "The plugin install dir is loaded when the daemon starts.",
    )
    .step(
        "Confirm it loaded",
        format!("`orca plugins list --name {software}` reports it loaded."),
    )
    .command(format!("orca plugins list --name {software}"))
    .unblocks(format!("{software}'s tools on this system"))
}

fn load_remedy(software: &str, error: Option<&PluginLoadError>) -> contract::Remedy {
    let cause = error.map_or_else(
        || "installed on disk but not loaded since orca started".to_owned(),
        |e| format!("installed, failed to load: {e}"),
    );
    let remedy = contract::Remedy::new(
        LOAD_FAILED_CODE,
        format!("{software} is installed but not loaded"),
    )
    .cause(cause);
    remedy.action(load_failure_steps(software))
}

fn note_load_failure(path: &Path, software: &str, e: &anyhow::Error) {
    let error = PluginLoadError::of(e);
    tracing::warn!(
        path = %path.display(),
        reason = error.reason.summary(),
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
                tool: UPDATE_TOOL,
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

#[orca::object(
    args,
    copy,
    eq,
    description = "Whether a plugin is installed and loaded here."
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
    #[orca(description = "Registered from an `orca-plugin.toml` manifest.")]
    Manifest,
}

#[orca::object(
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

#[orca::object(
    description = "Full per-plugin record: the plugin's full `tools` list and compat ranges. `plugins` rows are built from it."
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

pub(crate) async fn current_plugin_rows(ctx: &ToolCtx) -> Vec<PluginDetailOutput> {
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
    failures: &LoadFailures,
) -> (Option<PluginLoadError>, Option<contract::Remedy>) {
    if status != PluginLoadStatus::InstalledNotLoaded {
        return (None, None);
    }
    let error = failures.get(software).cloned();
    let remedy = load_remedy(software, error.as_ref());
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
        let (load_error, remedy) = not_loaded_detail(&entry.target_software, status, failures);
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
        let (load_error, remedy) = not_loaded_detail(&software, status, failures);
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
    INSTALLED.locked()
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

#[orca::object(no_clone)]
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

#[derive(Debug, Clone, Copy)]
pub struct CatalogInstall<'a> {
    pub name: &'a str,
    pub version: Option<&'a str>,
    pub prereleases: crate::plugin_fetch::Prereleases,
    pub unsigned: crate::plugin_fetch::Unsigned,
    pub pinned: &'a [system::update::AssetDigest],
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
        Ok(_) => {
            INSTALLED_PLUGINS_CHANGED.notify_one();
            crate::plugins::changed();
        }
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
        .with_code(contract::ErrorCode::PluginReinstallLoop)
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
    let entry = find_catalog_entry(catalog_resolved(ctx).await, name, true).with_context(|| {
        format!(
            "plugin '{name}' not found in the catalog (see `orca plugins list` for known plugins)"
        )
    })?;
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
        return Ok(unchanged);
    }
    let reservation = reserve_reinstall(&entry.target_software, &fetched.sha256, origin)?;
    let installed = swap_and_activate(&dir, &entry.target_software, &fetched, origin, ctx).await;
    if installed.is_err() {
        install_guard::reinstall_ledger().release(&reservation);
    }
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
        Err(e) if system::update::resolve_github_token(&ctx.config.env).is_empty() => {
            delegate_plugin_fetch(entry, version, prereleases, unsigned, ctx)
                .await
                .with_context(|| format!("direct plugin fetch failed ({e}); delegate"))
        }
        Err(e) => Err(e),
    }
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

#[orca::object(args)]
#[orca(default)]
pub struct PluginUpdateArgs {
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System to update the plugin on. Omit for this system.")]
    pub system: Option<system::system_id::SystemId>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Update plugins on every system; each resolves its own versions.")]
    pub all_systems: Option<bool>,
    #[arg(long)]
    #[orca(
        description = "Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as an install)."
    )]
    pub version: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    #[orca(
        description = "Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only)."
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

#[orca::object]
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
        description = "One row per (system, plugin) when `system` or `allSystems` was given."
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
    args.system
        .as_ref()
        .map(|id| system::fleet::PluginFleetScope::System(id.to_string()))
}

async fn update_many(
    name: &str,
    args: PluginUpdateArgs,
    scope: system::fleet::PluginFleetScope,
    ctx: &ToolCtx,
) -> Result<PluginUpdateOutput> {
    if args.all_systems == Some(true) && args.system.is_some() {
        return Err(
            contract::OrcaError::invalid("pass `--system` or `--all-systems`, not both")
                .with_code(contract::ErrorCode::ArgsInvalid)
                .into(),
        );
    }
    let hook = ctx
        .service::<Arc<dyn system::fleet::PluginFleetUpdateHook + Send + Sync>>()
        .map_err(|_| {
            contract::OrcaError::unavailable(
                "updating several plugins needs the daemon's mesh wiring; run it against a running orca daemon",
            )
            .with_code(contract::ErrorCode::PluginUpdateUnwired)
        })?;
    let targeted = if let system::fleet::PluginFleetScope::System(id) = &scope {
        Some(id.clone())
    } else {
        None
    };
    let request = system::fleet::PluginFleetRequest {
        name: Some(name.to_owned()),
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
        name: name.to_owned(),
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

pub(crate) async fn plugin_update(
    name: &str,
    args: PluginUpdateArgs,
    ctx: &ToolCtx,
) -> Result<PluginUpdateOutput> {
    match fleet_scope(&args) {
        None => update_one(name, args, ctx).await,
        Some(scope) => update_many(name, args, scope, ctx).await,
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
    let Some(entry) = find_catalog_entry(catalog, name, false) else {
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

#[orca::object(
    aliases = camel,
    args,
    verbatim,
    no_clone,
    description = "Which release asset of a plugin to fetch.",
)]
pub struct PluginFileRequest {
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

#[orca::object(
    aliases = camel,
    default,
    verbatim,
    no_clone,
    description = "A plugin release asset fetched by the holder. `asset_b64` is base64-STANDARD of the raw executable; callers MUST re-verify `sha256` after decode before installing.",
)]
pub struct PluginFile {
    pub asset_b64: String,
    pub size: u64,
    pub sha256: String,
    pub version: String,
    #[orca(
        optional,
        description = "The release's `<asset>.minisig`, unchecked by the holder; the caller verifies it before installing."
    )]
    pub minisig: Option<String>,
}

pub(crate) async fn plugin_file(
    name: &str,
    request: PluginFileRequest,
    ctx: &ToolCtx,
) -> Result<PluginFile> {
    let repo_url = catalog_repo_url(&catalog_resolved(ctx).await, name)?;
    let fetched = crate::plugin_fetch::fetch_for_target(
        crate::plugin_fetch::PluginSource {
            name,
            repo_url: &repo_url,
            version: request.version.as_deref(),
            prereleases: crate::plugin_fetch::Prereleases::included(request.prerelease),
            env: &ctx.config.env,
        },
        &request.target,
    )
    .await?;
    Ok(PluginFile {
        asset_b64: utils::encoding::base64_encode(&fetched.bytes),
        size: u64::try_from(fetched.bytes.len())?,
        sha256: fetched.sha256,
        version: fetched.version,
        minisig: fetched.minisig,
    })
}

async fn peer_plugin_file(
    peer: &str,
    name: &str,
    request: PluginFileRequest,
    ctx: &ToolCtx,
) -> Result<PluginFile> {
    let listed = orca::tool_registry::cli::exec_remote::<crate::plugins::PluginList>(
        peer,
        crate::plugins::every_plugin(),
        ctx,
    )
    .await?;
    let id = listed
        .items
        .into_iter()
        .find(|plugin| plugin.name == name)
        .map(|plugin| plugin.id)
        .with_context(|| format!("the peer lists no plugin named `{name}`"))?;
    let fetched = orca::tool_registry::cli::exec_remote::<crate::plugins::PluginFileFetch>(
        peer,
        orca::tool_registry::resource::PostArgs {
            key: crate::plugins::PluginKey { id },
            body: request,
        },
        ctx,
    )
    .await?;
    match fetched {
        contract::api::Mutation::Applied { value } => Ok(value),
        contract::api::Mutation::Plan { .. } | contract::api::Mutation::Unknown => {
            bail!("the peer returned no plugin file")
        }
    }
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
        let request = PluginFileRequest {
            target: target.clone(),
            version: version.map(str::to_owned),
            prerelease: prereleases == crate::plugin_fetch::Prereleases::Include,
        };
        let out = match peer_plugin_file(&peer.peer_id, &entry.target_software, request, ctx).await
        {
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
        if let Err(e) = crate::plugin_fetch::check_signature(
            &entry.target_software,
            &bytes,
            out.minisig.as_deref(),
            unsigned == crate::plugin_fetch::Unsigned::Allow,
        ) {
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
        });
    }
    bail!(
        "all {} delegate peers failed: {}",
        candidates.len(),
        errs.join("; ")
    );
}

fn asset_label(name: &str, triple: &str) -> String {
    format!("{name}-<peer-served>-{triple}")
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
        assert!(plugin_update_skip(Some("0.1.0-dev+local"), "0.1.1", false).is_some());
        assert_eq!(
            plugin_update_skip(Some("0.1.0-dev+gabc1234"), "0.1.1", true),
            None
        );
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
        old.insert("pinp.a".into(), ["workloads.list".to_owned()].into());
        plugin_loader::write_tool_call_pins(&dest, &old).unwrap();
        std::fs::create_dir(dir.path().join(signature_filename("pinp"))).unwrap();
        let mut new = old.clone();
        new.insert("pinp.b".into(), ["workloads.create".to_owned()].into());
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
        pins.insert("pinq.a".into(), ["workloads.create".to_owned()].into());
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
        old.insert("pinr.a".into(), ["workloads.list".to_owned()].into());
        plugin_loader::write_tool_call_pins(&dest, &old).unwrap();
        let mut new = old.clone();
        new.insert("pinr.b".into(), ["workloads.create".to_owned()].into());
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
        let json = serde_json::to_value(&rows[0]).unwrap();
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
        let id = utils::id::Id::mint();
        let plugin = crate::plugins::Plugin::of(&rows[0], id.clone(), true, None);
        let remedy = plugin.remedy.as_ref().expect("remedy");
        assert!(matches!(
            remedy.actions.first(),
            Some(contract::Remediation::Automatic { tool, args })
                if tool == UPDATE_TOOL && args.0["id"] == serde_json::json!(id)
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
        let row = crate::plugins::Plugin::of(&detail, utils::id::Id::mint(), true, None);
        assert_eq!(row.name, "jellyfin");
        assert_eq!(row.installed_version.as_deref(), Some("9.9.9"));
        assert_eq!(row.tool_count, 2);
        assert_eq!(row.status, PluginLoadStatus::Loaded);
        assert!(!row.sideloaded);
        assert!(row.enabled);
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

    fn test_source(base: &str) -> DiscoverySource {
        DiscoverySource {
            fixed: Some(vec![system::release_source::ReleaseSource::Gitea(
                base.to_owned(),
            )]),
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
    fn plugin_file_request_and_file_are_sent_snake_case() {
        let request = PluginFileRequest {
            target: "x86_64-unknown-linux-musl".into(),
            version: None,
            prerelease: false,
        };
        let v = serde_json::to_value(&request).unwrap();
        assert!(v.get("version").is_none(), "{v}");
        assert_eq!(v["prerelease"], false, "{v}");
        let file = PluginFile {
            asset_b64: "YWJj".into(),
            size: 3,
            sha256: "x".into(),
            version: "1".into(),
            minisig: None,
        };
        let v = serde_json::to_value(&file).unwrap();
        assert_eq!(v["asset_b64"], "YWJj", "{v}");
        assert_eq!(v["size"], 3, "{v}");
        let camel: PluginFile =
            serde_json::from_str(r#"{"assetB64":"YWJj","size":3,"sha256":"x","version":"1"}"#)
                .unwrap();
        assert_eq!(camel.asset_b64, "YWJj");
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
            expires: tokio::time::Instant::now() + CATALOG_TTL,
            entries,
        };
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

    #[test]
    fn disk_catalog_entries_must_be_valid_and_from_the_org() {
        assert!(disk_entry_trusted(&entry("nut", "available")));
        assert!(!disk_entry_trusted(&entry("ui", "available")));
        let mut foreign = entry("nut", "available");
        foreign.repo_url = "https://github.com/evil/nut".to_owned();
        assert!(!disk_entry_trusted(&foreign));
        let mut prefix = entry("nut", "available");
        prefix.repo_url = "https://github.com/argyle-labs.evil/nut".to_owned();
        assert!(!disk_entry_trusted(&prefix));
    }

    #[test]
    fn a_missing_name_synthesizes_an_org_entry_for_install() {
        let got = find_catalog_entry(vec![entry("other", "available")], "nut", true).unwrap();
        assert_eq!(got.repo_url, "https://github.com/argyle-labs/nut");
        assert!(find_catalog_entry(vec![entry("other", "available")], "nut", false).is_none());
        assert!(find_catalog_entry(Vec::new(), "nut", false).is_some());
        assert!(find_catalog_entry(Vec::new(), "../nut", true).is_none());
    }

    #[test]
    fn plugin_file_repo_comes_from_the_catalog_by_name() {
        let catalog = vec![entry("sonarr", "available")];
        assert_eq!(
            catalog_repo_url(&catalog, "sonarr").unwrap(),
            "https://github.com/argyle-labs/sonarr"
        );
        assert!(catalog_repo_url(&catalog, "evil").is_err());
    }

    #[tokio::test]
    async fn plugin_file_refuses_a_plugin_outside_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("sonarr", "available")]);
        let Err(err) = plugin_file(
            "evil",
            PluginFileRequest {
                target: "x86_64-unknown-linux-musl".into(),
                version: None,
                prerelease: false,
            },
            &ctx,
        )
        .await
        else {
            panic!("plugin_file fetched a plugin outside the catalog");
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
    async fn update_is_release_derived_not_status_gated() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("wip", "unreleased")]);

        let err = plugin_update(
            "wip",
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                system: None,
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

        fn fleet_pin(&self, _plugin: &str) -> Result<Option<String>> {
            Ok(None)
        }

        async fn set_fleet_pin(
            &self,
            _plugin: &str,
            _version: Option<&str>,
            _ctx: &ToolCtx,
        ) -> Result<()> {
            Ok(())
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

    fn fleet_args() -> PluginUpdateArgs {
        PluginUpdateArgs {
            system: Some(ELDER.parse().unwrap()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn fleet_rows_name_the_targeted_system_and_executed_follows_the_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = fleet_ctx(&tmp);
        let out = plugin_update("bazarr", fleet_args(), &ctx).await.unwrap();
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
            "sideloaded-xyz",
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                system: None,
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
            "released-xyz",
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                system: None,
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

    struct TokenHolder {
        asset: Vec<u8>,
        id: utils::id::Id,
    }

    #[async_trait::async_trait]
    impl RemoteExec for TokenHolder {
        async fn exec(
            &self,
            _peer: &str,
            tool: &str,
            args: utils::json::JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<utils::json::JsonRpcValue> {
            use contract::OrcaToolDef;
            if tool == <crate::plugins::PluginList as OrcaToolDef>::NAME {
                let plugin = crate::plugins::Plugin {
                    id: self.id.clone(),
                    name: "sonarr".into(),
                    status: PluginLoadStatus::Manifest,
                    installed_version: None,
                    tool_count: 0,
                    sideloaded: false,
                    enabled: true,
                    pin: None,
                    load_error: None,
                    remedy: None,
                    settings: None,
                };
                return Ok(serde_json::json!({ "items": [plugin] }));
            }
            assert_eq!(tool, <crate::plugins::PluginFileFetch as OrcaToolDef>::NAME);
            assert_eq!(args["key"]["id"], serde_json::json!(self.id), "{args}");
            let file = PluginFile {
                asset_b64: utils::encoding::base64_encode(&self.asset),
                size: u64::try_from(self.asset.len())?,
                sha256: utils::hash::sha256_hex(&self.asset),
                version: "0.1.0".into(),
                minisig: None,
            };
            Ok(serde_json::to_value(contract::api::Mutation::Applied {
                value: file,
            })?)
        }
    }

    #[tokio::test]
    async fn a_tokenless_member_installs_through_a_peers_plugin_file() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = guard_ctx(&tmp);
        let asset = b"plugin-bytes".to_vec();
        let holder: Arc<dyn RemoteExec> = Arc::new(TokenHolder {
            asset: asset.clone(),
            id: utils::id::Id::mint(),
        });
        ctx.register_service(holder);
        db::with_db_path(tmp.path().join("orca.db"), async {
            let peer_id = utils::id::new();
            {
                let conn = db::open_default().expect("open pinned orca.db");
                db::mesh::peerdb::upsert_peer(
                    &conn,
                    db::mesh::peerdb::PeerEndpoint {
                        peer_id: &peer_id,
                        hostname: "token-holder",
                        addr: "10.0.0.12",
                        port: 9443,
                    },
                    None,
                    "",
                )
                .expect("upsert peer");
            }
            let fetched = delegate_plugin_fetch(
                &entry("sonarr", "available"),
                None,
                crate::plugin_fetch::Prereleases::Exclude,
                crate::plugin_fetch::Unsigned::Allow,
                &ctx,
            )
            .await
            .expect("a peer holding the token serves the asset");
            assert_eq!(fetched.bytes, asset);
            assert_eq!(fetched.version, "0.1.0");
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
            instance_config: None,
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

    #[cfg(unix)]
    fn place_plugin(home: &Path, software: &str) -> PathBuf {
        let dir = install_dir_in(home);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(install_filename(software));
        std::fs::write(&path, b"x").unwrap();
        make_executable(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn a_cold_catalog_serves_the_disk_catalog_without_waiting_for_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        save_disk_catalog(&ctx.config.app_dir, &[entry("jellyfin", "available")]);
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
            .and(path(format!(
                "/orgs/{}/repos",
                crate::plugin_discovery::PLUGIN_ORG
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([
                        {"name": "nut", "full_name": "argyle-labs/nut", "topics": ["plugin"]}
                    ]))
                    .set_delay(std::time::Duration::from_millis(200)),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/argyle-labs/nut/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = guard_ctx(&tmp);
        ctx.register_service(PluginCatalog {
            fill_budget: std::time::Duration::MAX,
            ..PluginCatalog::with_discovery_source(test_source(&server.uri()))
        });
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

    #[tokio::test(start_paused = true)]
    async fn the_first_fill_budget_cuts_off_a_discovery_that_never_finishes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = guard_ctx(&tmp);
        ctx.register_service(PluginCatalog {
            fill_budget: std::time::Duration::from_millis(50),
            ..PluginCatalog::with_discovery_source(test_source("http://127.0.0.1:9"))
        });
        let catalog = PluginCatalog::for_ctx(&ctx);
        fill_in_background(&catalog, Vec::new(), std::future::pending());
        assert!(catalog_current(&ctx).await.is_empty());
        assert!(catalog_resolved(&ctx).await.is_empty());
    }

    #[tokio::test]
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
        tokio::time::pause();
        tokio::time::advance(CATALOG_ABORTED_RETRY * 2).await;
        tokio::time::resume();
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
        println!("plugins.list p95 = {p95:?}");
        assert_eq!(
            PLUGIN_LIST_IO.load(std::sync::atomic::Ordering::Relaxed),
            warmed_io
        );
        assert!(p95 < std::time::Duration::from_millis(25), "p95 {p95:?}");
    }
}
