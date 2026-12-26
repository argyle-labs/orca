use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};
use std::sync::Arc;

use anyhow::{Context, Result};
use contract::config_format::{
    ConfigFileFormat, DeclaredObject, FormatProblem, FormatRead, ObjectKey,
};
use jsonschema::Draft;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::json::ConfigJson;

use crate::authority::{self, Approver, CommitIdentity, RequiredAuthority};
use crate::git::{Git, Tree};
use crate::store::{self, PipelineStep};

pub const CONFIG_DIR: &str = "config";

#[must_use]
pub fn formats() -> Vec<Arc<dyn ConfigFileFormat>> {
    let mut all: Vec<Arc<dyn ConfigFileFormat>> = vec![Arc::new(crate::native_toml::NativeToml)];
    all.extend(contract::config_format::formats());
    all
}

fn hidden(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => s.to_str().is_none_or(|s| s.starts_with(['.', '_'])),
        Component::Prefix(_) | Component::RootDir | Component::CurDir | Component::ParentDir => {
            true
        }
    })
}

#[must_use]
pub fn declared(tree: &Tree) -> FormatRead {
    let mut read = FormatRead {
        objects: Vec::new(),
        problems: tree.problems.clone(),
    };
    let formats = formats();
    for file in tree.files.iter().filter(|f| !hidden(&f.path)) {
        let Some(format) = formats.iter().find(|f| f.claims(&file.path)) else {
            continue;
        };
        let parsed = format.read(&file.path, &file.text);
        read.objects.extend(parsed.objects);
        read.problems.extend(parsed.problems);
    }
    read
}

#[derive(Debug, Clone)]
pub struct NounRules {
    pub schema: ConfigJson,
    pub authority: RequiredAuthority,
    pub secret_fields: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NounRegistry {
    nouns: BTreeMap<String, NounRules>,
}

impl NounRegistry {
    pub fn load(conn: &Connection) -> Result<Self> {
        let mut nouns = BTreeMap::new();
        for schema in db::config_store::list_schemas(conn)? {
            nouns.insert(
                schema.noun.clone(),
                NounRules {
                    schema: schema.schema()?,
                    authority: schema.required_authority(),
                    secret_fields: schema.secret_ref_fields(),
                },
            );
        }
        Ok(Self { nouns })
    }

    #[must_use]
    pub fn authority(&self, noun: &str) -> RequiredAuthority {
        self.nouns
            .get(noun)
            .map_or(RequiredAuthority::Elevated, |r| r.authority)
    }
}

fn schema_problems(rules: &NounRules, body: &ConfigJson) -> Vec<String> {
    let Ok(validator) = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(&rules.schema)
    else {
        return vec!["the registered schema does not compile".to_owned()];
    };
    validator
        .iter_errors(body)
        .map(|e| {
            let at = e.instance_path().to_string();
            let at = if at.is_empty() { "/".to_owned() } else { at };
            format!("`{at}` violates the schema rule `{}`", e.schema_path())
        })
        .collect()
}

fn field<'a>(body: &'a ConfigJson, dotted: &str) -> Option<&'a ConfigJson> {
    dotted.split('.').try_fold(body, |v, part| v.get(part))
}

fn secret_ref_problems(
    rules: &NounRules,
    body: &ConfigJson,
    secret_exists: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    rules
        .secret_fields
        .iter()
        .filter_map(|name| {
            let value = field(body, name)?;
            let valid = value
                .as_str()
                .is_some_and(|s| utils::secret::SecretRef::parse(s).is_ok() && secret_exists(s));
            (!valid).then(|| format!("`{name}` must name an existing secret"))
        })
        .collect()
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
    if s.len() != 36 || !utils::id::is_valid(s) || utils::id::is_uuidv7(s) {
        return None;
    }
    Some(if s.parse::<utils::id::Id>().is_ok() {
        format!("`{key}` is a UUIDv7 but not canonical lowercase")
    } else {
        format!("`{key}` is a UUID but not a UUIDv7")
    })
}

