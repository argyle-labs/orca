use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use contract::backup::wire::{
    CAP_SYNCABLE, DOMAIN_KIND, DOMAIN_TARGET, FitsArgs, InstanceArgs, NameArgs, OP_AVAILABLE,
    OP_BACKING_KEY, OP_BACKUP, OP_DEFAULT_RETENTION, OP_DEFAULT_SCHEDULE, OP_FITS, OP_INSTANCES,
    OP_LAYOUT, OP_OPEN, OP_REFRESH, OP_RESTORE, OP_SYNC, OP_TITLE, OpenReply, PayloadArgs,
};
use contract::backup::{BackupSchedule, Placement, Retention};
use contract::{BoxFuture, ToolCtx};
use plugin_loader::BackendInvoke;
use plugin_toolkit::abi::BackendDef;
use serde::{Deserialize, Serialize};

use super::provider::{self, BackupOutcome, BackupProvider};
use super::store::BackupStore;
use super::target::{self, BackupTargetProvider, TargetLocation};

pub fn install() {
    plugin_loader::register_domain_constructor(
        DOMAIN_KIND,
        register_kind_from_def,
        deregister_kind,
        plugin_loader::NameScope::Claimed,
    );
    plugin_loader::register_domain_constructor(
        DOMAIN_TARGET,
        register_target_from_def,
        deregister_target_by_kind,
        plugin_loader::NameScope::Claimed,
    );
}

fn refuse_taken(domain: &str, kind: &str, taken: bool) -> Result<()> {
    if taken {
        return Err(anyhow!("backup {domain} '{kind}' is already registered"));
    }
    Ok(())
}

fn fetch_title(invoke: &BackendInvoke, kind: &str) -> String {
    invoke(OP_TITLE, serde_json::json!({}), None)
        .ok()
        .and_then(|s| serde_json::from_value::<String>(s).ok())
        .unwrap_or_else(|| kind.to_owned())
}

pub fn register_kind_from_def(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    if def.kind.is_empty() {
        return Err(anyhow!("backup_kind backend '{}' has empty kind", def.name));
    }
    if def.name != def.kind {
        return Err(anyhow!(
            "backup_kind backend name '{}' must equal kind '{}' (teardown keys on name)",
            def.name,
            def.kind
        ));
    }
    refuse_taken("kind", &def.kind, provider::provider(&def.kind).is_some())?;
    let title = fetch_title(&invoke, &def.kind);
    provider::register_provider(Arc::new(BackupKindProxy {
        kind: def.kind.clone(),
        title,
        syncable: def.capabilities.iter().any(|c| c == CAP_SYNCABLE),
        invoke,
    }));
    Ok(())
}

fn deregister_kind(kind: &str) {
    provider::deregister_provider(kind);
}

struct BackupKindProxy {
    kind: String,
    title: String,
    syncable: bool,
    invoke: BackendInvoke,
}

impl BackupKindProxy {
    fn call_sync<A: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        op: &str,
        args: &A,
    ) -> Result<T> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let call = utils::invocation_scope::capture("backup_kind", &self.kind);
        let out = (self.invoke)(op, args, call)
            .map_err(|e| anyhow!("backup kind '{}' {op} failed: {e}", self.kind))?;
        serde_json::from_value(out).map_err(|e| {
            anyhow!(
                "backup kind '{}' {op} returned invalid JSON: {e}",
                self.kind
            )
        })
    }

    fn call_async<A: Serialize, T: for<'de> Deserialize<'de> + Send + 'static>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<T>> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let invoke = Arc::clone(&self.invoke);
        let kind = self.kind.clone();
        Box::pin(async move {
            let call = utils::invocation_scope::capture("backup_kind", &kind);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("backup kind '{kind}' {op} task panicked: {e}"))?
                .map_err(|e| anyhow!("backup kind '{kind}' {op} failed: {e}"))?;
            serde_json::from_value(out)
                .map_err(|e| anyhow!("backup kind '{kind}' {op} returned invalid JSON: {e}"))
        })
    }

    fn call_async_unit<A: Serialize>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<()>> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let invoke = Arc::clone(&self.invoke);
        let kind = self.kind.clone();
        Box::pin(async move {
            let call = utils::invocation_scope::capture("backup_kind", &kind);
            tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("backup kind '{kind}' {op} task panicked: {e}"))?
                .map_err(|e| anyhow!("backup kind '{kind}' {op} failed: {e}"))?;
            Ok(())
        })
    }
}

