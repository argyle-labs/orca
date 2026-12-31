use std::collections::BTreeSet;
use std::sync::Arc;

use contract::ToolCtx;
use contract::backup::BackupRecord;
use derive_tool::orca_tool;
use plugin_toolkit::storage::ReplicationAudit;

use super::provider::{self, BackupProvider};
use super::store::{BackupStore, BackupVerification};
use super::tools::{configured_target_refs, instances_of, open_targets};

const MIN_COPIES: usize = 3;
const MIN_MEDIA: usize = 2;

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct BackupSafetyArgs {
    #[arg(long)]
    #[orca(description = "Restrict to one kind (e.g. `host`). Omit for every kind.")]
    pub kind: Option<String>,
    #[arg(long)]
    #[orca(description = "Restrict to one instance within the kind. Omit for every instance.")]
    pub instance: Option<String>,
}

#[derive::orca_struct(
    omit_empty,
    no_clone,
    description = "One test restore `backup.verify` ran."
)]
pub struct BackupVerifyRow {
    pub kind: String,
    pub instance: String,
    #[orca(description = "Target the backup was restored from (`<kind>/<name>`).")]
    pub target: String,
    pub verification: Option<BackupVerification>,
    pub error: Option<String>,
}

#[derive::orca_struct(default, no_clone)]
pub struct BackupVerifyOutput {
    pub verified: Vec<BackupVerifyRow>,
}

#[orca_tool(
    id = "01a2bb38-2d40-7d3c-8743-c87e8a5d417d",
    domain = "backup",
    verb = "verify",
    role = "admin",
    core_planned = false,
    local_only = true,
    description = "Test-restore the newest backup of every kind/instance on THIS host: copy its payload from each configured target into scratch, compare the copy's digest with the `payloadDigest` recorded at commit, record the result beside the backup and remove the scratch copy. Live state is never touched. Schedule it with a `schedule` row whose job is `backup.verify`; the backup-safety audit raises an alert when it fails."
)]
async fn backup_verify(
    args: BackupSafetyArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupVerifyOutput> {
    let scratch_root = contract::config::state_dir()?.join("backup-scratch");
    let stores = open_targets(&configured_target_refs(), ctx, true).await;
    let mut verified = Vec::new();
    for (kind, instance) in selected(&args).await {
        for (r, store) in &stores {
            let scratch = scratch_root.join(utils::id::new());
            let (store, k, i) = (store.clone(), kind.clone(), instance.clone());
            let result = utils::task::blocking(
                || "backup verify".to_owned(),
                move || store.verify_latest(&k, &i, &scratch),
            )
            .await?;
            let (verification, error) = match result {
                Ok(v) => (Some(v), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            verified.push(BackupVerifyRow {
                kind: kind.clone(),
                instance: instance.clone(),
                target: format!("{}/{}", r.kind, r.name),
                verification,
                error,
            });
        }
    }
    Ok(BackupVerifyOutput { verified })
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "Outcome of one backup safety check. `gap` is a known shortfall with no provider to close it yet; it is never reported as satisfied."
)]
pub enum SafetyState {
    Pass,
    Fail,
    Gap,
}

#[derive::orca_struct(omit_empty, no_clone)]
pub struct SafetyCheck {
    pub state: SafetyState,
    pub detail: Option<String>,
}

impl SafetyCheck {
    const fn pass() -> Self {
        Self {
            state: SafetyState::Pass,
            detail: None,
        }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self {
            state: SafetyState::Fail,
            detail: Some(detail.into()),
        }
    }

    fn gap(detail: impl Into<String>) -> Self {
        Self {
            state: SafetyState::Gap,
            detail: Some(detail.into()),
        }
    }

    fn when(ok: bool, failure: impl Into<String>) -> Self {
        if ok {
            Self::pass()
        } else {
            Self::fail(failure)
        }
    }
}

#[derive::orca_struct(
    no_clone,
    description = "Backup safety of one kind/instance across every target configured on this host."
)]
pub struct BackupAuditEntry {
    pub kind: String,
    pub instance: String,
    #[orca(description = "Targets holding at least one backup (`<kind>/<name>`).")]
    pub targets: Vec<String>,
    #[orca(description = "A backup sits on a target marked shared storage.")]
    pub shared_storage: SafetyCheck,
    #[orca(
        description = "The shared target lies under a mounted share whose replication relationship passes the replication audit."
    )]
    pub replicated: SafetyCheck,
    #[orca(description = "The newest backup recorded a payload digest at commit.")]
    pub checksum: SafetyCheck,
    #[orca(description = "The newest `backup.verify` test restore of this kind/instance passed.")]
    pub test_restore: SafetyCheck,
    #[orca(
        description = "3-2-1: at least 3 copies (the live data plus every verified holder of a backup)."
    )]
    pub copies: SafetyCheck,
    #[orca(description = "3-2-1: copies on at least 2 distinct storage members.")]
    pub media: SafetyCheck,
    #[orca(description = "3-2-1: one copy offsite.")]
    pub offsite: SafetyCheck,
    #[orca(description = "True when no check is `fail`. A `gap` does not fail the entry.")]
    pub passed: bool,
}

