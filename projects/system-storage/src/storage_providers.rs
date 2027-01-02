use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};

use contract::api::{Health, HealthState};
use contract::remediation::ManualSteps;
use contract::resource::{
    BroadcastChanges, ChangeFeed, Listed, Resource, ResourceStore, Watchable,
};
use contract::{OrcaError, Severity, ToolCtx};
use plugin_toolkit::storage::{
    StorageBackend, StorageCapability, StorageKind, Usage, backend, backends,
};
use tokio::sync::broadcast;
use utils::BoxFuture;
use utils::id::Id;
use utils::sync::RwLockExt;

const KIND: &str = "storage";
const FRESH: Duration = Duration::from_mins(1);
const NEARLY_FULL: u64 = 90;

#[orca::object(
    description = "A storage provider: a registered backend, what it can do, and the capacity and usage of its volumes as last observed.",
    filter(name = StorageFilter, description = "Which storage providers a list returns."),
    sort(name = StorageSortKey, description = "What a storage list is ordered by."),
    resource = "storage",
    view(group = Storage, order = 3, plural = "Storage"),
    verbs(list, get, watch),
)]
pub struct StorageItem {
    pub id: Id,
    #[orca(filter, sort(default), search)]
    pub name: String,
    pub kind: StorageKind,
    #[orca(search)]
    pub endpoint: String,
    pub capabilities: Vec<StorageCapability>,
    #[orca(description = "Per-volume capacity, as last observed.")]
    pub volumes: Vec<Usage>,
    #[orca(optional)]
    pub total_bytes: Option<u64>,
    #[orca(optional)]
    pub used_bytes: Option<u64>,
    #[orca(optional)]
    pub available_bytes: Option<u64>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a storage provider by id.")]
pub struct StorageKey {
    #[arg(long)]
    pub id: Id,
}

#[derive(Clone)]
struct VolumeReading {
    at: Instant,
    volumes: Result<Vec<Usage>, String>,
}

static OBSERVED: LazyLock<RwLock<HashMap<String, VolumeReading>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static REFRESHING: AtomicBool = AtomicBool::new(false);
static CHANGES: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(16).0);

async fn observe(b: &Arc<dyn StorageBackend>) -> Result<Vec<Usage>, String> {
    if !b.supports(StorageCapability::Usage) || !b.supports(StorageCapability::List) {
        return Ok(Vec::new());
    }
    let shares = b.list_shares().await.map_err(|e| e.to_string())?;
    let mut volumes = Vec::with_capacity(shares.len());
    for share in shares {
        volumes.push(b.usage(&share.id).await.map_err(|e| e.to_string())?);
    }
    Ok(volumes)
}

pub async fn refresh() {
    for b in backends() {
        let volumes = observe(&b).await;
        OBSERVED.write_now().insert(
            b.name().to_owned(),
            VolumeReading {
                at: Instant::now(),
                volumes,
            },
        );
    }
    drop(CHANGES.send(()));
}

fn refresh_if_stale() {
    let stale = backends().iter().any(|b| {
        OBSERVED
            .read_now()
            .get(b.name())
            .is_none_or(|o| o.at.elapsed() > FRESH)
    });
    if stale
        && tokio::runtime::Handle::try_current().is_ok()
        && !REFRESHING.swap(true, Ordering::AcqRel)
    {
        tokio::spawn(async {
            refresh().await;
            REFRESHING.store(false, Ordering::Release);
        });
    }
}

fn findings(name: &str, observed: Option<&VolumeReading>) -> Vec<contract::api::Finding> {
    let Some(observed) = observed else {
        return vec![contract::diagnostics::finding(
            "refreshing",
            name,
            Severity::Info,
            "Usage has not been observed yet.",
            "",
        )];
    };
    match &observed.volumes {
        Err(error) => vec![
            contract::diagnostics::finding(
                "usage-unreadable",
                name,
                Severity::Warn,
                format!("Usage could not be read: {error}"),
                "",
            )
            .fix(ManualSteps::new("Make the provider reachable").step(
                "Check the provider",
                format!("Check that `{name}` is reachable and its credential is valid."),
            )),
        ],
        Ok(volumes) => volumes
            .iter()
            .filter(|v| {
                v.total_bytes > 0 && v.used_bytes.saturating_mul(100) / v.total_bytes >= NEARLY_FULL
            })
            .map(|v| {
                contract::diagnostics::finding(
                    "nearly-full",
                    format!("{name}:{}", v.id),
                    Severity::Warn,
                    format!("Volume `{}` is at least {NEARLY_FULL}% full.", v.id),
                    "",
                )
                .fix(ManualSteps::new("Free or add capacity").step(
                    "Reclaim space",
                    format!("Prune data on `{}` or grow the volume.", v.id),
                ))
            })
            .collect(),
    }
}

