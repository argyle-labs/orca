pub mod plugin_columns;
pub mod plugin_credentials;
pub mod ref_allowlist;
pub mod resolve_cache;

use anyhow::Result;
use db::settings;
use rusqlite::Connection;

pub use plugin_abi::CredentialRef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRecord {
    pub name: String,
    pub backend: String,
    pub ref_path: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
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
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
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
        "INSERT INTO secrets (name, backend, ref_path, description, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4,
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(name) DO UPDATE SET
             backend     = excluded.backend,
             ref_path    = excluded.ref_path,
             description = excluded.description,
             updated_at  = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![name, backend, ref_path, description],
    )?;
    clear_restore_state(conn, name)?;
    if backend == BACKEND_INLINE {
        settings::secret_bound_by_delete(conn, name)?;
    } else {
        settings::secret_bound_by_set(conn, name, BOUND_BY_CORE)?;
    }
    resolve_cache::invalidate(name);
    Ok(!existed)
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
        if r.backend == "inline" {
            let _ = settings::secret_delete(conn, name)?;
        }
        clear_restore_state(conn, name)?;
        settings::secret_bound_by_delete(conn, name)?;
        resolve_cache::invalidate(name);
    }
    Ok(removed)
}

pub fn read_inline_value(conn: &Connection, name: &str) -> Result<Option<String>> {
    settings::secret_get(conn, name)
}

pub fn write_inline_value(conn: &Connection, name: &str, value: &str) -> Result<()> {
    ensure_plaintext_allowed(conn, name)?;
    write_inline_value_as_admin(conn, name, value)
}

pub fn write_inline_value_as_admin(conn: &Connection, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    settings::secret_set(conn, name, value)
}

fn clear_restore_state(conn: &Connection, name: &str) -> Result<()> {
    settings::secret_previous_delete(conn, name)?;
    settings::secret_restore_marker_delete(conn, name)?;
    settings::secret_migrated_at_delete(conn, name)?;
    settings::secret_migrated_value_delete(conn, name)?;
    Ok(())
}

pub fn put_inline_value(conn: &Connection, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    match read_inline_value(conn, name)? {
        Some(old) => settings::secret_previous_set(conn, name, &old)?,
        None => {
            settings::secret_previous_delete(conn, name)?;
        }
    }
    settings::secret_set(conn, name, value)
}

pub fn restore_inline_value(conn: &Connection, name: &str) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    let previous = settings::secret_previous_get(conn, name)?
        .ok_or_else(|| anyhow::anyhow!("inline secret '{name}' has no previous value"))?;
    settings::secret_previous_delete(conn, name)?;
    settings::secret_set(conn, name, &previous)
}

fn restore_marker(record: &SecretRecord, epoch: &str) -> String {
    format!("{}\n{}\n{epoch}", record.backend, record.ref_path)
}

pub fn arm_external_restore(conn: &Connection, record: &SecretRecord, epoch: &str) -> Result<()> {
    ensure_write_allowed(conn, &record.name)?;
    resolve_cache::invalidate(&record.name);
    settings::secret_restore_marker_set(conn, &record.name, &restore_marker(record, epoch))
}

pub fn ensure_external_restore_armed(
    conn: &Connection,
    record: &SecretRecord,
    epoch: &str,
) -> Result<()> {
    ensure_write_allowed(conn, &record.name)?;
    if settings::secret_restore_marker_get(conn, &record.name)?.as_deref()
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

pub fn disarm_external_restore(conn: &Connection, name: &str) -> Result<()> {
    resolve_cache::invalidate(name);
    settings::secret_restore_marker_delete(conn, name)?;
    Ok(())
}

pub const MIGRATION_RESTORE_WINDOW_SECS: u64 = 7 * 24 * 60 * 60;

pub fn retain_migrated_value(
    conn: &Connection,
    name: &str,
    inline_value: &str,
    now_secs: u64,
) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    settings::secret_migrated_value_set(conn, name, inline_value)?;
    settings::secret_migrated_at_set(conn, name, now_secs)
}

