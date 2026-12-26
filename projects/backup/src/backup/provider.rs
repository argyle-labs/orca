use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use anyhow::Result;
use contract::{BoxFuture, ToolCtx};

pub use contract::backup::BackupOutcome;

pub trait BackupProvider: Send + Sync {
    fn kind(&self) -> &str;

    fn title(&self) -> &str {
        self.kind()
    }

    fn instances(&self) -> Result<Vec<String>> {
        Ok(vec!["default".to_owned()])
    }

    fn layout(&self, instance: &str) -> Vec<String> {
        vec![self.kind().to_owned(), instance.to_owned()]
    }

    fn syncable(&self) -> bool {
        false
    }

    fn backup<'a>(
        &'a self,
        payload_dir: &'a Path,
        instance: &'a str,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<BackupOutcome>>;

    fn restore<'a>(
        &'a self,
        payload_dir: &'a Path,
        instance: &'a str,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<()>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn BackupProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn BackupProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let kind = provider.kind().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.kind() == kind) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn BackupProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn provider(kind: &str) -> Option<Arc<dyn BackupProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|p| p.kind() == kind)
        .cloned()
}

pub fn deregister_provider(kind: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.kind() != kind);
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
        fn kind(&self) -> &str {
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
        assert_eq!(p.kind(), kind);
        assert_eq!(p.instances().unwrap(), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(p.title(), kind, "title defaults to kind");

        let before = providers().iter().filter(|p| p.kind() == kind).count();
        register_provider(Arc::new(Fake { kind: kind.into() }));
        let after = providers().iter().filter(|p| p.kind() == kind).count();
        assert_eq!(before, 1);
        assert_eq!(after, 1);

        assert!(deregister_provider(kind));
        assert!(provider(kind).is_none());
    }
}
