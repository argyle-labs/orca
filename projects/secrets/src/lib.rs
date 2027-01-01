pub mod allowed_refs;
mod member_tier;
pub mod plugin_columns;
pub mod reveals;

use anyhow::Result;
use db::table::{SqlValue, Tx};
#[cfg(any(test, feature = "test-util"))]
pub use member_tier::pin_member_tier;
pub use member_tier::{MemberTier, MemberTierSource};
use utils::time::Timestamp;

#[orca::object(
    table = "secrets",
    index(name = "idx_secrets_uuidv7", columns = ["uuidv7"], unique),
    index(name = "secrets_id", columns = ["id"], unique),
    trigger(
        name = "secrets_uuidv7_autofill",
        sql = "CREATE TRIGGER secrets_uuidv7_autofill AFTER INSERT ON secrets WHEN NEW.uuidv7 IS NULL BEGIN UPDATE secrets SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRecord {
    #[orca(key)]
    pub name: String,
    pub backend: String,
    #[orca(default = "")]
    pub ref_path: String,
    pub description: Option<String>,
    #[orca(default = now)]
    pub created_at: Timestamp,
    #[orca(default = now)]
    pub updated_at: Timestamp,
    pub uuidv7: Option<String>,
    pub id: Option<String>,
}

#[orca::object(table = "secret_grants", key = ["holder", "secret_name"])]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretGrant {
    pub holder: String,
    pub secret_name: String,
    pub granted_by: String,
    #[orca(default = now)]
    pub created_at: Timestamp,
}

#[orca::object(table = "secret_user_grants", key = ["user_id", "secret_name"])]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretUserGrant {
    pub user_id: String,
    pub secret_name: String,
    pub granted_by: String,
    #[orca(default = now)]
    pub created_at: Timestamp,
}

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

#[must_use]
pub fn inline_key(name: &str) -> String {
    format!("secrets.{name}")
}

fn previous_key(name: &str) -> String {
    format!("secrets.{name}#previous")
}

fn restore_key(name: &str) -> String {
    format!("secrets.{name}#restore")
}

pub fn list(tx: Tx<'_>) -> Result<Vec<SecretRecord>> {
    let mut records: Vec<SecretRecord> = tx.matching(&[])?;
    records.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(records)
}

pub fn get(tx: Tx<'_>, name: &str) -> Result<Option<SecretRecord>> {
    tx.get::<SecretRecord, _>(&name)
}

