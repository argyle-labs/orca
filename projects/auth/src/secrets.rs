//! Secrets domain — named secrets with pluggable backends.
//!
//! Surface: `secrets.list`, `secrets.detail`, `secrets.upsert`,
//! `secrets.delete`, all admin-only. `upsert` is the idempotent
//! create-or-replace (HTTP PUT semantics) used for rotation and automation.
//! The only backend in v1 is `inline` (value stored in the
//! SQLCipher-encrypted orca.db). v2 plan adds 1Password / Bitwarden / OS
//! keychain backends as separate integration crates.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use anyhow::{anyhow, bail};
use derive_tool::orca_tool;

// ── Shared types ────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SecretEntry {
    pub name: String,
    #[schemars(
        description = "Backend kind. `\"inline\"` stores the value in the encrypted DB; any other kind (e.g. `\"onepassword\"`, `\"bitwarden\"`, `\"vault\"`) is resolved at read time by the matching registered `secrets_backend` plugin."
    )]
    pub backend: String,
    #[schemars(
        description = "Backend-specific reference (e.g. `op://Personal/orca-gh/token`). Empty for inline."
    )]
    pub ref_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub updated_at: String,
}

// ── secret.list ─────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct SecretListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SecretListReport {
    pub secrets: Vec<SecretEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

// ── secret.get ──────────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretGetArgs {
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SecretGetReport {
    pub name: String,
    pub backend: String,
    #[schemars(extend("x-orca-secret" = true))]
    pub value: String,
}

impl std::fmt::Debug for SecretGetReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretGetReport")
            .field("name", &self.name)
            .field("backend", &self.backend)
            .field("value", &"<redacted>")
            .finish()
    }
}

// ── secret write args (shared by create / update / upsert) ─────────────────────

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretWriteArgs {
    pub name: String,
    #[serde(default = "default_inline")]
    #[arg(long, default_value = "inline")]
    #[schemars(description = "Backend kind. Defaults to \"inline\".")]
    #[arg(help = "Backend kind. Defaults to \"inline\".")]
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    #[schemars(
        description = "Required for `inline`. Ignored for external backends (which use `ref_path`)."
    )]
    #[arg(help = "Required for `inline`. Ignored for external backends (which use `ref_path`).")]
    #[schemars(extend("x-orca-secret" = true))]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    #[schemars(
        description = "CLI only: read the value from stdin instead of `--value`, so the secret never lands in `argv` where any local process can read it via `ps`. Consumed into `value` in the calling process (see the manual CliOp at the bottom of this file) and never serialized, so REST/MCP — which have no stdin — can't be asked to honour it."
    )]
    #[arg(
        help = "CLI only: read the value from stdin instead of `--value`, so the secret never lands in `argv` where any local process can read it via `ps`. Consumed into `value` in the calling process (see the manual CliOp at the bottom of this file) and never serialized, so REST/MCP — which have no stdin — can't be asked to honour it."
    )]
    pub value_stdin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    #[schemars(
        description = "Required for external backends (e.g. `op://Personal/orca-gh/token`). Ignored for inline."
    )]
    #[arg(
        help = "Required for external backends (e.g. `op://Personal/orca-gh/token`). Ignored for inline."
    )]
    pub ref_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub description: Option<String>,
}

impl std::fmt::Debug for SecretWriteArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretWriteArgs")
            .field("name", &self.name)
            .field("backend", &self.backend)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("value_stdin", &self.value_stdin)
            .field("ref_path", &self.ref_path)
            .field("description", &self.description)
            .finish()
    }
}