fn migrated_within_window(conn: &Connection, name: &str, now_secs: u64) -> Result<Option<bool>> {
    let Some(at) = settings::secret_migrated_at_get(conn, name)? else {
        return Ok(None);
    };
    let at: u64 = at
        .parse()
        .map_err(|_| anyhow::anyhow!("secret '{name}' has a malformed migration marker"))?;
    Ok(Some(
        now_secs.saturating_sub(at) < MIGRATION_RESTORE_WINDOW_SECS,
    ))
}

pub fn restore_migrated_value(conn: &Connection, name: &str, now_secs: u64) -> Result<()> {
    ensure_write_allowed(conn, name)?;
    if migrated_within_window(conn, name, now_secs)? != Some(true) {
        anyhow::bail!("secret '{name}' has no migrated value inside its restore window");
    }
    let kept = settings::secret_migrated_value_get(conn, name)?
        .ok_or_else(|| anyhow::anyhow!("secret '{name}' kept no value from its migration"))?;
    let description = get(conn, name)?.and_then(|r| r.description);
    upsert(conn, name, BACKEND_INLINE, "", description.as_deref())?;
    settings::secret_set(conn, name, &kept)
}

pub fn expire_migrated_values(conn: &Connection, now_secs: u64) -> Result<Vec<String>> {
    let mut expired = Vec::new();
    for record in list(conn)? {
        if migrated_within_window(conn, &record.name, now_secs)? == Some(false) {
            settings::secret_migrated_value_delete(conn, &record.name)?;
            settings::secret_migrated_at_delete(conn, &record.name)?;
            expired.push(record.name);
        }
    }
    Ok(expired)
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
        let Some(value) = settings::secret_get(conn, &name)? else {
            continue;
        };
        out.entry(instance.to_owned())
            .or_default()
            .insert(field.to_owned(), value);
    }
    Ok(out.into_iter().collect())
}

pub(crate) const BACKEND_INLINE: &str = "inline";

const BOUND_BY_CORE: &str = "core";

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
}

