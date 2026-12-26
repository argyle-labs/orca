//! Core plugin-management tool surface (`plugin.*`).
//!
//! The plugin *install surface* on top of the out-of-process (subprocess)
//! loader (`plugin-loader`). It gives operators three things, routed through the
//! `plugin_toolkit::prelude` gateway like any other tool:
//!
//! * `plugin.list` — the plugins discovered in the argyle-labs org joined with whatever is
//!   installed on disk and whatever is loaded live.
//! * `plugin.install` — **sideload** an executable plugin from a local file. The
//!   plugin is spawned and completes the `plugin-proto` wire handshake *before*
//!   anything is copied; only a plugin that handshakes cleanly lands in the
//!   install dir and registers live. A catalog-name install (auto-download) is
//!   also supported.
//! * `plugin.uninstall` — remove a plugin from the install dir and unregister
//!   its tools.
//!
//! ## Why this lives in `system/`
//!
//! `system` already owns the install/update tool surface. It already depends on
//! `dispatch` and the plugin crates, so adding `plugin-loader` introduces no
//! cycle (`plugin-loader` depends only on `dispatch`/`contract`/`plugin-toolkit`,
//! none of which depend on `system`). A standalone "plugin-manager" crate would
//! be a re-export hub over the loader for no gain; the tools belong next to the
//! other core lifecycle tools.
//!
//! ## Install dir
//!
//! `orca_home()/plugins/` (reusing `files::ops::orca_home` — `$ORCA_HOME` or
//! `$HOME/.orca`). Each plugin executable is stored under a deterministic name
//! derived from its `target_software` so a reinstall overwrites cleanly and the
//! startup scan can spawn every executable it finds.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use utils::json::JsonRpcValue;

use contract::RemoteExec;
use contract::config::{Config, OrcaEnv};
use plugin_toolkit::prelude::{Context, JsonSchema, Result, ToolCtx, bail, orca_tool};
use plugin_toolkit::serde_json;
use serde::{Deserialize, Serialize};

// ── Catalog ────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub name: String,
    pub target_software: String,
    pub repo_url: String,
    pub docs_url: String,
    pub status: String,
}

const CATALOG_TTL: std::time::Duration = std::time::Duration::from_mins(10);
const CATALOG_NEGATIVE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

type CatalogSlot = std::sync::Mutex<Option<(std::time::Instant, Vec<CatalogEntry>)>>;

#[derive(Debug, Clone, Default)]
pub struct PluginCatalog(Arc<CatalogSlot>);

impl PluginCatalog {
    fn process() -> Self {
        static PROCESS: std::sync::OnceLock<PluginCatalog> = std::sync::OnceLock::new();
        PROCESS.get_or_init(Self::default).clone()
    }

