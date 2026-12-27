use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use anyhow::Result;
use contract::backup::{BackupSchedule, Placement, Retention};
use contract::{BoxFuture, ToolCtx};

use super::store::BackupStore;

pub use contract::backup::TargetLocation;

pub trait BackupTargetProvider: Send + Sync {
    fn kind(&self) -> &str;

    fn title(&self) -> &str {
        self.kind()
    }

    fn open<'a>(&'a self, name: &'a str, ctx: &'a ToolCtx) -> BoxFuture<'a, Result<BackupStore>>;

    fn sync<'a>(&'a self, _name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn refresh<'a>(&'a self, _name: &'a str, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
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

    fn available<'a>(&'a self, _ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Vec<TargetLocation>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn backing_key<'a>(
        &'a self,
        name: &'a str,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String>> {
        let key = format!("{}://{}", self.kind(), name);
        Box::pin(async move { Ok(key) })
    }
}

pub(crate) fn placement() -> Placement {
    #[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
    struct PlacementRow {
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        labels: Vec<String>,
    }
    let read = db::pool::with_pooled_or_open(|conn| {
        db::config_store::get_local(conn, "backup", "placement")
    });
    match read {
        Ok(Some(row)) => match serde_json::from_str::<PlacementRow>(&row.json) {
            Ok(p) => Placement {
                host: p.host,
                labels: p.labels,
            },
            Err(e) => {
                tracing::warn!("[backup] bad backup/placement config, using bare: {e}");
                Placement::bare()
            }
        },
        Ok(None) => Placement::bare(),
        Err(e) => {
            tracing::warn!("[backup] cannot read backup/placement config, using bare: {e}");
            Placement::bare()
        }
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn BackupTargetProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_target(target: Arc<dyn BackupTargetProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let kind = target.kind().to_owned();
    if let Some(slot) = g.iter_mut().find(|t| t.kind() == kind) {
        *slot = target;
    } else {
        g.push(target);
    }
}

pub fn targets() -> Vec<Arc<dyn BackupTargetProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn target(kind: &str) -> Option<Arc<dyn BackupTargetProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|t| t.kind() == kind)
        .cloned()
}

pub fn deregister_target(kind: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|t| t.kind() != kind);
    before != g.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeTarget {
        kind: String,
        required_label: Option<String>,
    }

    impl BackupTargetProvider for FakeTarget {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn open<'a>(
            &'a self,
            _name: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<BackupStore>> {
            Box::pin(async { Ok(BackupStore::new("/tmp/fake")) })
        }
        fn fits(&self, placement: &Placement) -> bool {
            self.required_label
                .as_ref()
                .is_none_or(|l| placement.has(l))
        }
    }

    #[test]
    fn register_lookup_replace_deregister() {
        let kind = "fake-target-kind";
        deregister_target(kind);
        assert!(target(kind).is_none());

        register_target(Arc::new(FakeTarget {
            kind: kind.into(),
            required_label: None,
        }));
        let t = target(kind).expect("registered");
        assert_eq!(t.kind(), kind);
        assert_eq!(t.title(), kind, "title defaults to kind");

        register_target(Arc::new(FakeTarget {
            kind: kind.into(),
            required_label: None,
        }));
        assert_eq!(targets().iter().filter(|t| t.kind() == kind).count(), 1);

        assert!(deregister_target(kind));
        assert!(target(kind).is_none());
    }

    #[test]
    fn fits_gates_offering_by_placement_label() {
        let label_gated = FakeTarget {
            kind: "label-gated".into(),
            required_label: Some("some-platform".into()),
        };
        assert!(!label_gated.fits(&Placement::bare()));
        assert!(label_gated.fits(&Placement::with_labels(["some-platform".to_owned()])));

        let anywhere = FakeTarget {
            kind: "anywhere".into(),
            required_label: None,
        };
        assert!(anywhere.fits(&Placement::bare()));
    }
}
