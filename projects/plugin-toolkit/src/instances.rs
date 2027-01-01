use std::collections::BTreeMap;

use anyhow::{Context, Result};
use fleet_config::common::SecretRefDecl;
use serde::de::DeserializeOwned;

use crate::abi::{DbOp, DbRow};
use crate::runtime::{db_op, field_from_row};

pub trait InstanceConfig: DeserializeOwned + schemars::JsonSchema {
    const PLUGIN: &'static str;
}

#[derive(Debug, Clone)]
pub struct Instance<T> {
    pub id: String,
    pub name: String,
    pub config: T,
    pub secrets: BTreeMap<String, SecretRefDecl>,
    pub enabled: bool,
}

pub fn instances<T: InstanceConfig>() -> Result<Vec<Instance<T>>> {
    let reply = db_op(&DbOp::Get {
        namespace: String::new(),
        table: "instances".to_owned(),
        key_col: "plugin".to_owned(),
        key: T::PLUGIN.to_owned(),
    })?;
    reply.rows.iter().map(typed).collect()
}

fn typed<T: InstanceConfig>(row: &DbRow) -> Result<Instance<T>> {
    let name: String = field_from_row(row, "name")?;
    let config: String = field_from_row(row, "config")?;
    let secrets: String = field_from_row(row, "secrets")?;
    Ok(Instance {
        id: field_from_row(row, "id")?,
        config: serde_json::from_str(&config)
            .with_context(|| format!("instance `{name}` config does not fit its type"))?,
        secrets: serde_json::from_str(&secrets)
            .with_context(|| format!("instance `{name}` secrets are not references"))?,
        enabled: field_from_row(row, "enabled")?,
        name,
    })
}