fn object_problems(
    object: &DeclaredObject,
    registry: &NounRegistry,
    secret_exists: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut messages = registry.nouns.get(&object.key.noun).map_or_else(
        || {
            vec![format!(
                "noun `{}` has no registered schema, so it cannot be validated",
                object.key.noun
            )]
        },
        |rules| {
            let mut m = schema_problems(rules, &object.body);
            m.extend(secret_ref_problems(rules, &object.body, secret_exists));
            m
        },
    );
    string_problems("", &object.body, &mut messages);
    messages
}

#[must_use]
pub fn validate(
    read: FormatRead,
    registry: &NounRegistry,
    secret_exists: &dyn Fn(&str) -> bool,
) -> FormatRead {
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
        problems.extend(
            object_problems(object, registry, secret_exists)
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
    #[schemars(
        description = "The repo declares an object that already exists live and that it never declared before; applying takes it under the repo's management."
    )]
    Adopt,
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
    #[schemars(
        description = "The commit that introduced the change, or the head when the range since the last applied commit cannot be attributed. Its signer's authority, or an approval of that exact commit, is what authorizes it."
    )]
    pub introduced_by: String,
    #[schemars(
        description = "Whether `introducedBy` is the commit that made the change. When false, only an approval of the head authorizes it, at `billable`."
    )]
    pub attributed: bool,
    pub authorized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "sha256 of the live row the plan saw; the apply refuses if the row changed since."
    )]
    pub live_before: Option<String>,
}

impl ObjectChange {
    const fn reviewed_as(&self) -> (&ObjectKey, ChangeAction, RequiredAuthority, &str, bool) {
        (
            &self.key,
            self.action,
            self.authority,
            self.introduced_by.as_str(),
            self.attributed,
        )
    }

    #[must_use]
    pub fn needs_label(&self) -> String {
        format!("needs {}", self.needs().as_str())
    }

    const fn needs(&self) -> RequiredAuthority {
        if self.attributed {
            self.authority
        } else {
            RequiredAuthority::Billable
        }
    }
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
        description = "The highest authority a change that is not yet authorized needs; absent when everything is authorized."
    )]
    pub needs: Option<RequiredAuthority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why the changes could not be attributed to the commits that made them, when they could not."
    )]
    pub unattributable: Option<String>,
    #[schemars(description = "Objects declared for other systems; each system applies its own.")]
    pub other_systems: usize,
    #[schemars(
        description = "Live objects on this system the repo does not declare and never declared. They are left alone."
    )]
    pub unmanaged: Vec<ObjectKey>,
    #[serde(skip)]
    desired: Vec<DeclaredObject>,
    #[serde(skip)]
    approvals: Vec<(String, RequiredAuthority)>,
}

fn change(
    registry: &NounRegistry,
    key: &ObjectKey,
    action: ChangeAction,
    path: &str,
    live_before: Option<&String>,
) -> ObjectChange {
    let noun = registry.authority(&key.noun);
    let authority = match action {
        ChangeAction::Delete | ChangeAction::Adopt => noun.max(RequiredAuthority::Elevated),
        ChangeAction::Create | ChangeAction::Update => noun,
    };
    ObjectChange {
        key: key.clone(),
        action,
        authority,
        path: path.to_owned(),
        introduced_by: String::new(),
        attributed: false,
        authorized: false,
        live_before: live_before.map(|j| utils::hash::sha256_hex(j.as_bytes())),
    }
}

struct Live {
    rows: BTreeMap<ObjectKey, String>,
    managed: BTreeMap<ObjectKey, String>,
}

fn live(conn: &Connection, local: &str) -> Result<Live> {
    let rows = db::config_store::list(conn, None, Some(local))?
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
    let managed = store::objects(conn)?
        .into_iter()
        .filter(|o| o.key.host_owner == local)
        .map(|o| (o.key, o.path))
        .collect();
    Ok(Live { rows, managed })
}

