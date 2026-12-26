use std::path::Path;
use utils::json::JsonRpcValue;

use crate::contract::backup::wire::{
    FitsArgs, InstanceArgs, NameArgs, OP_AVAILABLE, OP_BACKING_KEY, OP_BACKUP,
    OP_DEFAULT_RETENTION, OP_DEFAULT_SCHEDULE, OP_FITS, OP_INSTANCES, OP_LAYOUT, OP_OPEN,
    OP_REFRESH, OP_RESTORE, OP_SYNC, OP_TITLE, OpenReply, PayloadArgs,
};
use crate::contract::backup::{
    BackupOutcome, BackupSchedule, Placement, Retention, TargetLocation,
};

pub trait BackupKindPlugin: Send + Sync {
    fn kind(&self) -> &str;

    fn title(&self) -> String {
        self.kind().to_owned()
    }

    fn instances(&self) -> Result<Vec<String>, String> {
        Ok(vec!["default".to_owned()])
    }

    fn layout(&self, instance: &str) -> Vec<String> {
        vec![self.kind().to_owned(), instance.to_owned()]
    }

    fn backup(&self, payload_dir: &Path, instance: &str) -> Result<BackupOutcome, String>;

    fn restore(&self, payload_dir: &Path, instance: &str) -> Result<(), String>;
}

pub trait BackupTargetPlugin: Send + Sync {
    fn kind(&self) -> &str;

    fn title(&self) -> String {
        self.kind().to_owned()
    }

    fn open(&self, name: &str) -> Result<String, String>;

    fn sync(&self, _name: &str) -> Result<(), String> {
        Ok(())
    }

    fn refresh(&self, _name: &str) -> Result<(), String> {
        Ok(())
    }

    fn fits(&self, _placement: &Placement) -> bool {
        true
    }

    fn default_retention(&self, _name: &str) -> Option<Retention> {
        None
    }

    fn default_schedule(&self, _name: &str) -> Option<BackupSchedule> {
        None
    }

    fn available(&self) -> Result<Vec<TargetLocation>, String> {
        Ok(Vec::new())
    }

    fn backing_key(&self, name: &str) -> Result<String, String> {
        Ok(format!("{}://{}", self.kind(), name))
    }
}

fn enc<T: serde::Serialize>(value: &T) -> Result<JsonRpcValue, JsonRpcValue> {
    serde_json::to_value(value)
        .map_err(|e| JsonRpcValue::String(format!("failed to encode result: {e}")))
}

fn dec<T: serde::de::DeserializeOwned>(op: &str, args: JsonRpcValue) -> Result<T, JsonRpcValue> {
    serde_json::from_value(args)
        .map_err(|e| JsonRpcValue::String(format!("invalid `{op}` args: {e}")))
}

pub fn dispatch_kind_op(
    plugin: &dyn BackupKindPlugin,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        OP_TITLE => enc(&plugin.title()),
        OP_INSTANCES => enc(&plugin.instances().map_err(JsonRpcValue::String)?),
        OP_LAYOUT => {
            let a: InstanceArgs = dec(op, args)?;
            enc(&plugin.layout(&a.instance))
        }
        OP_BACKUP => {
            let a: PayloadArgs = dec(op, args)?;
            enc(&plugin
                .backup(Path::new(&a.payload_dir), &a.instance)
                .map_err(JsonRpcValue::String)?)
        }
        OP_RESTORE => {
            let a: PayloadArgs = dec(op, args)?;
            plugin
                .restore(Path::new(&a.payload_dir), &a.instance)
                .map_err(JsonRpcValue::String)?;
            Ok(JsonRpcValue::Null)
        }
        other => Err(JsonRpcValue::String(format!(
            "backup kind has no operation '{other}'"
        ))),
    }
}