pub const SAFETY_AUDIT: &str = contract::diagnostics::audits::BACKUP_SAFETY;

async fn audit_entries(
    args: &BackupSafetyArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<Vec<BackupAuditEntry>> {
    let mut held = Vec::new();
    for (r, store) in open_targets(&configured_target_refs(), ctx, false).await {
        let replication =
            match system_storage::storage_tools::replication_audit_for_path(store.root()).await {
                Ok(audit) => audit,
                Err(e) => {
                    tracing::warn!("[backup] audit: replication of {}: {e:#}", r.name);
                    None
                }
            };
        held.push(HeldTarget {
            label: format!("{}/{}", r.kind, r.name),
            store,
            replication,
        });
    }
    let held = Arc::new(held);
    let mut entries = Vec::new();
    for (kind, instance) in selected(args).await {
        let held = Arc::clone(&held);
        entries.push(
            utils::task::blocking(
                || "backup audit".to_owned(),
                move || audit_entry(&held, kind, instance),
            )
            .await?,
        );
    }
    Ok(entries)
}

fn failures(entry: &BackupAuditEntry) -> Vec<String> {
    [
        ("shared storage", &entry.shared_storage),
        ("replicated", &entry.replicated),
        ("checksum", &entry.checksum),
        ("test restore", &entry.test_restore),
        ("copies", &entry.copies),
        ("media", &entry.media),
    ]
    .iter()
    .filter(|(_, c)| c.state == SafetyState::Fail)
    .map(|(name, c)| format!("{name}: {}", c.detail.as_deref().unwrap_or_default()))
    .collect()
}

fn safety_findings()
-> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let ctx = contract::diagnostics::system_ctx()?;
        let entries = audit_entries(&BackupSafetyArgs::default(), &ctx).await?;
        Ok(entries
            .iter()
            .filter(|e| !e.passed)
            .map(|e| {
                contract::diagnostics::finding(
                    SAFETY_AUDIT,
                    format!("{}:{}", e.kind, e.instance),
                    contract::diagnostics::Severity::Warn,
                    format!("backups of {} {} are not safe", e.kind, e.instance),
                    failures(e).join("; "),
                )
            })
            .collect())
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(SAFETY_AUDIT, safety_findings);
}

struct HeldTarget {
    label: String,
    store: BackupStore,
    replication: Option<ReplicationAudit>,
}

struct HeldCopy<'a> {
    held: &'a HeldTarget,
    newest: BackupRecord,
    verification: Option<BackupVerification>,
}

fn audit_entry(held: &[HeldTarget], kind: String, instance: String) -> BackupAuditEntry {
    let copies: Vec<HeldCopy<'_>> = held
        .iter()
        .filter_map(|h| {
            let newest = h
                .store
                .list(Some(&kind), Some(&instance))
                .ok()?
                .into_iter()
                .next()?;
            let verification = h.store.last_verification(&kind, &instance).ok().flatten();
            Some(HeldCopy {
                held: h,
                newest,
                verification,
            })
        })
        .collect();
    let shared: Vec<&HeldCopy<'_>> = copies.iter().filter(|c| c.held.store.is_shared()).collect();
    let newest = copies.iter().max_by(|a, b| a.newest.id.cmp(&b.newest.id));
    let tested = copies
        .iter()
        .filter_map(|c| c.verification.as_ref())
        .max_by_key(|v| v.verified_ms);
    let holders = holders(&copies);
    let entry = BackupAuditEntry {
        targets: copies.iter().map(|c| c.held.label.clone()).collect(),
        shared_storage: SafetyCheck::when(!shared.is_empty(), "no backup sits on shared storage"),
        replicated: replicated(&shared),
        checksum: SafetyCheck::when(
            newest.is_some_and(|c| c.newest.payload_digest.is_some()),
            "the newest backup has no payload digest",
        ),
        test_restore: tested.map_or_else(
            || SafetyCheck::fail("no test restore has run (`backup.verify`)"),
            |v| {
                SafetyCheck::when(
                    v.passed,
                    v.detail
                        .clone()
                        .unwrap_or_else(|| "test restore failed".to_owned()),
                )
            },
        ),
        copies: SafetyCheck::when(
            holders.len() + 1 >= MIN_COPIES,
            format!(
                "{} copies (live + {}), 3-2-1 needs {MIN_COPIES}",
                holders.len() + 1,
                holders.len()
            ),
        ),
        media: SafetyCheck::when(
            holders.len() >= MIN_MEDIA,
            format!("{} storage members, 3-2-1 needs {MIN_MEDIA}", holders.len()),
        ),
        offsite: SafetyCheck::gap("no offsite storage provider exists yet (#1707)"),
        passed: false,
        kind,
        instance,
    };
    let passed = [
        &entry.shared_storage,
        &entry.replicated,
        &entry.checksum,
        &entry.test_restore,
        &entry.copies,
        &entry.media,
        &entry.offsite,
    ]
    .iter()
    .all(|c| c.state != SafetyState::Fail);
    BackupAuditEntry { passed, ..entry }
}