fn diff(registry: &NounRegistry, desired: &[DeclaredObject], live: &Live) -> Vec<ObjectChange> {
    let mut changes = Vec::new();
    for object in desired {
        let row = live.rows.get(&object.key);
        let current = row.map(|j| serde_json::from_str::<ConfigJson>(j).ok());
        let action = match current {
            None => Some(ChangeAction::Create),
            Some(_) if !live.managed.contains_key(&object.key) => Some(ChangeAction::Adopt),
            Some(Some(json)) if json == object.body => None,
            Some(_) => Some(ChangeAction::Update),
        };
        if let Some(action) = action {
            changes.push(change(registry, &object.key, action, &object.path, row));
        }
    }
    let declared: BTreeSet<&ObjectKey> = desired.iter().map(|o| &o.key).collect();
    for (key, path) in &live.managed {
        if !declared.contains(key)
            && let Some(row) = live.rows.get(key)
        {
            changes.push(change(registry, key, ChangeAction::Delete, path, Some(row)));
        }
    }
    changes
}

pub fn plan(
    conn: &Connection,
    local: &str,
    commit: &str,
    tree: &Tree,
    registry: &NounRegistry,
) -> Result<SourcePlan> {
    let secret_exists = |name: &str| secrets::get(conn, name).ok().flatten().is_some();
    let FormatRead { objects, problems } = validate(declared(tree), registry, &secret_exists);
    let (desired, others): (Vec<_>, Vec<_>) =
        objects.into_iter().partition(|o| o.key.host_owner == local);
    let live = live(conn, local)?;
    let changes = diff(registry, &desired, &live);
    let declared: BTreeSet<&ObjectKey> = desired.iter().map(|o| &o.key).collect();
    let unmanaged = live
        .rows
        .keys()
        .filter(|k| !declared.contains(k) && !live.managed.contains_key(*k))
        .cloned()
        .collect();
    Ok(SourcePlan {
        commit: commit.to_owned(),
        changes,
        problems,
        needs: None,
        unattributable: None,
        other_systems: others.len(),
        unmanaged,
        desired,
        approvals: Vec::new(),
    })
}

type BodyHashes = BTreeMap<ObjectKey, String>;

struct Snapshots<'g, 'r> {
    git: &'g Git<'r>,
    wanted: BTreeSet<ObjectKey>,
    by_tree: BTreeMap<String, CommitConfig>,
    bytes: u64,
}

enum CommitConfig {
    Declared(BodyHashes),
    Unreadable,
    OverLimit,
}

impl CommitConfig {
    fn holds(&self, key: &ObjectKey, target: Option<&String>) -> bool {
        matches!(self, Self::Declared(hashes) if hashes.get(key) == target)
    }
}

impl Snapshots<'_, '_> {
    fn at(&mut self, commit: &str) -> Result<&CommitConfig> {
        let tree_oid = self.git.subtree(commit, CONFIG_DIR)?.unwrap_or_default();
        if !self.by_tree.contains_key(&tree_oid) {
            let snapshot = self.read(commit, &tree_oid)?;
            self.by_tree.insert(tree_oid.clone(), snapshot);
        }
        self.by_tree
            .get(&tree_oid)
            .with_context(|| format!("snapshot of {commit} vanished"))
    }

    fn read(&mut self, commit: &str, tree_oid: &str) -> Result<CommitConfig> {
        if tree_oid.is_empty() {
            return Ok(CommitConfig::Declared(BodyHashes::new()));
        }
        let tree = self.git.tree(commit, CONFIG_DIR)?;
        self.bytes = self.bytes.saturating_add(tree.bytes);
        if self.bytes > crate::git::MAX_RANGE_BYTES {
            return Ok(CommitConfig::OverLimit);
        }
        let read = declared(&tree);
        if !read.problems.is_empty() {
            return Ok(CommitConfig::Unreadable);
        }
        Ok(CommitConfig::Declared(
            read.objects
                .into_iter()
                .filter(|o| self.wanted.contains(&o.key))
                .map(|o| (o.key, body_hash(&o.body)))
                .collect(),
        ))
    }
}

