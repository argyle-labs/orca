pub mod allowed_refs;
pub mod holders;
pub mod instances;
pub mod plugin_columns;
pub mod refs;
pub mod reveals;
pub mod sources;
pub mod vault_policy;
pub mod vault_tokens;

use anyhow::Result;
use rusqlite::Connection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRecord {
    pub name: String,
    pub backend: String,
    pub ref_path: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: utils::time::Timestamp,
}

pub fn list(conn: &Connection) -> Result<Vec<SecretRecord>> {
    let mut stmt = conn.prepare(
        "SELECT name, backend, ref_path, description, created_at, updated_at
         FROM secrets ORDER BY name",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(SecretRecord {
            name: row.get(0)?,
            backend: row.get(1)?,
            ref_path: row.get(2)?,
            description: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    utils::rows::collect_readable(rows).map_err(Into::into)
}

pub fn get(conn: &Connection, name: &str) -> Result<Option<SecretRecord>> {
    let result = conn.query_row(
        "SELECT name, backend, ref_path, description, created_at, updated_at
         FROM secrets WHERE name = ?1",
        rusqlite::params![name],
        |row| {
            Ok(SecretRecord {
                name: row.get(0)?,
                backend: row.get(1)?,
                ref_path: row.get(2)?,
                description: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            })
        },
    );
    match result {
        Ok(r) => Ok(Some(r)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn ensure_write_allowed(conn: &Connection, name: &str) -> Result<()> {
    use rusqlite::OptionalExtension;
    let tier: Option<i64> = conn
        .query_row("SELECT secure FROM mesh_self WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    match tier {
        None | Some(1) => Ok(()),
        Some(_) if owned_by_this_member(conn, name, installed_plugins_dir().as_deref())? => Ok(()),
        Some(_) => Err(contract::OrcaError::forbidden(format!(
            "secret '{name}' is not owned by this member: an insecure member holds only \
             secrets for plugins installed on it; promote it to secure from a secure member \
             (`orca system mesh tier update --action promote --id <this-member>`) \
             to hold other members' secrets"
        ))
        .into()),
    }
}

pub fn ensure_valid_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        anyhow::bail!("invalid secret name '{name}': use only A-Z a-z 0-9 . _ -");
    }
    Ok(())
}

fn installed_plugins_dir() -> Option<std::path::PathBuf> {
    utils::home::orca_home().map(|home| home.join("plugins"))
}

fn owned_by_this_member(
    conn: &Connection,
    name: &str,
    installed_plugins_dir: Option<&std::path::Path>,
) -> Result<bool> {
    let Some((plugin, rest)) = name.split_once('.') else {
        return Ok(false);
    };
    if rest.is_empty()
        || !valid_principal(plugin)
        || contract::plugin::is_reserved_plugin_id(plugin)
    {
        return Ok(false);
    }
    Ok(
        installed_plugins_dir.is_some_and(|dir| signed_install(dir, plugin))
            || manifest_plugin_enabled(conn, plugin)?,
    )
}

fn signed_install(installed_plugins_dir: &std::path::Path, plugin: &str) -> bool {
    installed_plugins_dir.join(plugin).is_file()
        && installed_plugins_dir
            .join(format!("{plugin}.minisig"))
            .is_file()
}

fn manifest_plugin_enabled(conn: &Connection, plugin: &str) -> Result<bool> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT 1 FROM plugins WHERE id = ?1 AND enabled = 1",
            rusqlite::params![plugin],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn upsert(
    conn: &Connection,
    name: &str,
    backend: &str,
    ref_path: &str,
    description: Option<&str>,
) -> Result<bool> {
    ensure_write_allowed(conn, name)?;
    ensure_valid_name(name)?;
    let existed = conn
        .query_row(
            "SELECT 1 FROM secrets WHERE name = ?1",
            rusqlite::params![name],
            |_| Ok(()),
        )
        .is_ok();
    conn.execute(
        "INSERT INTO secrets (id, name, backend, ref_path, description, created_at, updated_at)
         VALUES (?5, ?1, ?2, ?3, ?4,
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(name) DO UPDATE SET
             id          = COALESCE(secrets.id, excluded.id),
             backend     = excluded.backend,
             ref_path    = excluded.ref_path,
             description = excluded.description,
             updated_at  = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![name, backend, ref_path, description, utils::id::new()],
    )?;
    clear_restore_state(name)?;
    if backend != BACKEND_INLINE {
        settings::secret::delete(name)?;
    }
    Ok(!existed)
}

pub fn ids(conn: &Connection) -> Result<std::collections::HashMap<String, utils::id::Id>> {
    let mut stmt = conn.prepare("SELECT name, id FROM secrets WHERE id IS NOT NULL")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(name, id)| Ok((name, id.parse()?)))
        .collect()
}

pub fn assign_missing_ids(conn: &Connection) -> Result<usize> {
    let names = conn
        .prepare("SELECT name FROM secrets WHERE id IS NULL")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for name in &names {
        conn.execute(
            "UPDATE secrets SET id = ?2 WHERE name = ?1 AND id IS NULL",
            rusqlite::params![name, utils::id::new()],
        )?;
    }
    Ok(names.len())
}

pub fn name_of(conn: &Connection, id: &str) -> Result<Option<String>> {
    match conn.query_row(
        "SELECT name FROM secrets WHERE id = ?1",
        rusqlite::params![id],
        |row| row.get(0),
    ) {
        Ok(name) => Ok(Some(name)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn id_of(conn: &Connection, name: &str) -> Result<Option<utils::id::Id>> {
    match conn.query_row(
        "SELECT id FROM secrets WHERE name = ?1 AND id IS NOT NULL",
        rusqlite::params![name],
        |row| row.get::<_, String>(0),
    ) {
        Ok(id) => Ok(Some(id.parse()?)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn delete(conn: &Connection, name: &str) -> Result<bool> {
    ensure_write_allowed(conn, name)?;
    let record = get(conn, name)?;
    let mut removed = false;
    if let Some(r) = &record {
        let n = conn.execute(
            "DELETE FROM secrets WHERE name = ?1",
            rusqlite::params![name],
        )?;
        removed = n > 0;
        conn.execute(
            "DELETE FROM secret_grants WHERE secret_name = ?1",
            rusqlite::params![name],
        )?;
        conn.execute(
            "DELETE FROM secret_user_grants WHERE secret_name = ?1",
            rusqlite::params![name],
        )?;
        if r.backend == "inline" {
            let _ = settings::secret::delete(name)?;
        }
        clear_restore_state(name)?;
    }
    Ok(removed)
}

pub fn read_inline_value(name: &str) -> Result<Option<String>> {
    settings::secret::get(name)
}

pub fn write_inline_value(conn: &Connection, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    settings::secret::set(name, value)
}

fn clear_restore_state(name: &str) -> Result<()> {
    settings::secret::previous_delete(name)?;
    settings::secret::restore_marker_delete(name)?;
    Ok(())
}

pub fn put_inline_value(conn: &Connection, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    match read_inline_value(name)? {
        Some(old) => settings::secret::previous_set(name, &old)?,
        None => {
            settings::secret::previous_delete(name)?;
        }
    }
    settings::secret::set(name, value)
}

pub fn restore_inline_value(conn: &Connection, name: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    let previous = settings::secret::previous_get(name)?
        .ok_or_else(|| anyhow::anyhow!("inline secret '{name}' has no previous value"))?;
    settings::secret::previous_delete(name)?;
    settings::secret::set(name, &previous)
}

fn restore_marker(record: &SecretRecord, epoch: &str) -> String {
    format!("{}\n{}\n{epoch}", record.backend, record.ref_path)
}

pub fn arm_external_restore(conn: &Connection, record: &SecretRecord, epoch: &str) -> Result<()> {
    ensure_write_allowed(conn, &record.name)?;
    settings::secret::restore_marker_set(&record.name, &restore_marker(record, epoch))
}

pub fn ensure_external_restore_armed(
    conn: &Connection,
    record: &SecretRecord,
    epoch: &str,
) -> Result<()> {
    ensure_write_allowed(conn, &record.name)?;
    if settings::secret::restore_marker_get(&record.name)?.as_deref()
        != Some(restore_marker(record, epoch).as_str())
    {
        anyhow::bail!(
            "secret '{}' has no previous value to restore on backend '{}'",
            record.name,
            record.backend
        );
    }
    Ok(())
}

pub fn disarm_external_restore(name: &str) -> Result<()> {
    settings::secret::restore_marker_delete(name)?;
    Ok(())
}

pub type ProviderInstance = (String, std::collections::BTreeMap<String, String>);

pub fn list_provider_instances(conn: &Connection, provider: &str) -> Result<Vec<ProviderInstance>> {
    use std::collections::BTreeMap;
    let prefix = format!("{provider}.");
    let mut stmt =
        conn.prepare("SELECT name, backend FROM secrets WHERE name LIKE ?1 || '%' ORDER BY name")?;
    let rows = stmt.query_map(rusqlite::params![&prefix], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for row in rows {
        let (name, backend) = row?;
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let (instance, field) = match rest.split_once('.') {
            Some((i, f)) if !i.is_empty() && !f.is_empty() => (i, f),
            _ => continue,
        };
        if backend != "inline" {
            tracing::warn!(
                secret = %name, backend = %backend,
                "list_provider_instances skipping non-inline backend"
            );
            continue;
        }
        let Some(value) = settings::secret::get(&name)? else {
            continue;
        };
        out.entry(instance.to_owned())
            .or_default()
            .insert(field.to_owned(), value);
    }
    Ok(out.into_iter().collect())
}

pub(crate) const BACKEND_INLINE: &str = "inline";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Core,
    Plugin(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretAccessDenied {
    pub plugin: String,
    pub name: String,
    pub op: &'static str,
    pub why: String,
}

impl SecretAccessDenied {
    fn new(plugin: &str, op: &plugin_abi::SecretOp, why: impl Into<String>) -> Self {
        let denied = Self {
            plugin: plugin.to_owned(),
            name: op.subject().into_owned(),
            op: op.kind(),
            why: why.into(),
        };
        tracing::warn!(plugin = %denied.plugin, secret = %denied.name, op = denied.op, why = %denied.why, "secret access denied");
        denied
    }
}

impl std::fmt::Display for SecretAccessDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&contract::refusal::deny(
            &format!("secret.op/{}", self.op),
            &format!(
                "plugin '{}' may not touch '{}': {}",
                self.plugin, self.name, self.why
            ),
        ))
    }
}

impl std::error::Error for SecretAccessDenied {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretGrant {
    pub holder: String,
    pub secret_name: String,
    pub granted_by: String,
    pub created_at: String,
}

fn valid_principal(plugin: &str) -> bool {
    db::plugin_tables::validate_principal(plugin).is_ok()
}

fn in_namespace(name: &str, plugin: &str) -> bool {
    name == plugin
        || name
            .strip_prefix(plugin)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn has_grant(conn: &Connection, holder: &str, name: &str) -> Result<bool> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT 1 FROM secret_grants WHERE holder = ?1 AND secret_name = ?2",
            rusqlite::params![holder, name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn authorize(conn: &Connection, principal: &Principal, op: &plugin_abi::SecretOp) -> Result<()> {
    use plugin_abi::SecretOp;
    let Principal::Plugin(plugin) = principal else {
        return Ok(());
    };
    if !valid_principal(plugin) {
        return Err(SecretAccessDenied::new(plugin, op, "invalid principal").into());
    }
    let (name, readonly) = match op {
        SecretOp::Get { name } | SecretOp::Exists { name } => (name, true),
        SecretOp::Set { name, .. } | SecretOp::Delete { name } => (name, false),
        SecretOp::InstanceGet { instance, .. } => {
            return instances::ensure_own(conn, plugin, instance)?
                .map_err(|why| SecretAccessDenied::new(plugin, op, why).into());
        }
    };
    if in_namespace(name, plugin) || (readonly && has_grant(conn, plugin, name)?) {
        return Ok(());
    }
    Err(SecretAccessDenied::new(plugin, op, "outside its namespace and not granted").into())
}

pub fn grant(conn: &Connection, holder: &str, secret_name: &str, granted_by: &str) -> Result<bool> {
    let n = conn.execute(
        "INSERT INTO secret_grants (holder, secret_name, granted_by) VALUES (?1, ?2, ?3)
         ON CONFLICT(holder, secret_name) DO NOTHING",
        rusqlite::params![holder, secret_name, granted_by],
    )?;
    Ok(n > 0)
}

pub fn grant_checked(
    conn: &Connection,
    holder: &str,
    secret_name: &str,
    granted_by: &str,
) -> Result<bool> {
    if !valid_principal(holder) {
        anyhow::bail!("invalid holder plugin id '{holder}'");
    }
    if secret_name.is_empty()
        || secret_name.chars().any(|c| {
            matches!(c, '*' | '?' | '%' | '[' | ']') || c.is_whitespace() || c.is_control()
        })
    {
        anyhow::bail!("invalid secret name '{secret_name}': grants name one exact secret");
    }
    if in_namespace(secret_name, holder) {
        anyhow::bail!("'{holder}' already owns '{secret_name}'; a grant would be redundant");
    }
    if get(conn, secret_name)?.is_none() {
        anyhow::bail!("secret '{secret_name}' does not exist");
    }
    grant(conn, holder, secret_name, granted_by)
}

pub fn revoke_holder(conn: &Connection, holder: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("DELETE FROM secret_grants WHERE holder = ?1 RETURNING secret_name")?;
    let rows = stmt.query_map([holder], |row| row.get(0))?;
    let mut names = rows.collect::<rusqlite::Result<Vec<String>>>()?;
    names.sort();
    Ok(names)
}

pub fn revoke(conn: &Connection, holder: &str, secret_name: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM secret_grants WHERE holder = ?1 AND secret_name = ?2",
        rusqlite::params![holder, secret_name],
    )?;
    Ok(n > 0)
}

pub fn grant_user(
    conn: &Connection,
    user_id: &str,
    secret_name: &str,
    granted_by: &str,
) -> Result<bool> {
    if get(conn, secret_name)?.is_none() {
        anyhow::bail!("secret '{secret_name}' does not exist");
    }
    let n = conn.execute(
        "INSERT INTO secret_user_grants (user_id, secret_name, granted_by) VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id, secret_name) DO NOTHING",
        rusqlite::params![user_id, secret_name, granted_by],
    )?;
    Ok(n > 0)
}

pub fn revoke_user(conn: &Connection, user_id: &str, secret_name: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM secret_user_grants WHERE user_id = ?1 AND secret_name = ?2",
        rusqlite::params![user_id, secret_name],
    )?;
    Ok(n > 0)
}

pub fn list_user_grants(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, secret_name FROM secret_user_grants ORDER BY user_id, secret_name",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    utils::rows::collect_readable(rows).map_err(Into::into)
}

pub fn list_grants(conn: &Connection) -> Result<Vec<SecretGrant>> {
    let mut stmt = conn.prepare(
        "SELECT holder, secret_name, granted_by, created_at FROM secret_grants
         ORDER BY holder, secret_name",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(SecretGrant {
            holder: row.get(0)?,
            secret_name: row.get(1)?,
            granted_by: row.get(2)?,
            created_at: row.get(3)?,
        })
    })?;
    utils::rows::collect_readable(rows).map_err(Into::into)
}

pub fn exec_secret_op(
    conn: &Connection,
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<plugin_abi::SecretReply> {
    exec_secret_op_via(principal, op, &|f| f(conn))
}

enum Prepared {
    Reply(plugin_abi::SecretReply),
    External(SecretRecord),
    Reference(fleet_config::common::SecretRefDecl),
}

type ConnScope<'a> = &'a dyn Fn(&dyn Fn(&Connection) -> Result<Prepared>) -> Result<Prepared>;

fn exec_secret_op_via(
    principal: &Principal,
    op: &plugin_abi::SecretOp,
    with_conn: ConnScope<'_>,
) -> Result<plugin_abi::SecretReply> {
    let prepared = with_conn(&|conn| {
        authorize(conn, principal, op)?;
        prepare_secret_op(conn, principal, op)
    })?;
    match prepared {
        Prepared::Reply(reply) => {
            replicate_ref(op)?;
            Ok(reply)
        }
        Prepared::External(row) => {
            read_external(principal, &row.name, &row.backend, &row.ref_path).map(holding)
        }
        Prepared::Reference(reference) => {
            instances::read(principal, op, &reference, with_conn).map(holding)
        }
    }
}

const fn holding(value: String) -> plugin_abi::SecretReply {
    plugin_abi::SecretReply {
        value: Some(value),
        found: true,
    }
}

fn read_external(
    principal: &Principal,
    name: &str,
    backend: &str,
    ref_path: &str,
) -> Result<String> {
    let domain = authorize_vault_for(principal, backend, ref_path)?;
    utils::reactor::off_async_worker(|| {
        utils::reactor::block_on(holders::resolve(backend, ref_path, domain.as_ref()))
    })
    .map_err(|e| anyhow::anyhow!("secret '{name}' (backend '{backend}'): {e:#}"))
}

fn replicate_ref(op: &plugin_abi::SecretOp) -> Result<()> {
    match op {
        plugin_abi::SecretOp::Set {
            name, description, ..
        } => refs::publish(&refs::SecretLocation {
            name: name.clone(),
            backend: BACKEND_INLINE.to_owned(),
            ref_path: String::new(),
            description: description.clone(),
        }),
        plugin_abi::SecretOp::Get { .. }
        | plugin_abi::SecretOp::Exists { .. }
        | plugin_abi::SecretOp::Delete { .. }
        | plugin_abi::SecretOp::InstanceGet { .. } => Ok(()),
    }
}

fn authorize_vault_for(
    principal: &Principal,
    backend: &str,
    ref_path: &str,
) -> Result<Option<vault_policy::ToolDomain>> {
    let caller = match principal {
        Principal::Core => None,
        Principal::Plugin(plugin) => Some(plugin.parse::<vault_policy::ToolDomain>().map_err(|e| {
            contract::OrcaError::forbidden(format!(
                "plugin '{plugin}' is not a valid tool domain ({e}) and may not resolve vault secrets"
            ))
        })?),
    };
    let policies = vault_policy::load(backend)?;
    vault_policy::authorize(backend, &policies, ref_path, caller.as_ref())?;
    Ok(caller)
}

fn prepare_secret_op(
    conn: &Connection,
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<Prepared> {
    use plugin_abi::{SecretOp, SecretReply};
    let reply = match op {
        SecretOp::Get { name } => {
            let Some(row) = get(conn, name)? else {
                return Ok(Prepared::Reply(SecretReply::default()));
            };
            if row.backend != BACKEND_INLINE {
                return Ok(Prepared::External(row));
            }
            let value = read_inline_value(&row.name)?.ok_or_else(|| {
                anyhow::anyhow!("inline secret '{}' has no stored value", row.name)
            })?;
            holding(value)
        }
        SecretOp::Set {
            name,
            value,
            description,
        } => {
            upsert(conn, name, BACKEND_INLINE, "", description.as_deref())?;
            write_inline_value(conn, name, value)?;
            SecretReply::default()
        }
        SecretOp::Exists { name } => SecretReply {
            value: None,
            found: get(conn, name)?.is_some(),
        },
        SecretOp::Delete { name } => SecretReply {
            value: None,
            found: delete(conn, name)?,
        },
        SecretOp::InstanceGet { instance, key } => {
            let Principal::Plugin(plugin) = principal else {
                return Err(contract::OrcaError::forbidden(
                    "only the plugin that owns an instance may read its secrets",
                )
                .into());
            };
            let Some(reference) = instances::reference(conn, plugin, instance, key)? else {
                return Ok(Prepared::Reply(SecretReply::default()));
            };
            return Ok(Prepared::Reference(reference));
        }
    };
    Ok(Prepared::Reply(reply))
}

pub fn ensure_backend_registered(backend: &str) -> Result<()> {
    if backend == BACKEND_INLINE {
        return Ok(());
    }
    let mut registered: Vec<String> = contract::secrets_backend::providers()
        .iter()
        .map(|p| p.name().to_owned())
        .collect();
    if registered.iter().any(|n| n == backend) {
        return Ok(());
    }
    registered.sort();
    registered.insert(0, BACKEND_INLINE.to_owned());
    Err(anyhow::anyhow!(
        "secrets backend '{backend}' is not registered on this host; registered: {}",
        registered.join(", ")
    ))
}

pub async fn backend_capabilities(
    backend: &str,
) -> Result<contract::secrets_backend::BackendCapabilities> {
    if backend == BACKEND_INLINE {
        return Ok(contract::secrets_backend::BackendCapabilities::writable());
    }
    contract::secrets_backend::capabilities(backend).await
}

#[must_use]
pub fn sources() -> Vec<(String, contract::secrets_backend::BackendCapabilities)> {
    use contract::secrets_backend::{BackendCapabilities, cached_capabilities};
    let mut names: Vec<String> = contract::secrets_backend::providers()
        .iter()
        .map(|p| p.name().to_owned())
        .collect();
    names.sort();
    let external = names.into_iter().map(|name| {
        let capabilities = cached_capabilities(&name).unwrap_or_else(|| {
            BackendCapabilities::unknown("this source has not reported its capabilities yet")
        });
        (name, capabilities)
    });
    std::iter::once((BACKEND_INLINE.to_owned(), BackendCapabilities::writable()))
        .chain(external)
        .collect()
}

pub fn exec_secret_op_pooled(
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<plugin_abi::SecretReply> {
    exec_secret_op_via(principal, op, &|f| db::pool::with_pooled_or_open(f))
}

struct ScopedSecrets;

async fn scoped_value(record: &SecretRecord) -> Result<Option<String>> {
    if record.backend == BACKEND_INLINE {
        return read_inline_value(&record.name);
    }
    match contract::secrets_backend::resolve(&record.backend, &record.ref_path).await {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let stored = read_inline_value(&record.name)?;
            if stored.is_none() {
                return Err(e.context(format!(
                    "secret '{}' (backend '{}')",
                    record.name, record.backend
                )));
            }
            Ok(stored)
        }
    }
}

impl contract::secret_resolver::SecretResolver for ScopedSecrets {
    fn scoped<'a>(
        &'a self,
        scope: &'a str,
    ) -> contract::BoxFuture<'a, Result<Vec<(String, String)>>> {
        Box::pin(async move {
            let prefix = format!("{scope}.");
            let records = db::pool::Db::process().read(list)?;
            let mut values = Vec::new();
            for record in records {
                let Some(key) = record.name.strip_prefix(&prefix) else {
                    continue;
                };
                if let Some(value) = scoped_value(&record).await? {
                    values.push((key.to_owned(), value));
                }
            }
            Ok(values)
        })
    }
}

inventory::submit! {
    contract::secret_resolver::SecretResolverRegistration(&ScopedSecrets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    fn join_with_tier(conn: &Connection, secure: bool) {
        conn.execute(
            "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, ?1, 0)",
            rusqlite::params![i64::from(secure)],
        )
        .unwrap();
    }

    fn install_plugin(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO plugins (id, manifest_path) VALUES (?1, '/x')",
            rusqlite::params![id],
        )
        .unwrap();
    }

    #[test]
    fn insecure_member_holds_and_resolves_its_own_plugins_secrets() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, false);
        install_plugin(&conn, "opnsense");
        upsert(&conn, "opnsense.opnsense.api_key", "inline", "", None).unwrap();
        write_inline_value(&conn, "opnsense.opnsense.api_key", "k").unwrap();
        let reply = exec_secret_op(
            &conn,
            &Principal::Plugin("opnsense".into()),
            &plugin_abi::SecretOp::Get {
                name: "opnsense.opnsense.api_key".into(),
            },
        )
        .unwrap();
        assert_eq!(reply.value.as_deref(), Some("k"));
    }

    #[test]
    fn insecure_member_refuses_secrets_that_are_not_its_own() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, false);
        install_plugin(&conn, "opnsense");
        for name in [
            "proxmox.delta.api_token",
            "orca.github_token",
            "opnsense",
            "opnsense.",
            "Opnsense.main.key",
        ] {
            let err = upsert(&conn, name, "inline", "", None).unwrap_err();
            assert_eq!(
                err.downcast_ref::<contract::OrcaError>().map(|e| e.kind),
                Some(contract::ErrorKind::Forbidden),
                "{name}"
            );
            let err = err.to_string();
            assert!(err.contains("not owned by this member"), "{name}: {err}");
            assert!(write_inline_value(&conn, name, "v").is_err(), "{name}");
        }
        assert!(get(&conn, "proxmox.delta.api_token").unwrap().is_none());
        assert!(
            read_inline_value("proxmox.delta.api_token")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn insecure_member_owns_secrets_of_a_catalog_installed_plugin() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lidarr"), b"bin").unwrap();
        assert!(
            !owned_by_this_member(&conn, "lidarr.lidarr.api_key", Some(dir.path())).unwrap(),
            "an unsigned install owns nothing"
        );
        std::fs::write(dir.path().join("lidarr.minisig"), b"sig").unwrap();
        assert!(owned_by_this_member(&conn, "lidarr.lidarr.api_key", Some(dir.path())).unwrap());
        std::fs::write(dir.path().join("sonarr.minisig"), b"sig").unwrap();
        assert!(!owned_by_this_member(&conn, "sonarr.sonarr.api_key", Some(dir.path())).unwrap());
        assert!(!owned_by_this_member(&conn, "lidarr.lidarr.api_key", None).unwrap());
    }

    #[test]
    fn insecure_member_refuses_disabled_and_reserved_plugin_namespaces() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, false);
        install_plugin(&conn, "opnsense");
        conn.execute("UPDATE plugins SET enabled = 0 WHERE id = 'opnsense'", [])
            .unwrap();
        assert!(upsert(&conn, "opnsense.main.api_key", "inline", "", None).is_err());
        install_plugin(&conn, "orca");
        assert!(upsert(&conn, "orca.github_token", "inline", "", None).is_err());
    }

    #[test]
    fn a_member_that_left_the_mesh_is_not_gated() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, false);
        db::mesh::wipe_mesh_membership(&conn).unwrap();
        upsert(&conn, "orca.github_token", "inline", "", None).unwrap();
        write_inline_value(&conn, "orca.github_token", "t").unwrap();
    }

    #[test]
    fn secure_member_holds_other_members_secrets() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, true);
        upsert(&conn, "proxmox.delta.api_token", "inline", "", None).unwrap();
        write_inline_value(&conn, "proxmox.delta.api_token", "t").unwrap();
        assert_eq!(
            read_inline_value("proxmox.delta.api_token")
                .unwrap()
                .as_deref(),
            Some("t")
        );
    }

    #[test]
    fn restore_applies_previous_once_then_fails() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value(&conn, "app.pw", "one").unwrap();
        put_inline_value(&conn, "app.pw", "two").unwrap();
        assert_eq!(read_inline_value("app.pw").unwrap().as_deref(), Some("two"));
        restore_inline_value(&conn, "app.pw").unwrap();
        assert_eq!(read_inline_value("app.pw").unwrap().as_deref(), Some("one"));
        let err = restore_inline_value(&conn, "app.pw").unwrap_err();
        assert!(err.to_string().contains("no previous value"), "{err}");
        assert_eq!(read_inline_value("app.pw").unwrap().as_deref(), Some("one"));
        put_inline_value(&conn, "app.pw", "three").unwrap();
        assert!(delete(&conn, "app.pw").unwrap());
        assert!(settings::secret::previous_get("app.pw").unwrap().is_none());
    }

    #[test]
    fn upsert_clears_the_previous_value() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value(&conn, "app.pw", "one").unwrap();
        put_inline_value(&conn, "app.pw", "two").unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        assert!(settings::secret::previous_get("app.pw").unwrap().is_none());
        assert!(restore_inline_value(&conn, "app.pw").is_err());
    }

    #[test]
    fn writes_are_refused_on_a_non_secure_mesh_member() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value(&conn, "app.pw", "one").unwrap();
        put_inline_value(&conn, "app.pw", "two").unwrap();
        conn.execute(
            "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, 0, 0)",
            [],
        )
        .unwrap();
        assert!(ensure_write_allowed(&conn, "app.pw").is_err());
        assert!(put_inline_value(&conn, "app.pw", "x").is_err());
        assert!(restore_inline_value(&conn, "app.pw").is_err());
        assert!(upsert(&conn, "app.pw", "inline", "", None).is_err());
        assert!(delete(&conn, "app.pw").is_err());
        assert!(get(&conn, "app.pw").unwrap().is_some());
        assert_eq!(read_inline_value("app.pw").unwrap().as_deref(), Some("two"));
    }

    #[test]
    fn external_restore_is_armed_once_by_put_and_cleared_by_upsert_and_delete() {
        let conn = test_conn().unwrap();
        upsert(&conn, "ext", "fake-959", "fake://a", None).unwrap();
        let rec = get(&conn, "ext").unwrap().unwrap();
        assert!(ensure_external_restore_armed(&conn, &rec, "e1").is_err());
        arm_external_restore(&conn, &rec, "e1").unwrap();
        ensure_external_restore_armed(&conn, &rec, "e1").unwrap();
        assert!(ensure_external_restore_armed(&conn, &rec, "e2").is_err());
        disarm_external_restore("ext").unwrap();
        assert!(ensure_external_restore_armed(&conn, &rec, "e1").is_err());

        arm_external_restore(&conn, &rec, "e1").unwrap();
        upsert(&conn, "ext", "fake-959", "fake://b", None).unwrap();
        assert!(ensure_external_restore_armed(&conn, &rec, "e1").is_err());
        let moved = get(&conn, "ext").unwrap().unwrap();
        arm_external_restore(&conn, &rec, "e1").unwrap();
        assert!(ensure_external_restore_armed(&conn, &moved, "e1").is_err());

        arm_external_restore(&conn, &moved, "e1").unwrap();
        assert!(delete(&conn, "ext").unwrap());
        assert!(
            settings::secret::restore_marker_get("ext")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn upsert_rejects_names_outside_the_allowed_charset() {
        let conn = test_conn().unwrap();
        for bad in ["x#restore", "x#previous", "", "a b", "a/b", "a:b"] {
            assert!(upsert(&conn, bad, "inline", "", None).is_err(), "{bad:?}");
        }
        for good in ["proxmox.delta.api_url", "A-z_0.9"] {
            upsert(&conn, good, "inline", "", None).unwrap();
        }
    }

    #[test]
    fn restore_without_a_previous_value_errors() {
        let conn = test_conn().unwrap();
        upsert(&conn, "fresh", "inline", "", None).unwrap();
        put_inline_value(&conn, "fresh", "first").unwrap();
        let err = restore_inline_value(&conn, "fresh").unwrap_err();
        assert!(err.to_string().contains("no previous value"), "{err}");
    }

    #[test]
    fn checked_grant_allows_holder_read_until_revoked() {
        let conn = test_conn().unwrap();
        upsert(&conn, "gitea.api.token", "inline", "", None).unwrap();
        write_inline_value(&conn, "gitea.api.token", "tok").unwrap();
        let holder = Principal::Plugin("mylar".into());
        let op = plugin_abi::SecretOp::Get {
            name: "gitea.api.token".into(),
        };
        assert!(exec_secret_op(&conn, &holder, &op).is_err());
        assert!(grant_checked(&conn, "mylar", "gitea.api.token", "alice").unwrap());
        let reply = exec_secret_op(&conn, &holder, &op).unwrap();
        assert_eq!(reply.value.as_deref(), Some("tok"));
        assert_eq!(list_grants(&conn).unwrap()[0].granted_by, "alice");
        assert!(revoke(&conn, "mylar", "gitea.api.token").unwrap());
        assert!(exec_secret_op(&conn, &holder, &op).is_err());
    }

    struct FakeBackend;

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for FakeBackend {
        fn name(&self) -> &'static str {
            "fake-959"
        }

        async fn resolve(&self, ref_path: &str) -> Result<String> {
            match ref_path {
                "fake://vault/item/credential" => Ok("resolved".into()),
                _ => Err(anyhow::anyhow!("unknown ref")),
            }
        }
    }

    #[test]
    fn get_resolves_external_backend_for_granted_holder() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let conn = test_conn().unwrap();
        upsert(
            &conn,
            "pve.token",
            "fake-959",
            "fake://vault/item/credential",
            None,
        )
        .unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "pve.token".into(),
        };
        let holder = Principal::Plugin("proxmox".into());
        assert!(exec_secret_op(&conn, &holder, &op).is_err());
        assert!(grant_checked(&conn, "proxmox", "pve.token", "a").unwrap());
        let reply = exec_secret_op(&conn, &holder, &op).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
        assert!(reply.found);
        assert_eq!(read_inline_value("pve.token").unwrap(), None);
    }

    #[test]
    fn moving_a_secret_off_inline_purges_its_stored_value() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.tok", BACKEND_INLINE, "", None).unwrap();
        put_inline_value(&conn, "app.tok", "one").unwrap();
        put_inline_value(&conn, "app.tok", "two").unwrap();
        upsert(
            &conn,
            "app.tok",
            "fake-959",
            "fake://vault/item/credential",
            None,
        )
        .unwrap();
        assert_eq!(read_inline_value("app.tok").unwrap(), None);
        assert!(restore_inline_value(&conn, "app.tok").is_err());
    }

    #[tokio::test]
    async fn sources_answer_from_the_capability_cache() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        contract::secrets_backend::capabilities("fake-959")
            .await
            .unwrap();
        let listed = sources();
        assert_eq!(listed[0].0, BACKEND_INLINE);
        let fake = listed
            .into_iter()
            .find(|(name, _)| name == "fake-959")
            .map(|(_, capabilities)| capabilities);
        assert_eq!(
            fake,
            Some(contract::secrets_backend::BackendCapabilities::read_only())
        );
    }

    #[test]
    fn ensure_backend_registered_rejects_unknown_and_lists_registered() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        assert!(ensure_backend_registered("inline").is_ok());
        assert!(ensure_backend_registered("fake-959").is_ok());
        let err = ensure_backend_registered("op").unwrap_err().to_string();
        assert!(err.contains("'op'"), "{err}");
        assert!(err.contains("inline") && err.contains("fake-959"), "{err}");
    }

    #[test]
    fn get_errors_for_unregistered_or_failing_backend() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let conn = test_conn().unwrap();
        upsert(&conn, "a.tok", "absent-959", "x://y", None).unwrap();
        upsert(&conn, "b.tok", "fake-959", "fake://other", None).unwrap();
        for name in ["a.tok", "b.tok"] {
            let op = plugin_abi::SecretOp::Get { name: name.into() };
            let err = exec_secret_op(&conn, &Principal::Core, &op).unwrap_err();
            assert!(format!("{err:#}").contains(name));
        }
    }

    #[tokio::test]
    async fn get_resolves_from_inside_a_runtime() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let conn = test_conn().unwrap();
        upsert(
            &conn,
            "c.tok",
            "fake-959",
            "fake://vault/item/credential",
            None,
        )
        .unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "c.tok".into(),
        };
        let reply = exec_secret_op(&conn, &Principal::Core, &op).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn get_resolves_from_inside_a_multi_thread_runtime() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let conn = test_conn().unwrap();
        upsert(
            &conn,
            "d.tok",
            "fake-959",
            "fake://vault/item/credential",
            None,
        )
        .unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "d.tok".into(),
        };
        let reply = exec_secret_op(&conn, &Principal::Core, &op).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
    }

    static ONE_CONN: std::sync::LazyLock<std::sync::Mutex<Connection>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(test_conn().unwrap()));

    struct CallsBackIntoDb;

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for CallsBackIntoDb {
        fn name(&self) -> &'static str {
            "callback-db"
        }

        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            let conn = ONE_CONN.lock().unwrap();
            Ok(list(&conn)?.len().to_string())
        }
    }

    #[test]
    fn external_resolve_runs_after_the_connection_is_released() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(CallsBackIntoDb)).unwrap();
        upsert(
            &ONE_CONN.lock().unwrap(),
            "cb.tok",
            "callback-db",
            "x://y",
            None,
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let op = plugin_abi::SecretOp::Get {
                name: "cb.tok".into(),
            };
            let reply =
                exec_secret_op_via(&Principal::Core, &op, &|f| f(&ONE_CONN.lock().unwrap()));
            tx.send(reply.map(|r| r.value)).unwrap();
        });
        let value = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("resolve deadlocked holding the connection")
            .unwrap();
        assert_eq!(value.as_deref(), Some("1"));
    }

    #[test]
    fn deleting_a_secret_drops_its_grants() {
        let conn = test_conn().unwrap();
        upsert(&conn, "anthropic_api_key", "inline", "", None).unwrap();
        assert!(grant_checked(&conn, "mylar", "anthropic_api_key", "a").unwrap());
        assert!(delete(&conn, "anthropic_api_key").unwrap());
        upsert(&conn, "anthropic_api_key", "inline", "", None).unwrap();
        assert_eq!(list_grants(&conn).unwrap(), Vec::<SecretGrant>::new());
    }

    #[test]
    fn checked_grant_refuses_missing_redundant_and_invalid() {
        let conn = test_conn().unwrap();
        upsert(&conn, "gitea.api.token", "inline", "", None).unwrap();
        assert!(grant_checked(&conn, "mylar", "nope.token", "a").is_err());
        assert!(grant_checked(&conn, "gitea", "gitea.api.token", "a").is_err());
        assert!(grant_checked(&conn, "Bad Id", "gitea.api.token", "a").is_err());
        assert!(upsert(&conn, "gitea.*", "inline", "", None).is_err());
        assert!(grant_checked(&conn, "mylar", "gitea.*", "a").is_err());
        assert!(grant_checked(&conn, "mylar", "gitea.%", "a").is_err());
        assert!(grant_checked(&conn, "mylar", "", "a").is_err());
        assert_eq!(list_grants(&conn).unwrap(), Vec::<SecretGrant>::new());
    }

    #[test]
    fn upsert_and_get_round_trip() {
        let conn = test_conn().unwrap();
        assert!(get(&conn, "github_token").unwrap().is_none());

        let created = upsert(
            &conn,
            "github_token",
            "inline",
            "",
            Some("PAT for releases"),
        )
        .unwrap();
        assert!(created, "first insert should report created");

        let r = get(&conn, "github_token").unwrap().unwrap();
        assert_eq!(r.name, "github_token");
        assert_eq!(r.backend, "inline");
        assert_eq!(r.description.as_deref(), Some("PAT for releases"));

        let id = id_of(&conn, "github_token").unwrap().unwrap();
        assert_eq!(
            name_of(&conn, id.as_str()).unwrap().as_deref(),
            Some("github_token")
        );
        let created = upsert(&conn, "github_token", "inline", "", Some("rotated")).unwrap();
        assert!(!created);
        assert_eq!(id_of(&conn, "github_token").unwrap(), Some(id));
        let r = get(&conn, "github_token").unwrap().unwrap();
        assert_eq!(r.description.as_deref(), Some("rotated"));
    }

    #[test]
    fn a_row_without_an_id_gets_one_and_still_resolves_by_name() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO secrets (name, backend) VALUES ('legacy.token', 'inline')",
            [],
        )
        .unwrap();
        assert!(id_of(&conn, "legacy.token").unwrap().is_none());
        assert_eq!(assign_missing_ids(&conn).unwrap(), 1);
        let id = id_of(&conn, "legacy.token").unwrap().unwrap();
        assert_eq!(assign_missing_ids(&conn).unwrap(), 0);
        assert_eq!(id_of(&conn, "legacy.token").unwrap(), Some(id));
        assert_eq!(
            get(&conn, "legacy.token").unwrap().unwrap().backend,
            "inline"
        );
        assert_eq!(ids(&conn).unwrap().len(), 1);
    }

    #[test]
    fn list_returns_sorted() {
        let conn = test_conn().unwrap();
        upsert(&conn, "zeta", "inline", "", None).unwrap();
        upsert(&conn, "alpha", "inline", "", None).unwrap();
        upsert(&conn, "mike", "inline", "", None).unwrap();
        let names: Vec<_> = list(&conn).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["alpha", "mike", "zeta"]);
    }

    #[test]
    fn delete_removes_inline_value_too() {
        let conn = test_conn().unwrap();
        upsert(&conn, "k", "inline", "", None).unwrap();
        write_inline_value(&conn, "k", "v").unwrap();
        assert_eq!(read_inline_value("k").unwrap().as_deref(), Some("v"));

        let removed = delete(&conn, "k").unwrap();
        assert!(removed);
        assert!(get(&conn, "k").unwrap().is_none());
        assert!(read_inline_value("k").unwrap().is_none());
    }

    #[test]
    fn list_provider_instances_groups_by_instance() {
        let conn = test_conn().unwrap();
        upsert(&conn, "proxmox.delta.api_url", "inline", "", None).unwrap();
        write_inline_value(&conn, "proxmox.delta.api_url", "https://delta:8006").unwrap();
        upsert(&conn, "proxmox.delta.api_token", "inline", "", None).unwrap();
        write_inline_value(&conn, "proxmox.delta.api_token", "tok-a").unwrap();
        upsert(&conn, "proxmox.lab.api_url", "inline", "", None).unwrap();
        write_inline_value(&conn, "proxmox.lab.api_url", "https://lab:8006").unwrap();
        upsert(&conn, "unrelated", "inline", "", None).unwrap();
        write_inline_value(&conn, "unrelated", "x").unwrap();

        let instances = list_provider_instances(&conn, "proxmox").unwrap();
        assert_eq!(instances.len(), 2);
        let delta = &instances.iter().find(|(i, _)| i == "delta").unwrap().1;
        assert_eq!(
            delta.get("api_url").map(String::as_str),
            Some("https://delta:8006")
        );
        assert_eq!(delta.get("api_token").map(String::as_str), Some("tok-a"));
        let lab = &instances.iter().find(|(i, _)| i == "lab").unwrap().1;
        assert_eq!(
            lab.get("api_url").map(String::as_str),
            Some("https://lab:8006")
        );
        assert!(lab.get("api_token").is_none());
    }

    #[test]
    fn list_provider_instances_skips_flat_legacy_keys() {
        let conn = test_conn().unwrap();
        upsert(&conn, "github_token", "inline", "", None).unwrap();
        write_inline_value(&conn, "github_token", "tok").unwrap();
        assert_eq!(
            list_provider_instances(&conn, "github").unwrap(),
            Vec::<ProviderInstance>::new()
        );
        assert_eq!(
            list_provider_instances(&conn, "github_token").unwrap(),
            Vec::<ProviderInstance>::new()
        );
    }

    #[test]
    fn delete_missing_returns_false() {
        let conn = test_conn().unwrap();
        assert!(!delete(&conn, "nope").unwrap());
    }

    fn plugin(name: &str) -> Principal {
        Principal::Plugin(name.to_owned())
    }

    fn seed(conn: &Connection, name: &str, value: &str) {
        upsert(conn, name, "inline", "", None).unwrap();
        write_inline_value(conn, name, value).unwrap();
    }

    fn get_op(name: &str) -> plugin_abi::SecretOp {
        plugin_abi::SecretOp::Get {
            name: name.to_owned(),
        }
    }

    fn denied(r: Result<plugin_abi::SecretReply>) -> bool {
        r.unwrap_err()
            .downcast_ref::<SecretAccessDenied>()
            .is_some()
    }

    #[test]
    fn plugin_reads_own_namespace() {
        let conn = test_conn().unwrap();
        seed(&conn, "s3.main.key", "v");
        let r = exec_secret_op(&conn, &plugin("s3"), &get_op("s3.main.key")).unwrap();
        assert_eq!(r.value.as_deref(), Some("v"));
    }

    #[test]
    fn plugin_reads_granted_ref() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.token", "t");
        assert!(grant(&conn, "zot", "gitea.token", "operator").unwrap());
        let r = exec_secret_op(&conn, &plugin("zot"), &get_op("gitea.token")).unwrap();
        assert_eq!(r.value.as_deref(), Some("t"));
        let del = plugin_abi::SecretOp::Delete {
            name: "gitea.token".to_owned(),
        };
        assert!(denied(exec_secret_op(&conn, &plugin("zot"), &del)));
    }

    #[test]
    fn plugin_denied_other_plugins_secret() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.token", "t");
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("zot"),
            &get_op("gitea.token")
        )));
    }

    #[test]
    fn lookalike_prefix_denied() {
        let conn = test_conn().unwrap();
        seed(&conn, "s3x.main.key", "v");
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("s3"),
            &get_op("s3x.main.key")
        )));
    }

    #[test]
    fn revoke_removes_access() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.token", "t");
        grant(&conn, "zot", "gitea.token", "operator").unwrap();
        assert!(revoke(&conn, "zot", "gitea.token").unwrap());
        assert_eq!(list_grants(&conn).unwrap(), Vec::<SecretGrant>::new());
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("zot"),
            &get_op("gitea.token")
        )));
    }

    #[test]
    fn core_principal_unrestricted() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.token", "t");
        let r = exec_secret_op(&conn, &Principal::Core, &get_op("gitea.token")).unwrap();
        assert_eq!(r.value.as_deref(), Some("t"));
    }

    #[test]
    fn principal_rules_match_db() {
        assert!(valid_principal("calibre-web"));
        assert!(!valid_principal("calibre_web"));
        assert!(!valid_principal("a--b"));
    }

    #[test]
    fn invalid_principal_denied() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.home.token", "t");
        seed(&conn, ".x", "t");
        for p in ["", "gitea.home", "Gitea", "gitea.", ".", "g\u{e9}"] {
            assert!(denied(exec_secret_op(&conn, &plugin(p), &get_op(p))), "{p}");
        }
        assert!(denied(exec_secret_op(&conn, &plugin(""), &get_op(".x"))));
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("gitea.home"),
            &get_op("gitea.home.token")
        )));
    }

    #[test]
    fn grant_does_not_permit_writes_or_exists_leak_beyond_grant() {
        let conn = test_conn().unwrap();
        seed(&conn, "gitea.token", "t");
        grant(&conn, "zot", "gitea.token", "operator").unwrap();
        let set = plugin_abi::SecretOp::Set {
            name: "gitea.token".to_owned(),
            value: "x".to_owned(),
            description: None,
        };
        assert!(denied(exec_secret_op(&conn, &plugin("zot"), &set)));
        let exists = plugin_abi::SecretOp::Exists {
            name: "gitea.other".to_owned(),
        };
        assert!(denied(exec_secret_op(&conn, &plugin("zot"), &exists)));
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("zot"),
            &get_op("gitea.token.")
        )));
    }
}
