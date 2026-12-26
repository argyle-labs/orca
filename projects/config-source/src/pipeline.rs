use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use anyhow::{Context, Result};
use contract::config_format::{
    ConfigFileFormat, DeclaredObject, FormatProblem, FormatRead, ObjectKey,
};
use jsonschema::{Draft, Validator};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::json::ConfigJson;

use crate::authority::{self, Approver, CommitIdentity, RequiredAuthority};
use crate::git::{CommitMeta, Git, Tree};
use crate::store::{self, PipelineStep};

pub const CONFIG_DIR: &str = "config";

static REGISTRY: LazyLock<Mutex<Option<Arc<NounRegistry>>>> = LazyLock::new(|| Mutex::new(None));
static VALIDATORS_BUILT: AtomicUsize = AtomicUsize::new(0);
static SCHEMA_CHECKS: AtomicUsize = AtomicUsize::new(0);

#[must_use]
pub fn validators_built() -> usize {
    VALIDATORS_BUILT.load(Ordering::Relaxed)
}

#[must_use]
pub fn schema_checks() -> usize {
    SCHEMA_CHECKS.load(Ordering::Relaxed)
}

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
    validator: Option<Arc<Validator>>,
}

#[derive(Debug, Clone, Default)]
pub struct NounRegistry {
    nouns: BTreeMap<String, NounRules>,
    fingerprint: String,
}

fn registry_fingerprint(schemas: &[db::config_store::ConfigSchema]) -> String {
    let joined = schemas.iter().fold(String::new(), |mut acc, s| {
        for part in [&s.noun, &s.schema_json, &s.sensitive_fields] {
            acc.push_str(part);
            acc.push('\0');
        }
        acc
    });
    utils::hash::sha256_hex(joined.as_bytes())
}

fn cached_registry(fingerprint: &str) -> Option<Arc<NounRegistry>> {
    REGISTRY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|r| r.fingerprint == fingerprint)
        .cloned()
}

fn compiled(schema: &ConfigJson) -> Option<Arc<Validator>> {
    VALIDATORS_BUILT.fetch_add(1, Ordering::Relaxed);
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(schema)
        .ok()
        .map(Arc::new)
}

impl NounRegistry {
    pub fn load(conn: &Connection) -> Result<Arc<Self>> {
        let schemas = db::config_store::list_schemas(conn)?;
        let fingerprint = registry_fingerprint(&schemas);
        if let Some(cached) = cached_registry(&fingerprint) {
            return Ok(cached);
        }
        let mut nouns = BTreeMap::new();
        for schema in schemas {
            let body = schema.schema()?;
            nouns.insert(
                schema.noun.clone(),
                NounRules {
                    validator: compiled(&body),
                    schema: body,
                    authority: schema.required_authority(),
                    secret_fields: schema.secret_ref_fields(),
                },
            );
        }
        let registry = Arc::new(Self { nouns, fingerprint });
        *REGISTRY.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&registry));
        Ok(registry)
    }

    #[must_use]
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    #[must_use]
    pub fn authority(&self, noun: &str) -> RequiredAuthority {
        self.nouns
            .get(noun)
            .map_or(RequiredAuthority::Elevated, |r| r.authority)
    }
}

fn schema_problems(rules: &NounRules, body: &ConfigJson) -> Vec<String> {
    let Some(validator) = rules.validator.as_ref() else {
        return vec!["the registered schema does not compile".to_owned()];
    };
    SCHEMA_CHECKS.fetch_add(1, Ordering::Relaxed);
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

pub type SecretExists<'a> = &'a dyn Fn(&str) -> Result<bool>;

fn secret_ref_problems(
    rules: &NounRules,
    body: &ConfigJson,
    secret_exists: SecretExists<'_>,
) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for name in &rules.secret_fields {
        let Some(value) = field(body, name) else {
            continue;
        };
        let valid = match value.as_str() {
            Some(s) if utils::secret::SecretRef::parse(s).is_ok() => secret_exists(s)?,
            Some(_) | None => false,
        };
        if !valid {
            problems.push(format!("`{name}` must name an existing secret"));
        }
    }
    Ok(problems)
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
    secret_exists: SecretExists<'_>,
) -> Result<Vec<String>> {
    let mut messages = match registry.nouns.get(&object.key.noun) {
        None => vec![format!(
            "noun `{}` has no registered schema, so it cannot be validated",
            object.key.noun
        )],
        Some(rules) => {
            let mut m = schema_problems(rules, &object.body);
            m.extend(secret_ref_problems(rules, &object.body, secret_exists)?);
            m
        }
    };
    string_problems("", &object.body, &mut messages);
    Ok(messages)
}