fn replicated(shared: &[&HeldCopy<'_>]) -> SafetyCheck {
    if shared.is_empty() {
        return SafetyCheck::fail("no backup sits on shared storage to replicate");
    }
    if shared
        .iter()
        .any(|c| c.held.replication.as_ref().is_some_and(|a| a.passed))
    {
        return SafetyCheck::pass();
    }
    let reasons: Vec<String> = shared
        .iter()
        .map(|c| {
            c.held.replication.as_ref().map_or_else(
                || {
                    format!(
                        "{}: no replicated share covers {}",
                        c.held.label,
                        c.held.store.root().display()
                    )
                },
                |a| {
                    let findings: Vec<&str> =
                        a.findings.iter().map(|f| f.detail.as_str()).collect();
                    format!("{}: {}", c.held.label, findings.join("; "))
                },
            )
        })
        .collect();
    SafetyCheck::fail(reasons.join(" | "))
}

fn holders(copies: &[HeldCopy<'_>]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for c in copies {
        match &c.held.replication {
            Some(a) if a.passed => {
                out.extend(
                    a.status
                        .iter()
                        .flat_map(|s| s.members.iter().map(|m| m.member.label().to_owned())),
                );
            }
            _ => {
                out.insert(c.held.label.clone());
            }
        }
    }
    out
}

async fn selected(args: &BackupSafetyArgs) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for p in provider::providers() {
        if args.kind.as_deref().is_some_and(|k| k != p.kind()) {
            continue;
        }
        for instance in instances_or_warn(&p).await {
            if args.instance.as_deref().is_none_or(|i| i == instance) {
                out.push((p.kind().to_owned(), instance));
            }
        }
    }
    out
}

async fn instances_or_warn(p: &Arc<dyn BackupProvider>) -> Vec<String> {
    instances_of(p).await.unwrap_or_else(|e| {
        tracing::warn!("[backup] {}: enumerate instances: {e:#}", p.kind());
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backed_up(shared: bool) -> (tempfile::TempDir, HeldTarget) {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("backups")).shared(shared);
        let slot = store
            .new_slot(
                &["host".to_owned(), "default".to_owned()],
                "host",
                "default",
            )
            .unwrap();
        std::fs::write(slot.payload_dir().join("data.txt"), "x").unwrap();
        slot.commit(None, None).unwrap();
        let held = HeldTarget {
            label: "local/default".to_owned(),
            store,
            replication: None,
        };
        (tmp, held)
    }

    #[test]
    fn local_only_backup_fails_shared_replicated_and_3_2_1_with_offsite_a_gap() {
        let (_tmp, held) = backed_up(false);
        let e = audit_entry(&[held], "host".to_owned(), "default".to_owned());
        assert_eq!(e.targets, vec!["local/default"]);
        assert_eq!(e.shared_storage.state, SafetyState::Fail);
        assert_eq!(e.replicated.state, SafetyState::Fail);
        assert_eq!(e.checksum.state, SafetyState::Pass);
        assert_eq!(e.test_restore.state, SafetyState::Fail);
        assert_eq!(e.copies.state, SafetyState::Fail);
        assert_eq!(e.media.state, SafetyState::Fail);
        assert_eq!(e.offsite.state, SafetyState::Gap);
        assert!(!e.passed);
    }

    #[test]
    fn shared_backup_without_a_replicated_share_names_the_path() {
        let (tmp, held) = backed_up(true);
        let scratch = tmp.path().join("scratch");
        held.store
            .verify_latest("host", "default", &scratch)
            .unwrap();
        let e = audit_entry(&[held], "host".to_owned(), "default".to_owned());
        assert_eq!(e.shared_storage.state, SafetyState::Pass);
        assert_eq!(e.test_restore.state, SafetyState::Pass);
        assert!(
            e.replicated
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("no replicated share covers"))
        );
    }
}
