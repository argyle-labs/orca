use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use contract::api::{Health, HealthState, Mutation, Singleton};
use contract::backup::{BackupRecord, BackupSelector, BackupTargetRef, Retention};
use contract::paging::{Page, PageParams};
use contract::remediation::ManualSteps;
use contract::resource::{
    BroadcastChanges, ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubList,
    SubResource, SubResourceDecl, Watchable,
};
use contract::{OrcaError, Remediation, Severity, ToolCtx};
use tokio::sync::broadcast;
use utils::BoxFuture;
use utils::id::Id;

use super::provider::{self, BackupProvider};
use super::store::BackupStore;
use super::target;
use super::tools::{
    BackupError, BackupRestoreOutput, BackupRunOutput, UnchangedBackup, configured_target_refs,
    instances_of, open_targets_reporting,
};

const KIND: &str = "backups";
const STALE_AFTER_MS: i64 = 8 * 24 * 60 * 60 * 1000;

#[orca::object(
    description = "A backup job: one instance of one backup kind, the targets it is written to, and its last result.",
    filter(name = BackupFilter, description = "Which backup jobs a list returns."),
    sort(name = BackupSortKey, description = "What a backup job list is ordered by."),
    resource = "backups",
    view(group = Storage, order = 4),
    verbs(list, get, watch),
    sub(run = BackupRun, restore = BackupRestore),
    sublist(runs = BackupRuns),
    step_up(restore),
)]
pub struct BackupJob {
    pub id: Id,
    #[orca(filter, sort(default), search)]
    pub kind: String,
    #[orca(filter, sort, search)]
    pub instance: String,
    pub title: String,
    #[orca(description = "The targets (`<kind>/<name>`) this job is written to.")]
    pub targets: Vec<String>,
    #[orca(description = "How many backups the targets hold for this job.")]
    pub backups: u64,
    #[orca(optional, description = "The newest backup across every target.")]
    pub last: Option<BackupRecord>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a backup job by id.")]
pub struct BackupKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, default, description = "Which backup to restore.")]
pub struct RestoreBody {
    #[arg(long)]
    #[orca(
        optional,
        description = "The backup id from `runs`; the newest when omitted."
    )]
    #[schemars(extend("x-orca-ref" = ""))]
    pub backup_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct BackupRun;

#[derive(Debug, Clone, Copy)]
pub struct BackupRestore;

#[derive(Debug, Clone, Copy)]
pub struct BackupRuns;

static CHANGES: LazyLock<broadcast::Sender<()>> = LazyLock::new(|| broadcast::channel(16).0);

fn job_name(kind: &str, instance: &str) -> String {
    format!("{kind}/{instance}")
}

fn run_fix(id: &Id) -> Remediation {
    Remediation::Automatic {
        tool: <BackupRun as SubResourceDecl>::TOOL.name.to_owned(),
        args: serde_json::json!({ "id": id }).into(),
    }
}

type Opened = Vec<(BackupTargetRef, BackupStore)>;

async fn opened(ctx: &ToolCtx) -> (Opened, Vec<contract::api::Finding>) {
    let (stores, errors) = open_targets_reporting(&configured_target_refs(), ctx, false).await;
    let findings = errors
        .into_iter()
        .map(|error| {
            contract::diagnostics::finding(
                "target-unavailable",
                "backups",
                Severity::Warn,
                error,
                "",
            )
            .fix(ManualSteps::new("Make the target reachable").step(
                "Check the target",
                "Check that the backup target's storage is mounted and writable.",
            ))
        })
        .collect();
    (stores, findings)
}

fn records(stores: &Opened, kind: &str, instance: &str) -> Vec<BackupRecord> {
    let mut all: Vec<BackupRecord> = stores
        .iter()
        .filter_map(|(_, s)| s.list(Some(kind), Some(instance)).ok())
        .flatten()
        .collect();
    all.sort_by(|a, b| b.id.cmp(&a.id));
    all
}

