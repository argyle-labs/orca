use anyhow::{Result, anyhow};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::abi::{StoreOp, StoreReply};
use crate::capsink::cap_route;

pub trait PluginSettings: Serialize + DeserializeOwned + schemars::JsonSchema + Default {}

impl<T: Serialize + DeserializeOwned + schemars::JsonSchema + Default> PluginSettings for T {}

fn store_op(op: &StoreOp) -> Result<StoreReply> {
    let reply = cap_route("store.op", &serde_json::to_string(op)?)
        .ok_or_else(|| anyhow!("core plugin store not installed (no capability sink)"))??;
    Ok(serde_json::from_str(&reply)?)
}

pub fn declare_settings<T: PluginSettings>() -> Result<()> {
    store_op(&StoreOp::DeclareSettings {
        schema: serde_json::to_string(&schemars::schema_for!(T))?,
        defaults: serde_json::to_string(&T::default())?,
    })
    .map(drop)
}

pub fn settings<T: PluginSettings>() -> Result<T> {
    store_op(&StoreOp::Settings)?
        .value
        .map_or_else(|| Ok(T::default()), |v| Ok(serde_json::from_str(&v)?))
}

pub fn get<T: DeserializeOwned>(key: &str) -> Result<Option<T>> {
    store_op(&StoreOp::Get {
        key: key.to_owned(),
    })?
    .value
    .map(|v| serde_json::from_str(&v))
    .transpose()
    .map_err(Into::into)
}

pub fn set<T: Serialize>(key: &str, value: &T) -> Result<()> {
    store_op(&StoreOp::Set {
        key: key.to_owned(),
        value: serde_json::to_string(value)?,
    })
    .map(drop)
}

pub fn delete(key: &str) -> Result<bool> {
    Ok(store_op(&StoreOp::Delete {
        key: key.to_owned(),
    })?
    .found)
}

pub fn keys() -> Result<Vec<String>> {
    Ok(store_op(&StoreOp::Keys)?.keys)
}