fn body_hash(body: &ConfigJson) -> String {
    utils::hash::sha256_hex(body.to_string().as_bytes())
}

enum ChangeBlame {
    By(String),
    AlreadyApplied,
    TooLarge,
}

fn introducer(
    snapshots: &mut Snapshots<'_, '_>,
    chain: &[String],
    base: Option<&str>,
    key: &ObjectKey,
    target: Option<&String>,
) -> Result<ChangeBlame> {
    let mut found: Option<&str> = None;
    for commit in chain {
        let snapshot = snapshots.at(commit)?;
        if matches!(snapshot, CommitConfig::OverLimit) {
            return Ok(ChangeBlame::TooLarge);
        }
        if !snapshot.holds(key, target) {
            break;
        }
        found = Some(commit);
    }
    let Some(found) = found else {
        return Ok(ChangeBlame::By(chain.first().cloned().unwrap_or_default()));
    };
    let parent = chain
        .iter()
        .position(|c| c == found)
        .and_then(|i| chain.get(i + 1))
        .map(String::as_str)
        .or(base);
    let Some(parent) = parent else {
        return Ok(ChangeBlame::By(found.to_owned()));
    };
    Ok(match snapshots.at(parent)? {
        CommitConfig::OverLimit => ChangeBlame::TooLarge,
        before @ CommitConfig::Declared(_) if before.holds(key, target) => {
            ChangeBlame::AlreadyApplied
        }
        CommitConfig::Declared(_) | CommitConfig::Unreadable => ChangeBlame::By(found.to_owned()),
    })
}

fn unattribute(plan: &mut SourcePlan, why: String) {
    for change in &mut plan.changes {
        change.introduced_by.clone_from(&plan.commit);
        change.attributed = false;
    }
    plan.unattributable = Some(why);
}

fn attribute(git: &Git<'_>, base: Option<&str>, plan: &mut SourcePlan) -> Result<()> {
    let chain = match git.range(base, &plan.commit)? {
        crate::git::Range::Attributable(chain) => chain,
        crate::git::Range::Unattributable(why) => {
            unattribute(plan, why);
            return Ok(());
        }
    };
    let head: BodyHashes = plan
        .desired
        .iter()
        .map(|o| (o.key.clone(), body_hash(&o.body)))
        .collect();
    let mut snapshots = Snapshots {
        git,
        wanted: plan.changes.iter().map(|c| c.key.clone()).collect(),
        by_tree: BTreeMap::new(),
        bytes: 0,
    };
    let base = base.filter(|b| *b != plan.commit);
    for i in 0..plan.changes.len() {
        let Some(change) = plan.changes.get(i) else {
            continue;
        };
        let target = head.get(&change.key);
        let found = introducer(&mut snapshots, &chain, base, &change.key, target)?;
        let (by, attributed) = match found {
            ChangeBlame::By(commit) => (commit, true),
            ChangeBlame::AlreadyApplied => (base.unwrap_or(&plan.commit).to_owned(), true),
            ChangeBlame::TooLarge => {
                unattribute(
                    plan,
                    format!(
                        "the commits since the last applied commit hold more than {} bytes of config",
                        crate::git::MAX_RANGE_BYTES
                    ),
                );
                return Ok(());
            }
        };
        if let Some(change) = plan.changes.get_mut(i) {
            change.introduced_by = by;
            change.attributed = attributed;
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct RunRequest<'a> {
    pub local: &'a str,
    pub head: &'a str,
    pub applied: Option<&'a str>,
    pub approver: Option<Approver>,
    pub reviewed: Option<&'a str>,
    pub actor: &'a str,
    pub dry_run: bool,
    pub require_signed: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "A planned commit waiting for an approver with the authority it needs.")]
pub struct HeldPlan {
    pub plan: SourcePlan,
    #[schemars(description = "Who each commit that introduced a change maps to.")]
    pub identities: Vec<CommitIdentity>,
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
        description = "A change needs more authority than the commit that introduced it carries; it waits for an approver."
    )]
    Held,
    #[schemars(description = "The commit has problems; nothing was applied.")]
    Rejected,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub outcome: RunOutcome,
    pub plan: SourcePlan,
    #[schemars(description = "Who each commit that introduced a change maps to.")]
    pub identities: Vec<CommitIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The operator who approved the held commit.")]
    pub approver: Option<Approver>,
}