pub fn validate(
    read: FormatRead,
    registry: &NounRegistry,
    secret_exists: SecretExists<'_>,
) -> Result<FormatRead> {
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
            object_problems(object, registry, secret_exists)?
                .into_iter()
                .map(|m| FormatProblem::object(&object.path, object.key.clone(), m)),
        );
    }
    Ok(FormatRead { objects, problems })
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

pub fn secret_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(secrets::get(conn, name)?.is_some())
}

struct Validation<'c> {
    conn: &'c Connection,
    registry: &'c NounRegistry,
    secrets: RefCell<BTreeMap<String, bool>>,
}

impl<'c> Validation<'c> {
    const fn new(conn: &'c Connection, registry: &'c NounRegistry) -> Self {
        Self {
            conn,
            registry,
            secrets: RefCell::new(BTreeMap::new()),
        }
    }

    fn secret_exists(&self, name: &str) -> Result<bool> {
        let known = self.secrets.borrow().get(name).copied();
        if let Some(exists) = known {
            return Ok(exists);
        }
        let exists = secret_exists(self.conn, name)?;
        self.secrets.borrow_mut().insert(name.to_owned(), exists);
        Ok(exists)
    }

    fn read(&self, tree: &Tree) -> Result<FormatRead> {
        validate(declared(tree), self.registry, &|name| {
            self.secret_exists(name)
        })
    }
}

#[derive(Debug, Clone)]
struct Declared {
    desired: Vec<DeclaredObject>,
    other_systems: usize,
    problems: Vec<FormatProblem>,
    fleet: Vec<ObjectChange>,
    fleet_hashes: BodyHashes,
}

impl Declared {
    fn split(read: FormatRead, local: &str) -> Self {
        let FormatRead { objects, problems } = read;
        let (desired, others): (Vec<_>, Vec<_>) =
            objects.into_iter().partition(|o| o.key.host_owner == local);
        Self {
            desired,
            other_systems: others.len(),
            problems,
            fleet: Vec::new(),
            fleet_hashes: BodyHashes::new(),
        }
    }
}

const FLEET_NOUN: &str = crate::fleet_docs::FLEET_DIR;

fn is_fleet(key: &ObjectKey) -> bool {
    key.noun == FLEET_NOUN
}

fn fleet_hashes(tree: &Tree, local: &str) -> BTreeMap<ObjectKey, (String, String)> {
    let dir = Path::new(CONFIG_DIR).join(crate::fleet_docs::FLEET_DIR);
    tree.files
        .iter()
        .filter_map(|f| {
            let name = f.path.strip_prefix(&dir).ok()?.to_str()?.to_owned();
            let key = ObjectKey {
                host_owner: local.to_owned(),
                noun: FLEET_NOUN.to_owned(),
                name,
            };
            let hash = utils::hash::sha256_hex(f.text.as_bytes());
            Some((key, (f.path.display().to_string(), hash)))
        })
        .collect()
}

fn fleet_changes(
    base: &BTreeMap<ObjectKey, (String, String)>,
    head: &BTreeMap<ObjectKey, (String, String)>,
) -> Vec<ObjectChange> {
    let keys: BTreeSet<&ObjectKey> = base.keys().chain(head.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (action, path) = match (base.get(key), head.get(key)) {
                (None, Some((path, _))) => (ChangeAction::Create, path),
                (Some((path, _)), None) => (ChangeAction::Delete, path),
                (Some((_, before)), Some((path, after))) if before != after => {
                    (ChangeAction::Update, path)
                }
                (Some(_) | None, Some(_) | None) => return None,
            };
            Some(ObjectChange {
                key: key.clone(),
                action,
                authority: RequiredAuthority::Admin,
                path: path.clone(),
                introduced_by: String::new(),
                attributed: false,
                authorized: false,
                live_before: None,
            })
        })
        .collect()
}