    #[must_use]
    pub fn for_ctx(ctx: &ToolCtx) -> Self {
        ctx.service::<Self>().unwrap_or_else(|_| Self::process())
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<(std::time::Instant, Vec<CatalogEntry>)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn catalog_disk_path(app_dir: &Path) -> PathBuf {
    app_dir.join("cache").join("plugin-catalog.json")
}

fn load_disk_catalog(app_dir: &Path) -> Vec<CatalogEntry> {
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
    let write = (|| -> Result<()> {
        if let Some(dir) = path.parent() {
            files::ops::mkdir_p(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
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
    let (resolved, ttl) = match crate::plugin_discovery::discover(&previous, &config.env).await {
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
    *catalog.slot() = Some((std::time::Instant::now() + ttl, resolved.clone()));
    resolved
}

async fn catalog_resolved(ctx: &ToolCtx) -> Vec<CatalogEntry> {
    let catalog = PluginCatalog::for_ctx(ctx);
    let stale = {
        let guard = catalog.slot();
        match guard.as_ref() {
            Some((expires, cached)) if std::time::Instant::now() < *expires => {
                return cached.clone();
            }
            Some((_, cached)) => Some(cached.clone()),
            None => None,
        }
    };
    let previous = stale.unwrap_or_else(|| load_disk_catalog(&ctx.config.app_dir));
    discover_into(&catalog, previous, &ctx.config).await
}

fn catalog_current(ctx: &ToolCtx) -> Vec<CatalogEntry> {
    let catalog = PluginCatalog::for_ctx(ctx);
    let current = {
        let mut guard = catalog.slot();
        let current = match guard.as_ref() {
            Some((expires, cached)) if std::time::Instant::now() < *expires => {
                return cached.clone();
            }
            Some((_, cached)) => cached.clone(),
            None => load_disk_catalog(&ctx.config.app_dir),
        };
        *guard = Some((
            std::time::Instant::now() + CATALOG_NEGATIVE_TTL,
            current.clone(),
        ));
        current
    };
    let config = Arc::clone(&ctx.config);
    let previous = current.clone();
    tokio::spawn(async move {
        discover_into(&catalog, previous, &config).await;
    });
    current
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

// ── Install dir ──────────────────────────────────────────────────────────────

/// Absolute path to the plugin install dir, `orca_home()/plugins/`. `None` only
/// in sealed sandboxes where neither `$ORCA_HOME` nor `$HOME` is set.
#[must_use]
pub fn install_dir_in(home: &Path) -> PathBuf {
    home.join(contract::config::APP_PLUGINS_SUBDIR)
}

/// Install-dir filename for a plugin keyed by its `target_software`: the bare
/// executable name (e.g. `jellyfin`). Deterministic so a reinstall overwrites
/// and the startup scan can spawn every executable it finds.
fn install_filename(software: &str) -> String {
    software.to_owned()
}

/// Put the preserved incumbent plugin back at `dest` after a failed upgrade, and
/// re-register it so it returns *live* rather than merely present on disk.
///
/// Returns a human phrase describing what is installed now, for the error the
/// caller surfaces: a rejected upgrade that reported only "not installed" read
/// as "nothing changed" while having actually uninstalled a working plugin.
fn restore_incumbent(backup: Option<&Path>, dest: &Path, software: &str, env: &OrcaEnv) -> String {
    let Some(backup) = backup else {
        return format!("{software} was not installed before; nothing to restore");
    };
    if let Err(e) = std::fs::rename(backup, dest) {
        // Worst case: report it loudly rather than let a silent gap look benign.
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
        // On disk but not re-registered: recoverable by a daemon restart, so say so.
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

/// Set the owner-executable bit on a freshly-written plugin file so the startup
/// scan (and `spawn_plugin`) can exec it. No-op on non-unix.
#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// Install-dir filename of a plugin's release signature.
fn signature_filename(software: &str) -> String {
    format!("{}.minisig", install_filename(software))
}

/// Atomically write `<software>.minisig` (0644) beside the installed binary,
/// or remove a stale one when the release was unsigned.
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

/// Record the just-installed `software` as trusted for `plugin-apply` through
/// `sudo -n <self> admin plugin-trust-signed`, which re-verifies the saved
/// signature as root. Installing is the trust decision, so no admin step.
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

// ── Startup scan ──────────────────────────────────────────────────────────────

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
        // On non-unix there is no subprocess loader; nothing in the dir is
        // spawnable, so the bindings below are intentionally unused there.
        #[cfg(not(unix))]
        let _ = (&path, fname);
        // Plugins are standalone executables in the install dir, spawned as
        // capability-delegated subprocesses. The subprocess path is unix-only
        // (UDS wire protocol); on other platforms these files are skipped.
        #[cfg(unix)]
        if is_executable_plugin(&path) {
            // The install-dir filename is the authoritative plugin id; validate
            // the plugin's handshake against it and use it as the principal.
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

/// A handshake error whose top-level message names its cause from the fixed
/// [`plugin_loader::HandshakeReason`] set, never the error's own text. The full chain goes to the log
/// under a correlation id. A typed auth refusal is re-raised alone, without
/// the context wrapped around it.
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
        utils::scrub::scrub_line(&format!("{stage}: plugin handshake failed: {e:#}"))
    );
    e.downcast_ref::<plugin_loader::HandshakeReason>()
        .map_or_else(
            || anyhow::anyhow!("{stage}: failed the plugin handshake: see log ref {reference}"),
            |reason| {
                anyhow::anyhow!("{stage}: failed the plugin handshake: {reason} (ref {reference})")
            },
        )
}

/// A regular, executable file in the install dir — the shape of an
/// out-of-process plugin binary. Non-executable files (READMEs, icons, stray
/// configs) and directories are ignored so the scan stays tolerant of unrelated
/// contents.
#[cfg(unix)]
fn is_executable_plugin(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

/// Apply a freshly-loaded plugin's declared SQL schemas into its isolated
/// namespace. The plugin declared the shapes; orca owns the db and performs the
/// migration. Best-effort + logged: a schema failure is surfaced loudly but does
/// not unload an already-registered plugin (its tools/backends still work; the
/// operator sees the migration error and can fix the declaration). A plugin that
/// declares nothing is a clean no-op.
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

#[derive(Copy, Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Why an installed plugin did not load.")]
pub enum PluginLoadFailure {
    #[schemars(description = "The plugin registered a backend under a name it does not own.")]
    BackendNameRefused,
    #[schemars(description = "The plugin speaks a wire protocol this orca does not.")]
    ProtocolMismatch,
    #[schemars(description = "The plugin declared an id other than its install-dir filename.")]
    IdMismatch,
    #[schemars(description = "The plugin's declared SQL schema is invalid.")]
    SchemaInvalid,
    #[schemars(description = "The plugin process exited before completing the handshake.")]
    CrashedOnStart,
    #[schemars(description = "The executable could not be spawned or its declarations read.")]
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

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "The last load failure of an installed plugin on this system.")]
pub struct PluginLoadError {
    pub reason: PluginLoadFailure,
    #[schemars(description = "The loader's error, scrubbed of secrets.")]
    pub message: String,
}

impl PluginLoadError {
    fn of(e: &anyhow::Error) -> Self {
        Self {
            reason: PluginLoadFailure::of(e),
            message: utils::scrub::scrub_line(&format!("{e:#}")).to_string(),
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
    .command(format!("orca plugin update {software} --execute"))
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
            args: contract::JsonAny(serde_json::json!({ "name": software, "execute": true })),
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
    let dedup_key = format!("{LOAD_FAILED_CODE}:{software}");
    let detail = format!("{software}: installed, failed to load: {error}");
    let steps = load_failure_steps(software);
    let raised = db::open_default().and_then(|conn| {
        db::action_items::raise(
            &conn,
            db::action_items::Raise {
                dedup_key: &dedup_key,
                tool: "plugin.update",
                code: Some(LOAD_FAILED_CODE),
                detail: &detail,
                steps: &steps,
                caller: None,
            },
        )
    });
    if let Err(e) = raised {
        tracing::warn!(plugin = software, error = %format!("{e:#}"), "could not raise plugin load action item");
    }
}

// ── plugin.list ────────────────────────────────────────────────────────────

#[derive(Copy, Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Per-plugin load status reported by `plugin.list`.")]
pub enum PluginLoadStatus {
    #[schemars(description = "Present on disk and currently loaded in-process.")]
    Loaded,
    #[schemars(description = "In the catalog but neither installed nor loaded.")]
    NotInstalled,
    #[schemars(
        description = "Installed on disk but not loaded — usually a failed compat gate, or installed after startup with no live registration yet."
    )]
    InstalledNotLoaded,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[schemars(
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

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Full per-plugin record returned by `plugin.detail` — the heavy shape, incl. the plugin's full `tools` list and compat ranges. `plugin.list` returns the thin [`PluginListRow`] instead; call `plugin.detail <name>` for this."
)]
pub struct PluginDetailOutput {
    #[schemars(description = "Plugin / target-software name.")]
    pub name: String,
    #[schemars(
        description = "Catalog metadata, when this name is a known first-party plugin. Sideloaded third-party plugins not in the catalog have `None`."
    )]
    pub catalog: Option<CatalogEntry>,
    #[schemars(description = "Loaded semver, when live in-process.")]
    pub installed_version: Option<String>,
    #[schemars(description = "Target-software compat range, when loaded.")]
    pub target_compat: Option<String>,
    #[schemars(description = "orca-version compat range the loaded plugin declared.")]
    pub orca_compat: Option<String>,
    #[schemars(description = "Tools this plugin contributes, when loaded. (Heavy — detail only.)")]
    pub tools: Vec<PluginToolRef>,
    #[schemars(
        description = "Whether the plugin is a known first-party catalog entry, sideloaded, or merely planned."
    )]
    pub status: PluginLoadStatus,
    #[schemars(
        description = "True when this plugin is not in the catalog (a sideloaded third party)."
    )]
    pub sideloaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why an installed plugin failed to load, when it was tried.")]
    pub load_error: Option<PluginLoadError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Cause and fixes for an installed plugin that is not loaded.")]
    pub remedy: Option<contract::Remedy>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One thin row in `plugin.list`: identity + status + a tool COUNT (never the full tool array — that lives on `plugin.detail`, keeping list thin + fast)."
)]
pub struct PluginListRow {
    #[schemars(description = "Plugin / target-software name.")]
    pub name: String,
    #[schemars(description = "Catalog metadata, when this name is a known first-party plugin.")]
    pub catalog: Option<CatalogEntry>,
    #[schemars(description = "Loaded semver, when live in-process.")]
    pub installed_version: Option<String>,
    #[schemars(
        description = "Number of tools this plugin contributes when loaded (0 otherwise). The tool NAMES are on `plugin.detail`."
    )]
    pub tool_count: usize,
    #[schemars(
        description = "Whether the plugin is a known first-party catalog entry, sideloaded, or merely planned."
    )]
    pub status: PluginLoadStatus,
    #[schemars(
        description = "True when this plugin is not in the catalog (a sideloaded third party)."
    )]
    pub sideloaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why an installed plugin failed to load, when it was tried.")]
    pub load_error: Option<PluginLoadError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Cause and fixes for an installed plugin that is not loaded.")]
    pub remedy: Option<contract::Remedy>,
}

impl PluginListRow {
    /// Project a heavy [`PluginDetailOutput`] down to the thin list row.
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

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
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

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginListOutput {
    #[schemars(
        description = "Thin rows for this page (catalog joined with installed + loaded state)."
    )]
    pub plugins: Vec<PluginListRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total plugins across all pages (catalog is small + fully known).")]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "8ce5360c-ab9d-7d84-9677-e472c4859035",
    domain = "plugin",
    verb = "list",
    description = "List the first-party catalog joined with installed + loaded plugins — THIN + paginated. Each row carries a `tool_count`; call `plugin.detail <name>` for a plugin's full tool list and compat ranges."
)]
fn plugin_list(args: PluginListArgs, ctx: &ToolCtx) -> PluginListOutput {
    let details = current_plugin_rows(ctx);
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
    }
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginDetailArgs {
    #[schemars(description = "Plugin / target-software name to inspect.")]
    #[arg(help = "Plugin / target-software name to inspect")]
    pub name: String,
}