pub fn ensure_write_allowed(tx: Tx<'_>, name: &str) -> Result<()> {
    match member_tier::member_tier(tx)? {
        MemberTier::Unjoined | MemberTier::Secure => Ok(()),
        MemberTier::Insecure
            if owned_by_this_member(tx, name, installed_plugins_dir().as_deref())? =>
        {
            Ok(())
        }
        MemberTier::Insecure => Err(contract::OrcaError::forbidden(format!(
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
    tx: Tx<'_>,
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
            || db::plugins::enabled_in(tx, plugin)?,
    )
}

fn signed_install(installed_plugins_dir: &std::path::Path, plugin: &str) -> bool {
    installed_plugins_dir.join(plugin).is_file()
        && installed_plugins_dir
            .join(format!("{plugin}.minisig"))
            .is_file()
}

pub fn upsert(
    tx: Tx<'_>,
    name: &str,
    backend: &str,
    ref_path: &str,
    description: Option<&str>,
) -> Result<bool> {
    ensure_write_allowed(tx, name)?;
    ensure_valid_name(name)?;
    let now = utils::time::now();
    let existing = get(tx, name)?;
    let created = existing.is_none();
    match existing {
        Some(record) => {
            tx.overwrite(&SecretRecord {
                backend: backend.to_owned(),
                ref_path: ref_path.to_owned(),
                description: description.map(str::to_owned),
                updated_at: now,
                id: record.id.clone().or_else(|| Some(utils::id::new())),
                ..record
            })?;
        }
        None => tx.insert(&SecretRecord {
            name: name.to_owned(),
            backend: backend.to_owned(),
            ref_path: ref_path.to_owned(),
            description: description.map(str::to_owned),
            created_at: now,
            updated_at: now,
            uuidv7: None,
            id: Some(utils::id::new()),
        })?,
    }
    clear_restore_state(tx, name)?;
    if backend != BACKEND_INLINE {
        settings::delete_in(tx, &inline_key(name))?;
    }
    Ok(created)
}

pub fn ids(tx: Tx<'_>) -> Result<std::collections::HashMap<String, utils::id::Id>> {
    list(tx)?
        .into_iter()
        .filter_map(|record| record.id.map(|id| (record.name, id)))
        .map(|(name, id)| Ok((name, id.parse()?)))
        .collect()
}

pub fn assign_missing_ids(tx: Tx<'_>) -> Result<usize> {
    let missing: Vec<SecretRecord> = list(tx)?
        .into_iter()
        .filter(|record| record.id.is_none())
        .collect();
    for record in &missing {
        tx.overwrite(&SecretRecord {
            id: Some(utils::id::new()),
            ..record.clone()
        })?;
    }
    Ok(missing.len())
}

pub fn by_id(tx: Tx<'_>, id: &str) -> Result<Option<SecretRecord>> {
    Ok(tx
        .matching::<SecretRecord>(&[("id", text(id))])?
        .into_iter()
        .next())
}

pub fn name_of(tx: Tx<'_>, id: &str) -> Result<Option<String>> {
    Ok(by_id(tx, id)?.map(|record| record.name))
}

pub fn id_of(tx: Tx<'_>, name: &str) -> Result<Option<utils::id::Id>> {
    get(tx, name)?
        .and_then(|record| record.id)
        .map(|id| Ok(id.parse()?))
        .transpose()
}

pub fn delete(tx: Tx<'_>, name: &str) -> Result<bool> {
    ensure_write_allowed(tx, name)?;
    let Some(record) = get(tx, name)? else {
        return Ok(false);
    };
    let removed = tx.delete::<SecretRecord, _>(&name)?;
    tx.delete_matching::<SecretGrant>(&[("secret_name", text(name))])?;
    tx.delete_matching::<SecretUserGrant>(&[("secret_name", text(name))])?;
    if record.backend == BACKEND_INLINE {
        settings::delete_in(tx, &inline_key(name))?;
    }
    clear_restore_state(tx, name)?;
    Ok(removed)
}

pub fn read_inline_value(tx: Tx<'_>, name: &str) -> Result<Option<String>> {
    settings::get_in(tx, &inline_key(name))
}

pub fn write_inline_value(tx: Tx<'_>, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(tx, name)?;
    settings::set_in(tx, &inline_key(name), value)
}

pub fn remove_inline_value(tx: Tx<'_>, name: &str) -> Result<bool> {
    ensure_write_allowed(tx, name)?;
    settings::delete_in(tx, &inline_key(name))
}

fn clear_restore_state(tx: Tx<'_>, name: &str) -> Result<()> {
    settings::delete_in(tx, &previous_key(name))?;
    settings::delete_in(tx, &restore_key(name))?;
    Ok(())
}

pub fn put_inline_value(tx: Tx<'_>, name: &str, value: &str) -> Result<()> {
    ensure_write_allowed(tx, name)?;
    match read_inline_value(tx, name)? {
        Some(old) => settings::set_in(tx, &previous_key(name), &old)?,
        None => {
            settings::delete_in(tx, &previous_key(name))?;
        }
    }
    settings::set_in(tx, &inline_key(name), value)
}

pub fn restore_inline_value(tx: Tx<'_>, name: &str) -> Result<()> {
    ensure_write_allowed(tx, name)?;
    let previous = settings::get_in(tx, &previous_key(name))?
        .ok_or_else(|| anyhow::anyhow!("inline secret '{name}' has no previous value"))?;
    settings::delete_in(tx, &previous_key(name))?;
    settings::set_in(tx, &inline_key(name), &previous)
}

fn restore_marker(record: &SecretRecord, epoch: &str) -> String {
    format!("{}\n{}\n{epoch}", record.backend, record.ref_path)
}

pub fn arm_external_restore(tx: Tx<'_>, record: &SecretRecord, epoch: &str) -> Result<()> {
    ensure_write_allowed(tx, &record.name)?;
    settings::set_in(
        tx,
        &restore_key(&record.name),
        &restore_marker(record, epoch),
    )
}

pub fn ensure_external_restore_armed(tx: Tx<'_>, record: &SecretRecord, epoch: &str) -> Result<()> {
    ensure_write_allowed(tx, &record.name)?;
    if settings::get_in(tx, &restore_key(&record.name))?.as_deref()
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

pub fn disarm_external_restore(tx: Tx<'_>, name: &str) -> Result<()> {
    settings::delete_in(tx, &restore_key(name))?;
    Ok(())
}

pub type ProviderInstance = (String, std::collections::BTreeMap<String, String>);

pub fn list_provider_instances(tx: Tx<'_>, provider: &str) -> Result<Vec<ProviderInstance>> {
    use std::collections::BTreeMap;
    let prefix = format!("{provider}.");
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for record in list(tx)? {
        let Some(rest) = record.name.strip_prefix(&prefix) else {
            continue;
        };
        let (instance, field) = match rest.split_once('.') {
            Some((i, f)) if !i.is_empty() && !f.is_empty() => (i, f),
            _ => continue,
        };
        if record.backend != BACKEND_INLINE {
            tracing::warn!(
                secret = %record.name, backend = %record.backend,
                "list_provider_instances skipping non-inline backend"
            );
            continue;
        }
        let Some(value) = read_inline_value(tx, &record.name)? else {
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

fn valid_principal(plugin: &str) -> bool {
    db::plugin_tables::validate_principal(plugin).is_ok()
}

fn in_namespace(name: &str, plugin: &str) -> bool {
    name == plugin
        || name
            .strip_prefix(plugin)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn has_grant(tx: Tx<'_>, holder: &str, name: &str) -> Result<bool> {
    Ok(tx.get::<SecretGrant, _>(&(holder, name))?.is_some())
}

fn authorize(tx: Tx<'_>, principal: &Principal, op: &plugin_abi::SecretOp) -> Result<()> {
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
    if readonly && has_grant(tx, plugin, name)? {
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

pub fn grant(tx: Tx<'_>, holder: &str, secret_name: &str, granted_by: &str) -> Result<bool> {
    tx.insert_new(&SecretGrant {
        holder: holder.to_owned(),
        secret_name: secret_name.to_owned(),
        granted_by: granted_by.to_owned(),
        created_at: utils::time::now(),
    })
}

pub fn grant_checked(
    tx: Tx<'_>,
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
    if get(tx, secret_name)?.is_none() {
        anyhow::bail!("secret '{secret_name}' does not exist");
    }
    grant(tx, holder, secret_name, granted_by)
}

pub fn revoke_holder(tx: Tx<'_>, holder: &str) -> Result<Vec<String>> {
    let mut names: Vec<String> = tx
        .matching::<SecretGrant>(&[("holder", text(holder))])?
        .into_iter()
        .map(|grant| grant.secret_name)
        .collect();
    tx.delete_matching::<SecretGrant>(&[("holder", text(holder))])?;
    names.sort();
    Ok(names)
}

pub fn revoke(tx: Tx<'_>, holder: &str, secret_name: &str) -> Result<bool> {
    tx.delete::<SecretGrant, _>(&(holder, secret_name))
}

pub fn grant_user(tx: Tx<'_>, user_id: &str, secret_name: &str, granted_by: &str) -> Result<bool> {
    if get(tx, secret_name)?.is_none() {
        anyhow::bail!("secret '{secret_name}' does not exist");
    }
    tx.insert_new(&SecretUserGrant {
        user_id: user_id.to_owned(),
        secret_name: secret_name.to_owned(),
        granted_by: granted_by.to_owned(),
        created_at: utils::time::now(),
    })
}

pub fn revoke_user(tx: Tx<'_>, user_id: &str, secret_name: &str) -> Result<bool> {
    tx.delete::<SecretUserGrant, _>(&(user_id, secret_name))
}

pub fn list_user_grants(tx: Tx<'_>) -> Result<Vec<(String, String)>> {
    let mut grants: Vec<(String, String)> = tx
        .matching::<SecretUserGrant>(&[])?
        .into_iter()
        .map(|grant| (grant.user_id, grant.secret_name))
        .collect();
    grants.sort();
    Ok(grants)
}

pub fn list_grants(tx: Tx<'_>) -> Result<Vec<SecretGrant>> {
    let mut grants: Vec<SecretGrant> = tx.matching(&[])?;
    grants.sort_by(|a, b| (&a.holder, &a.secret_name).cmp(&(&b.holder, &b.secret_name)));
    Ok(grants)
}

pub fn exec_secret_op(
    tx: Tx<'_>,
    principal: &Principal,
    op: &plugin_abi::SecretOp,
) -> Result<plugin_abi::SecretReply> {
    exec_secret_op_via(principal, op, |f| f(tx))
}

enum Prepared {
    Reply(plugin_abi::SecretReply),
    External(SecretRecord),
}

fn exec_secret_op_via(
    principal: &Principal,
    op: &plugin_abi::SecretOp,
    with_tx: impl FnOnce(&dyn Fn(Tx<'_>) -> Result<Prepared>) -> Result<Prepared>,
) -> Result<plugin_abi::SecretReply> {
    let prepared = with_tx(&|tx| {
        authorize(tx, principal, op)?;
        prepare_secret_op(tx, op)
    })?;
    match prepared {
        Prepared::Reply(reply) => Ok(reply),
        Prepared::External(row) => {
            let value = utils::reactor::off_async_worker(|| {
                utils::reactor::block_on(contract::secrets_backend::resolve(
                    &row.backend,
                    &row.ref_path,
                ))
            })
            .map_err(|e| {
                anyhow::anyhow!("secret '{}' (backend '{}'): {e:#}", row.name, row.backend)
            })?;
            Ok(plugin_abi::SecretReply {
                value: Some(value),
                found: true,
            })
        }
    }
}

fn prepare_secret_op(tx: Tx<'_>, op: &plugin_abi::SecretOp) -> Result<Prepared> {
    use plugin_abi::{SecretOp, SecretReply};
    let reply = match op {
        SecretOp::Get { name } => {
            let Some(row) = get(tx, name)? else {
                return Ok(Prepared::Reply(SecretReply::default()));
            };
            if row.backend != BACKEND_INLINE {
                return Ok(Prepared::External(row));
            }
            let value = read_inline_value(tx, &row.name)?.ok_or_else(|| {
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
            upsert(tx, name, BACKEND_INLINE, "", description.as_deref())?;
            write_inline_value(tx, name, value)?;
            SecretReply::default()
        }
        SecretOp::Exists { name } => SecretReply {
            value: None,
            found: get(tx, name)?.is_some(),
        },
        SecretOp::Delete { name } => SecretReply {
            value: None,
            found: delete(tx, name)?,
        },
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
    exec_secret_op_via(principal, op, |f| db::table::in_transaction(f))
}

struct ScopedSecrets;

async fn scoped_value(record: &SecretRecord) -> Result<Option<String>> {
    if record.backend == BACKEND_INLINE {
        return db::table::reading(|tx| read_inline_value(tx, &record.name));
    }
    match contract::secrets_backend::resolve(&record.backend, &record.ref_path).await {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let stored = db::table::reading(|tx| read_inline_value(tx, &record.name))?;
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
            let records = db::table::reading(list)?;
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

inventory::submit! {
    contract::secret_resolver::SecretRead(|name| db::table::reading(|tx| read_inline_value(tx, name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn test_db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        db::set_thread_db_path(Some(&dir.path().join("orca.db").to_string_lossy()));
        let conn = db::open_default().unwrap();
        (dir, conn)
    }

    fn tx<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
        db::table::in_transaction(f)
    }

    const COPY_DOWN: &str =
        include_str!("../../db/migrations/20261231000000__plugin_credentials_to_secrets.down.sql");
    const COPY_UP: &str =
        include_str!("../../db/migrations/20261231000000__plugin_credentials_to_secrets.up.sql");

    fn copied(conn: &Connection) -> Vec<(String, String)> {
        let mut stmt = conn
            .prepare(
                "SELECT s.name, v.value FROM secrets s JOIN settings v ON v.key = 'secrets.' || s.name \
                 WHERE s.backend = 'inline' ORDER BY s.name",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn plugin_credentials_are_copied_into_secrets_and_the_down_removes_only_the_copies() {
        let (_dir, conn) = test_db();
        conn.execute_batch(COPY_DOWN).unwrap();
        conn.execute_batch(
            "INSERT INTO plugin_credentials (plugin_id, key, value) VALUES
               ('ha', 'TOKEN', 't1'), ('ha', 'URL', 'u1'), ('mcp', 'TOKEN', 't2');
             INSERT INTO secrets (name, backend, description, id) VALUES ('mcp.TOKEN', 'inline', 'mine', uuidv7());
             INSERT INTO settings (key, value) VALUES ('secrets.mcp.TOKEN', 'kept');",
        )
        .unwrap();
        conn.execute_batch(COPY_UP).unwrap();
        assert_eq!(
            copied(&conn),
            [
                ("ha.TOKEN".to_owned(), "t1".to_owned()),
                ("ha.URL".to_owned(), "u1".to_owned()),
                ("mcp.TOKEN".to_owned(), "kept".to_owned()),
            ]
        );
        conn.execute_batch(COPY_UP).unwrap();
        assert_eq!(copied(&conn).len(), 3);
        conn.execute_batch(COPY_DOWN).unwrap();
        assert_eq!(copied(&conn), [("mcp.TOKEN".to_owned(), "kept".to_owned())]);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM plugin_credentials", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 3);
    }

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    fn join_with_tier(secure: bool) {
        pin_member_tier(Some(if secure {
            MemberTier::Secure
        } else {
            MemberTier::Insecure
        }));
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
        let (_dir, conn) = test_db();
        join_with_tier(false);
        install_plugin(&conn, "opnsense");
        tx(|t| upsert(t, "opnsense.opnsense.api_key", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "opnsense.opnsense.api_key", "k")).unwrap();
        let reply = tx(|t| {
            exec_secret_op(
                t,
                &Principal::Plugin("opnsense".into()),
                &plugin_abi::SecretOp::Get {
                    name: "opnsense.opnsense.api_key".into(),
                },
            )
        })
        .unwrap();
        assert_eq!(reply.value.as_deref(), Some("k"));
    }

    #[test]
    fn insecure_member_refuses_secrets_that_are_not_its_own() {
        let (_dir, conn) = test_db();
        join_with_tier(false);
        install_plugin(&conn, "opnsense");
        for name in [
            "proxmox.delta.api_token",
            "orca.github_token",
            "opnsense",
            "opnsense.",
            "Opnsense.main.key",
        ] {
            let err = tx(|t| upsert(t, name, "inline", "", None)).unwrap_err();
            assert_eq!(
                err.downcast_ref::<contract::OrcaError>().map(|e| e.kind),
                Some(contract::ErrorKind::Forbidden),
                "{name}"
            );
            let err = err.to_string();
            assert!(err.contains("not owned by this member"), "{name}: {err}");
            assert!(tx(|t| write_inline_value(t, name, "v")).is_err(), "{name}");
        }
        assert!(tx(|t| get(t, "proxmox.delta.api_token")).unwrap().is_none());
        assert!(
            tx(|t| read_inline_value(t, "proxmox.delta.api_token"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn insecure_member_owns_secrets_of_a_catalog_installed_plugin() {
        let (_dir, _conn) = test_db();
        join_with_tier(false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lidarr"), b"bin").unwrap();
        assert!(
            !tx(|t| owned_by_this_member(t, "lidarr.lidarr.api_key", Some(dir.path()))).unwrap(),
            "an unsigned install owns nothing"
        );
        std::fs::write(dir.path().join("lidarr.minisig"), b"sig").unwrap();
        assert!(
            tx(|t| owned_by_this_member(t, "lidarr.lidarr.api_key", Some(dir.path()))).unwrap()
        );
        std::fs::write(dir.path().join("sonarr.minisig"), b"sig").unwrap();
        assert!(
            !tx(|t| owned_by_this_member(t, "sonarr.sonarr.api_key", Some(dir.path()))).unwrap()
        );
        assert!(!tx(|t| owned_by_this_member(t, "lidarr.lidarr.api_key", None)).unwrap());
    }

    #[test]
    fn insecure_member_refuses_disabled_and_reserved_plugin_namespaces() {
        let (_dir, conn) = test_db();
        join_with_tier(false);
        install_plugin(&conn, "opnsense");
        conn.execute("UPDATE plugins SET enabled = 0 WHERE id = 'opnsense'", [])
            .unwrap();
        assert!(tx(|t| upsert(t, "opnsense.main.api_key", "inline", "", None)).is_err());
        install_plugin(&conn, "orca");
        assert!(tx(|t| upsert(t, "orca.github_token", "inline", "", None)).is_err());
    }

    #[test]
    fn a_member_that_left_the_mesh_is_not_gated() {
        let (_dir, _conn) = test_db();
        join_with_tier(false);
        pin_member_tier(Some(MemberTier::Unjoined));
        tx(|t| upsert(t, "orca.github_token", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "orca.github_token", "t")).unwrap();
    }

    #[test]
    fn secure_member_holds_other_members_secrets() {
        let (_dir, _conn) = test_db();
        join_with_tier(true);
        tx(|t| upsert(t, "proxmox.delta.api_token", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "proxmox.delta.api_token", "t")).unwrap();
        assert_eq!(
            tx(|t| read_inline_value(t, "proxmox.delta.api_token"))
                .unwrap()
                .as_deref(),
            Some("t")
        );
    }

    #[test]
    fn restore_applies_previous_once_then_fails() {
        let _db = test_db();
        tx(|t| upsert(t, "app.pw", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "app.pw", "one")).unwrap();
        tx(|t| put_inline_value(t, "app.pw", "two")).unwrap();
        assert_eq!(
            tx(|t| read_inline_value(t, "app.pw")).unwrap().as_deref(),
            Some("two")
        );
        tx(|t| restore_inline_value(t, "app.pw")).unwrap();
        assert_eq!(
            tx(|t| read_inline_value(t, "app.pw")).unwrap().as_deref(),
            Some("one")
        );
        let err = tx(|t| restore_inline_value(t, "app.pw")).unwrap_err();
        assert!(err.to_string().contains("no previous value"), "{err}");
        assert_eq!(
            tx(|t| read_inline_value(t, "app.pw")).unwrap().as_deref(),
            Some("one")
        );
        tx(|t| put_inline_value(t, "app.pw", "three")).unwrap();
        assert!(tx(|t| delete(t, "app.pw")).unwrap());
        assert!(settings::get("secrets.app.pw#previous").unwrap().is_none());
    }

    #[test]
    fn upsert_clears_the_previous_value() {
        let _db = test_db();
        tx(|t| upsert(t, "app.pw", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "app.pw", "one")).unwrap();
        tx(|t| put_inline_value(t, "app.pw", "two")).unwrap();
        tx(|t| upsert(t, "app.pw", "inline", "", None)).unwrap();
        assert!(settings::get("secrets.app.pw#previous").unwrap().is_none());
        assert!(tx(|t| restore_inline_value(t, "app.pw")).is_err());
    }

    #[test]
    fn writes_are_refused_on_a_non_secure_mesh_member() {
        let (_dir, _conn) = test_db();
        tx(|t| upsert(t, "app.pw", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "app.pw", "one")).unwrap();
        tx(|t| put_inline_value(t, "app.pw", "two")).unwrap();
        join_with_tier(false);
        assert!(tx(|t| ensure_write_allowed(t, "app.pw")).is_err());
        assert!(tx(|t| put_inline_value(t, "app.pw", "x")).is_err());
        assert!(tx(|t| restore_inline_value(t, "app.pw")).is_err());
        assert!(tx(|t| upsert(t, "app.pw", "inline", "", None)).is_err());
        assert!(tx(|t| delete(t, "app.pw")).is_err());
        assert!(tx(|t| get(t, "app.pw")).unwrap().is_some());
        assert_eq!(
            tx(|t| read_inline_value(t, "app.pw")).unwrap().as_deref(),
            Some("two")
        );
    }

    #[test]
    fn external_restore_is_armed_once_by_put_and_cleared_by_upsert_and_delete() {
        let _db = test_db();
        tx(|t| upsert(t, "ext", "fake-959", "fake://a", None)).unwrap();
        let rec = tx(|t| get(t, "ext")).unwrap().unwrap();
        assert!(tx(|t| ensure_external_restore_armed(t, &rec, "e1")).is_err());
        tx(|t| arm_external_restore(t, &rec, "e1")).unwrap();
        tx(|t| ensure_external_restore_armed(t, &rec, "e1")).unwrap();
        assert!(tx(|t| ensure_external_restore_armed(t, &rec, "e2")).is_err());
        tx(|t| disarm_external_restore(t, "ext")).unwrap();
        assert!(tx(|t| ensure_external_restore_armed(t, &rec, "e1")).is_err());

        tx(|t| arm_external_restore(t, &rec, "e1")).unwrap();
        tx(|t| upsert(t, "ext", "fake-959", "fake://b", None)).unwrap();
        assert!(tx(|t| ensure_external_restore_armed(t, &rec, "e1")).is_err());
        let moved = tx(|t| get(t, "ext")).unwrap().unwrap();
        tx(|t| arm_external_restore(t, &rec, "e1")).unwrap();
        assert!(tx(|t| ensure_external_restore_armed(t, &moved, "e1")).is_err());

        tx(|t| arm_external_restore(t, &moved, "e1")).unwrap();
        assert!(tx(|t| delete(t, "ext")).unwrap());
        assert!(settings::get("secrets.ext#restore").unwrap().is_none());
    }

    #[test]
    fn upsert_rejects_names_outside_the_allowed_charset() {
        let _db = test_db();
        for bad in ["x#restore", "x#previous", "", "a b", "a/b", "a:b"] {
            assert!(
                tx(|t| upsert(t, bad, "inline", "", None)).is_err(),
                "{bad:?}"
            );
        }
        for good in ["proxmox.delta.api_url", "A-z_0.9"] {
            tx(|t| upsert(t, good, "inline", "", None)).unwrap();
        }
    }

    #[test]
    fn restore_without_a_previous_value_errors() {
        let _db = test_db();
        tx(|t| upsert(t, "fresh", "inline", "", None)).unwrap();
        tx(|t| put_inline_value(t, "fresh", "first")).unwrap();
        let err = tx(|t| restore_inline_value(t, "fresh")).unwrap_err();
        assert!(err.to_string().contains("no previous value"), "{err}");
    }

    #[test]
    fn checked_grant_allows_holder_read_until_revoked() {
        let _db = test_db();
        tx(|t| upsert(t, "gitea.api.token", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "gitea.api.token", "tok")).unwrap();
        let holder = Principal::Plugin("mylar".into());
        let op = plugin_abi::SecretOp::Get {
            name: "gitea.api.token".into(),
        };
        assert!(tx(|t| exec_secret_op(t, &holder, &op)).is_err());
        assert!(tx(|t| grant_checked(t, "mylar", "gitea.api.token", "alice")).unwrap());
        let reply = tx(|t| exec_secret_op(t, &holder, &op)).unwrap();
        assert_eq!(reply.value.as_deref(), Some("tok"));
        assert_eq!(tx(list_grants).unwrap()[0].granted_by, "alice");
        assert!(tx(|t| revoke(t, "mylar", "gitea.api.token")).unwrap());
        assert!(tx(|t| exec_secret_op(t, &holder, &op)).is_err());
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
        let _db = test_db();
        tx(|t| {
            upsert(
                t,
                "pve.token",
                "fake-959",
                "fake://vault/item/credential",
                None,
            )
        })
        .unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "pve.token".into(),
        };
        let holder = Principal::Plugin("proxmox".into());
        assert!(tx(|t| exec_secret_op(t, &holder, &op)).is_err());
        assert!(tx(|t| grant_checked(t, "proxmox", "pve.token", "a")).unwrap());
        let reply = tx(|t| exec_secret_op(t, &holder, &op)).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
        assert!(reply.found);
        assert_eq!(tx(|t| read_inline_value(t, "pve.token")).unwrap(), None);
    }

    #[test]
    fn moving_a_secret_off_inline_purges_its_stored_value() {
        let _db = test_db();
        tx(|t| upsert(t, "app.tok", BACKEND_INLINE, "", None)).unwrap();
        tx(|t| put_inline_value(t, "app.tok", "one")).unwrap();
        tx(|t| put_inline_value(t, "app.tok", "two")).unwrap();
        tx(|t| {
            upsert(
                t,
                "app.tok",
                "fake-959",
                "fake://vault/item/credential",
                None,
            )
        })
        .unwrap();
        assert_eq!(tx(|t| read_inline_value(t, "app.tok")).unwrap(), None);
        assert!(tx(|t| restore_inline_value(t, "app.tok")).is_err());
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
        let _db = test_db();
        tx(|t| upsert(t, "a.tok", "absent-959", "x://y", None)).unwrap();
        tx(|t| upsert(t, "b.tok", "fake-959", "fake://other", None)).unwrap();
        for name in ["a.tok", "b.tok"] {
            let op = plugin_abi::SecretOp::Get { name: name.into() };
            let err = tx(|t| exec_secret_op(t, &Principal::Core, &op)).unwrap_err();
            assert!(format!("{err:#}").contains(name));
        }
    }

    #[tokio::test]
    async fn get_resolves_from_inside_a_runtime() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let _db = test_db();
        tx(|t| upsert(t, "c.tok", "fake-959", "fake://vault/item/credential", None)).unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "c.tok".into(),
        };
        let reply = tx(|t| exec_secret_op(t, &Principal::Core, &op)).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn get_resolves_from_inside_a_multi_thread_runtime() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(FakeBackend)).ok();
        let _db = test_db();
        tx(|t| upsert(t, "d.tok", "fake-959", "fake://vault/item/credential", None)).unwrap();
        let op = plugin_abi::SecretOp::Get {
            name: "d.tok".into(),
        };
        let reply = tx(|t| exec_secret_op(t, &Principal::Core, &op)).unwrap();
        assert_eq!(reply.value.as_deref(), Some("resolved"));
    }

    struct CallsBackIntoDb;

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for CallsBackIntoDb {
        fn name(&self) -> &'static str {
            "callback-db"
        }

        async fn resolve(&self, _ref_path: &str) -> Result<String> {
            Ok(tx(list)?.len().to_string())
        }
    }

    #[test]
    fn external_resolve_runs_after_the_transaction_is_released() {
        contract::secrets_backend::register_provider(std::sync::Arc::new(CallsBackIntoDb)).unwrap();
        let (dir, _conn) = test_db();
        tx(|t| upsert(t, "cb.tok", "callback-db", "x://y", None)).unwrap();
        let path = dir.path().join("orca.db");
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            db::set_thread_db_path(Some(&path.to_string_lossy()));
            let op = plugin_abi::SecretOp::Get {
                name: "cb.tok".into(),
            };
            sent.send(exec_secret_op_pooled(&Principal::Core, &op).map(|r| r.value))
                .unwrap();
        });
        let value = received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("resolve deadlocked holding the transaction")
            .unwrap();
        assert_eq!(value.as_deref(), Some("1"));
    }

    #[test]
    fn deleting_a_secret_drops_its_grants() {
        let _db = test_db();
        tx(|t| upsert(t, "anthropic_api_key", "inline", "", None)).unwrap();
        assert!(tx(|t| grant_checked(t, "mylar", "anthropic_api_key", "a")).unwrap());
        assert!(tx(|t| delete(t, "anthropic_api_key")).unwrap());
        tx(|t| upsert(t, "anthropic_api_key", "inline", "", None)).unwrap();
        assert_eq!(tx(list_grants).unwrap(), Vec::<SecretGrant>::new());
    }

    #[test]
    fn checked_grant_refuses_missing_redundant_and_invalid() {
        let _db = test_db();
        tx(|t| upsert(t, "gitea.api.token", "inline", "", None)).unwrap();
        assert!(tx(|t| grant_checked(t, "mylar", "nope.token", "a")).is_err());
        assert!(tx(|t| grant_checked(t, "gitea", "gitea.api.token", "a")).is_err());
        assert!(tx(|t| grant_checked(t, "Bad Id", "gitea.api.token", "a")).is_err());
        assert!(tx(|t| upsert(t, "gitea.*", "inline", "", None)).is_err());
        assert!(tx(|t| grant_checked(t, "mylar", "gitea.*", "a")).is_err());
        assert!(tx(|t| grant_checked(t, "mylar", "gitea.%", "a")).is_err());
        assert!(tx(|t| grant_checked(t, "mylar", "", "a")).is_err());
        assert_eq!(tx(list_grants).unwrap(), Vec::<SecretGrant>::new());
    }

    #[test]
    fn upsert_and_get_round_trip() {
        let _db = test_db();
        assert!(tx(|t| get(t, "github_token")).unwrap().is_none());

        let created =
            tx(|t| upsert(t, "github_token", "inline", "", Some("PAT for releases"))).unwrap();
        assert!(created, "first insert should report created");

        let r = tx(|t| get(t, "github_token")).unwrap().unwrap();
        assert_eq!(r.name, "github_token");
        assert_eq!(r.backend, "inline");
        assert_eq!(r.description.as_deref(), Some("PAT for releases"));

        let id = tx(|t| id_of(t, "github_token")).unwrap().unwrap();
        assert_eq!(
            tx(|t| name_of(t, id.as_str())).unwrap().as_deref(),
            Some("github_token")
        );
        let created = tx(|t| upsert(t, "github_token", "inline", "", Some("rotated"))).unwrap();
        assert!(!created);
        assert_eq!(tx(|t| id_of(t, "github_token")).unwrap(), Some(id));
        let r = tx(|t| get(t, "github_token")).unwrap().unwrap();
        assert_eq!(r.description.as_deref(), Some("rotated"));
    }

    #[test]
    fn a_row_without_an_id_gets_one_and_still_resolves_by_name() {
        let (_dir, conn) = test_db();
        conn.execute(
            "INSERT INTO secrets (name, backend) VALUES ('legacy.token', 'inline')",
            [],
        )
        .unwrap();
        assert!(tx(|t| id_of(t, "legacy.token")).unwrap().is_none());
        assert_eq!(tx(assign_missing_ids).unwrap(), 1);
        let id = tx(|t| id_of(t, "legacy.token")).unwrap().unwrap();
        assert_eq!(tx(assign_missing_ids).unwrap(), 0);
        assert_eq!(tx(|t| id_of(t, "legacy.token")).unwrap(), Some(id));
        assert_eq!(
            tx(|t| get(t, "legacy.token")).unwrap().unwrap().backend,
            "inline"
        );
        assert_eq!(tx(ids).unwrap().len(), 1);
    }

    #[test]
    fn list_returns_sorted() {
        let _db = test_db();
        tx(|t| upsert(t, "zeta", "inline", "", None)).unwrap();
        tx(|t| upsert(t, "alpha", "inline", "", None)).unwrap();
        tx(|t| upsert(t, "mike", "inline", "", None)).unwrap();
        let names: Vec<_> = tx(list).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["alpha", "mike", "zeta"]);
    }

    #[test]
    fn delete_removes_inline_value_too() {
        let _db = test_db();
        tx(|t| upsert(t, "k", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "k", "v")).unwrap();
        assert_eq!(
            tx(|t| read_inline_value(t, "k")).unwrap().as_deref(),
            Some("v")
        );

        let removed = tx(|t| delete(t, "k")).unwrap();
        assert!(removed);
        assert!(tx(|t| get(t, "k")).unwrap().is_none());
        assert!(tx(|t| read_inline_value(t, "k")).unwrap().is_none());
    }

    #[test]
    fn list_provider_instances_groups_by_instance() {
        let _db = test_db();
        tx(|t| upsert(t, "proxmox.delta.api_url", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "proxmox.delta.api_url", "https://delta:8006")).unwrap();
        tx(|t| upsert(t, "proxmox.delta.api_token", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "proxmox.delta.api_token", "tok-a")).unwrap();
        tx(|t| upsert(t, "proxmox.lab.api_url", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "proxmox.lab.api_url", "https://lab:8006")).unwrap();
        tx(|t| upsert(t, "unrelated", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "unrelated", "x")).unwrap();

        let instances = tx(|t| list_provider_instances(t, "proxmox")).unwrap();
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
        let _db = test_db();
        tx(|t| upsert(t, "github_token", "inline", "", None)).unwrap();
        tx(|t| write_inline_value(t, "github_token", "tok")).unwrap();
        assert_eq!(
            tx(|t| list_provider_instances(t, "github")).unwrap(),
            Vec::<ProviderInstance>::new()
        );
        assert_eq!(
            tx(|t| list_provider_instances(t, "github_token")).unwrap(),
            Vec::<ProviderInstance>::new()
        );
    }

    #[test]
    fn delete_missing_returns_false() {
        let _db = test_db();
        assert!(!tx(|t| delete(t, "nope")).unwrap());
    }

    fn plugin(name: &str) -> Principal {
        Principal::Plugin(name.to_owned())
    }

    fn seed(name: &str, value: &str) {
        tx(|t| {
            upsert(t, name, "inline", "", None)?;
            write_inline_value(t, name, value)
        })
        .unwrap();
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
        let _db = test_db();
        seed("s3.main.key", "v");
        let r = tx(|t| exec_secret_op(t, &plugin("s3"), &get_op("s3.main.key"))).unwrap();
        assert_eq!(r.value.as_deref(), Some("v"));
    }

    #[test]
    fn plugin_reads_granted_ref() {
        let _db = test_db();
        seed("gitea.token", "t");
        assert!(tx(|t| grant(t, "zot", "gitea.token", "operator")).unwrap());
        let r = tx(|t| exec_secret_op(t, &plugin("zot"), &get_op("gitea.token"))).unwrap();
        assert_eq!(r.value.as_deref(), Some("t"));
        let del = plugin_abi::SecretOp::Delete {
            name: "gitea.token".to_owned(),
        };
        assert!(denied(tx(|t| exec_secret_op(t, &plugin("zot"), &del))));
    }

    #[test]
    fn plugin_denied_other_plugins_secret() {
        let _db = test_db();
        seed("gitea.token", "t");
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin("zot"),
            &get_op("gitea.token")
        ))));
    }

    #[test]
    fn lookalike_prefix_denied() {
        let _db = test_db();
        seed("s3x.main.key", "v");
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin("s3"),
            &get_op("s3x.main.key")
        ))));
    }

    #[test]
    fn revoke_removes_access() {
        let _db = test_db();
        seed("gitea.token", "t");
        tx(|t| grant(t, "zot", "gitea.token", "operator")).unwrap();
        assert!(tx(|t| revoke(t, "zot", "gitea.token")).unwrap());
        assert_eq!(tx(list_grants).unwrap(), Vec::<SecretGrant>::new());
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin("zot"),
            &get_op("gitea.token")
        ))));
    }

    #[test]
    fn core_principal_unrestricted() {
        let _db = test_db();
        seed("gitea.token", "t");
        let r = tx(|t| exec_secret_op(t, &Principal::Core, &get_op("gitea.token"))).unwrap();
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
        let _db = test_db();
        seed("gitea.home.token", "t");
        seed(".x", "t");
        for p in ["", "gitea.home", "Gitea", "gitea.", ".", "g\u{e9}"] {
            assert!(
                denied(tx(|t| exec_secret_op(t, &plugin(p), &get_op(p)))),
                "{p}"
            );
        }
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin(""),
            &get_op(".x")
        ))));
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin("gitea.home"),
            &get_op("gitea.home.token")
        ))));
    }

    #[test]
    fn grant_does_not_permit_writes_or_exists_leak_beyond_grant() {
        let _db = test_db();
        seed("gitea.token", "t");
        tx(|t| grant(t, "zot", "gitea.token", "operator")).unwrap();
        let set = plugin_abi::SecretOp::Set {
            name: "gitea.token".to_owned(),
            value: "x".to_owned(),
            description: None,
        };
        assert!(denied(tx(|t| exec_secret_op(t, &plugin("zot"), &set))));
        let exists = plugin_abi::SecretOp::Exists {
            name: "gitea.other".to_owned(),
        };
        assert!(denied(tx(|t| exec_secret_op(t, &plugin("zot"), &exists))));
        assert!(denied(tx(|t| exec_secret_op(
            t,
            &plugin("zot"),
            &get_op("gitea.token.")
        ))));
    }
}
