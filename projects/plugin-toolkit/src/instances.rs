use std::collections::BTreeMap;

use anyhow::{Context, Result};
use fleet_config::common::SecretRefDecl;
use serde::de::DeserializeOwned;

use crate::abi::{DbOp, DbRow};
use crate::contract::{OrcaError, ToolCtx};
use crate::runtime::{db_op_as, field_from_row};

pub trait InstanceConfig: DeserializeOwned + schemars::JsonSchema {
    const PLUGIN: &'static str;
}

#[derive(Debug, Clone)]
pub struct PluginInstance<T> {
    pub id: String,
    pub name: String,
    pub config: T,
    pub secrets: BTreeMap<String, SecretRefDecl>,
    pub enabled: bool,
}

pub fn instances<T: InstanceConfig>(ctx: &ToolCtx) -> Result<Vec<PluginInstance<T>>> {
    let plugin = ctx
        .plugin_principal()
        .ok_or_else(|| OrcaError::forbidden("instances are read only by a dispatched plugin"))?;
    if plugin != T::PLUGIN {
        return Err(OrcaError::forbidden(format!(
            "plugin `{plugin}` cannot read the instances of `{}`",
            T::PLUGIN
        ))
        .into());
    }
    let reply = db_op_as(
        &DbOp::Get {
            namespace: String::new(),
            table: "instances".to_owned(),
            key_col: "plugin".to_owned(),
            key: plugin.clone(),
        },
        &plugin,
    )?;
    reply.rows.iter().map(typed).collect()
}

fn typed<T: InstanceConfig>(row: &DbRow) -> Result<PluginInstance<T>> {
    let name: String = field_from_row(row, "name")?;
    let config: String = field_from_row(row, "config")?;
    let secrets: String = field_from_row(row, "secrets")?;
    Ok(PluginInstance {
        id: field_from_row(row, "id")?,
        config: serde_json::from_str(&config)
            .with_context(|| format!("instance `{name}` config does not fit its type"))?,
        secrets: serde_json::from_str(&secrets)
            .with_context(|| format!("instance `{name}` secrets are not references"))?,
        enabled: field_from_row(row, "enabled")?,
        name,
    })
}