#[orca_tool(
    id = "7e678b5b-76bb-70ad-af32-a8ff63e7aef8",
    domain = "plugin",
    verb = "detail",
    description = "Full detail for ONE plugin — the heavy shape (full tool list + compat ranges). The fan-out companion to the thin `plugin.list`."
)]
fn plugin_detail(args: PluginDetailArgs, ctx: &ToolCtx) -> Result<PluginDetailOutput> {
    let name = args.name;
    current_plugin_rows(ctx)
        .into_iter()
        .find(|d| d.name == name)
        .with_context(|| format!("no such plugin: {name}"))
}

fn current_plugin_rows(ctx: &ToolCtx) -> Vec<PluginDetailOutput> {
    let catalog = catalog_current(ctx);
    let loaded = plugin_loader::loaded_plugins();
    let installed_on_disk = installed_software_in(&install_dir_in(&ctx.config.app_dir));
    build_plugin_list_rows(
        &catalog,
        &loaded,
        &installed_on_disk,
        &load_failures_snapshot(),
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

/// Pure join/dedup behind `plugin.list`: catalog rows first (in catalog order,
/// joined to the live/on-disk state), then any loaded/installed plugin not in
/// the catalog as a sorted, deduped sideloaded tail. Split out from the tool
/// body so the row-building logic is testable without the live registry / disk.
fn build_plugin_list_rows(
    catalog: &[CatalogEntry],
    loaded: &[plugin_loader::LoadedPluginInfo],
    installed_on_disk: &[String],
    failures: &LoadFailures,
) -> Vec<PluginDetailOutput> {
    let mut rows: Vec<PluginDetailOutput> = Vec::new();

    // Catalog rows first, in catalog order.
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
            installed_version: live.map(|l| l.semver.clone()),
            target_compat: live.map(|l| l.target_compat.clone()),
            orca_compat: live.map(|l| l.orca_compat.clone()),
            tools: tool_refs(live),
            status,
            sideloaded: false,
            load_error,
            remedy,
        });
    }

    // Then any loaded/installed plugin NOT covered by the catalog — sideloaded
    // third parties. Dedup against catalog names already emitted.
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
            installed_version: live.map(|l| l.semver.clone()),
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

/// Software names of every executable plugin currently present in the install
/// dir (the filename is the `target_software`). Empty on non-unix, where the
/// subprocess loader is unavailable.
#[must_use]
pub fn installed_software_on_disk(app_dir: &Path) -> Vec<String> {
    installed_software_in(&install_dir_in(app_dir))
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

// ── plugin.create{action=install|invoke} ────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `plugin.create` action.")]
pub enum PluginCreateAction {
    #[orca(description = "Install a plugin (sideload `--file` or catalog `--name`).")]
    Install,
    #[orca(description = "Invoke a loaded plugin verb by name (the generic mesh seam).")]
    Invoke,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginCreateArgs {
    #[arg(long, value_enum)]
    #[schemars(description = "Which create action to run: `install` or `invoke`.")]
    #[arg(help = "Which create action to run: `install` or `invoke`")]
    pub action: PluginCreateAction,
    #[arg(long)]
    #[serde(default)]
    #[schemars(
        description = "`install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed."
    )]
    #[arg(
        help = "`install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed."
    )]
    pub file: Option<String>,
    #[arg(long)]
    #[serde(default)]
    #[schemars(
        description = "`install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake."
    )]
    #[arg(
        help = "`install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake"
    )]
    pub name: Option<String>,
    #[arg(long)]
    #[serde(default)]
    #[schemars(
        description = "`install` with `--name`: explicit plugin version/tag. Omit for newest."
    )]
    #[arg(help = "`install` with `--name`: explicit plugin version/tag. Omit for newest.")]
    pub version: Option<String>,
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    #[schemars(
        description = "`install` with `--name` and no `--version`: include pre-release tags."
    )]
    #[arg(help = "`install` with `--name` and no `--version`: include pre-release tags")]
    pub prereleases: crate::plugin_fetch::Prereleases,
    #[arg(long, default_value_t = false)]
    #[serde(default)]
    #[schemars(
        description = "`install` with `--file`: allow overwriting an already-installed plugin with the same name."
    )]
    #[arg(
        help = "`install` with `--file`: allow overwriting an already-installed plugin with the same name"
    )]
    pub replace: bool,
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    #[schemars(
        description = "`install` with `--name`: accept a release published without a `.minisig` signature. Development builds only."
    )]
    #[arg(
        help = "`install` with `--name`: accept a release published without a `.minisig` signature. Development builds only."
    )]
    pub unsigned: crate::plugin_fetch::Unsigned,
    #[arg(long)]
    #[serde(default)]
    #[schemars(
        description = "`invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    #[arg(
        help = "`invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    pub tool: Option<String>,
    #[serde(default)]
    #[arg(long, default_value = "{}", value_parser = parse_json_object)]
    #[schemars(
        description = "`invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`)."
    )]
    #[arg(
        help = "`invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`)."
    )]
    pub args: JsonRpcValue,
    #[arg(long, default_value_t = false)]
    #[serde(default)]
    #[schemars(
        description = "`install`: apply it. Omitted or false returns an ExecutionPlan and installs nothing. Ignored by `invoke`: the plugin verb gates itself, so pass its own opt-in inside `args`."
    )]
    #[arg(
        help = "`install`: apply it. Omitted or false returns an ExecutionPlan and installs nothing. Ignored by `invoke`: the plugin verb gates itself, so pass its own opt-in inside `args`."
    )]
    pub execute: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(untagged)]
#[schemars(description = "`plugin.create` payload — one variant per `action`.")]
pub enum PluginCreateOutput {
    Install(PluginInstallOutput),
    Invoke(PluginInvokeOutput),
    Plan(contract::plan::ExecutionPlan),
}

// Not intercepted by the generic gate: `invoke` reaches plugin verbs that are
// reads or gate themselves, so an outer gate would plan a `docker.list` and hide
// the plugin's own plan. Only `install` is gated, here.
#[orca_tool(
    id = "18542d87-6fff-78a8-aab9-af965a7d2699",
    domain = "plugin",
    verb = "create",
    execute_gated = false,
    description = "Create a plugin artifact. `action=install` sideloads (`--file`) or catalog-installs (`--name`) a plugin, registering its tools live. `action=invoke` runs a loaded plugin verb by name — the static `remote_ok` core seam that makes any peer's dynamically-loaded plugin verbs reachable over the mesh: call it with `peer: <host>` and the universal peer-dispatch stanza relays it to the peer, which dispatches the named verb through its own loaded-plugin registry. Discover verb names with `plugin.detail`/`plugin.list`."
)]
async fn plugin_create(args: PluginCreateArgs, ctx: &ToolCtx) -> Result<PluginCreateOutput> {
    match args.action {
        PluginCreateAction::Install if !args.execute => {
            let inputs = serde_json::to_value(&args)?;
            Ok(PluginCreateOutput::Plan(
                contract::plan::ExecutionPlan::generic("plugin.create", inputs.into()),
            ))
        }
        PluginCreateAction::Install => {
            let install = PluginInstallArgs {
                file: args.file,
                name: args.name,
                version: args.version,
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
            let invoke = PluginInvokeArgs {
                tool,
                args: args.args,
            };
            Ok(PluginCreateOutput::Invoke(
                plugin_invoke(invoke, ctx).await?,
            ))
        }
    }
}

// ── plugin.invoke ──────────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginInvokeArgs {
    #[schemars(
        description = "Fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`."
    )]
    #[arg(help = "Fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`.")]
    pub tool: String,
    #[serde(default)]
    #[arg(long, default_value = "{}", value_parser = parse_json_object)]
    #[schemars(
        description = "Argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`); defaults to `{}`."
    )]
    #[arg(
        help = "Argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{\"node\":\"node-13\"}'`); defaults to `{}`."
    )]
    pub args: JsonRpcValue,
}