#[must_use]
pub fn summary(plan: &SourcePlan) -> String {
    let count = |a| plan.changes.iter().filter(|c| c.action == a).count();
    format!(
        "{}: {} create, {} update, {} adopt, {} delete, {} problem(s)",
        plan.commit,
        count(ChangeAction::Create),
        count(ChangeAction::Update),
        count(ChangeAction::Adopt),
        count(ChangeAction::Delete),
        plan.problems.len()
    )
}

fn identities(
    conn: &Connection,
    git: &Git<'_>,
    plan: &SourcePlan,
    require_signed: bool,
) -> Result<Vec<CommitIdentity>> {
    let commits: BTreeSet<&str> = plan
        .changes
        .iter()
        .filter(|c| c.attributed)
        .map(|c| c.introduced_by.as_str())
        .collect();
    commits
        .into_iter()
        .map(|c| authority::identify(conn, &git.commit(c)?, require_signed))
        .collect()
}

fn authorize(
    conn: &Connection,
    plan: &mut SourcePlan,
    identities: &[CommitIdentity],
    applied: Option<&str>,
) -> Result<()> {
    for change in &mut plan.changes {
        if change.attributed && applied == Some(change.introduced_by.as_str()) {
            change.authorized = true;
            continue;
        }
        let carried = identities
            .iter()
            .find(|i| change.attributed && i.commit == change.introduced_by)
            .and_then(|i| i.authorizes);
        let approved = store::approved_level(conn, &change.introduced_by)?;
        let needs = change.needs();
        change.authorized =
            carried.is_some_and(|a| a >= needs) || approved.is_some_and(|a| a >= needs);
    }
    plan.needs = plan
        .changes
        .iter()
        .filter(|c| !c.authorized)
        .map(ObjectChange::needs)
        .max();
    Ok(())
}

fn same_review(held: &SourcePlan, fresh: &SourcePlan) -> bool {
    held.changes.len() == fresh.changes.len()
        && held
            .changes
            .iter()
            .zip(&fresh.changes)
            .all(|(a, b)| a.reviewed_as() == b.reviewed_as())
}

fn approve_held(conn: &Connection, plan: &mut SourcePlan, req: &RunRequest<'_>) -> Result<bool> {
    let (Some(approver), Some(needs)) = (req.approver.as_ref(), plan.needs) else {
        return Ok(false);
    };
    let Some(level) = authority::authority_of_role(&approver.role).filter(|a| *a >= needs) else {
        return Ok(false);
    };
    let held = store::held(conn)?.filter(|h| h.plan.commit == plan.commit);
    let Some(held) = held else {
        return Ok(false);
    };
    anyhow::ensure!(
        req.reviewed == Some(held.plan.commit.as_str()),
        "approving the held plan needs `commit` set to the held commit {}",
        held.plan.commit
    );
    anyhow::ensure!(
        same_review(&held.plan, plan),
        "the plan for {} is no longer the one that was held; review it again",
        held.plan.commit
    );
    for change in plan.changes.iter_mut().filter(|c| !c.authorized) {
        plan.approvals.push((change.introduced_by.clone(), level));
        change.authorized = true;
    }
    plan.approvals.sort();
    plan.approvals.dedup();
    plan.needs = None;
    Ok(true)
}

