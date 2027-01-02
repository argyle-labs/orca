use std::collections::BTreeMap;

use anyhow::{Context, Result};
use fleet_config::common::SecretRefDecl;
use plugin_abi::{DbOp, DbRow, DbValue, SecretOp};
use rusqlite::Connection;

use crate::sources::{self, ChainedSource};
use crate::{
    BACKEND_INLINE, ConnScope, Principal, SecretAccessDenied, exec_secret_op_via, read_external,
};

fn row_by_id(instance: &str) -> DbOp {
    DbOp::Get {
        namespace: String::new(),
        table: "instances".to_owned(),
        key_col: "id".to_owned(),
        key: instance.to_owned(),
    }
}

fn enabled(row: &DbRow) -> bool {
    matches!(
        row.get("enabled"),
        Some(DbValue::Int(1) | DbValue::Bool(true))
    )
}

pub(crate) fn ensure_own(
    conn: &Connection,
    plugin: &str,
    instance: &str,
) -> Result<std::result::Result<(), &'static str>> {
    let reply = db::plugin_db_policy::exec_db_op_policed(conn, &row_by_id(instance), plugin)?;
    Ok(match reply.rows.first() {
        None => Err("it has no instance with that id"),
        Some(row) if !enabled(row) => Err("the instance is disabled"),
        Some(_) => Ok(()),
    })
}

pub(crate) fn reference(
    conn: &Connection,
    plugin: &str,
    instance: &str,
    key: &str,
) -> Result<Option<SecretRefDecl>> {
    let reply = db::plugin_db_policy::exec_db_op_policed(conn, &row_by_id(instance), plugin)?;
    let Some(DbValue::Text(secrets)) = reply.rows.first().and_then(|row| row.get("secrets")) else {
        return Ok(None);
    };
    let mut references: BTreeMap<String, SecretRefDecl> = serde_json::from_str(secrets)
        .with_context(|| format!("the secrets of instance `{instance}` are not references"))?;
    Ok(references.remove(key))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretSourceUnreadable {
    pub secret: String,
    pub why: String,
}

impl std::fmt::Display for SecretSourceUnreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} could not be read: {}", self.secret, self.why)
    }
}

impl std::error::Error for SecretSourceUnreadable {}

pub(crate) fn read(
    principal: &Principal,
    op: &SecretOp,
    reference: &SecretRefDecl,
    with_conn: ConnScope<'_>,
) -> Result<String> {
    let unreadable = |why: String| SecretSourceUnreadable {
        secret: op.subject().into_owned(),
        why,
    };
    let sources =
        sources::chain(reference.source.as_deref()).map_err(|e| unreadable(format!("{e:#}")))?;
    let correlation_id = utils::id::new();
    for source in &sources {
        match read_from(source, principal, op, reference, with_conn) {
            Ok(value) => return Ok(value),
            Err(e) => match refusal(principal, op, e) {
                Ok(refused) => return Err(refused),
                Err(e) => {
                    tracing::warn!(%correlation_id, secret = %op.subject(), source = %source.name, "secrets source failed: {e:#}");
                }
            },
        }
    }
    let tried: Vec<&str> = sources.iter().map(|s| s.name.as_str()).collect();
    Err(unreadable(format!(
        "no value from source {} (ref {correlation_id})",
        tried.join(", then ")
    ))
    .into())
}

fn read_from(
    source: &ChainedSource,
    principal: &Principal,
    op: &SecretOp,
    reference: &SecretRefDecl,
    with_conn: ConnScope<'_>,
) -> Result<String> {
    let path = reference.path.as_str();
    if source.backend != BACKEND_INLINE {
        return read_external(principal, &op.subject(), &source.backend, path);
    }
    let name = path.replace('/', ".");
    exec_secret_op_via(principal, &SecretOp::Get { name: name.clone() }, with_conn)?
        .value
        .with_context(|| format!("no secret named '{name}'"))
}

fn refusal(
    principal: &Principal,
    op: &SecretOp,
    error: anyhow::Error,
) -> std::result::Result<anyhow::Error, anyhow::Error> {
    if error.is::<SecretAccessDenied>() {
        return Ok(error);
    }
    match (error.downcast::<contract::OrcaError>()?, principal) {
        (refused, Principal::Plugin(plugin)) => {
            Ok(SecretAccessDenied::new(plugin, op, refused.to_string()).into())
        }
        (refused, Principal::Core) => Ok(refused.into()),
    }
}