/// Parse a CLI `--args` string as a JSON object. Rejects non-object JSON so a
/// plugin verb always receives a well-formed argument map.
fn parse_json_object(s: &str) -> std::result::Result<JsonRpcValue, String> {
    let v: JsonRpcValue = serde_json::from_str(s).map_err(|e| format!("invalid JSON: {e}"))?;
    if !v.is_object() {
        return Err("expected a JSON object".to_owned());
    }
    Ok(v)
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginInvokeOutput {
    #[schemars(description = "The verb that was invoked.")]
    pub tool: String,
    #[schemars(description = "The plugin verb's return value, verbatim.")]
    pub result: JsonRpcValue,
}

/// Invoke a loaded plugin verb by name — the generic seam that makes plugin
/// verbs reachable over the mesh. A client attached to one daemon cannot NAME a
/// peer's dynamically-loaded plugin verbs (they register only on that peer's
/// tool surface), but `plugin.invoke` is a static, `remote_ok` core tool present
/// on every daemon. Call it with `peer: <host>` and the universal peer-dispatch
/// stanza relays THIS tool to the peer, which runs it locally and dispatches the
/// named verb through its own loaded-plugin registry. Discover verb names with
/// `plugin.detail` / `plugin.list` (also `peer`-dispatchable).
///
/// Restricted to plugin-owned verbs: we verify a loaded plugin owns `tool`
/// before dispatching, so this cannot be used to reach static core tools and
/// bypass their own `remote_ok`/role gates.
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

// ── plugin.install ───────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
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

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallOutput {
    #[schemars(description = "The installed plugin's `target_software`.")]
    pub software: String,
    #[schemars(description = "The installed plugin's semver.")]
    pub version: String,
    #[schemars(description = "Tools registered live by the install.")]
    pub tools: Vec<String>,
    #[schemars(
        description = "Absolute path the plugin executable was copied to in the install dir."
    )]
    pub installed_path: String,
    #[schemars(description = "True — sideload registers tools immediately, no restart needed.")]
    pub loaded_live: bool,
    #[serde(default)]
    #[schemars(
        description = "Whether the installed release carried a verified signature. An unsigned one is not trusted for privileged ops."
    )]
    pub signed: bool,
}

/// Install a plugin. Two modes:
///
/// * `--file <path>` — **sideload**: spawn the executable and complete the
///   `plugin-proto` wire handshake FIRST; only on a clean handshake copy it into
///   the install dir under a deterministic name and register its tools live (no
///   restart). On a handshake failure the install is refused and nothing is
///   copied. `--name` is required and the handshake must declare it; without it
///   the file is probed (no capabilities granted) and the error carries its
///   declared name and the command to run.
/// * `--name <catalog-name>` alone — auto-download from the catalog and install.
async fn plugin_install(args: PluginInstallArgs, ctx: &ToolCtx) -> Result<PluginInstallOutput> {
    if let (None, Some(name)) = (&args.file, &args.name) {
        return install_from_catalog(
            CatalogInstall {
                name,
                version: args.version.as_deref(),
                prereleases: args.prereleases,
                unsigned: args.unsigned,
                pinned: &[],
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
                 orca plugin create --action install --file {file} --name {declared} --execute"
            );
        };
        let dir = install_dir_in(&ctx.config.app_dir);
        check_sideload_name(&dir, name, args.replace)?;

        // ── Spawn + handshake FIRST, from the source path — refuse before
        //    touching the install dir. A failed handshake (including a declared
        //    name other than `name`) returns the loader's clean error and
        //    installs nothing.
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

        tracing::info!(
            plugin = %report.software,
            version = %report.semver,
            path = %dest.display(),
            "sideloaded plugin (handshake passed, registered live)"
        );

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

/// Refuse a sideload name that is reserved for core, or that would silently
/// overwrite an installed plugin without `replace`.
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
}

pub async fn install_from_catalog(
    request: CatalogInstall<'_>,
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
        format!("plugin '{name}' not found in the catalog (see `plugin.list` for known plugins)")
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
    files::ops::mkdir_p(&dir)?;
    let (dest, incumbent) = swap_in_candidate(
        &dir,
        &entry.target_software,
        &fetched.bytes,
        &ctx.config.env,
    )?;

    #[cfg(not(unix))]
    {
        drop((dest, incumbent));
        bail!("subprocess plugins require unix");
    }

    #[cfg(unix)]
    activate_candidate(
        &dest,
        incumbent.as_deref(),
        &entry.target_software,
        &fetched,
        ctx,
    )
    .await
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
    dest: &Path,
    incumbent: Option<&Path>,
    software: &str,
    fetched: &crate::plugin_fetch::FetchedPlugin,
    ctx: &ToolCtx,
) -> Result<PluginInstallOutput> {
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
    if fetched.minisig.is_some()
        && let Err(e) = request_trust(software).await
    {
        tracing::warn!(plugin = %software, error = %e, "plugin installed but not recorded as trusted for privileged ops");
    }
    if let Some(prev) = incumbent
        && let Err(rm) = std::fs::remove_file(prev)
    {
        tracing::warn!(path = %prev.display(), error = %rm, "could not remove superseded plugin artifact");
    }
    apply_plugin_schema(&report);
    tracing::info!(
        plugin = %report.software,
        version = %report.semver,
        asset = %fetched.asset,
        path = %dest.display(),
        "installed plugin from catalog (handshake passed, registered live)"
    );
    Ok(PluginInstallOutput {
        software: report.software,
        version: report.semver,
        tools: report.tools,
        installed_path: dest.display().to_string(),
        loaded_live: true,
        signed: fetched.minisig.is_some(),
    })
}

// ── plugin.update ────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct PluginUpdateArgs {
    #[orca(description = "Catalog / target-software name of the plugin to update.")]
    pub name: String,
    #[arg(long)]
    #[orca(
        description = "Actually install the resolved target version. DRY RUN by default: a bare `orca plugin update <name>` resolves installed→newest and reports whether an update is available WITHOUT installing. Pass `--execute` to apply."
    )]
    pub execute: bool,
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

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdateOutput {
    #[schemars(description = "The plugin's `target_software`.")]
    pub name: String,
    #[schemars(
        description = "Currently-installed semver, or `None` when not installed on this host."
    )]
    pub installed_version: Option<String>,
    #[schemars(
        description = "The version an `--execute` would move to (newest, or the pinned tag). Empty when the plugin has no catalog release source."
    )]
    pub target_version: String,
    #[schemars(
        description = "True when `target_version` is strictly newer than `installed_version` (or the plugin is not yet installed). Uses the same semver comparator as the daemon self-update."
    )]
    pub update_available: bool,
    #[schemars(description = "False for a dry run; true when the install actually ran.")]
    pub executed: bool,
    #[schemars(description = "Human-readable summary of what happened / would happen.")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Set when the plugin is installed on this host but failed to load: `installedVersion` is then absent because nothing is running, not because nothing is installed."
    )]
    pub load_error: Option<PluginLoadError>,
}