fn plan(
    conn: &Connection,
    local: &str,
    commit: &str,
    registry: &NounRegistry,
    declared: &Declared,
) -> Result<SourcePlan> {
    let desired = declared.desired.clone();
    let live = live(conn, local)?;
    let mut changes = diff(registry, &desired, &live);
    changes.extend(declared.fleet.iter().cloned());
    let declared_keys: BTreeSet<&ObjectKey> = desired.iter().map(|o| &o.key).collect();
    let unmanaged = live
        .rows
        .keys()
        .filter(|k| !declared_keys.contains(k) && !live.managed.contains_key(*k))
        .cloned()
        .collect();
    Ok(SourcePlan {
        commit: commit.to_owned(),
        changes,
        problems: declared.problems.clone(),
        needs: None,
        unattributable: None,
        other_systems: declared.other_systems,
        unmanaged,
        desired,
        approvals: Vec::new(),
    })
}

type BodyHashes = BTreeMap<ObjectKey, String>;

struct Snapshots<'g, 'r> {
    git: &'g Git<'r>,
    local: &'g str,
    wanted: BTreeSet<ObjectKey>,
    by_commit: BTreeMap<String, String>,
    by_tree: BTreeMap<String, CommitConfig>,
    bytes: u64,
}

enum CommitConfig {
    Declared {
        hashes: BodyHashes,
        unreadable: BTreeSet<ObjectKey>,
    },
    Unreadable,
    OverLimit,
}

impl CommitConfig {
    fn holds(&self, key: &ObjectKey, target: Option<&String>) -> bool {
        matches!(self, Self::Declared { hashes, .. } if hashes.get(key) == target)
    }

    fn unreadable(&self, key: &ObjectKey) -> bool {
        match self {
            Self::Declared { unreadable, .. } => unreadable.contains(key),
            Self::Unreadable => true,
            Self::OverLimit => false,
        }
    }
}

impl Snapshots<'_, '_> {
    fn tree_oid(&mut self, commit: &str) -> Result<String> {
        if let Some(oid) = self.by_commit.get(commit) {
            return Ok(oid.clone());
        }
        let oid = self.git.subtree(commit, CONFIG_DIR)?.unwrap_or_default();
        self.by_commit.insert(commit.to_owned(), oid.clone());
        Ok(oid)
    }

    fn at(&mut self, commit: &str) -> Result<&CommitConfig> {
        let tree_oid = self.tree_oid(commit)?;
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
            return Ok(CommitConfig::Declared {
                hashes: BodyHashes::new(),
                unreadable: BTreeSet::new(),
            });
        }
        let tree = self.git.tree(commit, CONFIG_DIR)?;
        self.bytes = self.bytes.saturating_add(tree.bytes);
        if self.bytes > crate::git::MAX_RANGE_BYTES {
            return Ok(CommitConfig::OverLimit);
        }
        let read = declared(&tree);
        let mut unreadable = BTreeSet::new();
        for problem in read.problems {
            let Some(key) = problem.object else {
                return Ok(CommitConfig::Unreadable);
            };
            unreadable.insert(key);
        }
        let mut seen = BTreeSet::new();
        let mut hashes = BodyHashes::new();
        for object in read.objects {
            if !seen.insert(object.key.clone()) {
                unreadable.insert(object.key.clone());
            }
            if self.wanted.contains(&object.key) {
                hashes.insert(object.key, body_hash(&object.body));
            }
        }
        hashes.extend(
            fleet_hashes(&tree, self.local)
                .into_iter()
                .filter(|(key, _)| self.wanted.contains(key))
                .map(|(key, (_, hash))| (key, hash)),
        );
        Ok(CommitConfig::Declared { hashes, unreadable })
    }
}

