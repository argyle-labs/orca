use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use contract::config_format::{
    ConfigFileFormat, DeclaredObject, FormatProblem, FormatRead, ObjectKey,
};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::json::ConfigJson;

use crate::authority::{self, Approver, CommitIdentity, RequiredAuthority};
use crate::reconcile::{RepoRow, SchemaIndex, validate_row};
use crate::store::{self, PipelineStep};

pub const CONFIG_DIR: &str = "config";
const MAX_DEPTH: usize = 4;

#[must_use]
pub fn formats() -> Vec<Arc<dyn ConfigFileFormat>> {
    let mut all: Vec<Arc<dyn ConfigFileFormat>> = vec![Arc::new(crate::native_toml::NativeToml)];
    all.extend(contract::config_format::formats());
    all
}

fn walk(root: &Path, dir: &Path, depth: usize, files: &mut Vec<String>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let mut entries = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(['.', '_']) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(root, &path, depth + 1, files)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            files.push(rel.display().to_string());
        }
    }
    Ok(())
}

pub fn read_checkout(root: &Path) -> Result<FormatRead> {
    let mut read = FormatRead::default();
    let config = root.join(CONFIG_DIR);
    if !config.is_dir() {
        return Ok(read);
    }
    let mut files = Vec::new();
    walk(root, &config, 0, &mut files)?;
    let formats = formats();
    for rel in files {
        let rel_path = Path::new(&rel);
        let Some(format) = formats.iter().find(|f| f.claims(rel_path)) else {
            continue;
        };
        let source =
            std::fs::read_to_string(root.join(rel_path)).with_context(|| format!("read {rel}"))?;
        let file = format.read(rel_path, &source);
        read.objects.extend(file.objects);
        read.problems.extend(file.problems);
    }
    Ok(read)
}

fn string_problems(key: &str, value: &ConfigJson, found: &mut Vec<String>) {
    match value {
        ConfigJson::Object(map) => {
            for (k, v) in map {
                string_problems(k, v, found);
            }
        }
        ConfigJson::Array(items) => {
            for v in items {
                string_problems(key, v, found);
            }
        }
        ConfigJson::String(s) => found.extend(string_problem(key, s)),
        ConfigJson::Null | ConfigJson::Bool(_) | ConfigJson::Number(_) => {}
    }
}

fn string_problem(key: &str, s: &str) -> Option<String> {
    let is_ref = utils::secret::SecretRef::parse(s).is_ok() && !utils::scrub::is_secret_value(s);
    if !s.is_empty() && !is_ref && utils::scrub::is_secret(key, s) {
        return Some(format!(
            "`{key}` holds a secret value; declare a secret ref (a secret name) instead"
        ));
    }
    (s.len() == 36 && utils::id::is_valid(s) && !utils::id::is_uuidv7(s))
        .then(|| format!("`{key}` is a UUID but not a UUIDv7: `{s}`"))
}

#[must_use]
pub fn validate(read: FormatRead, index: &SchemaIndex) -> FormatRead {
    let FormatRead {
        objects,
        mut problems,
    } = read;
    let mut seen: BTreeMap<ObjectKey, String> = BTreeMap::new();
    for object in &objects {
        if let Some(first) = seen.insert(object.key.clone(), object.path.clone()) {
            problems.push(FormatProblem::object(
                &object.path,
                object.key.clone(),
                format!("declared twice; also in {first}"),
            ));
        }
        let row = RepoRow {
            host_owner: object.key.host_owner.clone(),
            noun: object.key.noun.clone(),
            name: object.key.name.clone(),
            json: object.body.clone(),
        };
        let mut messages = validate_row(index, &row);
        string_problems("", &object.body, &mut messages);
        problems.extend(
            messages
                .into_iter()
                .map(|m| FormatProblem::object(&object.path, object.key.clone(), m)),
        );
    }
    FormatRead { objects, problems }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Create,
    Update,
    Delete,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One change the commit makes to this system's live configuration.")]
pub struct ObjectChange {
    #[serde(flatten)]
    pub key: ObjectKey,
    pub action: ChangeAction,
    pub authority: RequiredAuthority,
    #[schemars(
        description = "The file that declares it; for a delete, the file that last declared it."
    )]
    pub path: String,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "What a config repo commit does to this system. Nothing in it has been applied."
)]
pub struct SourcePlan {
    pub commit: String,
    pub changes: Vec<ObjectChange>,
    #[schemars(description = "Every problem in the commit. Any problem rejects the whole commit.")]
    pub problems: Vec<FormatProblem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The highest authority any change needs; absent when nothing changes."
    )]
    pub needs: Option<RequiredAuthority>,
    #[schemars(description = "Objects declared for other systems; each system applies its own.")]
    pub other_systems: usize,
    #[schemars(
        description = "Live objects on this system the repo does not declare and never declared. They are left alone."
    )]
    pub unmanaged: Vec<ObjectKey>,
    #[serde(skip)]
    desired: Vec<DeclaredObject>,
}