pub fn run(conn: &Connection, git: &Git<'_>, req: &RunRequest<'_>) -> Result<RunReport> {
    let tree = git.tree(req.head, CONFIG_DIR)?;
    let registry = NounRegistry::load(conn)?;
    let mut plan = plan(conn, req.local, req.head, &tree, &registry)?;
    let audit = |step, detail: &str| {
        if req.dry_run {
            Ok(())
        } else {
            store::record(conn, req.head, step, req.actor, detail)
        }
    };
    audit(PipelineStep::Plan, &summary(&plan))?;
    if !plan.problems.is_empty() {
        if !req.dry_run {
            store::set_refused(conn, req.head)?;
        }
        audit(PipelineStep::Reject, &summary(&plan))?;
        return Ok(report(RunOutcome::Rejected, plan, Vec::new(), None));
    }
    attribute(git, req.applied, &mut plan)?;
    let identities = identities(conn, git, &plan, req.require_signed)?;
    authorize(conn, &mut plan, &identities, req.applied)?;
    let lifted = approve_held(conn, &mut plan, req)?;
    let approver = lifted.then(|| req.approver.clone()).flatten();
    let outcome = if plan.needs.is_some() {
        if !req.dry_run {
            hold(conn, &plan, &identities)?;
        }
        audit(PipelineStep::Hold, &held_detail(&plan))?;
        RunOutcome::Held
    } else if req.dry_run && plan.changes.is_empty() {
        RunOutcome::UpToDate
    } else if req.dry_run {
        RunOutcome::Planned
    } else {
        apply_or_fail(conn, &plan, req, approver.as_ref())?
    };
    Ok(report(outcome, plan, identities, approver))
}

const fn report(
    outcome: RunOutcome,
    plan: SourcePlan,
    identities: Vec<CommitIdentity>,
    approver: Option<Approver>,
) -> RunReport {
    RunReport {
        outcome,
        plan,
        identities,
        approver,
    }
}

fn held_detail(plan: &SourcePlan) -> String {
    let needs = plan.needs.unwrap_or(RequiredAuthority::Billable);
    let introducers: BTreeSet<&str> = plan
        .changes
        .iter()
        .filter(|c| !c.authorized)
        .map(|c| c.introduced_by.as_str())
        .collect();
    let why = plan
        .unattributable
        .as_deref()
        .map_or_else(String::new, |w| format!(" ({w})"));
    format!(
        "needs {} authority (role {}) for changes introduced by {}{why}; {}",
        needs.as_str(),
        needs.required_role(),
        introducers.into_iter().collect::<Vec<_>>().join(", "),
        summary(plan)
    )
}

fn hold(conn: &Connection, plan: &SourcePlan, identities: &[CommitIdentity]) -> Result<()> {
    store::set_held(
        conn,
        Some(&HeldPlan {
            plan: plan.clone(),
            identities: identities.to_vec(),
            held_at_ms: utils::time::now_millis_since_epoch(),
        }),
    )
}

