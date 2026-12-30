use std::sync::{Arc, LazyLock, RwLock};
use utils::sync::RwLockExt;

use anyhow::Result;
use contract::backup::wire::DOMAIN_TARGET;
use contract::backup::{BackupSchedule, Placement, Retention};
use contract::{BoxFuture, ToolCtx};

use super::store::BackupStore;

pub use contract::backup::TargetLocation;

#[derive::orca_seam(
    path = contract::seam,
    domain = DOMAIN_TARGET,
    register = register_target,
    deregister = deregister_target,
    scope = Claimed,
    state(title: String = super::proxy::target_title?),
    map_err = super::proxy::seam_error,
)]
pub trait BackupTargetProvider: Send + Sync {
    #[orca_seam(name)]
    fn kind(&self) -> &str;

    #[orca_seam(field = title)]
    fn title(&self) -> &str {
        self.kind()
    }

    #[orca_seam(named, after = super::proxy::open_store)]
    fn open<'a>(
        &'a self,
        name: &'a str,
        #[orca_seam(skip)] ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<BackupStore>>;

    #[orca_seam(named)]
    fn sync<'a>(
        &'a self,
        _name: &'a str,
        #[orca_seam(skip)] _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    #[orca_seam(named)]
    fn refresh<'a>(
        &'a self,
        _name: &'a str,
        #[orca_seam(skip)] _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    #[orca_seam(named, or_else = super::proxy::fits_by_default)]
    fn fits(&self, _placement: &Placement) -> bool {
        true
    }

    #[orca_seam(named, or_else = super::proxy::policy_default)]
    fn default_retention(&self, _name: &str) -> Option<Retention> {
        None
    }

    #[orca_seam(named, or_else = super::proxy::policy_default)]
    fn default_schedule(&self, _name: &str) -> Option<BackupSchedule> {
        None
    }

    #[orca_seam(proxy)]
    fn available<'a>(
        &'a self,
        #[orca_seam(skip)] _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<Vec<TargetLocation>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    #[orca_seam(named)]
    fn backing_key<'a>(
        &'a self,
        name: &'a str,
        #[orca_seam(skip)] _ctx: &'a ToolCtx,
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
    let mut g = GLOBAL.write_now();
    let kind = target.kind().to_owned();
    if let Some(slot) = g.iter_mut().find(|t| t.kind() == kind) {
        *slot = target;
    } else {
        g.push(target);
    }
}

pub fn targets() -> Vec<Arc<dyn BackupTargetProvider>> {
    GLOBAL.read_now().clone()
}

pub fn target(kind: &str) -> Option<Arc<dyn BackupTargetProvider>> {
    GLOBAL.read_now().iter().find(|t| t.kind() == kind).cloned()
}

pub fn deregister_target(kind: &str) -> bool {
    let mut g = GLOBAL.write_now();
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