pub fn schema_index(conn: &Connection) -> Result<SchemaIndex> {
    let mut index = SchemaIndex::new();
    for schema in db::config_store::list_schemas(conn)? {
        let value: ConfigJson = serde_json::from_str(&schema.schema_json)
            .with_context(|| format!("registered schema for `{}` is not JSON", schema.noun))?;
        index.insert(schema.noun, value);
    }
    Ok(index)
}

fn change(key: &ObjectKey, action: ChangeAction, path: &str) -> ObjectChange {
    let noun = authority::noun_authority(&key.noun);
    let authority = if action == ChangeAction::Delete {
        noun.max(RequiredAuthority::Elevated)
    } else {
        noun
    };
    ObjectChange {
        key: key.clone(),
        action,
        authority,
        path: path.to_owned(),
    }
}

pub fn plan(conn: &Connection, local: &str, commit: &str, root: &Path) -> Result<SourcePlan> {
    let read = read_checkout(root)?;
    let index = schema_index(conn)?;
    anyhow::ensure!(
        read.objects.is_empty() || !index.is_empty(),
        "refusing to plan: no config schemas are registered yet, so nothing can be validated; run against a fully started daemon"
    );
    let FormatRead { objects, problems } = validate(read, &index);
    let (desired, others): (Vec<_>, Vec<_>) =
        objects.into_iter().partition(|o| o.key.host_owner == local);
    let live: BTreeMap<ObjectKey, String> = db::config_store::list(conn, None, Some(local))?
        .into_iter()
        .filter(|r| !r.is_replica)
        .map(|r| {
            let key = ObjectKey {
                host_owner: r.host_owner,
                noun: r.noun,
                name: r.name,
            };
            (key, r.json)
        })
        .collect();
    let managed: BTreeMap<ObjectKey, String> = store::objects(conn)?
        .into_iter()
        .filter(|o| o.key.host_owner == local)
        .map(|o| (o.key, o.path))
        .collect();
    let mut changes = Vec::new();
    for object in &desired {
        let current = live
            .get(&object.key)
            .and_then(|j| serde_json::from_str::<ConfigJson>(j).ok());
        match current {
            None if !live.contains_key(&object.key) => {
                changes.push(change(&object.key, ChangeAction::Create, &object.path));
            }
            Some(json) if json == object.body => {}
            _ => changes.push(change(&object.key, ChangeAction::Update, &object.path)),
        }
    }
    let declared: BTreeSet<&ObjectKey> = desired.iter().map(|o| &o.key).collect();
    for (key, path) in &managed {
        if !declared.contains(key) && live.contains_key(key) {
            changes.push(change(key, ChangeAction::Delete, path));
        }
    }
    let unmanaged = live
        .keys()
        .filter(|k| !declared.contains(k) && !managed.contains_key(*k))
        .cloned()
        .collect();
    Ok(SourcePlan {
        commit: commit.to_owned(),
        needs: changes.iter().map(|c| c.authority).max(),
        changes,
        problems,
        other_systems: others.len(),
        unmanaged,
        desired,
    })
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "A planned commit waiting for an approver with the authority it needs.")]
pub struct HeldPlan {
    pub plan: SourcePlan,
    pub identity: CommitIdentity,
    pub held_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    #[schemars(description = "The commit changes nothing on this system.")]
    UpToDate,
    #[schemars(description = "Dry run: the commit is valid and authorized and would be applied.")]
    Planned,
    Applied,
    #[schemars(
        description = "The commit needs more authority than it carries; it waits for an approver."
    )]
    Held,
    #[schemars(description = "The commit has problems; nothing was applied.")]
    Rejected,
}

#[derive(Debug, Clone)]
pub struct RunRequest<'a> {
    pub local: &'a str,
    pub root: &'a Path,
    pub identity: CommitIdentity,
    pub approver: Option<Approver>,
    pub actor: &'a str,
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub outcome: RunOutcome,
    pub plan: SourcePlan,
    pub identity: CommitIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The operator whose authority was added to the commit's.")]
    pub approver: Option<Approver>,
}