impl std::fmt::Display for SecretAccessDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&contract::refusal::deny(
            &format!("secret.op/{}", self.op),
            &format!(
                "plugin '{}' may not touch '{}': outside its namespace and not granted",
                self.plugin, self.name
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
    let name = op.name();
    if !valid_principal(plugin) {
        tracing::warn!(plugin = %plugin, secret = %name, op = op.kind(), "secret access denied: invalid principal");
        return Err(SecretAccessDenied {
            plugin: plugin.clone(),
            name: name.to_owned(),
            op: op.kind(),
        }
        .into());
    }
    if in_namespace(name, plugin) {
        return Ok(());
    }
    let readonly = matches!(op, SecretOp::Get { .. } | SecretOp::Exists { .. });
    if readonly && has_grant(conn, plugin, name)? {
        return Ok(());
    }
    tracing::warn!(plugin = %plugin, secret = %name, op = op.kind(), "secret access denied");
    Err(SecretAccessDenied {
        plugin: plugin.clone(),
        name: name.to_owned(),
        op: op.kind(),
    }
    .into())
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
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn exec_secret_op(
    conn: &Connection,
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<plugin_abi::SecretReply> {
    exec_secret_op_via(principal, op, |f| f(conn))
}

enum Prepared {
    Reply(plugin_abi::SecretReply),
    External {
        row: SecretRecord,
        bound_by: Principal,
        allowlist: Vec<String>,
    },
    Bind {
        name: String,
        reference: CredentialRef,
        description: Option<String>,
    },
}

fn exec_secret_op_via(
    principal: &Principal,
    op: &plugin_abi::SecretOp,
    with_conn: impl Fn(&dyn Fn(&Connection) -> Result<Prepared>) -> Result<Prepared>,
) -> Result<plugin_abi::SecretReply> {
    let prepared = with_conn(&|conn| {
        authorize(conn, principal, op)?;
        prepare_secret_op(conn, op)
    })?;
    match prepared {
        Prepared::Reply(reply) => Ok(reply),
        Prepared::External {
            row,
            bound_by,
            allowlist,
        } => {
            if let Some(value) = resolve_cache::lookup(&row) {
                return Ok(found_reply(&value));
            }
            let value = utils::reactor::off_async_worker(|| {
                utils::reactor::block_on(async {
                    if matches!(bound_by, Principal::Plugin(_)) {
                        let scope =
                            contract::secrets_backend::ref_scope(&row.backend, &row.ref_path)
                                .await?;
                        ensure_ref_permitted(
                            &bound_by,
                            &row.backend,
                            &allowlist,
                            &row.ref_path,
                            &scope,
                        )?;
                    }
                    contract::secrets_backend::resolve(&row.backend, &row.ref_path)
                        .await
                        .map(utils::secret::Secret::new)
                })
            })
            .map_err(|e| {
                anyhow::anyhow!("secret '{}' (backend '{}'): {e:#}", row.name, row.backend)
            })?;
            resolve_cache::remember(&row, &value);
            Ok(found_reply(&value))
        }
        Prepared::Bind {
            name,
            reference,
            description,
        } => {
            let (backend, scope) = backend_accepting(&reference)
                .map_err(|e| anyhow::anyhow!("secret '{name}': {e:#}"))?;
            with_conn(&|conn| {
                let allowlist = allowlist(conn, &backend)?;
                ensure_ref_permitted(principal, &backend, &allowlist, reference.as_str(), &scope)?;
                bind(conn, &name, &backend, &reference, description.as_deref())?;
                if let Principal::Plugin(plugin) = principal {
                    settings::secret_bound_by_set(conn, &name, plugin)?;
                }
                Ok(Prepared::Reply(plugin_abi::SecretReply::default()))
            })?;
            Ok(plugin_abi::SecretReply::default())
        }
    }
}

fn found_reply(value: &utils::secret::Secret<String>) -> plugin_abi::SecretReply {
    plugin_abi::SecretReply {
        value: Some(value.expose_secret().clone()),
        found: true,
    }
}

fn backend_accepting(reference: &CredentialRef) -> Result<(String, Vec<String>)> {
    utils::reactor::off_async_worker(|| {
        utils::reactor::block_on(async {
            let backend = contract::secrets_backend::find_by_scheme(reference.scheme()).await?;
            let scope = backend.ref_scope(reference.as_str()).await?;
            Ok((backend.name().to_owned(), scope))
        })
    })
}

fn allowlist(conn: &Connection, backend: &str) -> Result<Vec<String>> {
    let raw = settings::get(conn, &ref_allowlist::setting(backend))?.unwrap_or_default();
    Ok(ref_allowlist::parse(&raw))
}

fn ensure_ref_permitted(
    bound_by: &Principal,
    backend: &str,
    allowlist: &[String],
    ref_path: &str,
    scope: &[String],
) -> Result<()> {
    if !ref_allowlist::allows(allowlist, scope) {
        return Err(contract::OrcaError::forbidden(format!(
            "'{ref_path}' is outside the allowed refs for backend '{backend}'; an admin adds '{}' \
             with `orca secrets allowed-refs update --backend {backend}`",
            scope.join("/")
        ))
        .into());
    }
    let Principal::Plugin(plugin) = bound_by else {
        return Ok(());
    };
    if scope.last().is_some_and(|item| in_namespace(item, plugin)) {
        return Ok(());
    }
    Err(contract::OrcaError::forbidden(format!(
        "plugin '{plugin}' may only bind refs to its own items; '{ref_path}' names item '{}', \
         so an admin must bind it",
        scope.last().map_or("", String::as_str)
    ))
    .into())
}

fn bound_by(conn: &Connection, name: &str) -> Result<Principal> {
    Ok(match settings::secret_bound_by_get(conn, name)? {
        Some(p) if p == BOUND_BY_CORE => Principal::Core,
        Some(p) => Principal::Plugin(p),
        None => name
            .split_once('.')
            .map(|(owner, _)| owner)
            .filter(|owner| {
                valid_principal(owner) && !contract::plugin::is_reserved_plugin_id(owner)
            })
            .map_or(Principal::Core, |owner| Principal::Plugin(owner.to_owned())),
    })
}

pub fn bind(
    conn: &Connection,
    name: &str,
    backend: &str,
    reference: &CredentialRef,
    description: Option<&str>,
) -> Result<bool> {
    let created = upsert(conn, name, backend, reference.as_str(), description)?;
    settings::secret_delete(conn, name)?;
    Ok(created)
}

fn prepare_secret_op(conn: &Connection, op: &plugin_abi::SecretOp) -> Result<Prepared> {
    use plugin_abi::{SecretOp, SecretReply};
    let reply = match op {
        SecretOp::Get { name } => {
            let Some(row) = get(conn, name)? else {
                return Ok(Prepared::Reply(SecretReply::default()));
            };
            if row.backend != BACKEND_INLINE {
                return Ok(Prepared::External {
                    bound_by: bound_by(conn, &row.name)?,
                    allowlist: allowlist(conn, &row.backend)?,
                    row,
                });
            }
            let value = read_inline_value(conn, &row.name)?.ok_or_else(|| {
                anyhow::anyhow!("inline secret '{}' has no stored value", row.name)
            })?;
            SecretReply {
                value: Some(value),
                found: true,
            }
        }
        SecretOp::Set {
            name,
            value,
            description,
        } => {
            write_inline_value(conn, name, value)?;
            upsert(conn, name, BACKEND_INLINE, "", description.as_deref())?;
            SecretReply::default()
        }
        SecretOp::Bind {
            name,
            reference,
            description,
        } => {
            return Ok(Prepared::Bind {
                name: name.clone(),
                reference: reference.clone(),
                description: description.clone(),
            });
        }
        SecretOp::Exists { name } => SecretReply {
            value: None,
            found: get(conn, name)?.is_some(),
        },
        SecretOp::Delete { name } => SecretReply {
            value: None,
            found: delete(conn, name)?,
        },
    };
    Ok(Prepared::Reply(reply))
}

fn ensure_plaintext_allowed(conn: &Connection, name: &str) -> Result<()> {
    let scope: Vec<String> = name.split('.').map(str::to_owned).collect();
    if ref_allowlist::allows(&allowlist(conn, BACKEND_INLINE)?, &scope) {
        return Ok(());
    }
    Err(contract::OrcaError::invalid(format!(
        "secret '{name}' takes a <scheme>://... reference, not a plaintext value; \
         to bootstrap it inline an admin adds '{}' with \
         `orca secrets allowed-refs update --backend {BACKEND_INLINE}`",
        scope.join("/")
    ))
    .into())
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

pub fn exec_secret_op_pooled(
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<plugin_abi::SecretReply> {
    exec_secret_op_via(principal, op, |f| db::pool::with_pooled_or_open(f))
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
        write_inline_value_as_admin(&conn, "opnsense.opnsense.api_key", "k").unwrap();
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
            read_inline_value(&conn, "proxmox.delta.api_token")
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
        write_inline_value_as_admin(&conn, "orca.github_token", "t").unwrap();
    }

    #[test]
    fn secure_member_holds_other_members_secrets() {
        let conn = test_conn().unwrap();
        join_with_tier(&conn, true);
        upsert(&conn, "proxmox.delta.api_token", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "proxmox.delta.api_token", "t").unwrap();
        assert_eq!(
            read_inline_value(&conn, "proxmox.delta.api_token")
                .unwrap()
                .as_deref(),
            Some("t")
        );
    }

    #[test]
    fn restore_applies_previous_once_then_fails() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "app.pw", "one").unwrap();
        put_inline_value(&conn, "app.pw", "two").unwrap();
        assert_eq!(
            read_inline_value(&conn, "app.pw").unwrap().as_deref(),
            Some("two")
        );
        restore_inline_value(&conn, "app.pw").unwrap();
        assert_eq!(
            read_inline_value(&conn, "app.pw").unwrap().as_deref(),
            Some("one")
        );
        let err = restore_inline_value(&conn, "app.pw").unwrap_err();
        assert!(err.to_string().contains("no previous value"), "{err}");
        assert_eq!(
            read_inline_value(&conn, "app.pw").unwrap().as_deref(),
            Some("one")
        );
        put_inline_value(&conn, "app.pw", "three").unwrap();
        assert!(delete(&conn, "app.pw").unwrap());
        assert!(
            settings::secret_previous_get(&conn, "app.pw")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn upsert_clears_the_previous_value() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "app.pw", "one").unwrap();
        put_inline_value(&conn, "app.pw", "two").unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        assert!(
            settings::secret_previous_get(&conn, "app.pw")
                .unwrap()
                .is_none()
        );
        assert!(restore_inline_value(&conn, "app.pw").is_err());
    }

    #[test]
    fn writes_are_refused_on_a_non_secure_mesh_member() {
        let conn = test_conn().unwrap();
        upsert(&conn, "app.pw", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "app.pw", "one").unwrap();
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
        assert_eq!(
            read_inline_value(&conn, "app.pw").unwrap().as_deref(),
            Some("two")
        );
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
        disarm_external_restore(&conn, "ext").unwrap();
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
            settings::secret_restore_marker_get(&conn, "ext")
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
        write_inline_value_as_admin(&conn, "gitea.api.token", "tok").unwrap();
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
        assert_eq!(read_inline_value(&conn, "pve.token").unwrap(), None);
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
            let reply = exec_secret_op_via(&Principal::Core, &op, |f| f(&ONE_CONN.lock().unwrap()));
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

        let created = upsert(&conn, "github_token", "inline", "", Some("rotated")).unwrap();
        assert!(!created);
        let r = get(&conn, "github_token").unwrap().unwrap();
        assert_eq!(r.description.as_deref(), Some("rotated"));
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
        write_inline_value_as_admin(&conn, "k", "v").unwrap();
        assert_eq!(read_inline_value(&conn, "k").unwrap().as_deref(), Some("v"));

        let removed = delete(&conn, "k").unwrap();
        assert!(removed);
        assert!(get(&conn, "k").unwrap().is_none());
        assert!(read_inline_value(&conn, "k").unwrap().is_none());
    }

    #[test]
    fn list_provider_instances_groups_by_instance() {
        let conn = test_conn().unwrap();
        upsert(&conn, "proxmox.delta.api_url", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "proxmox.delta.api_url", "https://delta:8006").unwrap();
        upsert(&conn, "proxmox.delta.api_token", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "proxmox.delta.api_token", "tok-a").unwrap();
        upsert(&conn, "proxmox.lab.api_url", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "proxmox.lab.api_url", "https://lab:8006").unwrap();
        upsert(&conn, "unrelated", "inline", "", None).unwrap();
        write_inline_value_as_admin(&conn, "unrelated", "x").unwrap();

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
        write_inline_value_as_admin(&conn, "github_token", "tok").unwrap();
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
        write_inline_value_as_admin(conn, name, value).unwrap();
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

    struct FakeVault {
        name: &'static str,
        scheme: &'static str,
    }

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for FakeVault {
        fn name(&self) -> &str {
            self.name
        }
        async fn resolve(&self, ref_path: &str) -> Result<String> {
            Ok(format!("value-of:{ref_path}"))
        }
        async fn schemes(&self) -> Vec<String> {
            vec![self.scheme.to_owned()]
        }
        async fn ref_scope(&self, ref_path: &str) -> Result<Vec<String>> {
            ref_path
                .strip_prefix(&format!("{}://orca/", self.scheme))
                .and_then(|rest| rest.split('/').next())
                .map(|item| vec!["orca".to_owned(), item.to_owned()])
                .ok_or_else(|| anyhow::anyhow!("only the orca vault is accepted"))
        }
    }

    fn register_fake(name: &'static str, scheme: &'static str) {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeVault {
            name,
            scheme,
        }))
        .unwrap();
    }

    fn allow_orca_vault(conn: &Connection, backend: &str) {
        settings::set(conn, &ref_allowlist::setting(backend), "orca").unwrap();
    }

    fn bind_op(name: &str, reference: &str) -> plugin_abi::SecretOp {
        plugin_abi::SecretOp::Bind {
            name: name.to_owned(),
            reference: CredentialRef::parse(reference).unwrap(),
            description: None,
        }
    }

    #[test]
    fn bind_stores_the_reference_and_get_resolves_it() {
        register_fake("bind-test-vault", "bindtest");
        let conn = test_conn().unwrap();
        allow_orca_vault(&conn, "bind-test-vault");
        seed(&conn, "s3.main.key", "stale");
        exec_secret_op(
            &conn,
            &plugin("s3"),
            &bind_op("s3.main.key", "bindtest://orca/s3/key"),
        )
        .unwrap();
        let row = get(&conn, "s3.main.key").unwrap().unwrap();
        assert_eq!(row.backend, "bind-test-vault");
        assert_eq!(row.ref_path, "bindtest://orca/s3/key");
        assert!(read_inline_value(&conn, "s3.main.key").unwrap().is_none());
        assert_eq!(
            settings::secret_bound_by_get(&conn, "s3.main.key")
                .unwrap()
                .as_deref(),
            Some("s3")
        );
        let r = exec_secret_op(&conn, &plugin("s3"), &get_op("s3.main.key")).unwrap();
        assert_eq!(r.value.as_deref(), Some("value-of:bindtest://orca/s3/key"));
        assert!(contract::secrets_backend::deregister_provider(
            "bind-test-vault"
        ));
    }

    #[test]
    fn a_plugin_cannot_bind_another_plugins_item() {
        register_fake("bind-foreign-vault", "bindforeign");
        let conn = test_conn().unwrap();
        allow_orca_vault(&conn, "bind-foreign-vault");
        let err = exec_secret_op(
            &conn,
            &plugin("zot"),
            &bind_op("zot.main.k", "bindforeign://orca/gitea/token"),
        )
        .unwrap_err();
        assert_eq!(
            err.downcast_ref::<contract::OrcaError>().map(|e| e.kind),
            Some(contract::ErrorKind::Forbidden)
        );
        assert!(err.to_string().contains("its own items"), "{err}");
        assert!(get(&conn, "zot.main.k").unwrap().is_none());
        exec_secret_op(
            &conn,
            &Principal::Core,
            &bind_op("zot.main.k", "bindforeign://orca/gitea/token"),
        )
        .unwrap();
        let r = exec_secret_op(&conn, &plugin("zot"), &get_op("zot.main.k")).unwrap();
        assert_eq!(
            r.value.as_deref(),
            Some("value-of:bindforeign://orca/gitea/token")
        );
        assert!(contract::secrets_backend::deregister_provider(
            "bind-foreign-vault"
        ));
    }

    #[test]
    fn bind_needs_the_ref_on_the_backend_allowlist() {
        register_fake("bind-allowlist-vault", "bindallow");
        let conn = test_conn().unwrap();
        let bind = bind_op("s3.main.key", "bindallow://orca/s3/key");
        let err = exec_secret_op(&conn, &plugin("s3"), &bind)
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside the allowed refs"), "{err}");
        assert!(exec_secret_op(&conn, &Principal::Core, &bind).is_err());
        allow_orca_vault(&conn, "bind-allowlist-vault");
        exec_secret_op(&conn, &plugin("s3"), &bind).unwrap();
        assert!(contract::secrets_backend::deregister_provider(
            "bind-allowlist-vault"
        ));
    }

    #[test]
    fn get_refuses_a_row_its_binder_may_no_longer_hold() {
        register_fake("bind-stale-vault", "bindstale");
        let conn = test_conn().unwrap();
        allow_orca_vault(&conn, "bind-stale-vault");
        upsert(
            &conn,
            "zot.main.k",
            "bind-stale-vault",
            "bindstale://orca/gitea/token",
            None,
        )
        .unwrap();
        settings::secret_bound_by_set(&conn, "zot.main.k", "zot").unwrap();
        for principal in [plugin("zot"), Principal::Core] {
            let err = exec_secret_op(&conn, &principal, &get_op("zot.main.k"))
                .unwrap_err()
                .to_string();
            assert!(err.contains("its own items"), "{err}");
        }
        settings::secret_bound_by_delete(&conn, "zot.main.k").unwrap();
        let err = exec_secret_op(&conn, &plugin("zot"), &get_op("zot.main.k"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("its own items"), "{err}");
        upsert(
            &conn,
            "zot.main.k",
            "bind-stale-vault",
            "bindstale://orca/zot/token",
            None,
        )
        .unwrap();
        settings::secret_bound_by_set(&conn, "zot.main.k", "zot").unwrap();
        settings::set(&conn, &ref_allowlist::setting("bind-stale-vault"), "other").unwrap();
        let err = exec_secret_op(&conn, &plugin("zot"), &get_op("zot.main.k"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside the allowed refs"), "{err}");
        assert!(contract::secrets_backend::deregister_provider(
            "bind-stale-vault"
        ));
    }

    #[test]
    fn bind_is_refused_outside_namespace_scope_or_known_schemes() {
        register_fake("bind-refuse-vault", "bindrefuse");
        let conn = test_conn().unwrap();
        assert!(denied(exec_secret_op(
            &conn,
            &plugin("zot"),
            &bind_op("gitea.main.token", "bindrefuse://orca/g/t"),
        )));
        let err = exec_secret_op(
            &conn,
            &plugin("s3"),
            &bind_op("s3.main.key", "bindrefuse://Private/s3/key"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("only the orca vault"), "{err}");
        let err = exec_secret_op(
            &conn,
            &plugin("s3"),
            &bind_op("s3.main.key", "nosuchscheme://orca/s3/key"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("nosuchscheme"), "{err}");
        assert!(get(&conn, "s3.main.key").unwrap().is_none());
        assert!(contract::secrets_backend::deregister_provider(
            "bind-refuse-vault"
        ));
    }

    struct CountingVault(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for CountingVault {
        fn name(&self) -> &'static str {
            "cache-count-vault"
        }
        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(format!("v{n}"))
        }
        async fn schemes(&self) -> Vec<String> {
            vec!["cachecount".to_owned()]
        }
        async fn ref_scope(&self, _ref_path: &str) -> Result<Vec<String>> {
            Ok(vec!["orca".to_owned(), "s3".to_owned()])
        }
    }

    #[test]
    fn external_reads_are_cached_until_the_secret_is_rebound() {
        let vault = std::sync::Arc::new(CountingVault(std::sync::atomic::AtomicUsize::new(0)));
        contract::secrets_backend::register_provider(std::sync::Arc::<CountingVault>::clone(
            &vault,
        ))
        .unwrap();
        let conn = test_conn().unwrap();
        allow_orca_vault(&conn, "cache-count-vault");
        let bind = bind_op("s3.cache.key", "cachecount://orca/a/b");
        exec_secret_op(&conn, &plugin("s3"), &bind).unwrap();
        let read = || {
            exec_secret_op(&conn, &plugin("s3"), &get_op("s3.cache.key"))
                .unwrap()
                .value
        };
        assert_eq!(read().as_deref(), Some("v0"));
        assert_eq!(read().as_deref(), Some("v0"));
        exec_secret_op(&conn, &plugin("s3"), &bind).unwrap();
        assert_eq!(read().as_deref(), Some("v1"));
        assert_eq!(vault.0.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(contract::secrets_backend::deregister_provider(
            "cache-count-vault"
        ));
    }

    #[test]
    fn a_plaintext_set_is_refused_unless_bootstrap_allowlisted() {
        let conn = test_conn().unwrap();
        let set = plugin_abi::SecretOp::Set {
            name: "s3.main.key".to_owned(),
            value: "hunter2".to_owned(),
            description: None,
        };
        let err = exec_secret_op(&conn, &plugin("s3"), &set)
            .unwrap_err()
            .to_string();
        assert!(err.contains("reference, not a plaintext value"), "{err}");
        assert!(err.contains("'s3/main/key'"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
        assert!(get(&conn, "s3.main.key").unwrap().is_none());
        settings::set(&conn, &ref_allowlist::setting("inline"), "other,s3/main").unwrap();
        exec_secret_op(&conn, &plugin("s3"), &set).unwrap();
        assert_eq!(
            read_inline_value(&conn, "s3.main.key").unwrap().as_deref(),
            Some("hunter2")
        );
    }

    #[test]
    fn write_inline_value_holds_the_plaintext_gate_and_only_admins_bypass_it() {
        let conn = test_conn().unwrap();
        let err = write_inline_value(&conn, "s3.main.key", "hunter2")
            .unwrap_err()
            .to_string();
        assert!(err.contains("reference, not a plaintext value"), "{err}");
        assert!(read_inline_value(&conn, "s3.main.key").unwrap().is_none());
        write_inline_value_as_admin(&conn, "s3.main.key", "hunter2").unwrap();
        assert_eq!(
            read_inline_value(&conn, "s3.main.key").unwrap().as_deref(),
            Some("hunter2")
        );
    }
}
