use std::path::Path;
use std::sync::{Arc, LazyLock, RwLock};
use utils::sync::RwLockExt;

use anyhow::Result;
use contract::backup::wire::DOMAIN_KIND;
use contract::{BoxFuture, ToolCtx};

pub use contract::backup::BackupOutcome;

#[orca::seam(
    description = "Captures one kind of service's data as a backup payload and restores it.",
    path = contract::seam,
    domain = DOMAIN_KIND,
    feeds = "backups",
    register = register_provider,
    deregister = deregister_provider,
    scope = Claimed,
    state(
        title: String = super::proxy::kind_title?,
        syncable: bool = super::proxy::syncable,
    ),
    map_err = super::proxy::seam_error,
)]
pub trait BackupProvider: Send + Sync {
    fn name(&self) -> &str;

    fn title(&self) -> &str {
        self.name()
    }

    #[orca(proxy)]
    fn instances(&self) -> Result<Vec<String>> {
        Ok(vec!["default".to_owned()])
    }

    #[orca(named, after = super::proxy::layout_or_flat)]
    fn layout(&self, instance: &str) -> Vec<String> {
        vec![self.name().to_owned(), instance.to_owned()]
    }

    fn syncable(&self) -> bool {
        false
    }

    fn backup<'a>(
        &'a self,
        #[orca(rename = "payload_dir")] payload_dir: &'a Path,
        instance: &'a str,
        #[orca(skip)] ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<BackupOutcome>>;

    fn restore<'a>(
        &'a self,
        #[orca(rename = "payload_dir")] payload_dir: &'a Path,
        instance: &'a str,
        #[orca(skip)] ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<()>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn BackupProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn BackupProvider>) {
    let mut g = GLOBAL.write_now();
    let kind = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == kind) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn BackupProvider>> {
    GLOBAL.read_now().clone()
}

pub fn provider(kind: &str) -> Option<Arc<dyn BackupProvider>> {
    GLOBAL.read_now().iter().find(|p| p.name() == kind).cloned()
}

pub fn deregister_provider(kind: &str) -> bool {
    let mut g = GLOBAL.write_now();
    let before = g.len();
    g.retain(|p| p.name() != kind);
    before != g.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Fake {
        kind: String,
    }

    impl BackupProvider for Fake {
        fn name(&self) -> &str {
            &self.kind
        }
        fn instances(&self) -> Result<Vec<String>> {
            Ok(vec!["a".into(), "b".into()])
        }
        fn backup<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<BackupOutcome>> {
            Box::pin(async move {
                std::fs::write(payload_dir.join("marker"), b"x")?;
                Ok(BackupOutcome {
                    checksum: None,
                    note: Some("fake".into()),
                    unchanged: false,
                })
            })
        }
        fn restore<'a>(
            &'a self,
            _payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move { Ok(()) })
        }
    }

    #[test]
    fn register_lookup_replace_deregister() {
        let kind = "fake-test-provider";
        deregister_provider(kind);

        assert!(provider(kind).is_none());
        register_provider(Arc::new(Fake { kind: kind.into() }));
        let p = provider(kind).expect("registered");
        assert_eq!(p.name(), kind);
        assert_eq!(p.instances().unwrap(), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(p.title(), kind, "title defaults to kind");

        let before = providers().iter().filter(|p| p.name() == kind).count();
        register_provider(Arc::new(Fake { kind: kind.into() }));
        let after = providers().iter().filter(|p| p.name() == kind).count();
        assert_eq!(before, 1);
        assert_eq!(after, 1);

        assert!(deregister_provider(kind));
        assert!(provider(kind).is_none());
    }
}