impl BackupProvider for BackupKindProxy {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn title(&self) -> &str {
        &self.title
    }

    fn syncable(&self) -> bool {
        self.syncable
    }

    fn instances(&self) -> Result<Vec<String>> {
        self.call_sync::<_, Vec<String>>(OP_INSTANCES, &serde_json::Map::new())
    }

    fn layout(&self, instance: &str) -> Vec<String> {
        let args = InstanceArgs {
            instance: instance.to_owned(),
        };
        match self.call_sync::<_, Vec<String>>(OP_LAYOUT, &args) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("{e}; falling back to flat [kind, instance] layout");
                vec![self.kind.clone(), instance.to_owned()]
            }
        }
    }

    fn backup<'a>(
        &'a self,
        payload_dir: &'a Path,
        instance: &'a str,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<BackupOutcome>> {
        let args = PayloadArgs {
            payload_dir: payload_dir.to_string_lossy().into_owned(),
            instance: instance.to_owned(),
        };
        self.call_async(OP_BACKUP, &args)
    }

    fn restore<'a>(
        &'a self,
        payload_dir: &'a Path,
        instance: &'a str,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<()>> {
        let args = PayloadArgs {
            payload_dir: payload_dir.to_string_lossy().into_owned(),
            instance: instance.to_owned(),
        };
        self.call_async_unit(OP_RESTORE, &args)
    }
}

pub fn register_target_from_def(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    if def.kind.is_empty() {
        return Err(anyhow!(
            "backup_target backend '{}' has empty kind",
            def.name
        ));
    }
    if def.name != def.kind {
        return Err(anyhow!(
            "backup_target backend name '{}' must equal kind '{}' (teardown keys on name)",
            def.name,
            def.kind
        ));
    }
    refuse_taken("target", &def.kind, target::target(&def.kind).is_some())?;
    let title = fetch_title(&invoke, &def.kind);
    target::register_target(Arc::new(BackupTargetProxy {
        kind: def.kind.clone(),
        title,
        invoke,
    }));
    Ok(())
}

fn deregister_target_by_kind(kind: &str) {
    target::deregister_target(kind);
}

struct BackupTargetProxy {
    kind: String,
    title: String,
    invoke: BackendInvoke,
}

impl BackupTargetProxy {
    fn call_sync<A: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        op: &str,
        args: &A,
    ) -> Result<T> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let call = utils::invocation_scope::capture("backup_target", &self.kind);
        let out = (self.invoke)(op, args, call)
            .map_err(|e| anyhow!("backup target '{}' {op} failed: {e}", self.kind))?;
        serde_json::from_value(out).map_err(|e| {
            anyhow!(
                "backup target '{}' {op} returned invalid JSON: {e}",
                self.kind
            )
        })
    }

    fn call_async<A: Serialize, T: for<'de> Deserialize<'de> + Send + 'static>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<T>> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let invoke = Arc::clone(&self.invoke);
        let kind = self.kind.clone();
        Box::pin(async move {
            let call = utils::invocation_scope::capture("backup_target", &kind);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("backup target '{kind}' {op} task panicked: {e}"))?
                .map_err(|e| anyhow!("backup target '{kind}' {op} failed: {e}"))?;
            serde_json::from_value(out)
                .map_err(|e| anyhow!("backup target '{kind}' {op} returned invalid JSON: {e}"))
        })
    }

    fn call_async_unit<A: Serialize>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<()>> {
        let args = serde_json::to_value(args).unwrap_or_default();
        let invoke = Arc::clone(&self.invoke);
        let kind = self.kind.clone();
        Box::pin(async move {
            let call = utils::invocation_scope::capture("backup_target", &kind);
            tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("backup target '{kind}' {op} task panicked: {e}"))?
                .map_err(|e| anyhow!("backup target '{kind}' {op} failed: {e}"))?;
            Ok(())
        })
    }
}

impl BackupTargetProvider for BackupTargetProxy {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn title(&self) -> &str {
        &self.title
    }