fn body_hash(body: &ConfigJson) -> String {
    utils::hash::sha256_hex(body.to_string().as_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ChangeBlame {
    By(String),
    AlreadyApplied,
    TooLarge,
    Unattributable,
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
        match snapshots.at(commit)? {
            CommitConfig::OverLimit => return Ok(ChangeBlame::TooLarge),
            snapshot if snapshot.unreadable(key) => return Ok(ChangeBlame::Unattributable),
            snapshot if !snapshot.holds(key, target) => break,
            CommitConfig::Declared { .. } | CommitConfig::Unreadable => found = Some(commit),
        }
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
        before if before.unreadable(key) => ChangeBlame::Unattributable,
        before if before.holds(key, target) => ChangeBlame::AlreadyApplied,
        CommitConfig::Declared { .. } | CommitConfig::Unreadable => {
            ChangeBlame::By(found.to_owned())
        }
    })
}

const PAST_UNREADABLE: &str = "a commit since the last applied commit has config that does not read, so a change it touches cannot be attributed past it";

#[derive(Debug)]
enum RangeBlame {
    Unattributable(String),
    Walked {
        base: String,
        blame: BTreeMap<ObjectKey, ChangeBlame>,
    },
}

fn unattribute(plan: &mut SourcePlan, why: String) {
    for change in &mut plan.changes {
        change.introduced_by.clone_from(&plan.commit);
        change.attributed = false;
    }
    plan.unattributable = Some(why);
}

fn attribution(
    git: &Git<'_>,
    local: &str,
    base: Option<&str>,
    plan: &SourcePlan,
    fleet: &BodyHashes,
) -> Result<RangeBlame> {
    let Some(base) = base else {
        return Ok(RangeBlame::Unattributable(
            "this system has applied no commit from this repository yet".to_owned(),
        ));
    };
    let chain = match git.range(base, &plan.commit)? {
        crate::git::Range::Attributable(chain) => chain,
        crate::git::Range::Unattributable(why) => return Ok(RangeBlame::Unattributable(why)),
    };
    let mut head: BodyHashes = plan
        .desired
        .iter()
        .map(|o| (o.key.clone(), body_hash(&o.body)))
        .collect();
    head.extend(fleet.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut snapshots = Snapshots {
        git,
        local,
        wanted: plan.changes.iter().map(|c| c.key.clone()).collect(),
        by_commit: BTreeMap::new(),
        by_tree: BTreeMap::new(),
        bytes: 0,
    };
    let walk_base = (base != plan.commit).then_some(base);
    let mut blame = BTreeMap::new();
    for change in &plan.changes {
        let target = head.get(&change.key);
        let found = introducer(&mut snapshots, &chain, walk_base, &change.key, target)?;
        if found == ChangeBlame::TooLarge {
            return Ok(RangeBlame::Unattributable(format!(
                "the commits since the last applied commit hold more than {} bytes of config",
                crate::git::MAX_RANGE_BYTES
            )));
        }
        blame.insert(change.key.clone(), found);
    }
    Ok(RangeBlame::Walked {
        base: base.to_owned(),
        blame,
    })
}

fn attribute(plan: &mut SourcePlan, attribution: &RangeBlame) -> bool {
    let (base, blame) = match attribution {
        RangeBlame::Unattributable(why) => {
            unattribute(plan, why.clone());
            return true;
        }
        RangeBlame::Walked { base, blame } => (base, blame),
    };
    let mut past_unreadable = false;
    for change in &mut plan.changes {
        let Some(found) = blame.get(&change.key) else {
            return false;
        };
        let (by, attributed) = match found {
            ChangeBlame::By(commit) => (commit.clone(), true),
            ChangeBlame::AlreadyApplied => (base.clone(), true),
            ChangeBlame::Unattributable | ChangeBlame::TooLarge => (plan.commit.clone(), false),
        };
        past_unreadable |= !attributed;
        change.introduced_by = by;
        change.attributed = attributed;
    }
    if past_unreadable {
        plan.unattributable = Some(PAST_UNREADABLE.to_owned());
    }
    true
}

#[derive(Debug, Clone)]
pub struct RunRequest<'a> {
    pub local: &'a str,
    pub head: &'a str,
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

fn introducers(plan: &SourcePlan) -> BTreeSet<&str> {
    plan.changes
        .iter()
        .filter(|c| c.attributed)
        .map(|c| c.introduced_by.as_str())
        .collect()
}

fn identities(
    conn: &Connection,
    commits: &BTreeMap<String, CommitMeta>,
    plan: &SourcePlan,
    require_signed: bool,
) -> Result<Option<Vec<CommitIdentity>>> {
    let mut found = Vec::new();
    for commit in introducers(plan) {
        let Some(meta) = commits.get(commit) else {
            return Ok(None);
        };
        found.push(authority::identify(conn, meta, require_signed)?);
    }
    Ok(Some(found))
}

fn authorize(
    conn: &Connection,
    plan: &mut SourcePlan,
    identities: &[CommitIdentity],
) -> Result<()> {
    for change in &mut plan.changes {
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
    let (Some(approver), Some(needs), Some(_)) = (req.approver.as_ref(), plan.needs, req.reviewed)
    else {
        return Ok(false);
    };
    if authority::authority_of_role(&approver.role).is_none_or(|a| a < needs) {
        return Ok(false);
    }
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
    let mut grants: BTreeMap<String, RequiredAuthority> = BTreeMap::new();
    for change in plan.changes.iter_mut().filter(|c| !c.authorized) {
        let needs = change.needs();
        grants
            .entry(change.introduced_by.clone())
            .and_modify(|level| *level = (*level).max(needs))
            .or_insert(needs);
        change.authorized = true;
    }
    plan.approvals = grants.into_iter().collect();
    plan.needs = None;
    Ok(true)
}

pub const PLAN_ATTEMPTS: usize = 3;
pub const STARVED_AFTER: u32 = 5;
pub const REFUSED_AFTER: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanMoved;

impl std::fmt::Display for PlanMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the applied commit or the live configuration moved while the commit was planned; plan again")
    }
}