/// Whether a plugin update is available: an uninstalled plugin always is (the
/// `--execute` would install it); an installed one only when `target` is
/// strictly newer under the shared semver comparator.
#[must_use]
pub fn plugin_update_available(installed: Option<&str>, target: &str) -> bool {
    installed.is_none_or(|cur| system::update_state::is_update_available(cur, target))
}

/// Why an `--execute` leaves the installed plugin alone, or `None` to install.
/// The same version is never reinstalled, and resolving "newest" never
/// downgrades a newer local install (#751); an explicit `--version` is the
/// operator choosing that tag, so a pinned downgrade still applies.
fn plugin_update_skip(installed: Option<&str>, target: &str, pinned: bool) -> Option<String> {
    let cur = installed?;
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
            format!("dry-run: update available {cur} → {target} (pass --execute to apply)")
        }
        (Some(cur), None) => {
            format!("dry-run: would install pinned {target} over {cur} (pass --execute to apply)")
        }
        (None, None) => load_error.map_or_else(
            || format!("dry-run: not installed; would install {target} (pass --execute to apply)"),
            |e| {
                format!(
                    "dry-run: installed, failed to load: {e}; would reinstall {target} (pass --execute to apply)"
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

fn sideloaded_update_output(
    name: &str,
    loaded: &[plugin_loader::LoadedPluginInfo],
) -> PluginUpdateOutput {
    PluginUpdateOutput {
        name: name.to_owned(),
        target_version: String::new(),
        note: format!("sideloaded plugin '{name}' has no catalog release source; cannot update"),
        installed_version: loaded
            .iter()
            .find(|l| l.software == name)
            .map(|l| l.semver.clone()),
        update_available: false,
        executed: false,
        load_error: None,
    }
}

/// A dry run forwarded to a peer that ignores `dryRun` still only probes.
const fn neutralize_plugin_update(args: &mut PluginUpdateArgs) {
    args.execute = false;
}

// Not intercepted by the GENERIC gate: this verb already implements dry-run by
// default and its plan is richer than `ExecutionPlan::generic` could be — the
// generic one carries `detailed: false` and no changes, so gating here would
// REPLACE a real plan with an empty one. It still spells the opt-in `execute`,
// which is the single fleet-wide name (#636). Migrating it to return a typed
// `ExecutionPlan` is the follow-up; that needs the body to run in plan mode,
// which the intercept-before-body gate cannot express. `dry_run_aware` routes
// `dryRun: true` to its own plan path.
#[orca_tool(
    id = "70cc8d12-ff1c-7b7d-b877-6ed9ab64c208",
    domain = "plugin",
    verb = "update",
    execute_gated = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_plugin_update,
    description = "Update ONE installed plugin to the newest release (or a pinned `--version`). DRY RUN by default — resolves installed→target and reports whether an update is available without touching disk; pass `--execute` to install. Peer-dispatchable: call with `peer: <host>` to update the plugin on that host. The install path is the same catalog-fetch `plugin.install` uses.",
)]
async fn plugin_update(args: PluginUpdateArgs, ctx: &ToolCtx) -> Result<PluginUpdateOutput> {
    let entry = find_catalog_entry(catalog_resolved(ctx).await, &args.name, false);

    // Installed version from the live/on-disk registry join (same source as
    // `plugin.list`). `None` when the plugin isn't installed on this host.
    let loaded = plugin_loader::loaded_plugins();

    // Sideloaded plugin: present on disk but not in the catalog, so there is no
    // release source to resolve. Skip cleanly rather than 404 on a phantom repo.
    let Some(entry) = entry else {
        return Ok(sideloaded_update_output(&args.name, &loaded));
    };

    let installed_version = loaded
        .iter()
        .find(|l| l.software == entry.target_software)
        .map(|l| l.semver.clone());
    let load_error = load_error_here(ctx, &entry.target_software, installed_version.is_some());

    // Deliberately NOT gated on the catalog `status` hint. That field is
    // derived from a bounded window of recent releases, so it can miss an older
    // matching release. Let release resolution below decide; it already fails
    // honestly when no asset exists.

    // Resolve-only: pick the target version WITHOUT downloading the asset.
    let target_version = crate::plugin_fetch::resolve_version(crate::plugin_fetch::PluginSource {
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
    .await?;

    // An uninstalled plugin, or a strictly-newer target, is an available update.
    let update_available = plugin_update_available(installed_version.as_deref(), &target_version);

    let skip = plugin_update_skip(
        installed_version.as_deref(),
        &target_version,
        args.version.is_some(),
    );

    let execute = args.execute && !ctx.dry_run();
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
        });
    }

    // Execute: run the same catalog install path `plugin.install` uses. A version
    // omitted installs newest; a pinned `--version` installs that tag.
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
    })
}

// ── plugin.serve_asset — delegate-on-miss holder side ────────────────────────
//
// Peer-dispatchable. A host whose `github_token` secret is empty calls this on
// a paired member that DOES hold a token; the holder fetches the plugin
// release asset from GitHub **for the caller's target triple**, verifies the
// sha256, and returns the bytes base64-encoded for the JSON-only wire
// transport. The token never leaves the holder. Mirrors
// `system.serve_release` for the orca binary. See
// [[github-token-proxy-delegate-on-miss]].

// Wire stays snake_case for one release: delegated fetch crosses versions in
// both directions, and a previous-release peer drops camelCase keys
// (`repoUrl`, `assetB64`). camelCase is accepted.
#[derive::camel_aliases]
#[derive::orca_struct(args)]
#[orca(description = "Args for [`plugin_serve_asset`].")]
#[derive(Debug)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    #[orca(
        description = "Explicit version/tag (leading `v` optional). Omit for the newest release."
    )]
    pub version: Option<String>,
    #[serde(default)]
    #[arg(long)]
    #[orca(description = "Include prerelease (`-rc`) tags when resolving the newest release.")]
    pub prerelease: bool,
}

// Same one-release snake_case wire as `PluginServeAssetArgs`.
#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[schemars(
    description = "Result of [`plugin_serve_asset`]. `asset_b64` is base64-STANDARD of the raw plugin executable; `sha256` is the hex digest the holder verified (callers MUST re-verify after decode before installing)."
)]
#[derive(Debug)]
pub struct PluginServeAssetOutput {
    pub asset_b64: String,
    pub sha256: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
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

/// Delegate-on-miss (caller side): when this host has no `github_token`, ask a
/// paired member that holds one to fetch the plugin asset for OUR triple.
/// Returns the verified [`crate::plugin_fetch::FetchedPlugin`] as if fetched
/// locally, or an error aggregating every candidate peer's failure.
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