fn summary(plan: &SourcePlan) -> String {
    let count = |a| plan.changes.iter().filter(|c| c.action == a).count();
    format!(
        "{} create, {} update, {} delete, {} problem(s)",
        count(ChangeAction::Create),
        count(ChangeAction::Update),
        count(ChangeAction::Delete),
        plan.problems.len()
    )
}

fn granted(req: &RunRequest<'_>) -> RequiredAuthority {
    let by_approver = req.approver.as_ref().map_or(RequiredAuthority::Admin, |a| {
        authority::authority_of_role(&a.role)
    });
    req.identity.authorizes.max(by_approver)
}

pub fn run(conn: &Connection, req: RunRequest<'_>) -> Result<RunReport> {
    let commit = req.identity.commit.clone();
    let plan = plan(conn, req.local, &commit, req.root)?;
    let audit = |step, detail: &str| {
        if req.dry_run {
            Ok(())
        } else {
            store::record(conn, &commit, step, req.actor, detail)
        }
    };
    audit(PipelineStep::Plan, &summary(&plan))?;
    let outcome = if !plan.problems.is_empty() {
        audit(PipelineStep::Reject, &summary(&plan))?;
        RunOutcome::Rejected
    } else if plan.needs.is_some_and(|needs| needs > granted(&req)) {
        if !req.dry_run {
            hold(conn, &plan, &req.identity)?;
        }
        audit(PipelineStep::Hold, &held_detail(&plan))?;
        RunOutcome::Held
    } else if req.dry_run && plan.changes.is_empty() {
        RunOutcome::UpToDate
    } else if req.dry_run {
        RunOutcome::Planned
    } else {
        apply_or_fail(conn, &plan, &req)?
    };
    Ok(RunReport {
        outcome,
        plan,
        identity: req.identity,
        approver: req.approver,
    })
}

fn held_detail(plan: &SourcePlan) -> String {
    let needs = plan.needs.unwrap_or(RequiredAuthority::Admin);
    format!(
        "needs {needs:?} authority (role {}); {}",
        needs.required_role(),
        summary(plan)
    )
}

fn hold(conn: &Connection, plan: &SourcePlan, identity: &CommitIdentity) -> Result<()> {
    store::set_held(
        conn,
        Some(&HeldPlan {
            plan: plan.clone(),
            identity: identity.clone(),
            held_at_ms: utils::time::now_millis_since_epoch(),
        }),
    )
}

fn apply_or_fail(conn: &Connection, plan: &SourcePlan, req: &RunRequest<'_>) -> Result<RunOutcome> {
    match apply(conn, plan, req.local) {
        Ok(()) => {
            let by = req
                .approver
                .as_ref()
                .map_or_else(String::new, |a| format!("; approved by {}", a.username));
            store::record(
                conn,
                &plan.commit,
                PipelineStep::Apply,
                req.actor,
                &format!("{}{by}", summary(plan)),
            )?;
            Ok(if plan.changes.is_empty() {
                RunOutcome::UpToDate
            } else {
                RunOutcome::Applied
            })
        }
        Err(e) => {
            store::record(
                conn,
                &plan.commit,
                PipelineStep::Fail,
                req.actor,
                &format!("{e:#}"),
            )?;
            Err(e)
        }
    }
}

fn apply(conn: &Connection, plan: &SourcePlan, local: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let updated_by = format!("config.source@{}", plan.commit);
    let changed: BTreeMap<&ObjectKey, &ObjectChange> =
        plan.changes.iter().map(|c| (&c.key, c)).collect();
    let sources: BTreeMap<ObjectKey, String> = store::objects(&tx)?
        .into_iter()
        .map(|o| (o.key, o.path))
        .collect();
    for object in &plan.desired {
        let is_changed = changed.contains_key(&object.key);
        if is_changed {
            let key = db::config_store::RowKey {
                host_owner: &object.key.host_owner,
                noun: &object.key.noun,
                name: &object.key.name,
            };
            db::config_store::set(&tx, local, key, &object.body.to_string(), &updated_by)?;
        }
        if is_changed || sources.get(&object.key) != Some(&object.path) {
            store::set_object(&tx, &object.key, &object.path, &plan.commit)?;
        }
    }
    for c in plan
        .changes
        .iter()
        .filter(|c| c.action == ChangeAction::Delete)
    {
        let key = db::config_store::RowKey {
            host_owner: &c.key.host_owner,
            noun: &c.key.noun,
            name: &c.key.name,
        };
        db::config_store::delete(&tx, local, key, &updated_by)?;
        store::drop_object(&tx, &c.key)?;
    }
    store::set_applied(&tx, &plan.commit)?;
    tx.commit()?;
    Ok(())
}