fn job(id: Id, p: &Arc<dyn BackupProvider>, instance: &str, stores: &Opened) -> BackupJob {
    let held = records(stores, p.name(), instance);
    let last = held.first().cloned();
    let subject = job_name(p.name(), instance);
    let findings = match &last {
        None => vec![
            contract::diagnostics::finding(
                "never-backed-up",
                subject,
                Severity::Warn,
                "No target holds a backup of this job.",
                "",
            )
            .fix(run_fix(&id)),
        ],
        Some(rec)
            if utils::time::now_millis_since_epoch().saturating_sub(rec.created_ms)
                > STALE_AFTER_MS =>
        {
            vec![
                contract::diagnostics::finding(
                    "stale",
                    subject,
                    Severity::Warn,
                    format!("The newest backup, {}, is more than 8 days old.", rec.id),
                    "",
                )
                .fix(run_fix(&id)),
            ]
        }
        Some(_) => Vec::new(),
    };
    BackupJob {
        id,
        kind: p.name().to_owned(),
        instance: instance.to_owned(),
        title: p.title().to_owned(),
        targets: stores
            .iter()
            .map(|(r, _)| format!("{}/{}", r.kind, r.name))
            .collect(),
        backups: u64::try_from(held.len()).unwrap_or(u64::MAX),
        last,
        health: Health::of(findings),
    }
}

async fn pairs() -> (
    Vec<(Arc<dyn BackupProvider>, String)>,
    Vec<contract::api::Finding>,
) {
    let mut out = Vec::new();
    let mut findings = Vec::new();
    for p in provider::providers() {
        match instances_of(&p).await {
            Ok(instances) => out.extend(instances.into_iter().map(|i| (Arc::clone(&p), i))),
            Err(e) => findings.push(contract::diagnostics::finding(
                "unlisted",
                p.name().to_owned(),
                Severity::Warn,
                format!(
                    "The `{}` backup kind could not list its instances: {e:#}",
                    p.name()
                ),
                "",
            )),
        }
    }
    (out, findings)
}

async fn jobs(ctx: &ToolCtx) -> Result<Listed<BackupJob>> {
    let (pairs, mut findings) = pairs().await;
    let (stores, target_findings) = opened(ctx).await;
    findings.extend(target_findings);
    let names: Vec<String> = pairs.iter().map(|(p, i)| job_name(p.name(), i)).collect();
    let ids = db::stable_ids::identified_by_name(KIND, names.iter().map(String::as_str))?;
    let items = pairs
        .iter()
        .zip(&names)
        .filter_map(|((p, i), name)| ids.get(name).map(|id| job(id.clone(), p, i, &stores)))
        .collect();
    Ok((items, findings))
}

fn resolve(id: &Id) -> Result<(Arc<dyn BackupProvider>, String)> {
    let missing = || -> anyhow::Error {
        OrcaError::not_found(format!("no backup job has the id `{id}`"))
            .with_code("backups.not_found")
            .into()
    };
    let name = db::stable_ids::name_of(KIND, id)?.ok_or_else(missing)?;
    let (kind, instance) = name.split_once('/').ok_or_else(missing)?;
    let p = provider::provider(kind).ok_or_else(missing)?;
    Ok((p, instance.to_owned()))
}

fn retention_of(r: &BackupTargetRef) -> Retention {
    let storage = target::target(&r.kind).and_then(|tp| tp.default_retention(&r.name));
    contract::backup::resolve_retention(None, storage).value
}

fn failure(kind: &str, instance: &str, target: &str, error: String) -> BackupError {
    BackupError {
        kind: kind.to_owned(),
        instance: instance.to_owned(),
        system: String::new(),
        target: Some(target.to_owned()),
        error,
    }
}

