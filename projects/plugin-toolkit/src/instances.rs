use std::collections::BTreeMap;

use anyhow::{Context, Result};
use fleet_config::common::SecretRefDecl;
use serde::de::DeserializeOwned;

use crate::abi::{DbOp, DbRow, SecretOp};
use crate::capsink::CapError;
use crate::contract::{OrcaError, ToolCtx};
use crate::runtime::{db_op_as, field_from_row, secret_op_as};
use crate::secrets::Secret;

const UNKNOWN_OP: &str = "unknown variant `instance_get`";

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

#[orca::object(error)]
pub enum InstanceSecretError {
    #[orca(display = "instance `{instance}` has no `{key}` secret")]
    Missing { instance: String, key: String },
    #[orca(display = "orca refused to read the `{key}` secret of instance `{instance}`: {why}")]
    Denied {
        instance: String,
        key: String,
        why: String,
    },
    #[orca(display = "the `{key}` secret of instance `{instance}` is unreadable: {why}")]
    SourceUnreadable {
        instance: String,
        key: String,
        why: String,
    },
    #[orca(
        display = "the `{key}` secret of instance `{instance}` needs a newer orca: this one cannot read instance secrets; update orca on this system"
    )]
    OrcaTooOld { instance: String, key: String },
}

impl<T: InstanceConfig> PluginInstance<T> {
    pub fn secret(&self, key: &str) -> Result<Secret<String>> {
        self.optional_secret(key)?.ok_or_else(|| {
            InstanceSecretError::Missing {
                instance: self.name.clone(),
                key: key.to_owned(),
            }
            .into()
        })
    }

    pub fn optional_secret(&self, key: &str) -> Result<Option<Secret<String>>> {
        let op = SecretOp::InstanceGet {
            instance: self.id.clone(),
            key: key.to_owned(),
        };
        let reply = secret_op_as(
            &op,
            #[cfg(feature = "db-incore")]
            &secrets::Principal::Plugin(T::PLUGIN.to_owned()),
        )
        .map_err(|e| self.secret_error(key, e))?;
        Ok(reply.value.map(Secret::new))
    }

    fn secret_error(&self, key: &str, error: anyhow::Error) -> anyhow::Error {
        let (instance, key) = (self.name.clone(), key.to_owned());
        let context = format!("reading the `{key}` secret of instance `{instance}`");
        let Some(CapError { kind, message, .. }) = error.downcast_ref::<CapError>() else {
            return error.context(context);
        };
        let why = message.clone();
        match kind.as_deref() {
            Some(plugin_proto::SECRET_DENIED) => InstanceSecretError::Denied { instance, key, why },
            Some(plugin_proto::SECRET_SOURCE_UNREADABLE) => {
                InstanceSecretError::SourceUnreadable { instance, key, why }
            }
            _ if message.contains(UNKNOWN_OP) => InstanceSecretError::OrcaTooOld { instance, key },
            _ => return error.context(context),
        }
        .into()
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capsink::{ERROR_KIND_MARKER, record_cap_call, with_cap_sink};

    #[orca::object]
    struct NoConfig {}

    impl InstanceConfig for NoConfig {
        const PLUGIN: &'static str = "alpha";
    }

    fn instance() -> PluginInstance<NoConfig> {
        PluginInstance {
            id: "i-1".to_owned(),
            name: "main".to_owned(),
            config: NoConfig {},
            secrets: BTreeMap::new(),
            enabled: true,
        }
    }

    fn failing(reply: String) -> anyhow::Error {
        with_cap_sink(Box::new(move |_: &str, _: &str| Err(reply.clone())), || {
            instance().secret("password")
        })
        .unwrap_err()
    }

    fn kinded(kind: &str) -> anyhow::Error {
        failing(format!("{ERROR_KIND_MARKER}{kind}{ERROR_KIND_MARKER}why"))
    }

    #[test]
    fn a_secret_is_asked_for_by_instance_id_and_key_alone() {
        let (value, cap, sent) = record_cap_call(r#"{"value":"v","found":true}"#, || {
            instance().secret("password")
        });
        assert_eq!(value.unwrap().expose_secret(), "v");
        assert_eq!(cap, "secret.op");
        assert_eq!(
            sent,
            r#"{"op":"instance_get","instance":"i-1","key":"password"}"#
        );
    }

    #[test]
    fn a_missing_key_is_an_error_only_when_required() {
        let absent = r#"{"value":null,"found":false}"#;
        let (optional, ..) = record_cap_call(absent, || instance().optional_secret("password"));
        assert!(optional.unwrap().is_none());
        let (required, ..) = record_cap_call(absent, || instance().secret("password"));
        assert!(matches!(
            required.unwrap_err().downcast_ref(),
            Some(InstanceSecretError::Missing { .. })
        ));
    }

    #[test]
    fn each_failure_has_its_own_error_naming_the_instance_and_key() {
        let denied = kinded(plugin_proto::SECRET_DENIED);
        let unreadable = kinded(plugin_proto::SECRET_SOURCE_UNREADABLE);
        let too_old = failing(
            "secret.op: bad op payload: unknown variant `instance_get`, expected one of `get`, `set`, `exists`, `delete`".to_owned(),
        );
        assert!(matches!(
            denied.downcast_ref(),
            Some(InstanceSecretError::Denied { .. })
        ));
        assert!(matches!(
            unreadable.downcast_ref(),
            Some(InstanceSecretError::SourceUnreadable { .. })
        ));
        assert!(matches!(
            too_old.downcast_ref(),
            Some(InstanceSecretError::OrcaTooOld { .. })
        ));
        for error in [denied, unreadable, too_old, failing("boom".to_owned())] {
            let text = format!("{error:#}");
            assert!(
                text.contains("`main`") && text.contains("`password`"),
                "{text}"
            );
            assert!(!text.contains(ERROR_KIND_MARKER), "{text:?}");
        }
    }
}