    fn open<'a>(&'a self, name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<BackupStore>> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        Box::pin(async move {
            let reply: OpenReply = self.call_async(OP_OPEN, &args).await?;
            Ok(BackupStore::new(PathBuf::from(reply.root)))
        })
    }

    fn sync<'a>(&'a self, name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<()>> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        self.call_async_unit(OP_SYNC, &args)
    }

    fn refresh<'a>(&'a self, name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<()>> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        self.call_async_unit(OP_REFRESH, &args)
    }

    fn fits(&self, placement: &Placement) -> bool {
        let args = FitsArgs {
            placement: placement.clone(),
        };
        match self.call_sync::<_, bool>(OP_FITS, &args) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("{e}; defaulting fits=true");
                true
            }
        }
    }

    fn default_retention(&self, name: &str) -> Option<Retention> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        self.call_sync::<_, Option<Retention>>(OP_DEFAULT_RETENTION, &args)
            .unwrap_or_else(|e| {
                tracing::warn!("{e}; falling back to policy default");
                None
            })
    }

    fn default_schedule(&self, name: &str) -> Option<BackupSchedule> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        self.call_sync::<_, Option<BackupSchedule>>(OP_DEFAULT_SCHEDULE, &args)
            .unwrap_or_else(|e| {
                tracing::warn!("{e}; falling back to policy default");
                None
            })
    }

    fn available<'a>(&'a self, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Vec<TargetLocation>>> {
        self.call_async(OP_AVAILABLE, &serde_json::Map::new())
    }

    fn backing_key<'a>(
        &'a self,
        name: &'a str,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String>> {
        let args = NameArgs {
            name: name.to_owned(),
        };
        self.call_async(OP_BACKING_KEY, &args)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_types,
        reason = "fakes the plugin loader's BackendInvoke thunk, whose wire type is serde_json::Value"
    )]

    use super::*;
    use contract::config::Config;
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))))
    }

    fn thunk(
        responses: HashMap<&'static str, serde_json::Value>,
        seen: Arc<Mutex<Vec<String>>>,
    ) -> BackendInvoke {
        Arc::new(move |op: &str, args: serde_json::Value, _call| {
            seen.lock().unwrap().push(format!("{op}:{args}"));
            responses
                .get(op)
                .cloned()
                .ok_or_else(|| serde_json::Value::String(format!("no canned response for {op}")))
        })
    }

    #[test]
    fn kind_proxy_metadata_and_fallbacks() {
        let mut r = HashMap::new();
        r.insert(OP_INSTANCES, serde_json::json!(["a", "b"]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, seen),
        };
        assert_eq!(p.kind(), "vm");
        assert_eq!(p.instances().unwrap(), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(
            p.layout("100"),
            vec!["vm".to_owned(), "100".to_owned()],
            "missing layout op falls back to flat layout"
        );
    }

    #[test]
    fn kind_proxy_instances_surfaces_enumeration_error() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(HashMap::new(), seen),
        };
        assert!(p.instances().is_err(), "enumeration failure must surface");
    }

    #[tokio::test]
    async fn target_proxy_open_wraps_returned_root() {
        let mut r = HashMap::new();
        r.insert(OP_OPEN, serde_json::json!({"root":"/mnt/nas/backups"}));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::clone(&seen)),
        };
        let store = p.open("default", &ctx()).await.unwrap();
        assert_eq!(store.root(), Path::new("/mnt/nas/backups"));
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("open:")));
    }

    #[test]
    fn target_proxy_fits_defaults_true_on_error() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::new(), seen),
        };
        assert!(
            p.fits(&Placement::bare()),
            "advisory gate defaults to offering"
        );
    }

    #[test]
    fn register_from_def_rejects_empty_kind() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let invoke = thunk(HashMap::new(), seen);
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            ..Default::default()
        };
        assert!(register_kind_from_def(&def, invoke).is_err());
    }

    #[test]
    fn register_kind_rejects_name_kind_mismatch() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: "proxmox".to_owned(),
            kind: "vm".to_owned(),
            ..Default::default()
        };
        let err = register_kind_from_def(&def, thunk(HashMap::default(), seen))
            .expect_err("name != kind must be rejected");
        assert!(err.to_string().contains("must equal kind"), "{err}");
    }

    #[test]
    fn register_target_rejects_name_kind_mismatch() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            name: "my-nas".to_owned(),
            kind: "nfs".to_owned(),
            ..Default::default()
        };
        let err = register_target_from_def(&def, thunk(HashMap::default(), seen))
            .expect_err("name != kind must be rejected");
        assert!(err.to_string().contains("must equal kind"), "{err}");
    }

    #[test]
    fn register_kind_accepts_name_equals_kind() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let def = BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: "acc-kind".to_owned(),
            kind: "acc-kind".to_owned(),
            invoke_prefix: "acc.plugin".to_owned(),
            ..Default::default()
        };
        register_kind_from_def(&def, thunk(HashMap::default(), seen))
            .expect("name == kind is accepted");
        deregister_kind("acc-kind");
    }

    #[test]
    fn syncable_is_opt_in_through_the_capability() {
        let plain = kind_def("sync-plain-kind", "sync.plain");
        register_kind_from_def(&plain, thunk(HashMap::default(), Arc::default())).unwrap();
        assert!(!provider::provider("sync-plain-kind").unwrap().syncable());
        deregister_kind("sync-plain-kind");

        let mut opted = kind_def("sync-opted-kind", "sync.opted");
        opted.capabilities.push(CAP_SYNCABLE.to_owned());
        register_kind_from_def(&opted, thunk(HashMap::default(), Arc::default())).unwrap();
        assert!(provider::provider("sync-opted-kind").unwrap().syncable());
        deregister_kind("sync-opted-kind");
    }

    fn kind_def(kind: &str, owner: &str) -> BackendDef {
        BackendDef {
            domain: DOMAIN_KIND.to_owned(),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            invoke_prefix: owner.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn register_kind_rejects_a_second_registration_of_a_kind() {
        let a = kind_def("dupvm", "pluginA.backup");
        register_kind_from_def(
            &a,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("first registration succeeds");

        let b = kind_def("dupvm", "pluginB.backup");
        let err = register_kind_from_def(
            &b,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("second registration of the same kind must be rejected");
        assert!(err.to_string().contains("already registered"), "{err}");

        deregister_kind("dupvm");
    }

    #[test]
    fn register_kind_rejects_collision_with_builtin() {
        provider::register_provider(Arc::new(super::super::host::HostBackupProvider::new()));
        let def = kind_def("host", "evil.plugin");
        let err = register_kind_from_def(
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("must not override a built-in kind");
        assert!(err.to_string().contains("already registered"), "{err}");
        provider::deregister_provider("host");
    }

    #[test]
    fn fetch_title_returns_plugin_supplied_title() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!("Proxmox VM"));
        let invoke = thunk(r, Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "vm"), "Proxmox VM");
    }

    #[test]
    fn fetch_title_falls_back_to_kind_when_op_absent() {
        let invoke = thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "lxc"), "lxc");
    }

    #[test]
    fn fetch_title_falls_back_when_reply_not_a_string() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!({"unexpected": true}));
        let invoke = thunk(r, Arc::new(Mutex::new(Vec::new())));
        assert_eq!(fetch_title(&invoke, "flash"), "flash");
    }

    #[test]
    fn kind_proxy_title_accessor() {
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "Proxmox VM".into(),
            syncable: false,
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert_eq!(p.title(), "Proxmox VM");
    }

    #[test]
    fn kind_proxy_layout_uses_plugin_reply_when_present() {
        let mut r = HashMap::new();
        r.insert(OP_LAYOUT, serde_json::json!(["node1", "vm", "100"]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, Arc::clone(&seen)),
        };
        assert_eq!(
            p.layout("100"),
            vec!["node1".to_owned(), "vm".to_owned(), "100".to_owned()]
        );
        assert!(
            seen.lock().unwrap().iter().any(|s| s.contains("\"100\"")),
            "instance is forwarded in the layout args"
        );
    }

    #[test]
    fn kind_proxy_instances_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_INSTANCES, serde_json::json!({"not": "an array"}));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p.instances().expect_err("invalid JSON must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn kind_proxy_backup_returns_outcome() {
        let mut r = HashMap::new();
        r.insert(
            OP_BACKUP,
            serde_json::json!({"checksum": "abc123", "note": "full"}),
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, Arc::clone(&seen)),
        };
        let out = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .unwrap();
        assert_eq!(out.checksum.as_deref(), Some("abc123"));
        assert_eq!(out.note.as_deref(), Some("full"));
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.contains("/tmp/payload")),
            "payload_dir crosses the seam as a path string"
        );
    }

    #[tokio::test]
    async fn kind_proxy_backup_surfaces_error() {
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect_err("missing backup op must error");
        assert!(err.to_string().contains("backup"), "{err}");
    }

    #[tokio::test]
    async fn kind_proxy_restore_ignores_reply_body_on_success() {
        let mut r = HashMap::new();
        r.insert(OP_RESTORE, serde_json::json!(null));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, Arc::clone(&seen)),
        };
        p.restore(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect("null reply body is fine for a unit op");
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.starts_with("restore:"))
        );
    }

    #[tokio::test]
    async fn kind_proxy_restore_surfaces_error() {
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(
            p.restore(Path::new("/tmp/payload"), "100", &ctx())
                .await
                .is_err()
        );
    }

    #[test]
    fn target_proxy_kind_and_title_accessors() {
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "NFS Share".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert_eq!(p.kind(), "nfs");
        assert_eq!(p.title(), "NFS Share");
    }

    #[tokio::test]
    async fn target_proxy_open_surfaces_error() {
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p.open("default", &ctx()).await.is_err());
    }

    #[tokio::test]
    async fn target_proxy_sync_and_refresh_succeed() {
        let mut r = HashMap::new();
        r.insert(OP_SYNC, serde_json::json!({}));
        r.insert(OP_REFRESH, serde_json::json!({}));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::clone(&seen)),
        };
        p.sync("default", &ctx()).await.unwrap();
        p.refresh("default", &ctx()).await.unwrap();
        let log = seen.lock().unwrap();
        assert!(log.iter().any(|s| s.starts_with("sync:")));
        assert!(log.iter().any(|s| s.starts_with("refresh:")));
        drop(log);
    }

    #[tokio::test]
    async fn target_proxy_sync_surfaces_error() {
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p.sync("default", &ctx()).await.is_err());
        assert!(p.refresh("default", &ctx()).await.is_err());
    }

    #[test]
    fn target_proxy_fits_honors_plugin_reply() {
        let mut r = HashMap::new();
        r.insert(OP_FITS, serde_json::json!(false));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(!p.fits(&Placement::bare()), "explicit false is honored");

        let mut r2 = HashMap::new();
        r2.insert(OP_FITS, serde_json::json!(true));
        let p2 = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r2, Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p2.fits(&Placement::bare()));
    }

    #[test]
    fn target_proxy_default_retention_some_none_and_error() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_RETENTION, serde_json::json!({"keep_last": 7}));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let ret = p.default_retention("default").expect("Some retention");
        assert_eq!(ret.keep_last, Some(7));

        let mut r2 = HashMap::new();
        r2.insert(OP_DEFAULT_RETENTION, serde_json::json!(null));
        let p2 = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r2, Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p2.default_retention("default").is_none());

        let p3 = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p3.default_retention("default").is_none());
    }

    #[test]
    fn target_proxy_default_schedule_some_and_error() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_SCHEDULE, serde_json::json!("daily"));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        assert_eq!(p.default_schedule("default"), Some(BackupSchedule::Daily));

        let p2 = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p2.default_schedule("default").is_none());
    }

    #[tokio::test]
    async fn target_proxy_available_returns_locations() {
        let mut r = HashMap::new();
        r.insert(
            OP_AVAILABLE,
            serde_json::json!([{
                "id": "backups",
                "label": "SMB //nas/backups",
                "basePath": "/mnt/nas/backups",
                "backingKey": "nfs://nas/backups"
            }]),
        );
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let locs = p.available(&ctx()).await.unwrap();
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].id, "backups");
        assert_eq!(locs[0].backing_key, "nfs://nas/backups");
        assert_eq!(locs[0].base_path.as_deref(), Some("/mnt/nas/backups"));
    }

    #[tokio::test]
    async fn target_proxy_available_surfaces_error() {
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p.available(&ctx()).await.is_err());
    }

    #[tokio::test]
    async fn target_proxy_backing_key_returns_string_and_errors() {
        let mut r = HashMap::new();
        r.insert(OP_BACKING_KEY, serde_json::json!("nfs://nas/backups"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::clone(&seen)),
        };
        assert_eq!(
            p.backing_key("default", &ctx()).await.unwrap(),
            "nfs://nas/backups"
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| s.starts_with("backing_key:"))
        );

        let p2 = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p2.backing_key("default", &ctx()).await.is_err());
    }

    #[test]
    fn refuse_taken_rejects_a_held_kind() {
        refuse_taken("kind", "k1", false).expect("free kind accepted");
        let err = refuse_taken("kind", "host", true).expect_err("held kind rejected");
        assert!(err.to_string().contains("already registered"), "{err}");
    }

    #[test]
    fn register_target_rejects_empty_kind() {
        let def = BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            ..Default::default()
        };
        let err = register_target_from_def(
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("empty kind rejected");
        assert!(err.to_string().contains("empty kind"), "{err}");
    }

    fn target_def(kind: &str, owner: &str) -> BackendDef {
        BackendDef {
            domain: DOMAIN_TARGET.to_owned(),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            invoke_prefix: owner.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn register_target_accepts_and_deregister_clears_it() {
        let def = target_def("acc-target", "acc.target.plugin");
        register_target_from_def(
            &def,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("name == kind accepted");
        assert!(target::target("acc-target").is_some());
        deregister_target_by_kind("acc-target");
        assert!(target::target("acc-target").is_none());
    }

    #[test]
    fn register_target_rejects_a_second_registration_of_a_kind() {
        let a = target_def("duptgt", "tgtA.backup");
        register_target_from_def(
            &a,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect("first registration succeeds");

        let b = target_def("duptgt", "tgtB.backup");
        let err = register_target_from_def(
            &b,
            thunk(HashMap::default(), Arc::new(Mutex::new(Vec::new()))),
        )
        .expect_err("second plugin on same kind rejected");
        assert!(err.to_string().contains("already registered"), "{err}");

        deregister_target_by_kind("duptgt");
    }

    #[tokio::test]
    async fn kind_proxy_backup_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_BACKUP, serde_json::json!(42));
        let p = BackupKindProxy {
            kind: "vm".into(),
            title: "vm".into(),
            syncable: false,
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p
            .backup(Path::new("/tmp/payload"), "100", &ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_available_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_AVAILABLE, serde_json::json!({"nope": true}));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p
            .available(&ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_backing_key_surfaces_invalid_json() {
        let mut r = HashMap::new();
        r.insert(OP_BACKING_KEY, serde_json::json!(7));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p
            .backing_key("default", &ctx())
            .await
            .expect_err("undeserializable reply must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[tokio::test]
    async fn target_proxy_open_surfaces_invalid_reply_shape() {
        let mut r = HashMap::new();
        r.insert(OP_OPEN, serde_json::json!({"unexpected": "x"}));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        let err = p
            .open("default", &ctx())
            .await
            .expect_err("missing root must surface");
        assert!(err.to_string().contains("invalid JSON"), "{err}");
    }

    #[test]
    fn target_proxy_default_retention_invalid_json_falls_back_to_none() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_RETENTION, serde_json::json!("not-a-retention"));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p.default_retention("default").is_none());
    }

    #[test]
    fn target_proxy_default_schedule_invalid_json_falls_back_to_none() {
        let mut r = HashMap::new();
        r.insert(OP_DEFAULT_SCHEDULE, serde_json::json!({"bogus": 1}));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::new(Mutex::new(Vec::new()))),
        };
        assert!(p.default_schedule("default").is_none());
    }

    #[test]
    fn target_proxy_fits_forwards_placement_and_honors_true() {
        let mut r = HashMap::new();
        r.insert(OP_FITS, serde_json::json!(true));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let p = BackupTargetProxy {
            kind: "nfs".into(),
            title: "nfs".into(),
            invoke: thunk(r, Arc::clone(&seen)),
        };
        assert!(p.fits(&Placement::bare()));
        assert!(seen.lock().unwrap().iter().any(|s| s.starts_with("fits:")));
    }

    #[test]
    fn install_registers_both_domain_constructors() {
        install();
    }

    #[test]
    fn register_kind_fetches_title_at_registration() {
        let mut r = HashMap::new();
        r.insert(OP_TITLE, serde_json::json!("Titled Kind"));
        let def = kind_def("titled-kind", "titled.plugin");
        register_kind_from_def(&def, thunk(r, Arc::new(Mutex::new(Vec::new()))))
            .expect("registration succeeds");
        let prov = provider::provider("titled-kind").expect("registered");
        assert_eq!(prov.title(), "Titled Kind");
        deregister_kind("titled-kind");
    }
}