async fn run_into(
    p: &Arc<dyn BackupProvider>,
    instance: &str,
    (r, store): &(BackupTargetRef, BackupStore),
    ctx: &ToolCtx,
    out: &mut BackupRunOutput,
) {
    let kind = p.name();
    let label = format!("{}/{}", r.kind, r.name);
    let slot = match store.new_slot(&p.layout(instance), kind, instance) {
        Ok(slot) => slot,
        Err(e) => {
            return out
                .errors
                .push(failure(kind, instance, &label, format!("{e:#}")));
        }
    };
    let payload: PathBuf = slot.payload_dir().to_path_buf();
    match p.backup(&payload, instance, ctx).await {
        Ok(outcome) if outcome.unchanged => {
            if let Err(e) = slot.abort() {
                tracing::warn!("[backup] {kind}/{instance}: slot cleanup failed: {e:#}");
            }
            out.unchanged.push(UnchangedBackup {
                kind: kind.to_owned(),
                instance: instance.to_owned(),
                system: String::new(),
                target: Some(label),
            });
            return;
        }
        Ok(outcome) => match slot.commit(outcome.checksum, outcome.note) {
            Ok(rec) => out.produced.push(rec),
            Err(e) => out
                .errors
                .push(failure(kind, instance, &label, format!("{e:#}"))),
        },
        Err(e) => {
            if let Err(abort) = slot.abort() {
                tracing::warn!("[backup] {kind}/{instance}: slot cleanup failed: {abort:#}");
            }
            out.errors
                .push(failure(kind, instance, &label, format!("{e:#}")));
        }
    }
    match store.prune(kind, instance, &retention_of(r)) {
        Ok(report) if report.is_complete() => {}
        Ok(report) => out.errors.push(failure(
            kind,
            instance,
            &label,
            format!("prune incomplete ({})", report.summary()),
        )),
        Err(e) => out.errors.push(failure(
            kind,
            instance,
            &label,
            format!("prune failed: {e:#}"),
        )),
    }
    out.targets.push(label);
}

impl Watchable for BackupJob {
    fn changes() -> Box<dyn ChangeFeed> {
        Box::new(BroadcastChanges(CHANGES.subscribe()))
    }
}

impl ResourceStore<Self> for BackupJob {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(jobs(ctx))
    }
}

impl Resource for BackupJob {
    type Item = Self;
    type Filter = BackupFilter;
    type SortKey = BackupSortKey;
    type Store = Self;
    type Key = BackupKey;
    type Draft = Singleton;
    type Changes = Singleton;

    fn get(key: BackupKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            let (p, instance) = resolve(&key.id)?;
            let (stores, _) = opened(ctx).await;
            Ok(job(key.id.clone(), &p, &instance, &stores))
        })
    }
}

impl SubResource for BackupRun {
    type Of = BackupJob;
    type Body = Singleton;
    type Output = BackupRunOutput;

    fn post(
        key: BackupKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<BackupRunOutput>>> {
        Box::pin(async move {
            let (p, instance) = resolve(&key.id)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    BackupJob::NAME,
                    key.id.as_str(),
                    format!(
                        "`{}` would be backed up to every configured target",
                        job_name(p.name(), &instance)
                    ),
                    "run",
                ));
            }
            let (stores, _) = opened(ctx).await;
            let mut value = BackupRunOutput::default();
            for opened in &stores {
                run_into(&p, &instance, opened, ctx, &mut value).await;
            }
            drop(CHANGES.send(()));
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for BackupRestore {
    type Of = BackupJob;
    type Body = RestoreBody;
    type Output = BackupRestoreOutput;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: BackupKey,
        body: RestoreBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<BackupRestoreOutput>>> {
        Box::pin(async move {
            let (p, instance) = resolve(&key.id)?;
            let kind = p.name().to_owned();
            let (stores, _) = opened(ctx).await;
            let selector = body
                .backup_id
                .clone()
                .map_or(BackupSelector::Latest, BackupSelector::Id);
            let chosen = stores
                .iter()
                .filter_map(|(_, s)| s.resolve(&kind, &instance, &selector).ok().map(|r| (s, r)))
                .max_by(|a, b| a.1.id.cmp(&b.1.id));
            let Some((store, record)) = chosen else {
                return Err(OrcaError::not_found(format!(
                    "no backup of `{}` matches; list them with `runs`",
                    job_name(&kind, &instance)
                ))
                .into());
            };
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    BackupJob::NAME,
                    key.id.as_str(),
                    format!(
                        "`{}` would be overwritten with backup {} and its current state lost",
                        job_name(&kind, &instance),
                        record.id
                    ),
                    "restore",
                ));
            }
            let _lock = store.lock_async().await?;
            p.restore(&PathBuf::from(&record.path), &instance, ctx)
                .await
                .map_err(|e| {
                    anyhow::anyhow!("restore {kind}/{instance} from {}: {e:#}", record.id)
                })?;
            tracing::info!(target: "audit", kind = %kind, instance = %instance, backup = %record.id, "backup restore");
            drop(CHANGES.send(()));
            Ok(Mutation::Applied {
                value: BackupRestoreOutput::Restored {
                    record: Box::new(record),
                },
            })
        })
    }
}