impl std::error::Error for PlanMoved {}

#[must_use]
pub fn transient(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause.is::<PlanMoved>()
            || cause.is::<crate::git::GitExhausted>()
            || cause.is::<std::io::Error>()
            || matches!(
                cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(failure, _))
                    if matches!(
                        failure.code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    )
            )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Trust {
    url: String,
    branch: String,
    require_signed: bool,
    allowed_signers: PathBuf,
    allowed_signers_hash: Option<String>,
    revocation_file: Option<PathBuf>,
    revocation_hash: Option<String>,
}

fn file_hash(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(utils::hash::sha256_hex(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

impl Trust {
    fn read(repo: &crate::repo::ConfigRepo, require_signed: bool) -> Result<Self> {
        Ok(Self {
            url: repo.url.clone(),
            branch: repo.branch.clone(),
            require_signed,
            allowed_signers: repo.allowed_signers.clone(),
            allowed_signers_hash: file_hash(&repo.allowed_signers)?,
            revocation_file: repo.revocation_file.clone(),
            revocation_hash: repo
                .revocation_file
                .as_deref()
                .map(file_hash)
                .transpose()?
                .flatten(),
        })
    }

    fn now(conn: &Connection) -> Result<Option<Self>> {
        crate::repo::load(conn)?
            .map(|repo| Self::read(&repo, repo.require_signed))
            .transpose()
    }
}

#[derive(Debug)]
pub struct PreparedRun {
    applied: Option<String>,
    registry: Arc<NounRegistry>,
    secrets: BTreeMap<String, bool>,
    trust: Option<Trust>,
    declared: Declared,
    attribution: Option<RangeBlame>,
    commits: BTreeMap<String, CommitMeta>,
}

pub fn prepare(conn: &Connection, git: &Git<'_>, req: &RunRequest<'_>) -> Result<PreparedRun> {
    let applied = store::applied_commit(conn)?;
    let trust = Trust::read(git.repo(), req.require_signed)?;
    let tree = git.tree(req.head, CONFIG_DIR)?;
    let registry = NounRegistry::load(conn)?;
    let validation = Validation::new(conn, &registry);
    let mut declared = Declared::split(validation.read(&tree)?, req.local);
    let head_fleet = fleet_hashes(&tree, req.local);
    let fleet_dir = format!("{CONFIG_DIR}/{}", crate::fleet_docs::FLEET_DIR);
    let base_fleet = match applied.as_deref() {
        Some(base) if git.subtree(base, &fleet_dir)?.is_some() => {
            fleet_hashes(&git.tree(base, &fleet_dir)?, req.local)
        }
        Some(_) | None => BTreeMap::new(),
    };
    declared.fleet = fleet_changes(&base_fleet, &head_fleet);
    declared.fleet_hashes = head_fleet
        .into_iter()
        .map(|(key, (_, hash))| (key, hash))
        .collect();
    let mut plan = plan(conn, req.local, req.head, &registry, &declared)?;
    let (attribution, commits) = if plan.problems.is_empty() {
        let attribution = attribution(
            git,
            req.local,
            applied.as_deref(),
            &plan,
            &declared.fleet_hashes,
        )?;
        attribute(&mut plan, &attribution);
        let commits = introducers(&plan)
            .into_iter()
            .map(|c| Ok((c.to_owned(), git.commit(c)?)))
            .collect::<Result<_>>()?;
        (Some(attribution), commits)
    } else {
        (None, BTreeMap::new())
    };
    let verified = Trust::read(git.repo(), req.require_signed)?;
    let secrets = validation.secrets.into_inner();
    Ok(PreparedRun {
        applied,
        registry,
        secrets,
        trust: (verified == trust).then_some(trust),
        declared,
        attribution,
        commits,
    })
}

fn unmoved(conn: &Connection, prepared: &PreparedRun) -> Result<bool> {
    if store::applied_commit(conn)? != prepared.applied {
        return Ok(false);
    }
    let schemas = db::config_store::list_schemas(conn)?;
    if registry_fingerprint(&schemas) != prepared.registry.fingerprint() {
        return Ok(false);
    }
    for (name, existed) in &prepared.secrets {
        if secret_exists(conn, name)? != *existed {
            return Ok(false);
        }
    }
    Ok(prepared.trust.is_some() && Trust::now(conn)? == prepared.trust)
}

pub fn finish(
    conn: &Connection,
    prepared: &PreparedRun,
    req: &RunRequest<'_>,
) -> Result<Option<RunReport>> {
    let result = finish_unmoved(conn, prepared, req);
    if req.dry_run {
        return result;
    }
    match &result {
        Ok(Some(_)) => store::clear_retries(conn)?,
        Ok(None) => retry_or_refuse(conn, req.head, req.actor, &PlanMoved)?,
        Err(e) if e.is::<PlanMoved>() => retry_or_refuse(conn, req.head, req.actor, e)?,
        Err(_) => {}
    }
    result
}

pub fn retry_or_refuse(
    conn: &Connection,
    head: &str,
    actor: &str,
    why: &dyn std::fmt::Display,
) -> Result<()> {
    let count = store::retried(conn, head)?;
    if count == STARVED_AFTER {
        store::record(
            conn,
            head,
            PipelineStep::Fail,
            actor,
            &format!(
                "{STARVED_AFTER} attempts in a row could not finish; the commit is retried until {REFUSED_AFTER}: {why:#}"
            ),
        )?;
    }
    if count >= REFUSED_AFTER && store::refused_commit(conn)?.as_deref() != Some(head) {
        store::set_refused(conn, head)?;
        store::record(
            conn,
            head,
            PipelineStep::Fail,
            actor,
            &format!(
                "{REFUSED_AFTER} attempts in a row could not finish; the commit is refused: {why:#}"
            ),
        )?;
    }
    Ok(())
}

fn finish_unmoved(
    conn: &Connection,
    prepared: &PreparedRun,
    req: &RunRequest<'_>,
) -> Result<Option<RunReport>> {
    if !unmoved(conn, prepared)? {
        return Ok(None);
    }
    let mut plan = plan(
        conn,
        req.local,
        req.head,
        &prepared.registry,
        &prepared.declared,
    )?;
    let audit = |step, detail: &str| {
        if req.dry_run {
            Ok(())
        } else {
            store::record(conn, req.head, step, req.actor, detail)
        }
    };
    if !plan.problems.is_empty() {
        audit(PipelineStep::Plan, &summary(&plan))?;
        if !req.dry_run {
            store::set_refused(conn, req.head)?;
        }
        audit(PipelineStep::Reject, &summary(&plan))?;
        return Ok(Some(report(RunOutcome::Rejected, plan, Vec::new(), None)));
    }
    let Some(attribution) = prepared.attribution.as_ref() else {
        return Ok(None);
    };
    if !attribute(&mut plan, attribution) {
        return Ok(None);
    }
    let Some(identities) = identities(conn, &prepared.commits, &plan, req.require_signed)? else {
        return Ok(None);
    };
    audit(PipelineStep::Plan, &summary(&plan))?;
    authorize(conn, &mut plan, &identities)?;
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
    Ok(Some(report(outcome, plan, identities, approver)))
}

pub fn run(conn: &Connection, git: &Git<'_>, req: &RunRequest<'_>) -> Result<RunReport> {
    for _ in 0..PLAN_ATTEMPTS {
        let prepared = prepare(conn, git, req)?;
        if let Some(report) = finish(conn, &prepared, req)? {
            return Ok(report);
        }
    }
    Err(PlanMoved.into())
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
        Err(e) if transient(&e) => Err(e),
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
    if now != change.live_before {
        return Err(anyhow::Error::new(PlanMoved).context(format!(
            "{} changed after it was planned; plan again",
            change.key
        )));
    }
    Ok(())
}

fn apply(
    conn: &Connection,
    plan: &SourcePlan,
    local: &str,
    approver: Option<&Approver>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for change in plan.changes.iter().filter(|c| !is_fleet(&c.key)) {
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
        .filter(|c| c.action == ChangeAction::Delete && !is_fleet(&c.key))
    {
        db::config_store::delete_unannounced(&tx, local, row_key(&c.key), &updated_by)?;
    }
    let declared: BTreeSet<&ObjectKey> = plan.desired.iter().map(|o| &o.key).collect();
    for key in sources
        .keys()
        .filter(|k| k.host_owner == local && !declared.contains(k))
    {
        store::drop_object(&tx, key)?;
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

    #[test]
    fn a_locked_secrets_lookup_is_transient_not_a_missing_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        let reader = Connection::open(&path).unwrap();
        let writer = Connection::open(&path).unwrap();
        reader.busy_timeout(std::time::Duration::ZERO).unwrap();
        reader
            .execute_batch(
                "CREATE TABLE secrets (name TEXT PRIMARY KEY, backend TEXT, ref_path TEXT, description TEXT, created_at TEXT, updated_at TEXT)",
            )
            .unwrap();
        writer
            .execute_batch("BEGIN EXCLUSIVE; INSERT INTO secrets (name) VALUES ('other')")
            .unwrap();
        let schema = serde_json::json!({"type": "object"});
        let registry = NounRegistry {
            nouns: BTreeMap::from([(
                "service".to_owned(),
                NounRules {
                    validator: compiled(&schema),
                    schema,
                    authority: RequiredAuthority::Admin,
                    secret_fields: vec!["api_token".to_owned()],
                },
            )]),
            fingerprint: String::new(),
        };
        let read = FormatRead {
            objects: vec![DeclaredObject {
                key: key(),
                body: serde_json::json!({"name": "media-1", "api_token": "node-1.dns.token"}),
                path: "config/x/services.toml".to_owned(),
            }],
            problems: Vec::new(),
        };
        let err = validate(read, &registry, &|name| secret_exists(&reader, name)).unwrap_err();
        assert!(transient(&err), "{err:#}");
    }
}