fn default_inline() -> String {
    "inline".into()
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretMutationReport {
    pub name: String,
    pub backend: String,
    pub created: bool,
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretPutArgs {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    #[schemars(extend("x-orca-secret" = true))]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    #[schemars(description = "CLI only: read the value from stdin instead of `--value`.")]
    #[arg(help = "CLI only: read the value from stdin instead of `--value`")]
    pub value_stdin: bool,
}

impl std::fmt::Debug for SecretPutArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretPutArgs")
            .field("name", &self.name)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("value_stdin", &self.value_stdin)
            .finish()
    }
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretRestoreArgs {
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretValueChangeReport {
    pub name: String,
    pub backend: String,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct SecretBackendListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretBackendEntry {
    pub backend: String,
    pub capabilities: contract::secrets_backend::BackendCapabilities,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretBackendListReport {
    pub backends: Vec<SecretBackendEntry>,
}

// ── secret.delete ───────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretDeleteArgs {
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretDeleteReport {
    pub name: String,
    pub removed: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretGrantArgs {
    #[schemars(
        description = "Plugin id that may read the secret, or `member:<id>` for a mesh member that resolves it just-in-time from this secure member."
    )]
    #[arg(help = "Plugin id, or member:<id> for a mesh member")]
    pub holder: String,
    #[schemars(description = "Name of an existing secret outside the holder's namespace.")]
    #[arg(help = "Name of an existing secret outside the holder's namespace")]
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretGrantReport {
    pub holder: String,
    pub name: String,
    pub changed: bool,
}

#[derive::orca_struct(args)]
#[serde(default)]
#[derive(Debug)]
pub struct SecretGrantListArgs {
    #[arg(long)]
    pub holder: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SecretGrantEntry {
    pub holder: String,
    pub secret_name: String,
    pub granted_by: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct SecretGrantListReport {
    pub grants: Vec<SecretGrantEntry>,
}

// ── Backends ────────────────────────────────────────────────────────────────

pub async fn get_secret(name: &str) -> anyhow::Result<(String, utils::secret::Secret<String>)> {
    // All DB access goes through the pool seam. (Production never sets a
    // task-/thread-local DB override, so the pool resolves the canonical
    // encrypted db; test isolation is handled by scoped overrides.)
    let row = db::pool::Db::process()
        .read(|c| secrets::get(c, name))?
        .ok_or_else(|| anyhow!("no secret named '{name}'"))?;
    let value = match row.backend.as_str() {
        "inline" => utils::secret::Secret::new(
            db::pool::Db::process()
                .read(|c| secrets::read_inline_value(c, &row.name))?
                .ok_or_else(|| anyhow!("inline secret '{}' has no stored value", row.name))?,
        ),
        _ if db::pool::Db::process().read(|c| secrets::resolves_via_mesh(c, &row))? => {
            contract::secrets_backend::resolve_via_mesh(&row.name).await?
        }
        _ => utils::secret::Secret::new(
            contract::secrets_backend::resolve(&row.backend, &row.ref_path).await?,
        ),
    };
    Ok((row.backend, value))
}

#[derive(Debug)]
pub struct ResolvedSource {
    pub value: utils::secret::Secret<String>,
    pub via_mesh: bool,
}

pub async fn resolve_source_for(plugin: &str, source: &str) -> anyhow::Result<ResolvedSource> {
    let name = if source.starts_with("op://") {
        ensure_ref_in_orca_vault(ONEPASSWORD_BACKEND, source)?;
        db::pool::Db::process()
            .read(|c| {
                Ok(secrets::list(c)?
                    .into_iter()
                    .find(|r| r.ref_path == source)
                    .map(|r| r.name))
            })?
            .ok_or_else(|| {
                anyhow!(
                    "no orca secret registers '{source}'; register it with `orca secrets upsert` first"
                )
            })?
    } else {
        source.to_owned()
    };
    let via_mesh = db::pool::Db::process().read(|c| {
        secrets::ensure_plugin_may_read(c, plugin, &name)?;
        secrets::get(c, &name)?.map_or(Ok(false), |row| secrets::resolves_via_mesh(c, &row))
    })?;
    Ok(ResolvedSource {
        value: get_secret(&name).await?.1,
        via_mesh,
    })
}

pub async fn backend_capabilities(
    backend: &str,
) -> anyhow::Result<contract::secrets_backend::BackendCapabilities> {
    if backend == "inline" {
        return Ok(contract::secrets_backend::BackendCapabilities::writable());
    }
    contract::secrets_backend::capabilities(backend).await
}

type WriteLocks = std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>;

static WRITE_LOCKS: std::sync::LazyLock<std::sync::Mutex<WriteLocks>> =
    std::sync::LazyLock::new(Default::default);

struct SecretWriteGuard {
    name: String,
    local: Option<tokio::sync::OwnedMutexGuard<()>>,
    _file: Option<std::fs::File>,
}

impl Drop for SecretWriteGuard {
    fn drop(&mut self) {
        self.local.take();
        let mut locks = WRITE_LOCKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if locks
            .get(&self.name)
            .is_some_and(|l| std::sync::Arc::strong_count(l) == 1)
        {
            locks.remove(&self.name);
        }
    }
}

async fn lock_secret(name: &str) -> anyhow::Result<SecretWriteGuard> {
    let lock = std::sync::Arc::clone(
        WRITE_LOCKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(name.to_owned())
            .or_default(),
    );
    let local = lock.lock_owned().await;
    let file = match utils::home::orca_home() {
        Some(home) => {
            let path = home.join("locks").join(format!(
                "secret-{}.lock",
                utils::hash::sha256_hex(name.as_bytes())
            ));
            Some(
                tokio::task::spawn_blocking(move || -> anyhow::Result<std::fs::File> {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    let file = std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(false)
                        .write(true)
                        .open(&path)?;
                    file.lock()?;
                    Ok(file)
                })
                .await
                .map_err(|e| anyhow!("secret lock task failed: {e}"))??,
            )
        }
        None => None,
    };
    Ok(SecretWriteGuard {
        name: name.to_owned(),
        local: Some(local),
        _file: file,
    })
}

fn backend_epoch(backend: &str) -> anyhow::Result<String> {
    contract::secrets_backend::provider_epoch(backend)
        .ok_or_else(|| anyhow!("no secrets backend '{backend}' is registered on this host"))
}

fn record_in(conn: &rusqlite::Connection, name: &str) -> anyhow::Result<secrets::SecretRecord> {
    secrets::get(conn, name)?.ok_or_else(|| anyhow!("no secret named '{name}'"))
}

fn ensure_unchanged(
    conn: &rusqlite::Connection,
    before: &secrets::SecretRecord,
) -> anyhow::Result<()> {
    let after = secrets::get(conn, &before.name)?;
    if after
        .as_ref()
        .map(|r| (&r.backend, &r.ref_path, &r.updated_at))
        != Some((&before.backend, &before.ref_path, &before.updated_at))
    {
        tracing::warn!(
            secret = %before.name,
            backend = %before.backend,
            "secret registration changed during a backend write"
        );
        bail!(
            "secret '{}' was re-registered while its backend write ran; refusing to record it",
            before.name
        );
    }
    Ok(())
}

pub async fn put_secret(name: &str, value: &str) -> anyhow::Result<String> {
    if value.is_empty() {
        bail!("refusing to write an empty value to secret '{name}'");
    }
    let _guard = lock_secret(name).await?;
    let row = db::pool::Db::process().tx(|c| {
        let row = record_in(c, name)?;
        secrets::ensure_write_allowed(c, name)?;
        if row.backend == "inline" {
            secrets::put_inline_value(c, name, value)?;
        }
        Ok(row)
    })?;
    if row.backend != "inline" {
        let epoch = backend_epoch(&row.backend)?;
        contract::secrets_backend::put(&row.backend, &row.ref_path, value).await?;
        db::pool::Db::process().tx(|c| {
            ensure_unchanged(c, &row)?;
            secrets::arm_external_restore(c, &row, &epoch)
        })?;
    }
    Ok(row.backend)
}

pub async fn restore_secret(name: &str) -> anyhow::Result<String> {
    let _guard = lock_secret(name).await?;
    let row = db::pool::Db::process().tx(|c| {
        let row = record_in(c, name)?;
        if row.backend == "inline" {
            secrets::restore_inline_value(c, name)?;
        } else {
            secrets::ensure_external_restore_armed(c, &row, &backend_epoch(&row.backend)?)?;
        }
        Ok(row)
    })?;
    if row.backend != "inline" {
        contract::secrets_backend::restore_previous(&row.backend, &row.ref_path).await?;
        db::pool::Db::process().tx(|c| {
            secrets::disarm_external_restore(c, name)?;
            ensure_unchanged(c, &row)
        })?;
    }
    Ok(row.backend)
}

// ── Native dispatch ─────────────────────────────────────────────────────────

// Admin despite being read-shaped: `ref_path` discloses external vault layout.
#[orca_tool(
    id = "2cf75106-8204-7f20-9ea3-e3dd2f9f6a4f",
    domain = "secrets",
    verb = "list",
    role = "admin",
    description = "List configured secrets (names + backends + metadata). Never returns values."
)]
fn secret_list(args: SecretListArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<SecretListReport> {
    let mut rows = db::pool::Db::process().read(secrets::list)?;
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let secrets: Vec<SecretEntry> = rows
        .into_iter()
        .map(|r| SecretEntry {
            name: r.name,
            backend: r.backend,
            ref_path: r.ref_path,
            description: r.description,
            updated_at: r.updated_at,
        })
        .collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(secrets, &params);
    Ok(SecretListReport {
        secrets: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

// Admin despite being read-shaped: returns the plaintext value.
#[orca_tool(
    id = "0f3e084c-a3cc-7dd9-84ca-9ae63fcbd146",
    domain = "secrets",
    verb = "detail",
    role = "admin",
    sensitive = true,
    description = "Fetch a secret value by name. Resolves via the configured backend."
)]
async fn secret_detail(
    args: SecretGetArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretGetReport> {
    let (backend, value) = get_secret(&args.name).await?;
    Ok(SecretGetReport {
        name: args.name,
        backend,
        value: value.expose_secret().clone(),
    })
}

/// The `secrets.upsert` write path. Validates the backend + required fields,
/// then upserts the metadata row and (for `inline`) the encrypted value.
/// Idempotent create-or-replace (HTTP PUT semantics).
pub(crate) async fn write_secret(
    args: SecretWriteArgs,
    registry: BackendRegistry<'_>,
) -> anyhow::Result<SecretMutationReport> {
    // Field-based, backend-agnostic validation: `inline` stores a value locally;
    // every other backend is resolved by a registered `secrets_backend` plugin
    // from its `ref_path`, so we don't gate on a known-backends list here.
    // Reaching the shared write path with this still set means a REST/MCP
    // caller sent it; those surfaces have no stdin, so reject rather than
    // silently ignore (same stance as the retired `--scope` field).
    if args.value_stdin {
        bail!("`value_stdin` is a CLI-only flag; REST/MCP callers must send `value`");
    }
    if args.backend.as_str() == "inline" {
        if args.value.is_none() {
            bail!("`value` is required for backend=inline");
        }
    } else if let Some(ref_path) = &args.ref_path {
        ensure_ref_in_orca_vault(&args.backend, ref_path)?;
        registry.ensure_registered(&args.backend).await?;
    } else {
        bail!(
            "`ref_path` is required for backend={} (e.g. 'op://orca/Item/field')",
            args.backend
        );
    }

    let ref_path_for_storage = if args.backend == "inline" {
        String::new()
    } else {
        args.ref_path.clone().unwrap_or_default()
    };
    let _guard = lock_secret(&args.name).await?;
    let created = db::pool::Db::process().tx(|conn| {
        let created = secrets::upsert(
            conn,
            &args.name,
            &args.backend,
            &ref_path_for_storage,
            args.description.as_deref(),
        )?;
        if args.backend == "inline" {
            secrets::write_inline_value(conn, &args.name, args.value.as_deref().unwrap_or(""))?;
        }
        Ok(created)
    })?;
    Ok(SecretMutationReport {
        name: args.name,
        backend: args.backend,
        created,
    })
}

#[orca_tool(
    id = "fd222c10-ab67-78b3-880c-dfc0d72723ac",
    domain = "secrets",
    verb = "upsert",
    cli = manual,
    role = "super-admin",
    local_only = true,
    data_mutation = false,
    description = "Idempotent upsert — create the secret if absent, replace it if present. The single canonical write, used for credential rotation. For 'inline' backend, `value` is required; for external backends, `ref_path` is required (e.g. 'op://Vault/Item/field'). Local-only: never reachable over mesh/exec.",
)]
async fn secret_upsert(
    args: SecretWriteArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretMutationReport> {
    let daemon = tool_registry::cli::DaemonEndpoint::for_ctx(ctx);
    write_secret(args, BackendRegistry::for_this_process(&daemon)).await
}

const ONEPASSWORD_BACKEND: &str = "onepassword";
const ORCA_VAULT_REF_PREFIX: &str = "op://orca/";

fn ensure_ref_in_orca_vault(backend: &str, ref_path: &str) -> anyhow::Result<()> {
    let in_orca_vault = ref_path
        .strip_prefix(ORCA_VAULT_REF_PREFIX)
        .is_some_and(|item_and_field| !item_and_field.is_empty());
    if backend == ONEPASSWORD_BACKEND && !in_orca_vault {
        return Err(contract::OrcaError::invalid(format!(
            "1Password refs must live in the `orca` vault ({ORCA_VAULT_REF_PREFIX}<item>/<field>); got '{ref_path}'"
        ))
        .into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum BackendRegistry<'a> {
    ThisProcess,
    LocalDaemon(&'a tool_registry::cli::DaemonEndpoint),
}

impl<'a> BackendRegistry<'a> {
    pub(crate) fn for_this_process(daemon: &'a tool_registry::cli::DaemonEndpoint) -> Self {
        let serving = crate::loopback_token::get().is_some();
        if serving || !daemon.reachable() {
            Self::ThisProcess
        } else {
            Self::LocalDaemon(daemon)
        }
    }

    async fn ensure_registered(self, backend: &str) -> anyhow::Result<()> {
        let in_process = secrets::ensure_backend_registered(backend);
        let Self::LocalDaemon(daemon) = self else {
            return in_process;
        };
        if in_process.is_ok() {
            return in_process;
        }
        let client = tool_registry::cli::daemon_client()
            .ok_or_else(|| anyhow!("no daemon client installed to list secrets backends"))?;
        let listed = client
            .post_tool(
                daemon,
                <SecretBackendList as contract::OrcaToolDef>::NAME,
                serde_json::to_value(SecretBackendListArgs {})?,
                None,
            )
            .await?;
        let report: SecretBackendListReport = serde_json::from_value(listed)
            .map_err(|e| anyhow!("decode daemon secrets backends: {e}"))?;
        ensure_listed(backend, &report)
    }
}

fn ensure_listed(backend: &str, report: &SecretBackendListReport) -> anyhow::Result<()> {
    if report.backends.iter().any(|b| b.backend == backend) {
        return Ok(());
    }
    let registered: Vec<&str> = report.backends.iter().map(|b| b.backend.as_str()).collect();
    bail!(
        "secrets backend '{backend}' is not registered on this host; registered: {}",
        registered.join(", ")
    )
}

#[orca_tool(
    id = "ac4c6ce5-4c99-7519-8b93-a2b30ea9853c",
    domain = "secrets",
    verb = "put",
    cli = manual,
    role = "super-admin",
    sensitive = true,
    local_only = true,
    data_mutation = false,
    description = "Write a new value for an existing secret through its backend, keeping the replaced value restorable with `secrets restore`. Fails cleanly when the backend reports write as unavailable.",
)]
async fn secret_put(
    args: SecretPutArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretValueChangeReport> {
    if args.value_stdin {
        bail!("`value_stdin` is a CLI-only flag; REST/MCP callers must send `value`");
    }
    let value = args.value.ok_or_else(|| anyhow!("`value` is required"))?;
    let backend = put_secret(&args.name, &value).await?;
    Ok(SecretValueChangeReport {
        name: args.name,
        backend,
    })
}

#[orca_tool(
    id = "9ec4bbd4-7ebf-7cba-b5d7-7c71c243086f",
    domain = "secrets",
    verb = "restore",
    role = "super-admin",
    sensitive = true,
    local_only = true,
    data_mutation = false,
    description = "Restore the value a secret held before its last `secrets put`."
)]
async fn secret_restore(
    args: SecretRestoreArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretValueChangeReport> {
    let backend = restore_secret(&args.name).await?;
    Ok(SecretValueChangeReport {
        name: args.name,
        backend,
    })
}

#[orca_tool(
    id = "a174d549-9b54-7c71-9a29-9059e5e2ad3c",
    domain = "secrets.backends",
    verb = "list",
    role = "admin",
    description = "List secrets backends on this host with their resolve/put/restore capability."
)]
async fn secret_backend_list(
    _args: SecretBackendListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretBackendListReport> {
    let mut names: Vec<String> = contract::secrets_backend::providers()
        .iter()
        .map(|p| p.name().to_owned())
        .collect();
    names.sort();
    names.insert(0, "inline".into());
    let mut backends = Vec::with_capacity(names.len());
    for backend in names {
        let capabilities = backend_capabilities(&backend).await?;
        backends.push(SecretBackendEntry {
            backend,
            capabilities,
        });
    }
    Ok(SecretBackendListReport { backends })
}

trait StdinValue {
    fn value_slots(&mut self) -> (&mut Option<String>, &mut bool);
}

impl StdinValue for SecretWriteArgs {
    fn value_slots(&mut self) -> (&mut Option<String>, &mut bool) {
        (&mut self.value, &mut self.value_stdin)
    }
}

impl StdinValue for SecretPutArgs {
    fn value_slots(&mut self) -> (&mut Option<String>, &mut bool) {
        (&mut self.value, &mut self.value_stdin)
    }
}

fn resolve_value_from_stdin<A: StdinValue, R: std::io::Read>(
    args: &mut A,
    src: &mut R,
) -> anyhow::Result<()> {
    let (value_slot, value_stdin) = args.value_slots();
    if !*value_stdin {
        return Ok(());
    }
    if value_slot.is_some() {
        bail!("pass one of --value or --value-stdin, not both");
    }
    let mut buf = String::new();
    src.read_to_string(&mut buf)
        .map_err(|e| anyhow!("read secret value from stdin: {e}"))?;
    // Shells and `printf` append a line ending; a stored token with a trailing
    // "\n" silently breaks every consumer. Strip only that line ending —
    // leading and interior whitespace can be part of the secret.
    let value = buf.strip_suffix('\n').unwrap_or(&buf);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if value.is_empty() {
        bail!("--value-stdin got empty stdin; pipe the secret value in");
    }
    *value_slot = Some(value.to_owned());
    // Cleared so the flag can never be serialized onto the wire.
    *value_stdin = false;
    Ok(())
}

/// Manual CLI block for `orca secrets upsert` and `orca secrets put`. The generated `register_op!`
/// parses args and dispatches straight to the daemon, but `--value-stdin` has
/// to be consumed in the *calling* process — only the CLI has a stdin. Same
/// reasoning as `orca auth login`'s hand-rolled block: a purely client-side
/// affordance the daemon must not know about. The dispatch below mirrors
/// `register_op!`'s execute-gated path verbatim so `--dry-run` holds for this
/// verb.
macro_rules! stdin_value_cli {
    ($tool:ident, $verb:literal) => {
const _: () = {
    use ::contract::{
        OrcaToolDef,
        plan::{DRY_RUN_FIELD, EXECUTE_FIELD},
    };
    use ::clap::ArgMatches;
    use ::contract::ToolCtx;
    use ::tool_registry::ToolDispatcher;
    use ::tool_registry::cli::{CliOp, CliRunFuture};
    use ::std::sync::Arc;

    fn build() -> ::clap::Command {
        let cmd = ::clap::Command::new($verb)
            .about(<$tool as OrcaToolDef>::DESCRIPTION)
            .arg(
                ::clap::Arg::new(DRY_RUN_FIELD)
                    .long(::tool_registry::cli::DRY_RUN_FLAG)
                    .action(::clap::ArgAction::SetTrue)
                    .help("Report what WOULD change and change nothing. Omitted, the change is applied."),
            )
            .arg(
                ::clap::Arg::new(EXECUTE_FIELD)
                    .long(EXECUTE_FIELD)
                    .action(::clap::ArgAction::SetTrue)
                    .hide(true),
            );
        <<$tool as OrcaToolDef>::Args as ::clap::Args>::augment_args(cmd)
    }

    fn run(m: &ArgMatches, ctx: Arc<ToolCtx>, dispatcher: &'static ToolDispatcher) -> CliRunFuture {
        let m = m.clone();
        Box::pin(async move {
            let peer = ctx.peer().map(str::to_owned);
            let mut args = ::tool_registry::cli::parse_op_args::<$tool>(&m)?;
            resolve_value_from_stdin(&mut args, &mut ::std::io::stdin().lock())?;

            let dry_run = m.get_flag(DRY_RUN_FIELD);
            let value = ::tool_registry::cli::exec_gated::<$tool>(
                dispatcher,
                args,
                dry_run,
                peer.as_deref(),
                &ctx,
            )
            .await?;
            if dry_run {
                // The plan IS the answer here — print it as-is.
                println!(
                    "{}",
                    ::serde_json::to_string_pretty(&value)
                        .unwrap_or_else(|_| value.to_string())
                );
                return Ok(());
            }
            let out: <$tool as OrcaToolDef>::Output = ::serde_json::from_value(value)
                .map_err(|e| {
                    ::anyhow::anyhow!(
                        "decode {} output: {e}",
                        <$tool as OrcaToolDef>::NAME
                    )
                })?;
            let s = ::serde_json::to_string_pretty(&out)
                .unwrap_or_else(|e| format!("<unserializable output: {e}>"));
            println!("{s}");
            Ok(())
        })
    }

    ::inventory::submit! {
        CliOp {
            domain: "secrets",
            verb: $verb,
            summary: <$tool as OrcaToolDef>::DESCRIPTION,
            build,
            run,
        }
    }
};
    };
}

stdin_value_cli!(SecretUpsert, "upsert");
stdin_value_cli!(SecretPut, "put");

#[orca_tool(
    id = "1930070b-1a3d-75c3-ba78-f4b0db6e28f4",
    domain = "secrets",
    verb = "delete",
    role = "super-admin",
    local_only = true,
    data_mutation = false,
    description = "Remove a secret. The inline value is zeroed; for external backends only the orca registration is removed (the upstream vault is untouched)."
)]
async fn secret_delete(
    args: SecretDeleteArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretDeleteReport> {
    let _guard = lock_secret(&args.name).await?;
    let removed = db::pool::Db::process().tx(|conn| secrets::delete(conn, &args.name))?;
    Ok(SecretDeleteReport {
        name: args.name,
        removed,
    })
}

fn caller_name(ctx: &contract::ToolCtx) -> anyhow::Result<String> {
    ctx.relay_caller()
        .map(|c| c.username)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| anyhow!("no caller identity"))
}

#[orca_tool(
    id = "4e9e5acb-967f-7454-8fe1-e8d465c7a3e3",
    domain = "secrets.grant",
    verb = "create",
    role = "admin",
    data_mutation = false,
    description = "Grant a plugin read access to an existing secret outside its namespace."
)]
fn secret_grant_create(
    args: SecretGrantArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretGrantReport> {
    let by = caller_name(ctx)?;
    let changed = db::pool::Db::process()
        .write(|conn| secrets::grant_checked(conn, &args.holder, &args.name, &by))?;
    tracing::info!(target: "audit", caller = %by, holder = %args.holder, secret = %args.name, changed, "secret grant");
    Ok(SecretGrantReport {
        holder: args.holder,
        name: args.name,
        changed,
    })
}

#[orca_tool(
    id = "8d1e2394-1cd1-73cb-865f-47c1c861bb70",
    domain = "secrets.grant",
    verb = "delete",
    role = "admin",
    data_mutation = false,
    description = "Revoke a plugin's grant on a secret."
)]
fn secret_grant_delete(
    args: SecretGrantArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretGrantReport> {
    let by = caller_name(ctx)?;
    let changed =
        db::pool::Db::process().write(|conn| secrets::revoke(conn, &args.holder, &args.name))?;
    tracing::info!(target: "audit", caller = %by, holder = %args.holder, secret = %args.name, changed, "secret revoke");
    Ok(SecretGrantReport {
        holder: args.holder,
        name: args.name,
        changed,
    })
}

#[orca_tool(
    id = "2b99e33b-6e03-72d8-8781-4dc35d3d567b",
    domain = "secrets.grant",
    verb = "list",
    role = "admin",
    description = "List secret grants, optionally for one holder. Never returns values."
)]
fn secret_grant_list(
    SecretGrantListArgs { holder }: SecretGrantListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretGrantListReport> {
    let grants = db::pool::Db::process()
        .read(secrets::list_grants)?
        .into_iter()
        .filter(|g| holder.as_ref().is_none_or(|h| *h == g.holder))
        .map(|g| SecretGrantEntry {
            holder: g.holder,
            secret_name: g.secret_name,
            granted_by: g.granted_by,
            created_at: g.created_at,
        })
        .collect();
    Ok(SecretGrantListReport { grants })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline_args(value: Option<&str>, value_stdin: bool) -> SecretWriteArgs {
        SecretWriteArgs {
            name: "s".into(),
            backend: "inline".into(),
            value: value.map(str::to_owned),
            value_stdin,
            ref_path: None,
            description: None,
        }
    }

    #[tokio::test]
    async fn lock_file_path_never_escapes_the_locks_dir() {
        let home = utils::home::orca_home().expect("orca home");
        for name in ["../escape-x", "a/b", "w"] {
            let guard = lock_secret(name).await.expect("lock");
            let expected = home.join("locks").join(format!(
                "secret-{}.lock",
                utils::hash::sha256_hex(name.as_bytes())
            ));
            assert!(expected.is_file(), "{name}: {}", expected.display());
            drop(guard);
        }
        assert!(!home.join("escape-x.lock").exists());
        assert!(!home.join("locks").join("secret-a").exists());
    }

    #[test]
    fn secrets_verbs_require_admin_and_writes_super_admin() {
        use contract::OrcaToolDef;
        assert_eq!(<SecretList as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretDetail as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretDelete as OrcaToolDef>::REQUIRED_ROLE, "super-admin");
        assert_eq!(<SecretGrantCreate as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretGrantDelete as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretGrantList as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretUpsert as OrcaToolDef>::REQUIRED_ROLE, "super-admin");
        assert_eq!(<SecretPut as OrcaToolDef>::REQUIRED_ROLE, "super-admin");
        assert_eq!(<SecretRestore as OrcaToolDef>::REQUIRED_ROLE, "super-admin");
        assert_eq!(<SecretBackendList as OrcaToolDef>::REQUIRED_ROLE, "admin");
        const { assert!(!<SecretUpsert as OrcaToolDef>::REMOTE_OK) };
        const { assert!(!<SecretPut as OrcaToolDef>::REMOTE_OK) };
        const { assert!(!<SecretRestore as OrcaToolDef>::REMOTE_OK) };
        const { assert!(!<SecretDelete as OrcaToolDef>::REMOTE_OK) };
        const { assert!(<SecretPut as OrcaToolDef>::EXECUTE_GATED) };
        const { assert!(<SecretRestore as OrcaToolDef>::EXECUTE_GATED) };
        const { assert!(!<SecretPut as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretRestore as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretGrantCreate as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretGrantDelete as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretGrantList as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(<SecretGrantCreate as OrcaToolDef>::EXECUTE_GATED) };
        const { assert!(<SecretGrantDelete as OrcaToolDef>::EXECUTE_GATED) };
        // DATA_MUTATION would let a non-admin `can_mutate` caller through.
        const { assert!(!<SecretList as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretDetail as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretUpsert as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretDelete as OrcaToolDef>::DATA_MUTATION) };
    }

    #[test]
    fn value_stdin_strips_only_the_trailing_line_ending() {
        for (input, want) in [
            ("tok\n", "tok"),
            ("tok\r\n", "tok"),
            ("tok", "tok"),
            // Interior newlines and surrounding spaces survive.
            ("  a b\nc \n", "  a b\nc "),
        ] {
            let mut args = inline_args(None, true);
            resolve_value_from_stdin(&mut args, &mut input.as_bytes()).expect("resolve");
            assert_eq!(args.value.as_deref(), Some(want), "input {input:?}");
            assert!(!args.value_stdin, "flag must be cleared before dispatch");
        }
    }

    #[test]
    fn value_and_value_stdin_together_is_an_error() {
        let mut args = inline_args(Some("tok"), true);
        let err = resolve_value_from_stdin(&mut args, &mut &b"other\n"[..])
            .expect_err("both flags rejected");
        assert!(
            err.to_string()
                .contains("pass one of --value or --value-stdin"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn empty_stdin_is_an_error_not_an_empty_secret() {
        for input in ["", "\n", "\r\n"] {
            let mut args = inline_args(None, true);
            assert!(
                resolve_value_from_stdin(&mut args, &mut input.as_bytes()).is_err(),
                "input {input:?} must not store an empty secret"
            );
        }
    }

    #[test]
    fn value_flag_is_untouched_without_value_stdin() {
        let mut args = inline_args(Some("tok"), false);
        resolve_value_from_stdin(&mut args, &mut &b"ignored\n"[..]).expect("resolve");
        assert_eq!(args.value.as_deref(), Some("tok"));
    }

    #[test]
    fn value_stdin_parses_as_a_cli_flag() {
        use clap::{Args, FromArgMatches};
        let cmd = SecretWriteArgs::augment_args(clap::Command::new("upsert"));
        let m = cmd.get_matches_from(["upsert", "s", "--value-stdin"]);
        let args = SecretWriteArgs::from_arg_matches(&m).expect("parse");
        assert!(args.value_stdin);
        assert!(args.value.is_none());
    }

    #[tokio::test]
    async fn write_rejects_value_stdin_from_a_stdinless_surface() {
        let Err(err) = write_secret(inline_args(None, true), BackendRegistry::ThisProcess).await
        else {
            panic!("value_stdin must be rejected off the CLI");
        };
        assert!(
            err.to_string().contains("CLI-only"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn onepassword_refs_outside_the_orca_vault_are_refused() {
        let args = SecretWriteArgs {
            name: "lidarr.lidarr.api_key".into(),
            backend: "onepassword".into(),
            value: None,
            value_stdin: false,
            ref_path: Some("op://Homelab/jomfhaddllyuwp2yiibfsn4eba/api key".into()),
            description: None,
        };
        let Err(err) = write_secret(args, BackendRegistry::ThisProcess).await else {
            panic!("a ref outside the orca vault must be refused");
        };
        assert!(err.to_string().contains("`orca` vault"), "{err}");
        assert!(ensure_ref_in_orca_vault("onepassword", "op://orca/lidarr/api key").is_ok());
    }

    #[test]
    fn onepassword_refs_must_name_the_orca_vault_exactly() {
        for near_miss in [
            "op://orca-evil/x/y",
            "op://ORCA/x/y",
            "op://orca",
            "op://orca/",
            " op://orca/x/y",
        ] {
            assert!(
                ensure_ref_in_orca_vault("onepassword", near_miss).is_err(),
                "{near_miss}"
            );
        }
        assert!(ensure_ref_in_orca_vault("vault", "kv/orca").is_ok());
    }

    #[test]
    fn a_backend_the_daemon_lists_is_accepted() {
        let report = SecretBackendListReport {
            backends: vec![SecretBackendEntry {
                backend: "onepassword".into(),
                capabilities: contract::secrets_backend::BackendCapabilities::writable(),
            }],
        };
        assert!(ensure_listed("onepassword", &report).is_ok());
        let err = ensure_listed("bitwarden", &report).unwrap_err().to_string();
        assert!(err.contains("registered: onepassword"), "{err}");
    }

    #[tokio::test]
    async fn upsert_rejects_unknown_backend() {
        let args = SecretWriteArgs {
            name: "s".into(),
            backend: "nope".into(),
            value: None,
            value_stdin: false,
            ref_path: Some("x://y".into()),
            description: None,
        };
        let Err(err) = write_secret(args, BackendRegistry::ThisProcess).await else {
            panic!("unregistered backend must be rejected");
        };
        let err = err.to_string();
        assert!(err.contains("'nope' is not registered"), "{err}");
    }

    #[tokio::test]
    async fn external_backend_upserts_and_reports_missing_registry_on_read() {
        struct Upsertable;
        #[async_trait::async_trait]
        impl contract::secrets_backend::SecretsBackend for Upsertable {
            fn name(&self) -> &'static str {
                "upsert-test-backend"
            }
            async fn resolve(&self, _ref_path: &str) -> anyhow::Result<String> {
                anyhow::bail!("unused")
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            contract::secrets_backend::register_provider(std::sync::Arc::new(Upsertable)).unwrap();
            let report = write_secret(
                SecretWriteArgs {
                    name: "gh".into(),
                    backend: "upsert-test-backend".into(),
                    value: None,
                    value_stdin: false,
                    ref_path: Some("op://Personal/orca-gh/token".into()),
                    description: None,
                },
                BackendRegistry::ThisProcess,
            )
            .await
            .expect("external-backend upsert succeeds");
            assert_eq!(report.backend, "upsert-test-backend");
            assert!(contract::secrets_backend::deregister_provider(
                "upsert-test-backend"
            ));

            let err = get_secret("gh").await.expect_err("no backend registered");
            assert!(
                err.to_string().contains("no secrets backend"),
                "unexpected error: {err}"
            );
        })
        .await;
    }

    struct WriteBackend {
        caps: contract::secrets_backend::BackendCapabilities,
        puts: std::sync::Mutex<Vec<(String, String)>>,
        restores: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for WriteBackend {
        fn name(&self) -> &str {
            if self.caps.put.is_available() {
                "auth-test-writable"
            } else {
                "auth-test-readonly"
            }
        }
        async fn resolve(&self, _ref_path: &str) -> anyhow::Result<String> {
            Ok(String::new())
        }
        async fn capabilities(&self) -> contract::secrets_backend::BackendCapabilities {
            self.caps.clone()
        }
        async fn put(&self, ref_path: &str, value: &str) -> anyhow::Result<()> {
            self.puts
                .lock()
                .unwrap()
                .push((ref_path.to_owned(), value.to_owned()));
            Ok(())
        }
        async fn restore_previous(&self, ref_path: &str) -> anyhow::Result<()> {
            self.restores.lock().unwrap().push(ref_path.to_owned());
            Ok(())
        }
    }

    fn write_backend(
        caps: contract::secrets_backend::BackendCapabilities,
    ) -> std::sync::Arc<WriteBackend> {
        std::sync::Arc::new(WriteBackend {
            caps,
            puts: std::sync::Mutex::default(),
            restores: std::sync::Mutex::default(),
        })
    }

    #[tokio::test]
    async fn put_and_restore_route_through_the_secret_backend() {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            inline_put_and_restore_round_trip().await;
            let (writable, readonly) = seed_external_backends().await;
            writable_backend_puts_and_restores(&writable).await;
            readonly_backend_refuses_puts(&readonly).await;
            secure_mode_blocks_writes(&writable).await;
            contract::secrets_backend::deregister_provider("auth-test-writable");
            contract::secrets_backend::deregister_provider("auth-test-readonly");
        })
        .await;
    }

    async fn inline_put_and_restore_round_trip() {
        write_secret(
            inline_args(Some("one"), false),
            BackendRegistry::ThisProcess,
        )
        .await
        .expect("seed inline");
        assert_eq!(put_secret("s", "two").await.unwrap(), "inline");
        assert_eq!(get_secret("s").await.unwrap().1.expose_secret(), "two");
        restore_secret("s").await.unwrap();
        assert_eq!(get_secret("s").await.unwrap().1.expose_secret(), "one");
        assert!(restore_secret("s").await.is_err());
        assert_eq!(get_secret("s").await.unwrap().1.expose_secret(), "one");
        put_secret("s", "two").await.unwrap();
        write_secret(
            inline_args(Some("three"), false),
            BackendRegistry::ThisProcess,
        )
        .await
        .expect("re-upsert inline");
        assert!(restore_secret("s").await.is_err());
        assert_eq!(get_secret("s").await.unwrap().1.expose_secret(), "three");
        assert!(put_secret("s", "").await.is_err());
    }

    async fn seed_external_backends() -> (std::sync::Arc<WriteBackend>, std::sync::Arc<WriteBackend>)
    {
        use contract::secrets_backend::BackendCapabilities;
        let writable = write_backend(BackendCapabilities::writable());
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            &writable,
        ))
        .unwrap();
        let readonly = write_backend(BackendCapabilities::write_unavailable(
            "service account is read-only",
        ));
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            &readonly,
        ))
        .unwrap();
        for (name, backend) in [("w", "auth-test-writable"), ("r", "auth-test-readonly")] {
            write_secret(
                SecretWriteArgs {
                    name: name.into(),
                    backend: backend.into(),
                    value: None,
                    value_stdin: false,
                    ref_path: Some(format!("op://v/{name}/password")),
                    description: None,
                },
                BackendRegistry::ThisProcess,
            )
            .await
            .expect("seed external");
        }
        (writable, readonly)
    }

    async fn writable_backend_puts_and_restores(writable: &std::sync::Arc<WriteBackend>) {
        assert!(restore_secret("w").await.is_err());
        put_secret("w", "new").await.unwrap();
        restore_secret("w").await.unwrap();
        let err = restore_secret("w").await.unwrap_err().to_string();
        assert!(err.contains("no previous value"), "{err}");
        put_secret("w", "again").await.unwrap();
        write_secret(
            SecretWriteArgs {
                name: "w".into(),
                backend: "auth-test-writable".into(),
                value: None,
                value_stdin: false,
                ref_path: Some("op://v/w/password".into()),
                description: None,
            },
            BackendRegistry::ThisProcess,
        )
        .await
        .expect("re-upsert external");
        assert!(restore_secret("w").await.is_err());
        writable.puts.lock().unwrap().pop();
        put_secret("w", "epoch").await.unwrap();
        assert!(contract::secrets_backend::deregister_provider(
            "auth-test-writable"
        ));
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            writable,
        ))
        .unwrap();
        let err = restore_secret("w").await.unwrap_err().to_string();
        assert!(err.contains("no previous value"), "{err}");
        writable.puts.lock().unwrap().pop();
        assert!(!WRITE_LOCKS.lock().unwrap().contains_key("w"));
        assert_eq!(
            *writable.puts.lock().unwrap(),
            vec![("op://v/w/password".to_owned(), "new".to_owned())]
        );
        assert_eq!(
            *writable.restores.lock().unwrap(),
            vec!["op://v/w/password"]
        );
    }

    async fn readonly_backend_refuses_puts(readonly: &WriteBackend) {
        let err = put_secret("r", "new").await.unwrap_err().to_string();
        assert!(err.contains("service account is read-only"), "{err}");
        assert!(readonly.puts.lock().unwrap().is_empty());
        let caps = backend_capabilities("auth-test-readonly").await.unwrap();
        assert!(!caps.put.is_available());
        assert!(
            backend_capabilities("inline")
                .await
                .unwrap()
                .put
                .is_available()
        );
    }

    async fn secure_mode_blocks_writes(writable: &WriteBackend) {
        db::pool::Db::process()
            .write(|c| {
                c.execute(
                    "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, 0, 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(put_secret("w", "blocked").await.is_err());
        assert!(restore_secret("w").await.is_err());
        assert!(put_secret("s", "blocked").await.is_err());
        assert_eq!(writable.puts.lock().unwrap().len(), 1);
        assert_eq!(writable.restores.lock().unwrap().len(), 1);
    }

    #[test]
    fn put_value_stdin_is_consumed_like_upsert() {
        let mut args = SecretPutArgs {
            name: "s".into(),
            value: None,
            value_stdin: true,
        };
        resolve_value_from_stdin(&mut args, &mut &b"tok\n"[..]).expect("resolve");
        assert_eq!(args.value.as_deref(), Some("tok"));
        assert!(!args.value_stdin);
    }
}