impl SubList for BackupRuns {
    type Of = BackupJob;
    type Item = BackupRecord;

    fn list(
        key: BackupKey,
        page: PageParams,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<BackupRecord>>> {
        Box::pin(async move {
            let (p, instance) = resolve(&key.id)?;
            let (stores, _) = opened(ctx).await;
            Ok(Page::from_slice(
                records(&stores, p.name(), &instance),
                &page,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::backup::BackupOutcome;
    use contract::config::Config;
    use contract::resource::Query;
    use std::path::Path;
    use std::sync::Mutex;

    struct Here(PathBuf);

    impl target::BackupTargetProvider for Here {
        fn name(&self) -> &'static str {
            "local"
        }
        fn open<'a>(
            &'a self,
            _name: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<BackupStore>> {
            let root = self.0.clone();
            Box::pin(async move { Ok(BackupStore::new(root)) })
        }
    }

    #[derive(Default)]
    struct Kind {
        restored: Mutex<Vec<String>>,
    }

    impl BackupProvider for Kind {
        fn name(&self) -> &'static str {
            "resource-test"
        }
        fn backup<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<BackupOutcome>> {
            Box::pin(async move {
                std::fs::write(payload_dir.join("state"), "x")?;
                Ok(BackupOutcome::default())
            })
        }
        fn restore<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> BoxFuture<'a, Result<()>> {
            self.restored
                .lock()
                .unwrap()
                .push(payload_dir.to_string_lossy().into_owned());
            Box::pin(async { Ok(()) })
        }
    }

    fn ctx(dry_run: bool) -> ToolCtx {
        let mut ctx = ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))));
        ctx.set_dry_run(dry_run);
        ctx
    }

    async fn ours() -> BackupJob {
        let filter = BackupFilter {
            kind: Some("resource-test".into()),
            ..BackupFilter::default()
        };
        let query = Query::<BackupJob> {
            cursor: None,
            limit: None,
            q: None,
            filter,
            sort: None,
        };
        BackupJob::list(query, &ctx(false))
            .await
            .unwrap()
            .items
            .remove(0)
    }

    #[test]
    fn a_job_is_flagged_until_run_then_restores_only_after_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        db::with_fragment_db(&dir.path().join("backups.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    target::register_target(Arc::new(Here(dir.path().join("store"))));
                    let kind = Arc::new(Kind::default());
                    provider::register_provider(Arc::<Kind>::clone(&kind));

                    let fresh = ours().await;
                    assert_eq!(fresh.backups, 0);
                    assert_eq!(fresh.health.state, HealthState::Degraded);
                    assert_eq!(fresh.health.findings[0].kind.0, "never-backed-up");
                    let key = || BackupKey {
                        id: fresh.id.clone(),
                    };

                    let Mutation::Applied { value: run } =
                        BackupRun::post(key(), Singleton::default(), &ctx(false))
                            .await
                            .unwrap()
                    else {
                        panic!("expected the run to apply");
                    };
                    assert_eq!(run.produced.len(), 1);
                    assert!(run.errors.is_empty());

                    let done = ours().await;
                    assert_eq!(done.backups, 1);
                    assert_eq!(done.health.state, HealthState::Ok);
                    let page = BackupRuns::list(key(), PageParams::default(), &ctx(false))
                        .await
                        .unwrap();
                    assert_eq!(page.items.len(), 1);

                    let planned = BackupRestore::post(key(), RestoreBody::default(), &ctx(true))
                        .await
                        .unwrap();
                    assert!(matches!(planned, Mutation::Plan { .. }));
                    assert!(kind.restored.lock().unwrap().is_empty());

                    BackupRestore::post(key(), RestoreBody::default(), &ctx(false))
                        .await
                        .unwrap();
                    assert_eq!(kind.restored.lock().unwrap().len(), 1);

                    let missing = RestoreBody {
                        backup_id: Some("19700101-000000".into()),
                    };
                    assert!(
                        BackupRestore::post(key(), missing, &ctx(false))
                            .await
                            .is_err()
                    );

                    provider::deregister_provider("resource-test");
                    target::register_target(Arc::new(super::super::LocalTarget::new()));
                });
        })
        .unwrap();
    }
}