    // Surface a clear error if no transport is registered, rather than letting
    // the macro-emitted peer_dispatch fail per-peer.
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
        // Setting ctx.peer triggers the macro-emitted peer_dispatch stanza in
        // `plugin_serve_asset`, routing the call through RemoteExec to the peer.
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

/// A human-facing asset label for logging when the real filename came from a
/// peer (we know the name+triple but not the exact resolved version string yet).
fn asset_label(name: &str, triple: &str) -> String {
    format!("{name}-<peer-served>-{triple}")
}

// ── plugin.delete{action=uninstall} ──────────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `plugin.delete` action.")]
pub enum PluginDeleteAction {
    #[default]
    #[orca(description = "Remove a plugin: delete its executable and unregister its tools.")]
    Uninstall,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct PluginUninstallArgs {
    #[arg(long, value_enum, default_value = "uninstall")]
    #[serde(default)]
    #[orca(description = "Which delete action to run. Defaults to `uninstall`.")]
    pub action: PluginDeleteAction,
    #[arg(long)]
    #[orca(description = "`target_software` name of the plugin to remove, e.g. `\"jellyfin\"`.")]
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginUninstallOutput {
    #[schemars(description = "The plugin removed.")]
    pub software: String,
    #[schemars(description = "True if a file was deleted from the install dir.")]
    pub removed_from_disk: bool,
    #[schemars(description = "True if the plugin was unregistered from the live tool registry.")]
    pub unloaded: bool,
    #[serde(default)]
    #[schemars(description = "Secret grants held by the plugin, now revoked.")]
    pub revoked_grants: Vec<String>,
    #[serde(default)]
    #[schemars(description = "The plugin's own `plug__<id>__*` tables, now dropped.")]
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

    tracing::info!(plugin = %software, removed_from_disk, unloaded, ?revoked_grants, ?dropped_tables, "uninstalled plugin");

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
    tx.commit()?;
    Ok((revoked, dropped))
}

// ── plugin.file_fetch ─────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct PluginFileFetchArgs {
    #[arg(long)]
    #[orca(
        description = "Plugin name, resolved via the catalog (same lookup as every other `plugin.*` tool)."
    )]
    pub name: String,
    #[arg(long, default_value = "compose.yml")]
    #[orca(description = "File path within the repo root.")]
    pub path: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    #[arg(long = "ref")]
    #[orca(description = "Explicit git ref/tag/branch. Omit for the repo's default branch.")]
    pub ref_: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PluginFileFetchOutput {
    #[schemars(description = "The file's content, decoded to UTF-8.")]
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The ref that was requested; absent when the repo's default branch was used."
    )]
    pub ref_requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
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
        // Not installed → always an available update (execute installs it).
        assert!(plugin_update_available(None, "0.1.0"));
        // Strictly newer target → available.
        assert!(plugin_update_available(Some("0.1.0"), "0.1.1"));
        // Same version → no update.
        assert!(!plugin_update_available(Some("0.1.1"), "0.1.1"));
        // Older target → no update (never a downgrade).
        assert!(!plugin_update_available(Some("0.2.0"), "0.1.9"));
    }

    #[test]
    fn plugin_update_skip_never_reinstalls_or_downgrades() {
        // Not installed: install.
        assert_eq!(plugin_update_skip(None, "0.1.0", false), None);
        // Strictly newer target: install.
        assert_eq!(plugin_update_skip(Some("0.1.0"), "0.1.1", false), None);
        // Same version, pinned or not: nothing to do.
        assert!(plugin_update_skip(Some("0.1.1"), "0.1.1", false).is_some());
        assert!(plugin_update_skip(Some("0.1.1"), "v0.1.1", true).is_some());
        // Catalog older than a local install (#751): never downgrade on "newest".
        let why = plugin_update_skip(Some("0.1.0"), "0.0.2-rc.3", false).expect("skipped");
        assert!(why.contains("newer than catalog"), "{why}");
        // An explicit older `--version` is the operator's choice.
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

    // ── rejected-upgrade restore ──────────────────────────────────────────────
    //
    // Regression: `plugin.update` renamed the candidate over the installed
    // binary, THEN handshook it, and on failure deleted the destination — so a
    // tools this way to an artifact the handshake correctly refused.

    #[test]
    fn a_rejected_upgrade_puts_the_incumbent_back() {
        let dir = std::env::temp_dir().join(format!("orca-restore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("unraid");
        let backup = dir.join(".unraid.previous");

        // State at the moment of a failed handshake: candidate already removed
        // from `dest`, incumbent held aside.
        std::fs::write(&backup, b"incumbent-rc8").unwrap();

        let note = restore_incumbent(Some(backup.as_path()), &dest, "unraid", &OrcaEnv::default());

        assert!(dest.exists(), "incumbent must be back at the install path");
        assert_eq!(std::fs::read(&dest).unwrap(), b"incumbent-rc8");
        assert!(!backup.exists(), "backup is consumed by the restore");
        // It cannot re-register here (not a real plugin binary), and the phrase
        // must say so rather than imply the plugin is live.
        assert!(
            note.contains("restart the daemon"),
            "note must state it is on disk but not re-registered, got: {note}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_rejected_fresh_install_has_nothing_to_restore() {
        // No incumbent: removing the rejected artifact is correct and complete.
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
        // Peer-served fetches know name + triple but not the exact resolved
        // version string, so the log label marks the provenance explicitly.
        assert_eq!(
            asset_label("sonarr", "x86_64-unknown-linux-musl"),
            "sonarr-<peer-served>-x86_64-unknown-linux-musl"
        );
    }

    // ── install_filename ──────────────────────────────────────────────────────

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

    // ── PluginLoadStatus serde ────────────────────────────────────────────────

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

    // ── build_plugin_list_rows ────────────────────────────────────────────────

    #[test]
    fn rows_preserve_catalog_order_and_status() {
        let catalog = vec![entry("jellyfin", "available"), entry("plex", "available")];
        let loaded_live = vec![loaded("jellyfin")];
        let on_disk = vec!["plex".to_owned()];

        let rows =
            build_plugin_list_rows(&catalog, &loaded_live, &on_disk, &LoadFailures::default());
        assert_eq!(rows.len(), 2);

        // jellyfin: loaded live.
        assert_eq!(rows[0].name, "jellyfin");
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
        assert_eq!(rows[0].tools.len(), 2);
        assert!(!rows[0].sideloaded);
        assert!(rows[0].catalog.is_some());

        // plex: on disk but not loaded.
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
        // The generic mesh seam (action=invoke) folds into `plugin.create`, which
        // must be present, peer-dispatchable, and gated to admin (verb "create"
        // is not read-shaped, so it default-denies).
        assert!(
            dispatch::remote_ok_names().contains(&"plugin.create"),
            "plugin.create must be in the remote_ok allowlist for mesh/exec"
        );
        assert_eq!(dispatch::required_role("plugin.create"), Some("admin"));
    }

    #[test]
    fn rows_report_not_installed_for_bare_catalog() {
        let catalog = vec![entry("proxmox", "available")];
        let rows = build_plugin_list_rows(&catalog, &[], &[], &LoadFailures::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, PluginLoadStatus::NotInstalled);
        assert!(!rows[0].sideloaded);
    }

    #[test]
    fn sideloaded_plugins_appended_sorted_and_deduped() {
        let catalog = vec![entry("jellyfin", "available")];
        // "zzz" loaded live and on disk (dup); "aaa" only on disk.
        let loaded_live = vec![loaded("zzz")];
        let on_disk = vec!["zzz".to_owned(), "aaa".to_owned()];

        let rows =
            build_plugin_list_rows(&catalog, &loaded_live, &on_disk, &LoadFailures::default());
        // jellyfin + aaa + zzz (deduped), sideloaded tail sorted.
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
        // A catalog plugin present both in catalog and on disk must not also
        // appear in the sideloaded tail.
        let catalog = vec![entry("docker", "available")];
        let on_disk = vec!["docker".to_owned()];
        let rows = build_plugin_list_rows(&catalog, &[], &on_disk, &LoadFailures::default());
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].sideloaded);
    }

    // ── install_dir / installed_software_on_disk (tempdir) ────────────────────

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
        // Executable plugin files are found by their bare name; a non-executable
        // file (README) in the same dir is ignored.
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
        // plugins/ never created.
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
        let rows = build_plugin_list_rows(&[], &[], &[software.to_owned()], &failures);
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

        assert!(!is_executable_plugin(tmp.path())); // a directory
    }

    // ── CatalogEntry serde (camelCase) ────────────────────────────────────────

    #[test]
    fn catalog_entry_serializes_camel_case_keys() {
        let e = entry("jellyfin", "available");
        let json = serde_json::to_string(&e).unwrap();
        // camelCase rename must be applied to the multi-word fields.
        assert!(json.contains("\"targetSoftware\":\"jellyfin\""), "{json}");
        assert!(
            json.contains("\"repoUrl\":\"https://github.com/argyle-labs/jellyfin\""),
            "{json}"
        );
        assert!(json.contains("\"docsUrl\":"), "{json}");
        assert!(json.contains("\"status\":\"available\""), "{json}");
        // snake_case aliases must NOT leak into the wire form.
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

    // ── PluginLoadStatus deserialize (camelCase) ──────────────────────────────

    #[test]
    fn load_status_deserializes_camel_case() {
        let loaded: PluginLoadStatus = serde_json::from_str("\"loaded\"").unwrap();
        assert_eq!(loaded, PluginLoadStatus::Loaded);
        let not: PluginLoadStatus = serde_json::from_str("\"notInstalled\"").unwrap();
        assert_eq!(not, PluginLoadStatus::NotInstalled);
        let inl: PluginLoadStatus = serde_json::from_str("\"installedNotLoaded\"").unwrap();
        assert_eq!(inl, PluginLoadStatus::InstalledNotLoaded);
    }

    // ── PluginCreateAction / PluginDeleteAction serde ─────────────────────────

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

    // ── PluginListRow::from_detail projection ─────────────────────────────────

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
        // The heavy tools array collapses to a count on the thin row.
        assert_eq!(row.tool_count, 2);
        assert_eq!(row.status, PluginLoadStatus::Loaded);
        assert!(!row.sideloaded);
        assert!(row.catalog.is_some());
    }

    // ── PluginListOutput skip_serializing_if on paging fields ─────────────────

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

    // ── build_plugin_list_rows: extra edge cases ──────────────────────────────

    #[test]
    fn rows_empty_catalog_and_no_plugins_is_empty() {
        assert!(build_plugin_list_rows(&[], &[], &[], &LoadFailures::default()).is_empty());
    }

    #[test]
    fn rows_sideloaded_loaded_only_not_on_disk() {
        // A plugin loaded live but absent from disk still surfaces as a
        // sideloaded row, carrying its live version + tools.
        let loaded_live = vec![loaded("thirdparty")];
        let rows = build_plugin_list_rows(&[], &loaded_live, &[], &LoadFailures::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "thirdparty");
        assert!(rows[0].sideloaded);
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
        assert!(rows[0].catalog.is_none());
    }

    // ── async guard branches (no side effects reached) ────────────────────────

    fn guard_ctx(tmp: &tempfile::TempDir) -> ToolCtx {
        let mut ctx = ToolCtx::new(Arc::new(
            Config::under(tmp.path()).with_db_path(tmp.path().join("orca.db")),
        ));
        ctx.register_service(PluginCatalog::default());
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
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
            execute: false,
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
        // No loaded plugin owns this verb, so dispatch is refused before any
        // plugin subprocess is touched.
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
        // Fresh temp ORCA_HOME: nothing on disk, nothing loaded, so an unknown
        // name is neither removed nor unloaded and the tool reports as much.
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

    // ── uninstall removes an on-disk artifact (removed_from_disk branch) ───────

    #[tokio::test]
    #[cfg(unix)]
    async fn uninstall_removes_on_disk_artifact() {
        // A plugin file present in the install dir (but never loaded live) is
        // removed from disk and the tool reports removed_from_disk=true /
        // unloaded=false. No subprocess is spawned — pure filesystem side effect.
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
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn uninstall_trims_name_before_lookup() {
        // The name is trimmed: a padded, on-disk plugin name still resolves and
        // is removed (guards the `.trim()` + install_filename join path).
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

    // ── plugin_create install dispatch guards (pre-side-effect bails) ──────────

    #[tokio::test]
    async fn create_install_file_and_name_takes_the_sideload_path() {
        // action=install forwards to plugin_install; --file plus --name is a
        // sideload, so a missing file bails before any fetch or subprocess.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: Some(tmp.path().join("missing").display().to_string()),
            name: Some("jellyfin".to_owned()),
            version: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
            execute: true,
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_install_requires_file_or_name() {
        // action=install with neither --file nor --name bails before touching
        // the install dir or the network.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: None,
            name: None,
            version: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
            execute: true,
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("provide --file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_install_rejects_missing_file() {
        // action=install --file <missing> bails at the is_file() guard, before
        // any spawn/handshake.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let missing = tmp.path().join("nope-binary");
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Install,
            file: Some(missing.display().to_string()),
            name: None,
            version: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: None,
            args: serde_json::json!({}),
            execute: true,
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no such file"),
            "unexpected: {err:#}"
        );
    }

    #[tokio::test]
    async fn create_invoke_unknown_verb_is_refused() {
        // action=invoke with a tool no loaded plugin owns is refused before any
        // dispatch to a plugin subprocess.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        let args = PluginCreateArgs {
            unsigned: crate::plugin_fetch::Unsigned::Refuse,
            action: PluginCreateAction::Invoke,
            file: None,
            name: None,
            version: None,
            prereleases: crate::plugin_fetch::Prereleases::Exclude,
            replace: false,
            tool: Some("nope-plugin.nope".to_owned()),
            args: serde_json::json!({}),
            execute: false,
        };
        let err = plugin_create(args, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no loaded plugin owns verb"),
            "unexpected: {err:#}"
        );
    }

    // ── loaded catalog rows carry live compat ranges ──────────────────────────

    #[test]
    fn loaded_catalog_row_carries_compat_ranges() {
        // A catalog entry that is loaded live must project the loader's compat
        // ranges onto the row (target_compat / orca_compat), not just the version.
        let catalog = vec![entry("jellyfin", "available")];
        let live = vec![loaded("jellyfin")];
        let rows = build_plugin_list_rows(&catalog, &live, &[], &LoadFailures::default());
        assert_eq!(rows[0].target_compat.as_deref(), Some(">=1.0.0"));
        assert_eq!(rows[0].orca_compat.as_deref(), Some(">=0.1.0"));
    }

    #[test]
    fn not_loaded_catalog_row_has_no_compat_ranges() {
        // A catalog entry with no live info leaves the compat ranges absent.
        let catalog = vec![entry("plex", "available")];
        let rows = build_plugin_list_rows(&catalog, &[], &[], &LoadFailures::default());
        assert!(rows[0].target_compat.is_none());
        assert!(rows[0].orca_compat.is_none());
        assert!(rows[0].tools.is_empty());
    }

    // ── PluginListArgs / PluginInstallArgs defaults ───────────────────────────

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

    // ── output-struct serde (camelCase wire shapes) ───────────────────────────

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
        }
        let (revoked, dropped) = purge_plugin_data(&conn, "foo").unwrap();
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
        // The untagged enum serializes as the inner payload with no variant tag.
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
        // The thin row must never carry the heavy tools array.
        assert!(!json.contains("\"tools\""), "{json}");
    }

    // ── serve-asset arg/output serde ──────────────────────────────────────────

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
        // Delegated plugin fetch crosses versions in both directions; a peer
        // on the previous release reads only snake_case.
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

    // ── plugin.delete registration + role gate ────────────────────────────────

    #[test]
    fn plugin_delete_is_registered_and_admin() {
        // Uninstall is a destructive verb: it must default-deny to admin.
        assert_eq!(dispatch::required_role("plugin.delete"), Some("admin"));
    }

    // ── parse_json_object: non-object scalars are rejected ─────────────────────

    #[test]
    fn parse_json_object_rejects_scalar_json() {
        // Only a JSON object is a legal args payload; every scalar and null is
        // refused so a caller can't smuggle a bare value where a map is required.
        for bad in ["1", "1.5", "true", "false", "null"] {
            assert!(
                parse_json_object(bad).is_err(),
                "scalar {bad} must be rejected"
            );
        }
    }

    #[test]
    fn parse_json_object_accepts_nested_object() {
        // A nested object parses; the value round-trips through serialization.
        let parsed = parse_json_object(r#"{"a":{"b":[1,2]}}"#).expect("nested object parses");
        assert_eq!(
            serde_json::to_string(&parsed).unwrap(),
            r#"{"a":{"b":[1,2]}}"#
        );
    }

    // ── asset_label: provenance framing ────────────────────────────────────────

    #[test]
    fn asset_label_frames_name_and_triple_with_peer_marker() {
        // Empty components still produce the stable `<name>-<peer-served>-<triple>`
        // shape — the label is a pure format, never a validation gate.
        assert_eq!(asset_label("", ""), "-<peer-served>-");
        assert_eq!(
            asset_label("jellyfin", "aarch64-apple-darwin"),
            "jellyfin-<peer-served>-aarch64-apple-darwin"
        );
    }

    // ── build_plugin_list_rows: a catalog plugin loaded live but absent on disk ─

    #[test]
    fn catalog_row_loaded_live_without_on_disk_is_loaded_not_sideloaded() {
        // A catalog entry loaded live (but not scanned from disk) is still a
        // first-class catalog row — Loaded, carrying its live version, never
        // relegated to the sideloaded tail.
        let catalog = vec![entry("jellyfin", "available")];
        let live = vec![loaded("jellyfin")];
        let rows = build_plugin_list_rows(&catalog, &live, &[], &LoadFailures::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "jellyfin");
        assert_eq!(rows[0].status, PluginLoadStatus::Loaded);
        assert!(!rows[0].sideloaded);
        assert_eq!(rows[0].installed_version.as_deref(), Some("1.2.3"));
    }

    // ── catalog cache + async tool bodies (network-free via seeded cache) ──────
    //

    fn seed_catalog(ctx: &ToolCtx, entries: Vec<CatalogEntry>) {
        *PluginCatalog::for_ctx(ctx).slot() =
            Some((std::time::Instant::now() + CATALOG_TTL, entries));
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

        let out = plugin_list(PluginListArgs::default(), &ctx);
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

    #[test]
    fn plugin_detail_finds_cached_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("gamma", "planned")]);

        let d = plugin_detail(
            PluginDetailArgs {
                name: "gamma".to_owned(),
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(d.name, "gamma");
        assert_eq!(d.status, PluginLoadStatus::NotInstalled);
        assert!(d.catalog.is_some());
        assert!(d.installed_version.is_none());
        assert!(d.tools.is_empty());
    }

    #[test]
    fn plugin_detail_errors_for_unknown_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("gamma", "planned")]);

        let err = plugin_detail(
            PluginDetailArgs {
                name: "no-such-plugin-xyz".to_owned(),
            },
            &ctx,
        )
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
        // Installability is release-derived: the catalog `status` (here
        // "unreleased") is NOT consulted. Install proceeds to resolve the repo's
        // actual release and fails only because "wip" publishes none — proven by
        // the error naming the fetch of that repo, not a curated status gate.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("wip", "unreleased")]);

        let err = plugin_install(
            PluginInstallArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                file: None,
                name: Some("wip".to_owned()),
                version: None,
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
        // Mirrors `install_by_name_is_release_derived_not_status_gated`: update must
        // not consult the catalog `status` hint either.
        //
        // Regression: update short-circuited on `status != "available"` with the note
        // "is unreleased (no releases published); skipping". That note can be flatly
        // false — syncthing had five published releases and was still refused on
        // every host. Update now
        // resolves the real release and fails only because "wip" publishes none.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("wip", "unreleased")]);

        let err = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: "wip".to_owned(),
                execute: false,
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

    #[tokio::test]
    async fn update_sideloaded_plugin_not_in_catalog_skips_cleanly() {
        // A plugin absent from the catalog is sideloaded: no release source to
        // resolve. `plugin.update` must skip cleanly rather than 404 or error out.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("known", "available")]);

        let out = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: "sideloaded-xyz".to_owned(),
                execute: false,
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
        // An `available` entry is NOT short-circuited: it proceeds to resolve the
        // repo's release and fails only because the fake repo publishes none —
        // proven by the error naming the resolve of that repo, not a skip note.
        let tmp = tempfile::tempdir().unwrap();
        let ctx = guard_ctx(&tmp);
        seed_catalog(&ctx, vec![entry("released-xyz", "available")]);

        let err = plugin_update(
            PluginUpdateArgs {
                unsigned: crate::plugin_fetch::Unsigned::Refuse,
                expected_digests: Vec::new(),
                name: "released-xyz".to_owned(),
                execute: false,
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
        // With a fresh temp ORCA_HOME the peer db is empty, so delegate-on-miss
        // has no member to relay the fetch to and must fail with actionable
        // guidance rather than attempting any RemoteExec dispatch.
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
        // The install dir exists but holds only a non-executable file (a stray
        // README). `scan_and_load` must read the dir, skip the non-plugin file,
        // and return empty lists without ever attempting a spawn.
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
        // A paired member exists, so delegate-on-miss gets past the no-member
        // guard.
        // The guard_ctx has no RemoteExec service registered, so the function must
        // bail at the transport check — before any per-peer wire dispatch — rather
        // than letting the macro-emitted peer_dispatch fail opaquely per peer.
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

    // ── apply_plugin_schema: real db materialization + no-op branch ────────────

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
        // A plugin that declares a table has it materialized as a real SQL table
        // in its namespace (`plug__<ns>__<table>`), reachable via the typed db-op
        // surface — a List on the fresh table returns cleanly with no rows.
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
        // A plugin that declares no tables is a clean no-op: apply touches the db
        // for nothing, so no `plug__%` table is ever created.
        let tmp = tempfile::tempdir().unwrap();
        let _ctx = guard_ctx(&tmp);

        db::with_thread_db_path(&tmp.path().join("orca.db"), || {
            // Default SchemaDecl has an empty tables vec → early return before any db.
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
                prereleases: crate::plugin_fetch::Prereleases::Exclude,
                replace: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
        // The alias resolved to the catalog entry and install proceeded to the
        // release fetch (release-derived), targeting the aliased repo — proven by
        // the error naming that repo rather than a catalog-miss or status gate.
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
}