fn apply_or_fail(
    conn: &Connection,
    plan: &SourcePlan,
    req: &RunRequest<'_>,
    approver: Option<&Approver>,
) -> Result<RunOutcome> {
    match apply(conn, plan, req.local, approver) {
        Ok(()) => {
            if !plan.changes.is_empty() {
                db::config_store::announce_rows_changed();
            }
            let by = approver.map_or_else(String::new, |a| format!("; approved by {}", a.username));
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
            store::set_refused(conn, &plan.commit)?;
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

fn row_key(key: &ObjectKey) -> db::config_store::RowKey<'_> {
    db::config_store::RowKey {
        host_owner: &key.host_owner,
        noun: &key.noun,
        name: &key.name,
    }
}

fn unchanged_since_plan(tx: &Connection, change: &ObjectChange) -> Result<()> {
    let now = db::config_store::get_owned(
        tx,
        &change.key.host_owner,
        &change.key.noun,
        &change.key.name,
    )?
    .filter(|r| !r.is_replica)
    .map(|r| utils::hash::sha256_hex(r.json.as_bytes()));
    anyhow::ensure!(
        now == change.live_before,
        "{} changed after it was planned; plan again",
        change.key
    );
    Ok(())
}

fn apply(
    conn: &Connection,
    plan: &SourcePlan,
    local: &str,
    approver: Option<&Approver>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for change in &plan.changes {
        unchanged_since_plan(&tx, change)?;
    }
    if let Some(approver) = approver {
        for (commit, level) in &plan.approvals {
            store::approve(&tx, commit, approver, *level)?;
        }
    }
    let updated_by = format!("config.source@{}", plan.commit);
    let changed: BTreeSet<&ObjectKey> = plan.changes.iter().map(|c| &c.key).collect();
    let sources: BTreeMap<ObjectKey, String> = store::objects(&tx)?
        .into_iter()
        .map(|o| (o.key, o.path))
        .collect();
    for object in &plan.desired {
        let is_changed = changed.contains(&object.key);
        if is_changed {
            db::config_store::set_unannounced(
                &tx,
                local,
                row_key(&object.key),
                &object.body.to_string(),
                &updated_by,
            )?;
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
        db::config_store::delete_unannounced(&tx, local, row_key(&c.key), &updated_by)?;
        store::drop_object(&tx, &c.key)?;
    }
    store::set_applied(&tx, &plan.commit)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "01a2a5a3-c85b-72a6-b130-4f590c4463d9";

    fn key() -> ObjectKey {
        ObjectKey {
            host_owner: LOCAL.to_owned(),
            noun: "service".to_owned(),
            name: "media-1".to_owned(),
        }
    }

    #[test]
    fn a_uuid_string_is_named_for_what_makes_it_not_canonical() {
        assert_eq!(string_problem("/id", LOCAL), None);
        assert_eq!(
            string_problem("/id", &LOCAL.to_ascii_uppercase()).as_deref(),
            Some("`/id` is a UUIDv7 but not canonical lowercase")
        );
        assert_eq!(
            string_problem("/id", "f47ac10b-58cc-4372-a567-0e02b2c3d479").as_deref(),
            Some("`/id` is a UUID but not a UUIDv7")
        );
    }

    #[test]
    fn apply_refuses_a_row_that_changed_after_planning_and_records_nothing() {
        let conn = db::testing::test_conn().unwrap();
        db::config_store::set(
            &conn,
            LOCAL,
            row_key(&key()),
            r#"{"name":"media-1","kind":"vm"}"#,
            "operator",
        )
        .unwrap();
        let mut plan = SourcePlan {
            commit: "c-1".to_owned(),
            ..SourcePlan::default()
        };
        plan.changes.push(ObjectChange {
            key: key(),
            action: ChangeAction::Create,
            authority: RequiredAuthority::Admin,
            path: "config/x/services.toml".to_owned(),
            introduced_by: "c-1".to_owned(),
            attributed: true,
            authorized: true,
            live_before: None,
        });
        plan.desired.push(DeclaredObject {
            key: key(),
            body: serde_json::json!({"name": "media-1", "kind": "container"}),
            path: "config/x/services.toml".to_owned(),
        });
        plan.approvals
            .push(("c-1".to_owned(), RequiredAuthority::Billable));
        let approver = Approver {
            user_id: "u".to_owned(),
            username: "user-1".to_owned(),
            role: "super-admin".to_owned(),
        };
        let err = apply(&conn, &plan, LOCAL, Some(&approver)).unwrap_err();
        assert!(
            err.to_string().contains("changed after it was planned"),
            "{err}"
        );
        assert_eq!(store::approved_level(&conn, "c-1").unwrap(), None);
        let row = db::config_store::get_owned(&conn, LOCAL, "service", "media-1")
            .unwrap()
            .unwrap();
        assert_eq!(row.updated_by, "operator");
    }
}