pub fn dispatch_target_op(
    plugin: &dyn BackupTargetPlugin,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        OP_TITLE => enc(&plugin.title()),
        OP_OPEN => {
            let a: NameArgs = dec(op, args)?;
            enc(&OpenReply {
                root: plugin.open(&a.name).map_err(JsonRpcValue::String)?,
            })
        }
        OP_SYNC => {
            let a: NameArgs = dec(op, args)?;
            plugin.sync(&a.name).map_err(JsonRpcValue::String)?;
            Ok(JsonRpcValue::Null)
        }
        OP_REFRESH => {
            let a: NameArgs = dec(op, args)?;
            plugin.refresh(&a.name).map_err(JsonRpcValue::String)?;
            Ok(JsonRpcValue::Null)
        }
        OP_FITS => {
            let a: FitsArgs = dec(op, args)?;
            enc(&plugin.fits(&a.placement))
        }
        OP_DEFAULT_RETENTION => {
            let a: NameArgs = dec(op, args)?;
            enc(&plugin.default_retention(&a.name))
        }
        OP_DEFAULT_SCHEDULE => {
            let a: NameArgs = dec(op, args)?;
            enc(&plugin.default_schedule(&a.name))
        }
        OP_AVAILABLE => enc(&plugin.available().map_err(JsonRpcValue::String)?),
        OP_BACKING_KEY => {
            let a: NameArgs = dec(op, args)?;
            enc(&plugin.backing_key(&a.name).map_err(JsonRpcValue::String)?)
        }
        other => Err(JsonRpcValue::String(format!(
            "backup target has no operation '{other}'"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeKind;
    impl BackupKindPlugin for FakeKind {
        fn kind(&self) -> &'static str {
            "vm"
        }
        fn title(&self) -> String {
            "Virtual Machines".to_owned()
        }
        fn instances(&self) -> Result<Vec<String>, String> {
            Ok(vec!["100".to_owned(), "101".to_owned()])
        }
        fn backup(&self, _dir: &Path, instance: &str) -> Result<BackupOutcome, String> {
            Ok(BackupOutcome {
                checksum: None,
                note: Some(format!("captured {instance}")),
                unchanged: false,
            })
        }
        fn restore(&self, _dir: &Path, _instance: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct UnchangedKind;
    impl BackupKindPlugin for UnchangedKind {
        fn kind(&self) -> &'static str {
            "game-saves"
        }
        fn backup(&self, _dir: &Path, _instance: &str) -> Result<BackupOutcome, String> {
            Ok(BackupOutcome::unchanged(Some("same saves".into())))
        }
        fn restore(&self, _dir: &Path, _instance: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn kind_dispatch_carries_unchanged_to_the_host() {
        let out = dispatch_kind_op(
            &UnchangedKind,
            OP_BACKUP,
            serde_json::json!({"payload_dir":"/t","instance":"elden"}),
        )
        .unwrap();
        assert_eq!(out.pointer("/unchanged"), Some(&serde_json::json!(true)));
        let back: BackupOutcome = serde_json::from_value(out).unwrap();
        assert!(back.unchanged);
    }

    #[test]
    fn kind_dispatch_routes_ops_and_defaults() {
        let p = FakeKind;
        assert_eq!(
            dispatch_kind_op(&p, OP_TITLE, serde_json::json!({})).unwrap(),
            serde_json::json!("Virtual Machines")
        );
        assert_eq!(
            dispatch_kind_op(&p, OP_INSTANCES, serde_json::json!({})).unwrap(),
            serde_json::json!(["100", "101"])
        );
        assert_eq!(
            dispatch_kind_op(&p, OP_LAYOUT, serde_json::json!({"instance":"100"})).unwrap(),
            serde_json::json!(["vm", "100"])
        );
        let out = dispatch_kind_op(
            &p,
            OP_BACKUP,
            serde_json::json!({"payload_dir":"/t","instance":"100"}),
        )
        .unwrap();
        assert!(out.to_string().contains("captured 100"));
        assert_eq!(
            dispatch_kind_op(
                &p,
                OP_RESTORE,
                serde_json::json!({"payload_dir":"/t","instance":"100"})
            )
            .unwrap(),
            JsonRpcValue::Null
        );
        assert!(dispatch_kind_op(&p, "bogus", serde_json::json!({})).is_err());
    }

    struct FakeTarget;
    impl BackupTargetPlugin for FakeTarget {
        fn kind(&self) -> &'static str {
            "pbs"
        }
        fn open(&self, name: &str) -> Result<String, String> {
            Ok(format!("/mnt/pbs/{name}"))
        }
    }

    #[test]
    fn target_dispatch_open_and_defaults() {
        let p = FakeTarget;
        assert_eq!(
            dispatch_target_op(&p, OP_OPEN, serde_json::json!({"name":"default"})).unwrap(),
            serde_json::json!({"root":"/mnt/pbs/default"})
        );
        assert_eq!(
            dispatch_target_op(&p, OP_FITS, serde_json::json!({"placement":{"labels":[]}}))
                .unwrap(),
            serde_json::json!(true)
        );
        assert_eq!(
            dispatch_target_op(&p, OP_BACKING_KEY, serde_json::json!({"name":"default"})).unwrap(),
            serde_json::json!("pbs://default")
        );
        assert_eq!(
            dispatch_target_op(&p, OP_AVAILABLE, serde_json::json!({})).unwrap(),
            serde_json::json!([])
        );
        assert_eq!(
            dispatch_target_op(&p, OP_SYNC, serde_json::json!({"name":"default"})).unwrap(),
            JsonRpcValue::Null
        );
    }
}
