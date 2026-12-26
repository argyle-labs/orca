use anyhow::{Context, Result};
use contract::{BoxFuture, ToolCtx};
use serde::{Deserialize, Serialize};

use super::store::BackupStore;
use super::target::{BackupTargetProvider, TargetLocation};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalTargetConfig {
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LocalTarget;

impl LocalTarget {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn row_name(name: &str) -> String {
        format!("target:local:{name}")
    }
}

impl BackupTargetProvider for LocalTarget {
    fn kind(&self) -> &'static str {
        "local"
    }

    fn title(&self) -> &'static str {
        "Local filesystem"
    }

    fn open<'a>(&'a self, name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<BackupStore>> {
        Box::pin(async move {
            let cfg = load_config(name);
            match cfg.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                Some(path) => {
                    std::fs::create_dir_all(path)
                        .with_context(|| format!("create local backup target dir {path}"))?;
                    Ok(BackupStore::new(path))
                }
                None => BackupStore::default_store(),
            }
        })
    }

    fn available<'a>(&'a self, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Vec<TargetLocation>>> {
        Box::pin(async move {
            let base = BackupStore::default_store()?
                .root()
                .to_string_lossy()
                .into_owned();
            Ok(vec![TargetLocation {
                id: "default".to_owned(),
                label: format!("Local filesystem ({base})"),
                base_path: Some(base),
                backing_key: local_backing_key(),
            }])
        })
    }

    fn backing_key<'a>(
        &'a self,
        _name: &'a str,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async { Ok(local_backing_key()) })
    }
}

fn local_backing_key() -> String {
    format!(
        "local://{}",
        system::host_identity::cli_hostname_or_fallback()
    )
}

fn load_config(name: &str) -> LocalTargetConfig {
    let row_name = LocalTarget::row_name(name);
    let read = db::pool::with_pooled_or_open(|conn| {
        db::config_store::get_local(conn, "backup", &row_name)
    });
    match read {
        Ok(Some(row)) => serde_json::from_str::<LocalTargetConfig>(&row.json).unwrap_or_else(|e| {
            tracing::warn!("[backup:local] bad backup/{row_name} config, using default store: {e}");
            LocalTargetConfig::default()
        }),
        Ok(None) => LocalTargetConfig::default(),
        Err(e) => {
            tracing::warn!(
                "[backup:local] cannot read backup/{row_name} config, using default store: {e}"
            );
            LocalTargetConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_and_title() {
        let t = LocalTarget::new();
        assert_eq!(t.kind(), "local");
        assert_eq!(t.title(), "Local filesystem");
    }

    #[test]
    fn row_name_is_namespaced_by_kind() {
        assert_eq!(LocalTarget::row_name("default"), "target:local:default");
        assert_eq!(LocalTarget::row_name("cold"), "target:local:cold");
    }

    #[test]
    fn config_parses_path_and_defaults() {
        let none: LocalTargetConfig = serde_json::from_str("{}").unwrap();
        assert!(none.path.is_none());
        let some: LocalTargetConfig = serde_json::from_str(r#"{"path":"/mnt/backups"}"#).unwrap();
        assert_eq!(some.path.as_deref(), Some("/mnt/backups"));
    }

    #[test]
    fn store_roots_at_the_given_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("target-root");
        let store = BackupStore::new(&root);
        assert_eq!(store.root(), root.as_path());
    }
}