fn item(id: Id, b: &Arc<dyn StorageBackend>) -> StorageItem {
    let provider = b.provider();
    let observed = OBSERVED.read_now().get(&provider.name).cloned();
    let volumes = observed
        .as_ref()
        .and_then(|o| o.volumes.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let sum = |f: fn(&Usage) -> u64| {
        (!volumes.is_empty()).then(|| volumes.iter().map(f).fold(0u64, u64::saturating_add))
    };
    StorageItem {
        total_bytes: sum(|v| v.total_bytes),
        used_bytes: sum(|v| v.used_bytes),
        available_bytes: sum(|v| v.available_bytes),
        health: Health::of(findings(&provider.name, observed.as_ref())),
        id,
        name: provider.name,
        kind: provider.kind,
        endpoint: provider.endpoint,
        capabilities: provider.capabilities,
        volumes,
    }
}

fn listed() -> anyhow::Result<Vec<StorageItem>> {
    refresh_if_stale();
    let all = backends();
    let ids = db::stable_ids::identified_by_name(KIND, all.iter().map(|b| b.name()))?;
    Ok(all
        .iter()
        .filter_map(|b| ids.get(b.name()).map(|id| item(id.clone(), b)))
        .collect())
}

impl Watchable for StorageItem {
    fn changes() -> Box<dyn ChangeFeed> {
        Box::new(BroadcastChanges(CHANGES.subscribe()))
    }
}

impl ResourceStore<Self> for StorageItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((listed()?, Vec::new())) })
    }
}

impl Resource for StorageItem {
    type Item = Self;
    type Filter = StorageFilter;
    type SortKey = StorageSortKey;
    type Store = Self;
    type Key = StorageKey;
    type Draft = contract::api::Singleton;
    type Changes = contract::api::Singleton;

    fn get(key: StorageKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move {
            let missing = || -> anyhow::Error {
                OrcaError::not_found(format!("no storage provider has the id `{}`", key.id))
                    .with_code("storage.not_found")
                    .into()
            };
            let name = db::stable_ids::name_of(KIND, &key.id)?.ok_or_else(missing)?;
            let b = backend(&name).ok_or_else(missing)?;
            refresh_if_stale();
            Ok(item(key.id.clone(), &b))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::Config;
    use contract::paging::Page;
    use contract::resource::Query;
    use plugin_toolkit::storage::{Share, ShareAccess, ShareHealth, ShareKind, StorageError};
    use std::path::Path;

    struct Fake {
        name: &'static str,
        used: u64,
        broken: bool,
    }

    #[orca::seam]
    impl StorageBackend for Fake {
        fn name(&self) -> &str {
            self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![StorageCapability::List, StorageCapability::Usage]
        }
        fn endpoint(&self) -> String {
            format!("fake://{}", self.name)
        }
        async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
            if self.broken {
                return Err(StorageError::Transport("down".into()));
            }
            Ok(vec![Share {
                id: "vol".into(),
                source: "nas:/vol".into(),
                target: None,
                fstype: "nfs4".into(),
                mounted: true,
                kind: ShareKind::Export,
                path: None,
                members: Vec::new(),
                access: ShareAccess::default(),
                health: ShareHealth::default(),
            }])
        }
        async fn usage(&self, id: &str) -> Result<Usage, StorageError> {
            Ok(Usage {
                id: id.to_owned(),
                total_bytes: 100,
                used_bytes: self.used,
                available_bytes: 100 - self.used,
            })
        }
    }

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))))
    }

    async fn page() -> Page<StorageItem> {
        StorageItem::list(
            Query::<StorageItem> {
                cursor: None,
                limit: None,
                q: None,
                filter: StorageFilter::default(),
                sort: None,
            },
            &ctx(),
        )
        .await
        .unwrap()
    }

    fn kinds(item: &StorageItem) -> Vec<&str> {
        item.health
            .findings
            .iter()
            .map(|f| f.kind.0.as_str())
            .collect()
    }

    #[test]
    #[serial_test::serial(storage_backends)]
    fn providers_report_observed_capacity_and_findings_with_remedies() {
        let dir = tempfile::tempdir().unwrap();
        db::with_fragment_db(&dir.path().join("storage.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    for (name, used, broken) in
                        [("roomy", 10, false), ("full", 95, false), ("gone", 0, true)]
                    {
                        plugin_toolkit::storage::register_backend(Arc::new(Fake {
                            name,
                            used,
                            broken,
                        }));
                    }
                    refresh().await;
                    let items = page().await.items;
                    let by = |n: &str| items.iter().find(|i| i.name == n).unwrap();
                    assert_eq!(by("roomy").used_bytes, Some(10));
                    assert_eq!(by("roomy").health.state, HealthState::Ok);
                    assert_eq!(kinds(by("full")), vec!["nearly-full"]);
                    assert_eq!(kinds(by("gone")), vec!["usage-unreadable"]);
                    assert!(!by("gone").health.findings[0].remediation.is_empty());
                    let got = StorageItem::get(
                        StorageKey {
                            id: by("full").id.clone(),
                        },
                        &ctx(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(got.name, "full");
                    for name in ["roomy", "full", "gone"] {
                        plugin_toolkit::storage::deregister_backend(name);
                    }
                });
        })
        .unwrap();
    }
}
