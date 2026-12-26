use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;
use schemars::{JsonSchema, Schema};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A unit's four-axis identity. `kind` is a free string — core never enumerates or branches on it; plugins do."
)]
pub struct UnitId {
    #[schemars(
        description = "Who exposes it (e.g. `proxmox@cluster-a`, `docker@host-b`, `local`)."
    )]
    pub manager: String,
    #[schemars(
        description = "`vm` / `lxc` / `container` / `service` / `tv_show` / … Free string."
    )]
    pub kind: String,
    #[schemars(description = "Manager-native identifier (vmid, slug, library id, …).")]
    pub id: String,
    #[schemars(description = "Human label.")]
    pub name: String,
}

impl UnitId {
    #[must_use]
    pub fn scoped_manager(base: &str, scope: &str) -> String {
        format!("{base}@{scope}")
    }

    #[must_use]
    pub fn manager_scope(&self) -> (&str, Option<&str>) {
        match self.manager.split_once('@') {
            Some((base, scope)) => (base, Some(scope)),
            None => (self.manager.as_str(), None),
        }
    }

    #[must_use]
    pub fn manager_base(&self) -> &str {
        self.manager_scope().0
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "The complete canonical verb vocabulary. Six verbs cover every domain:\n\n- [`List`]   — GET collection with query params (search, filter, log tail, …)\n- [`Detail`] — GET one item (unit state, metadata, logs with query params)\n- [`Create`] — POST something new; fails if it already exists (provision, add)\n- [`Update`] — PATCH existing state; fails if absent (start/stop/migrate/…)\n- [`Delete`] — DELETE (destroy, remove)\n- [`Upsert`] — PUT by key: create if absent, replace if present (idempotent\n  set-by-key, e.g. `config upsert`). Distinct from Create/Update precisely\n  because it does not care whether the item already exists.\n\nThe args carry all domain semantics; the verb is just the CRUD axis. No kind is owned by core — kind strings are plugin-declared."
)]
pub enum Verb {
    List,
    Detail,
    Create,
    Update,
    Delete,
    Upsert,
}

impl Verb {
    #[must_use]
    pub const fn of(args: &VerbArgs) -> Self {
        match args {
            VerbArgs::List(_) => Self::List,
            VerbArgs::Detail(_) => Self::Detail,
            VerbArgs::Create(_) => Self::Create,
            VerbArgs::Update(_) => Self::Update,
            VerbArgs::Delete(_) => Self::Delete,
            VerbArgs::Upsert(_) => Self::Upsert,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Query parameters for [`Verb::List`] and [`Verb::Detail`]. Common fields typed here; plugin-specific filters declared via [`VerbDecl::args_schema`] and validated at the boundary before the args string reaches the plugin."
)]
pub struct QueryArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Free-text search / filter (search media, grep logs, …).")]
    pub search: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Content-kind filter (`tv_show`, `movie`, `vm`, …). None = all kinds."
    )]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Max items / log lines to return. `None` = every item: a provider that pages anyway must report `total` so callers can follow `offset`."
    )]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Pagination offset.")]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Plugin-declared extra filter fields, schema-validated before passing. Carried as a JSON string so contract stays dep-free; validated by orca against the plugin's declared args_schema at the system boundary."
    )]
    pub extra: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Args for [`Verb::List`].")]
pub struct ListArgs {
    #[serde(default)]
    pub query: QueryArgs,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Args for [`Verb::Detail`] — identify the item + optional query (log tail, …)."
)]
pub struct DetailArgs {
    pub id: UnitId,
    #[serde(default)]
    pub query: QueryArgs,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Args for [`Verb::Create`] — what kind of thing to create + plugin-shaped payload. `action` names the create variant (`provision`, `backup`, `exec`, `add`, …); `payload` is schema-validated JSON for that action, declared by the plugin."
)]
pub struct CreateArgs {
    #[schemars(
        description = "Discriminates the create variant. Plugin declares supported actions via [`VerbDecl::actions`]."
    )]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Schema-validated payload for this action (typed by the plugin's declared schema). Carried as a JSON string across the FFI boundary; orca validates before forwarding. `None` = no payload (e.g. `backup` with defaults)."
    )]
    pub payload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    #[schemars(
        description = "The identity the surface verified for this request, so a provider can authorize the change itself. `None` when the request carried none; never the host operator's ambient identity."
    )]
    pub caller: Option<crate::CallerIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Args for [`Verb::Update`] — identify the target + what update to apply. `action` names the update variant (`start`, `stop`, `restart`, `migrate`, `restore`, `configure`, `bump`, …)."
)]
pub struct UpdateArgs {
    pub id: UnitId,
    #[schemars(description = "Discriminates the update variant.")]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Schema-validated payload (start has none; migrate carries a target UnitId; configure carries a config document; restore carries a BackupArtifact id)."
    )]
    pub payload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    #[schemars(
        description = "The identity the surface verified for this request, so a provider can authorize the change itself. `None` when the request carried none; never the host operator's ambient identity."
    )]
    pub caller: Option<crate::CallerIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Args for [`Verb::Delete`].")]
pub struct DeleteArgs {
    pub id: UnitId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    #[schemars(
        description = "The identity the surface verified for this request, so a provider can authorize the change itself. `None` when the request carried none; never the host operator's ambient identity."
    )]
    pub caller: Option<crate::CallerIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Args for [`Verb::Upsert`] — set an item by key, create-or-replace. `id` is the natural key of the item; `action` names the upsert variant when a kind supports more than one (`set`, …); `payload` is schema-validated JSON for the new/replacement state. Unlike [`Verb::Create`]/[`Verb::Update`], an upsert succeeds whether or not the item already exists."
)]
pub struct UpsertArgs {
    pub id: UnitId,
    #[serde(default = "default_upsert_action")]
    #[schemars(
        description = "Discriminates the upsert variant. Plugin declares supported actions via [`VerbDecl::actions`]; defaults to `set` for single-variant kinds."
    )]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Schema-validated JSON payload for the new/replacement state (typed by the plugin's declared schema). Carried as a JSON string across the FFI boundary."
    )]
    pub payload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    #[schemars(
        description = "The identity the surface verified for this request, so a provider can authorize the change itself. `None` when the request carried none; never the host operator's ambient identity."
    )]
    pub caller: Option<crate::CallerIdentity>,
}

fn default_upsert_action() -> String {
    "set".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "verb", content = "args")]
#[schemars(
    description = "Typed args for one canonical verb. The variant IS the verb ([`Verb::of`])."
)]
pub enum VerbArgs {
    List(ListArgs),
    Detail(DetailArgs),
    Create(CreateArgs),
    Update(UpdateArgs),
    Delete(DeleteArgs),
    Upsert(UpsertArgs),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[schemars(
    description = "One contributing source of a (possibly deduplicated) unit — the manager that reported it and the locality of the path it was reached over. A unit seen by several managers (e.g. every node of a PVE cluster, or both a container runtime and its orchestrator) collapses to one [`ItemOutcome`] carrying every source, so nothing is lost and the router can later pick the cheapest path."
)]
pub struct UnitSource {
    #[schemars(description = "The reporting manager (e.g. `proxmox@host-d`, `docker@host-b`).")]
    pub manager: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Locality class of the path this source was reached over (`fqdn` / `lan` / `tailscale`, provider-defined). `None` when the provider doesn't tag it. Consumed by the fewest-hop mutation router."
    )]
    pub locality: Option<String>,
}

#[must_use]
pub fn locality_tier(locality: Option<&str>) -> u8 {
    match locality {
        Some("local") => 0,
        Some("lan") => 1,
        Some("fqdn" | "dns" | "tailscale" | "remote") => 2,
        _ => 3,
    }
}

#[must_use]
pub fn source_cost(src: &UnitSource, peer_hops: u8) -> u32 {
    u32::from(locality_tier(src.locality.as_deref())) + u32::from(peer_hops)
}

pub fn cheapest_source(
    sources: &[UnitSource],
    is_local: impl Fn(&str) -> bool,
    latency_ms: impl Fn(&str) -> Option<u64>,
) -> Option<&UnitSource> {
    sources.iter().min_by(|a, b| {
        let ca = source_cost(a, u8::from(!is_local(&a.manager)));
        let cb = source_cost(b, u8::from(!is_local(&b.manager)));
        ca.cmp(&cb).then_with(|| {
            let la = latency_ms(&a.manager).unwrap_or(u64::MAX);
            let lb = latency_ms(&b.manager).unwrap_or(u64::MAX);
            la.cmp(&lb)
        })
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A single item returned by [`Verb::Detail`] or a [`Verb::Create`]/[`Verb::Update`] that produces one resource. `payload` is schema-validated JSON from the plugin."
)]
pub struct ItemOutcome {
    pub id: UnitId,
    #[schemars(
        description = "Schema-validated JSON payload; shape declared by the plugin's response schema."
    )]
    pub payload: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Provider-supplied stable identity used to deduplicate the same real thing reported by multiple managers. `None` falls back to `manager/kind/id`, which never collides across managers — so untouched providers are unaffected. Proxmox sets `cluster:<name>/<kind>/<vmid>` to collapse a cluster's guests (seen once per member node) into one item."
    )]
    pub canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The resolved canonical identity — a uuidv7 (hyphenated string), filled in by core during the List merge from [`Self::canonical_key`] via the registered resolver ([`set_canonical_resolver`]). This is the pure, opaque identity references point at (dependents, delegated repairs); the descriptive `id` / `sources` are the routing axis and never *are* the identity. `None` when no resolver is installed (thin builds / unit tests), and for up to a minute after core first sees a unit: the read path never mints, so an unseen key is queued and minted by a background task, and carries its id on the next List."
    )]
    pub canonical_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Every manager that contributed this unit, accumulated during the List merge. Empty on a raw provider item; populated (≥1) after dedup."
    )]
    pub sources: Vec<UnitSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Datacenter / cluster this unit belongs to — the discovered cluster name, not hand config (proxmox: the PVE cluster name). Lets a consumer group units by datacenter even when orca doesn't run on the cluster's nodes. `None` for standalone/ungrouped units."
    )]
    pub datacenter: Option<String>,
}

impl ItemOutcome {
    #[must_use]
    pub const fn new(id: UnitId, payload: String) -> Self {
        Self {
            id,
            payload,
            canonical: None,
            canonical_id: None,
            sources: Vec::new(),
            datacenter: None,
        }
    }

    #[must_use]
    pub fn with_canonical(mut self, canonical: impl Into<String>) -> Self {
        self.canonical = Some(canonical.into());
        self
    }

    #[must_use]
    pub fn with_datacenter(mut self, datacenter: impl Into<String>) -> Self {
        self.datacenter = Some(datacenter.into());
        self
    }

    #[must_use]
    pub fn canonical_key(&self) -> String {
        self.canonical
            .clone()
            .unwrap_or_else(|| format!("{}/{}/{}", self.id.manager, self.id.kind, self.id.id))
    }
}

#[must_use]
pub fn merge_by_canonical(items: Vec<ItemOutcome>) -> Vec<ItemOutcome> {
    use std::collections::HashMap;
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, ItemOutcome> = HashMap::new();
    for mut item in items {
        let key = item.canonical_key();
        if item.sources.is_empty() {
            item.sources.push(UnitSource {
                manager: item.id.manager.clone(),
                locality: None,
            });
        }
        match by_key.get_mut(&key) {
            None => {
                order.push(key.clone());
                by_key.insert(key, item);
            }
            Some(existing) => {
                for s in item.sources {
                    if !existing.sources.iter().any(|e| e.manager == s.manager) {
                        existing.sources.push(s);
                    }
                }
                if existing.datacenter.is_none() {
                    existing.datacenter = item.datacenter;
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|k| by_key.remove(&k).map(|item| (k, item)))
        .map(|(key, mut item)| {
            item.sources
                .sort_by_key(|s| locality_tier(s.locality.as_deref()));
            if let Some(best) = item.sources.first() {
                item.id.manager = best.manager.clone();
            }
            item.canonical_id = resolve_canonical(&key);
            item
        })
        .collect()
}

type CanonicalResolver = dyn Fn(&str) -> Option<String> + Send + Sync;
static CANONICAL_RESOLVER: RwLock<Option<Arc<CanonicalResolver>>> = RwLock::new(None);

pub fn set_canonical_resolver(resolver: Arc<CanonicalResolver>) {
    *CANONICAL_RESOLVER
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(resolver);
}

pub fn resolve_canonical(key: &str) -> Option<String> {
    CANONICAL_RESOLVER
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|f| f(key))
}

#[must_use]
pub fn group_by_datacenter(items: Vec<ItemOutcome>) -> Vec<(Option<String>, Vec<ItemOutcome>)> {
    let mut order: Vec<Option<String>> = Vec::new();
    let mut buckets: std::collections::HashMap<Option<String>, Vec<ItemOutcome>> =
        std::collections::HashMap::new();
    for item in items {
        let dc = item.datacenter.clone();
        if !buckets.contains_key(&dc) {
            order.push(dc.clone());
        }
        buckets.entry(dc).or_default().push(item);
    }
    order
        .into_iter()
        .map(|dc| {
            let units = buckets.remove(&dc).unwrap_or_default();
            (dc, units)
        })
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "A collection returned by [`Verb::List`].")]
pub struct ItemsOutcome {
    pub items: Vec<ItemOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total count before limit/offset (for pagination).")]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Result of a mutating verb that doesn't return a resource ([`Verb::Update`] start/stop/restart/…, [`Verb::Delete`])."
)]
pub struct ActionOutcome {
    pub changed: bool,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "outcome", content = "value")]
#[schemars(
    description = "Typed outcome of a verb. Callers match the variant for the verb they issued."
)]
pub enum VerbOutcome {
    #[schemars(description = "[`Verb::List`] result.")]
    Items(ItemsOutcome),
    #[schemars(
        description = "[`Verb::Detail`] result, or a Create/Update that returns the resource."
    )]
    Item(ItemOutcome),
    #[schemars(
        description = "[`Verb::Update`] / [`Verb::Delete`] / [`Verb::Create`] with no returned resource."
    )]
    Action(ActionOutcome),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionDecl {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_schema: Option<Schema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<Schema>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerbDecl {
    pub verb: Verb,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_schema: Option<Schema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionDecl>,
}

pub const ACTION_SET_RESOURCES: &str = "set_resources";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Copy)]
#[schemars(
    description = "Typed payload for [`ACTION_SET_RESOURCES`] — grow or adjust a managed unit's compute resources. Every field is optional; only the present ones are applied. The runtime provider validates each against host capacity before applying and may clamp rather than fail (see [`SetResourcesResult::clamped`])."
)]
pub struct SetResourcesPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "New memory ceiling in MiB. `None` = leave unchanged. Note a RAM-backed scratch mount (tmpfs) counts against this ceiling, so a provider growing memory to back a larger tmpfs must keep the mount cap below the ceiling."
    )]
    pub memory_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "New CPU core / vcpu count. `None` = leave unchanged. Providers must respect platform constraints (e.g. a hypervisor's `vcpus ≤ sockets × cores`)."
    )]
    pub cores: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Grow the unit's primary disk to this size in GiB. Grow-only — providers reject a shrink. `None` = leave unchanged."
    )]
    pub disk_gib: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Copy)]
#[schemars(
    description = "Typed response for [`ACTION_SET_RESOURCES`]: the values in effect after applying, so a caller can confirm what actually changed — a provider may clamp a request down to host limits rather than fail it."
)]
pub struct SetResourcesResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Memory ceiling in MiB now in effect.")]
    pub memory_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "CPU core / vcpu count now in effect.")]
    pub cores: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Primary disk size in GiB now in effect.")]
    pub disk_gib: Option<u64>,
    #[serde(default)]
    #[schemars(
        description = "True if any requested value was clamped/adjusted to fit host limits."
    )]
    pub clamped: bool,
}

impl ActionDecl {
    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            payload_schema: None,
            response_schema: None,
        }
    }

    #[must_use]
    pub fn set_resources() -> Self {
        Self::with_schemas(
            ACTION_SET_RESOURCES,
            Some(schemars::schema_for!(SetResourcesPayload)),
            Some(schemars::schema_for!(SetResourcesResult)),
        )
    }

    pub fn with_schemas(
        action: impl Into<String>,
        payload_schema: Option<Schema>,
        response_schema: Option<Schema>,
    ) -> Self {
        Self {
            action: action.into(),
            payload_schema,
            response_schema,
        }
    }
}

impl VerbDecl {
    #[must_use]
    pub const fn list() -> Self {
        Self {
            verb: Verb::List,
            query_schema: None,
            actions: vec![],
        }
    }
    #[must_use]
    pub const fn detail() -> Self {
        Self {
            verb: Verb::Detail,
            query_schema: None,
            actions: vec![],
        }
    }
    #[must_use]
    pub const fn delete() -> Self {
        Self {
            verb: Verb::Delete,
            query_schema: None,
            actions: vec![],
        }
    }
    #[must_use]
    pub const fn update(actions: Vec<ActionDecl>) -> Self {
        Self {
            verb: Verb::Update,
            query_schema: None,
            actions,
        }
    }
    #[must_use]
    pub const fn create(actions: Vec<ActionDecl>) -> Self {
        Self {
            verb: Verb::Create,
            query_schema: None,
            actions,
        }
    }
    #[must_use]
    pub const fn upsert(actions: Vec<ActionDecl>) -> Self {
        Self {
            verb: Verb::Upsert,
            query_schema: None,
            actions,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KindDeclaration {
    pub kind: String,
    pub verbs: Vec<VerbDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_spec: Option<crate::backup::BackupSpec>,
}

impl KindDeclaration {
    pub fn new(kind: impl Into<String>, verbs: Vec<VerbDecl>) -> Self {
        Self {
            kind: kind.into(),
            verbs,
            backup_spec: None,
        }
    }

    #[must_use]
    pub fn with_backup_spec(mut self, spec: crate::backup::BackupSpec) -> Self {
        self.backup_spec = Some(spec);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One unit/resource currently exposed by a provider (for enumerable things). Non-enumerable surfaces (pure query-based) return no descriptors and are reached only via [`Verb::List`] / [`Verb::Create`]."
)]
pub struct UnitDescriptor {
    pub id: UnitId,
    #[schemars(description = "Capability gate: exactly the verbs this unit supports.")]
    pub verbs: Vec<Verb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Nesting: a container's parent is its host; a VM's parent is its proxmox node."
    )]
    pub parent: Option<UnitId>,
}

pub trait UnitProvider: Send + Sync {
    fn name(&self) -> &str;

    fn declarations(&self) -> Vec<KindDeclaration>;

    fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>>;

    fn invoke(&self, args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn UnitProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn UnitProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn UnitProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn all_units() -> Vec<UnitDescriptor> {
    let mut out = Vec::new();
    for p in providers() {
        if let Ok(units) = p.units().await {
            out.extend(units);
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub provider: String,
    pub kind: String,
    pub verbs: Vec<VerbDecl>,
}

#[must_use]
pub fn catalog() -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    for p in providers() {
        let provider = p.name().to_owned();
        for decl in p.declarations() {
            out.push(CatalogEntry {
                provider: provider.clone(),
                kind: decl.kind,
                verbs: decl.verbs,
            });
        }
    }
    out
}

#[must_use]
pub fn providers_for_kind(kind: &str) -> Vec<Arc<dyn UnitProvider>> {
    providers()
        .into_iter()
        .filter(|p| p.declarations().iter().any(|d| d.kind == kind))
        .collect()
}

#[must_use]
pub fn owner_of(id: &UnitId) -> Option<Arc<dyn UnitProvider>> {
    let base = id.manager_base();
    providers().into_iter().find(|p| p.name() == base)
}

pub async fn dispatch(args: VerbArgs) -> Result<VerbOutcome> {
    match args {
        VerbArgs::List(l) => {
            let targets = l
                .query
                .kind
                .as_deref()
                .map_or_else(providers, |kind| providers_for_kind(kind));
            let mut merged = ItemsOutcome::default();
            for p in targets {
                match p.invoke(VerbArgs::List(l.clone())).await {
                    Ok(VerbOutcome::Items(items)) => {
                        merged.items.extend(items.items);
                    }
                    Ok(other) => {
                        tracing::warn!(
                            provider = %p.name(),
                            "unit List fan-out: provider returned non-list outcome {other:?}; skipping"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            provider = %p.name(),
                            error = %format!("{e:#}"),
                            "unit List fan-out: provider errored; skipping"
                        );
                    }
                }
            }
            merged.items = merge_by_canonical(merged.items);
            merged.total = u64::try_from(merged.items.len()).ok();
            Ok(VerbOutcome::Items(merged))
        }
        VerbArgs::Detail(d) => route_targeted(&d.id.clone(), VerbArgs::Detail(d)).await,
        VerbArgs::Update(u) => route_targeted(&u.id.clone(), VerbArgs::Update(u)).await,
        VerbArgs::Delete(d) => route_targeted(&d.id.clone(), VerbArgs::Delete(d)).await,
        VerbArgs::Upsert(u) => route_targeted(&u.id.clone(), VerbArgs::Upsert(u)).await,
        VerbArgs::Create(_) => Err(anyhow::anyhow!(
            "Create has no target to route from; call dispatch_to(provider, args)"
        )),
    }
}

async fn route_targeted(id: &UnitId, args: VerbArgs) -> Result<VerbOutcome> {
    let provider = owner_of(id).ok_or_else(|| {
        anyhow::anyhow!(
            "no provider owns unit '{}' (manager '{}')",
            id.id,
            id.manager
        )
    })?;
    invoke_targeted(&*provider, args).await
}

#[cfg(feature = "in-process")]
async fn invoke_targeted(provider: &dyn UnitProvider, args: VerbArgs) -> Result<VerbOutcome> {
    crate::invocation_scope::targeting("unit", provider.name(), provider.invoke(args)).await
}

#[cfg(not(feature = "in-process"))]
async fn invoke_targeted(provider: &dyn UnitProvider, args: VerbArgs) -> Result<VerbOutcome> {
    provider.invoke(args).await
}

pub async fn dispatch_to(provider: &str, args: VerbArgs) -> Result<VerbOutcome> {
    let p = providers()
        .into_iter()
        .find(|p| p.name() == provider)
        .ok_or_else(|| anyhow::anyhow!("no unit provider named '{provider}'"))?;
    invoke_targeted(&*p, args).await
}

pub const ACTION_BACKUP: &str = "backup";
pub const ACTION_RESTORE: &str = "restore";

const UNGUARDED_ACTIONS: &[&str] = &[
    "start",
    "stop",
    "restart",
    "shutdown",
    "reboot",
    "status",
    ACTION_BACKUP,
    ACTION_RESTORE,
];

#[must_use]
pub fn action_is_guarded(args: &VerbArgs) -> bool {
    match args {
        VerbArgs::Update(u) => !UNGUARDED_ACTIONS.contains(&u.action.as_str()),
        VerbArgs::Upsert(u) => !UNGUARDED_ACTIONS.contains(&u.action.as_str()),
        VerbArgs::Delete(_) => true,
        VerbArgs::List(_) | VerbArgs::Detail(_) | VerbArgs::Create(_) => false,
    }
}

const fn guarded_target(args: &VerbArgs) -> Option<&UnitId> {
    match args {
        VerbArgs::Update(u) => Some(&u.id),
        VerbArgs::Upsert(u) => Some(&u.id),
        VerbArgs::Delete(d) => Some(&d.id),
        VerbArgs::List(_) | VerbArgs::Detail(_) | VerbArgs::Create(_) => None,
    }
}

pub async fn dispatch_guarded(args: VerbArgs, back_up: bool) -> Result<VerbOutcome> {
    if back_up
        && action_is_guarded(&args)
        && let Some(id) = guarded_target(&args)
    {
        let target = id.clone();
        let backup_first = VerbArgs::Update(UpdateArgs {
            caller: None,
            id: target.clone(),
            action: ACTION_BACKUP.to_owned(),
            payload: None,
        });
        dispatch(backup_first).await.map_err(|e| {
            anyhow::anyhow!(
                "pre-mutation backup of unit '{}' failed; aborting {:?} — {e:#}",
                target.id,
                Verb::of(&args),
            )
        })?;
    }
    dispatch(args).await
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub const UNITS_OP: &str = "units";
pub const DECLARATIONS_OP: &str = "declarations";
pub const INVOKE_OP: &str = "invoke";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvokeCall {
    pub args: VerbArgs,
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    let declarations = invoke(DECLARATIONS_OP, serde_json::json!({}), None).map_or_else(
        |_| Vec::new(),
        |value| serde_json::from_value(value).unwrap_or_default(),
    );
    register_provider(Arc::new(FfiUnitProvider {
        name,
        invoke,
        declarations,
    }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct FfiUnitProvider {
    name: String,
    invoke: InvokeThunk,
    declarations: Vec<KindDeclaration>,
}

#[cfg(feature = "in-process")]
impl UnitProvider for FfiUnitProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn declarations(&self) -> Vec<KindDeclaration> {
        self.declarations.clone()
    }

    fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("unit", &name);
            let out =
                tokio::task::spawn_blocking(move || invoke(UNITS_OP, serde_json::json!({}), call))
                    .await
                    .map_err(|e| anyhow::anyhow!("unit '{name}' units task panicked: {e}"))?
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "unit '{name}' units failed: {}",
                            crate::render_invoke_error(&e)
                        )
                    })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("unit '{name}' returned invalid units JSON: {e}"))
        })
    }

    fn invoke(&self, args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let mutates = changes_units(&args);
        let call = InvokeCall { args };
        Box::pin(async move {
            let args = serde_json::to_value(&call)
                .map_err(|e| anyhow::anyhow!("unit '{name}' encode invoke args: {e}"))?;
            let call = crate::invocation_scope::capture("unit", &name);
            let out = tokio::task::spawn_blocking(move || {
                let out = invoke(INVOKE_OP, args, call);
                if mutates {
                    crate::swr::forget_container_listings();
                }
                out
            })
            .await
            .map_err(|e| anyhow::anyhow!("unit '{name}' invoke task panicked: {e}"))?
            .map_err(|e| {
                crate::invoke_error_kind(&e).map_or_else(
                    || {
                        anyhow::anyhow!(
                            "unit '{name}' invoke failed: {}",
                            crate::render_invoke_error(&e)
                        )
                    },
                    anyhow::Error::from,
                )
            })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("unit '{name}' returned invalid outcome JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
const fn changes_units(args: &VerbArgs) -> bool {
    !matches!(Verb::of(args), Verb::List | Verb::Detail)
}

pub async fn dispatch_op(
    provider: &dyn UnitProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    fn enc<T: Serialize>(v: &T) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
        encode_reply(&v)
    }
    match op {
        DECLARATIONS_OP => enc(&provider.declarations()),
        UNITS_OP => {
            let units = provider.units().await.map_err(op_failed)?;
            enc(&units)
        }
        INVOKE_OP => {
            let call: InvokeCall = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode invoke args: {e}")))?;
            let outcome = provider
                .invoke(call.args)
                .await
                .map_err(|e| crate::invoke_error_value(&e))?;
            enc(&outcome)
        }
        other => Err(op_error(format!("unknown unit op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_unit_mutation_expires_container_listings() {
        use crate::swr::Swr;
        use std::sync::LazyLock;
        use std::time::Duration;
        static LISTING: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::new(Duration::from_mins(1)).listing_containers());
        let provider = FfiUnitProvider {
            name: "swr-unit".to_owned(),
            invoke: Arc::new(|_, _, _| Err(JsonRpcValue::Null)),
            declarations: Vec::new(),
        };
        LISTING.refresh("unit-delete", || async { Ok(1) }).await;
        provider
            .invoke(VerbArgs::Delete(DeleteArgs {
                id: unit_id(),
                caller: None,
            }))
            .await
            .ok();
        assert!(LISTING.peek("unit-delete").is_some_and(|c| c.stale));
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn only_unit_writes_change_containers() {
        let detail = VerbArgs::Detail(DetailArgs {
            id: unit_id(),
            query: QueryArgs::default(),
        });
        let delete = VerbArgs::Delete(DeleteArgs {
            id: unit_id(),
            caller: None,
        });
        assert!(!changes_units(&VerbArgs::List(ListArgs::default())));
        assert!(!changes_units(&detail));
        assert!(changes_units(&delete));
    }

    #[cfg(feature = "in-process")]
    fn unit_id() -> UnitId {
        UnitId {
            manager: "local".to_owned(),
            kind: "container".to_owned(),
            id: "c1".to_owned(),
            name: "c1".to_owned(),
        }
    }

    #[test]
    fn kind_declaration_builder_and_backup_spec_serde() {
        use crate::backup::{BackupSpec, BackupStrategy};
        let bare = KindDeclaration::new("container", vec![VerbDecl::list()]);
        assert!(bare.backup_spec.is_none());
        let json = serde_json::to_string(&bare).unwrap();
        assert!(
            !json.contains("backup_spec"),
            "absent spec must not serialize"
        );

        let spec = BackupSpec::paths(["/opt/stacks/app".to_owned()]);
        let decl =
            KindDeclaration::new("stack", vec![VerbDecl::list()]).with_backup_spec(spec.clone());
        let round: KindDeclaration =
            serde_json::from_str(&serde_json::to_string(&decl).unwrap()).unwrap();
        assert_eq!(round.backup_spec.as_ref().unwrap().include, spec.include);
        assert_eq!(
            round.backup_spec.unwrap().strategies,
            vec![BackupStrategy::Paths]
        );
    }

    #[test]
    fn set_resources_action_decl_wires_typed_schemas() {
        let decl = ActionDecl::set_resources();
        assert_eq!(decl.action, ACTION_SET_RESOURCES);
        assert!(
            decl.payload_schema.is_some(),
            "set_resources must declare a payload schema"
        );
        assert!(
            decl.response_schema.is_some(),
            "set_resources must declare a response schema"
        );

        let payload = SetResourcesPayload {
            memory_mib: Some(8192),
            ..Default::default()
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("memory_mib"));
        assert!(!json.contains("cores"), "absent fields must be skipped");
        let round: SetResourcesPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(round, payload);

        let args = VerbArgs::Update(UpdateArgs {
            caller: None,
            id: UnitId {
                manager: "proxmox@cluster-a".into(),
                kind: "lxc".into(),
                id: "110".into(),
                name: "mediabox".into(),
            },
            action: ACTION_SET_RESOURCES.into(),
            payload: Some(json),
        });
        assert_eq!(Verb::of(&args), Verb::Update);
        assert!(action_is_guarded(&args));
    }

    #[test]
    fn verb_of_maps_every_variant() {
        assert_eq!(Verb::of(&VerbArgs::List(ListArgs::default())), Verb::List);
        assert_eq!(
            Verb::of(&VerbArgs::Create(CreateArgs {
                action: "provision".into(),
                payload: None,
                caller: None,
            })),
            Verb::Create
        );
        assert_eq!(
            Verb::of(&VerbArgs::Update(UpdateArgs {
                caller: None,
                id: UnitId {
                    manager: "test".into(),
                    kind: "vm".into(),
                    id: "1".into(),
                    name: "x".into(),
                },
                action: "start".into(),
                payload: None,
            })),
            Verb::Update
        );
    }

    #[cfg(feature = "in-process")]
    fn fake_thunk() -> InvokeThunk {
        Arc::new(|op: &str, args: JsonRpcValue, _call| match op {
            DECLARATIONS_OP => Ok(serde_json::to_value(vec![KindDeclaration {
                kind: "vm".into(),
                backup_spec: None,
                verbs: vec![
                    VerbDecl::list(),
                    VerbDecl::detail(),
                    VerbDecl {
                        verb: Verb::Update,
                        query_schema: None,
                        actions: vec![
                            ActionDecl {
                                action: "start".into(),
                                payload_schema: None,
                                response_schema: None,
                            },
                            ActionDecl {
                                action: "stop".into(),
                                payload_schema: None,
                                response_schema: None,
                            },
                        ],
                    },
                    VerbDecl {
                        verb: Verb::Create,
                        query_schema: None,
                        actions: vec![ActionDecl {
                            action: "provision".into(),
                            payload_schema: None,
                            response_schema: None,
                        }],
                    },
                    VerbDecl::delete(),
                ],
            }])
            .unwrap()),
            UNITS_OP => Ok(serde_json::to_value(vec![UnitDescriptor {
                id: UnitId {
                    manager: "fake@x".into(),
                    kind: "vm".into(),
                    id: "100".into(),
                    name: "web".into(),
                },
                verbs: vec![Verb::Detail, Verb::Update, Verb::Delete],
                parent: None,
            }])
            .unwrap()),
            INVOKE_OP => {
                let call: InvokeCall = serde_json::from_value(args).unwrap();
                let out = match call.args {
                    VerbArgs::Update(u) => VerbOutcome::Action(ActionOutcome {
                        changed: true,
                        message: u.action,
                    }),
                    VerbArgs::List(_)
                    | VerbArgs::Detail(_)
                    | VerbArgs::Create(_)
                    | VerbArgs::Delete(_)
                    | VerbArgs::Upsert(_) => VerbOutcome::Action(ActionOutcome::default()),
                };
                Ok(serde_json::to_value(out).unwrap())
            }
            other => Err(JsonRpcValue::String(format!("unexpected op {other}"))),
        })
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn ffi_provider_round_trips_units_and_invoke() {
        register_from_def("prov-unit-test-v2".into(), fake_thunk()).unwrap();

        let prov = providers()
            .into_iter()
            .find(|p| p.name() == "prov-unit-test-v2")
            .unwrap();
        assert_eq!(prov.declarations()[0].kind, "vm");

        let units = all_units().await;
        let u = units.iter().find(|u| u.id.id == "100").unwrap();
        assert!(u.verbs.contains(&Verb::Update));

        let outcome = prov
            .invoke(VerbArgs::Update(UpdateArgs {
                caller: None,
                id: u.id.clone(),
                action: "start".into(),
                payload: None,
            }))
            .await
            .unwrap();
        match outcome {
            VerbOutcome::Action(a) => {
                assert!(a.changed);
                assert_eq!(a.message, "start");
            }
            other @ (VerbOutcome::Items(_) | VerbOutcome::Item(_)) => {
                panic!("expected action, got {other:?}")
            }
        }

        assert!(deregister_provider("prov-unit-test-v2"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn routed_verbs_target_only_their_provider() {
        use crate::invocation_scope::VerbCaller;
        use crate::invocation_scope::testing::{core_verb, verb as core_verb_of};
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let thunk: InvokeThunk = Arc::new(move |op: &str, _args, call| {
            if op == INVOKE_OP {
                record.lock().unwrap().push(call.map(|c| c.targeted()));
            }
            Err(serde_json::json!("refused"))
        });
        register_from_def("prov-unit-target".into(), thunk).unwrap();
        let verb = core_verb_of(
            VerbCaller {
                user_id: "u".into(),
                username: "u".into(),
                role: "admin".into(),
                can_mutate: true,
            },
            "admin",
            crate::invocation_scope::VerbGates::NONE.execute_gated(true),
        );
        let create = || VerbArgs::List(ListArgs::default());
        core_verb(verb, async {
            assert!(dispatch_to("prov-unit-target", create()).await.is_err());
            let prov = providers()
                .into_iter()
                .find(|p| p.name() == "prov-unit-target")
                .unwrap();
            assert!(prov.invoke(create()).await.is_err());
        })
        .await;
        assert!(dispatch_to("prov-unit-target", create()).await.is_err());
        assert_eq!(*seen.lock().unwrap(), vec![Some(true), Some(false), None]);
        assert!(deregister_provider("prov-unit-target"));
    }

    struct MockProvider {
        name: String,
        kinds: Vec<String>,
        unit_ids: Vec<UnitId>,
    }

    impl UnitProvider for MockProvider {
        fn name(&self) -> &str {
            &self.name
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            self.kinds
                .iter()
                .map(|k| KindDeclaration {
                    kind: k.clone(),
                    backup_spec: None,
                    verbs: vec![
                        VerbDecl::list(),
                        VerbDecl::detail(),
                        VerbDecl {
                            verb: Verb::Update,
                            query_schema: None,
                            actions: vec![ActionDecl {
                                action: "start".into(),
                                payload_schema: None,
                                response_schema: None,
                            }],
                        },
                    ],
                })
                .collect()
        }
        fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
            Box::pin(async move {
                Ok(self
                    .unit_ids
                    .iter()
                    .map(|id| UnitDescriptor {
                        id: id.clone(),
                        verbs: vec![Verb::Detail, Verb::Update],
                        parent: None,
                    })
                    .collect())
            })
        }
        fn invoke(&self, args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
            let name = self.name.clone();
            let ids = self.unit_ids.clone();
            Box::pin(async move {
                match args {
                    VerbArgs::List(_) => Ok(VerbOutcome::Items(ItemsOutcome {
                        items: ids
                            .iter()
                            .map(|id| ItemOutcome::new(id.clone(), "{}".into()))
                            .collect(),
                        total: u64::try_from(ids.len()).ok(),
                    })),
                    VerbArgs::Update(u) => Ok(VerbOutcome::Action(ActionOutcome {
                        changed: true,
                        message: format!("{name}:{}", u.action),
                    })),
                    VerbArgs::Detail(_)
                    | VerbArgs::Create(_)
                    | VerbArgs::Delete(_)
                    | VerbArgs::Upsert(_) => Ok(VerbOutcome::Action(ActionOutcome::default())),
                }
            })
        }
    }

    fn mock(name: &str, kinds: &[&str], ids: Vec<UnitId>) -> Arc<dyn UnitProvider> {
        Arc::new(MockProvider {
            name: name.into(),
            kinds: kinds.iter().map(ToString::to_string).collect(),
            unit_ids: ids,
        })
    }

    fn uid(manager: &str, kind: &str, id: &str) -> UnitId {
        UnitId {
            manager: manager.into(),
            kind: kind.into(),
            id: id.into(),
            name: id.into(),
        }
    }

    #[test]
    fn verbdecl_constructors_set_verb_and_actions() {
        let a = ActionDecl::new("start");
        assert_eq!(a.action, "start");
        assert!(a.payload_schema.is_none() && a.response_schema.is_none());

        let u = VerbDecl::update(vec![ActionDecl::new("start"), ActionDecl::new("stop")]);
        assert_eq!(u.verb, Verb::Update);
        assert_eq!(u.actions.len(), 2);
        assert!(u.query_schema.is_none());

        let c = VerbDecl::create(vec![ActionDecl::with_schemas("provision", None, None)]);
        assert_eq!(c.verb, Verb::Create);
        assert_eq!(c.actions[0].action, "provision");
    }

    #[test]
    fn manager_scope_round_trips_and_splits() {
        let m = UnitId::scoped_manager("proxmox", "cluster-a");
        assert_eq!(m, "proxmox@cluster-a");
        let scoped = uid(&m, "vm", "100");
        assert_eq!(scoped.manager_scope(), ("proxmox", Some("cluster-a")));
        assert_eq!(scoped.manager_base(), "proxmox");

        let bare = uid("local", "service", "sshd");
        assert_eq!(bare.manager_scope(), ("local", None));
        assert_eq!(bare.manager_base(), "local");

        let odd = uid("docker@host@weird", "container", "x");
        assert_eq!(odd.manager_scope(), ("docker", Some("host@weird")));
        assert_eq!(odd.manager_base(), "docker");
    }

    #[test]
    fn merge_collapses_same_canonical_across_managers() {
        let items: Vec<ItemOutcome> = ["proxmox@host-d", "proxmox@host-b", "proxmox@host-c"]
            .iter()
            .map(|m| {
                ItemOutcome::new(uid(m, "lxc", "100"), "{}".into())
                    .with_canonical("cluster:cluster-a/lxc/100")
            })
            .collect();
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 1, "three sightings collapse to one unit");
        let managers: Vec<_> = merged[0]
            .sources
            .iter()
            .map(|s| s.manager.as_str())
            .collect();
        assert_eq!(
            managers,
            ["proxmox@host-d", "proxmox@host-b", "proxmox@host-c"]
        );
    }

    #[test]
    fn merge_resolves_canonical_id_from_dedup_key() {
        set_canonical_resolver(Arc::new(|k: &str| Some(format!("id-for-{k}"))));
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-a", "lxc", "100"), "{}".into())
                .with_canonical("cluster:cluster-a/lxc/100"),
            ItemOutcome::new(uid("proxmox@host-a", "vm", "200"), "{}".into())
                .with_canonical("cluster:cluster-a/vm/200"),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 2, "distinct units are not collapsed");
        assert_eq!(
            merged[0].canonical_id.as_deref(),
            Some("id-for-cluster:cluster-a/lxc/100"),
            "merged item carries the identity resolved from its dedup key"
        );
        let ids: Vec<_> = merged
            .iter()
            .filter_map(|i| i.canonical_id.clone())
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(
            ids[0], ids[1],
            "distinct dedup keys resolve to distinct ids"
        );
    }

    #[test]
    fn merge_keeps_distinct_canonicals_and_is_order_preserving() {
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_canonical("cluster:cluster-a/lxc/100"),
            ItemOutcome::new(uid("proxmox@host-d", "vm", "200"), "{}".into())
                .with_canonical("cluster:cluster-a/vm/200"),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id.id, "100");
        assert_eq!(merged[1].id.id, "200");
    }

    #[test]
    fn merge_without_canonical_falls_back_to_manager_kind_id_no_collision() {
        let items = vec![
            ItemOutcome::new(uid("docker@a", "container", "web"), "{}".into()),
            ItemOutcome::new(uid("docker@b", "container", "web"), "{}".into()),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(
            merged.len(),
            2,
            "distinct managers never collide on fallback key"
        );
        assert_eq!(merged[0].sources.len(), 1);
        assert_eq!(merged[0].sources[0].manager, "docker@a");
    }

    fn src(manager: &str, locality: Option<&str>) -> UnitSource {
        UnitSource {
            manager: manager.into(),
            locality: locality.map(Into::into),
        }
    }

    #[test]
    fn locality_tier_orders_local_lan_remote_unknown() {
        assert!(locality_tier(Some("local")) < locality_tier(Some("lan")));
        assert!(locality_tier(Some("lan")) < locality_tier(Some("tailscale")));
        assert!(locality_tier(Some("fqdn")) < locality_tier(None));
        assert_eq!(
            locality_tier(Some("fqdn")),
            locality_tier(Some("tailscale"))
        );
    }

    #[test]
    fn cheapest_prefers_local_manager_over_lower_locality_peer() {
        let sources = vec![
            src("proxmox@peer", Some("lan")),
            src("proxmox@local", Some("fqdn")),
        ];
        let pick = cheapest_source(
            &sources,
            |m| m == "proxmox@local",
            |m| {
                if m == "proxmox@local" {
                    Some(5)
                } else {
                    Some(50)
                }
            },
        );
        assert_eq!(pick.unwrap().manager, "proxmox@local");
    }

    #[test]
    fn cheapest_all_local_picks_best_locality_then_latency() {
        let sources = vec![
            src("proxmox@host-d", Some("tailscale")),
            src("proxmox@host-b", Some("lan")),
            src("proxmox@host-c", Some("lan")),
        ];
        let pick = cheapest_source(
            &sources,
            |_| true,
            |m| Some(if m == "proxmox@host-c" { 2 } else { 9 }),
        );
        assert_eq!(pick.unwrap().manager, "proxmox@host-c");
    }

    #[test]
    fn cheapest_empty_is_none() {
        assert!(cheapest_source(&[], |_| true, |_| None).is_none());
    }

    fn merge_tailscale_then_lan() -> Vec<ItemOutcome> {
        let mut a = ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
            .with_canonical("c/lxc/100");
        a.sources = vec![src("proxmox@host-d", Some("tailscale"))];
        let mut b = ItemOutcome::new(uid("proxmox@host-b", "lxc", "100"), "{}".into())
            .with_canonical("c/lxc/100");
        b.sources = vec![src("proxmox@host-b", Some("lan"))];
        merge_by_canonical(vec![a, b])
    }

    #[test]
    fn merge_emits_sources_cheapest_first() {
        let merged = merge_tailscale_then_lan();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources[0].locality.as_deref(), Some("lan"));
    }

    #[test]
    fn merge_repoints_id_manager_to_cheapest_source() {
        let merged = merge_tailscale_then_lan();
        assert_eq!(merged[0].id.manager, "proxmox@host-b");
    }

    #[test]
    fn merge_unions_sources_without_duplicating_managers() {
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100"),
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100"),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 1);
    }

    #[test]
    fn merge_adopts_datacenter_from_later_sighting() {
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100"),
            ItemOutcome::new(uid("proxmox@host-b", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100")
                .with_datacenter("cluster-a"),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].datacenter.as_deref(), Some("cluster-a"));
    }

    #[test]
    fn group_by_datacenter_buckets_and_orders() {
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_datacenter("cluster-a"),
            ItemOutcome::new(uid("docker@a", "container", "web"), "{}".into()),
            ItemOutcome::new(uid("proxmox@host-d", "vm", "200"), "{}".into())
                .with_datacenter("cluster-a"),
        ];
        let groups = group_by_datacenter(items);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0.as_deref(), Some("cluster-a"));
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[1].0, None);
        assert_eq!(groups[1].1.len(), 1);
    }

    #[test]
    fn catalog_tags_each_kind_with_its_provider() {
        register_provider(mock("cat-docker", &["container"], vec![]));
        register_provider(mock("cat-proxmox", &["vm", "lxc"], vec![]));

        let cat = catalog();
        let docker: Vec<_> = cat.iter().filter(|e| e.provider == "cat-docker").collect();
        let proxmox: Vec<_> = cat.iter().filter(|e| e.provider == "cat-proxmox").collect();
        assert_eq!(docker.len(), 1);
        assert_eq!(docker[0].kind, "container");
        assert_eq!(proxmox.len(), 2);
        assert!(proxmox.iter().any(|e| e.kind == "vm"));
        assert!(proxmox.iter().any(|e| e.kind == "lxc"));

        assert!(deregister_provider("cat-docker"));
        assert!(deregister_provider("cat-proxmox"));
    }

    #[test]
    fn owner_of_matches_bare_and_at_prefixed_managers() {
        register_provider(mock(
            "own-proxmox",
            &["vm"],
            vec![uid("own-proxmox@cluster-a", "vm", "100")],
        ));
        register_provider(mock(
            "own-local",
            &["service"],
            vec![uid("own-local", "service", "sshd")],
        ));

        let p = owner_of(&uid("own-proxmox@cluster-a", "vm", "100")).unwrap();
        assert_eq!(p.name(), "own-proxmox");
        let p = owner_of(&uid("own-local", "service", "sshd")).unwrap();
        assert_eq!(p.name(), "own-local");
        assert!(owner_of(&uid("nobody@x", "vm", "1")).is_none());

        assert!(deregister_provider("own-proxmox"));
        assert!(deregister_provider("own-local"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_list_fans_out_and_merges() {
        register_provider(mock(
            "fan-a",
            &["vm"],
            vec![uid("fan-a", "vm", "1"), uid("fan-a", "vm", "2")],
        ));
        register_provider(mock("fan-b", &["vm"], vec![uid("fan-b", "vm", "3")]));
        register_provider(mock(
            "fan-c",
            &["container"],
            vec![uid("fan-c", "container", "x")],
        ));

        let out = dispatch(VerbArgs::List(ListArgs::default())).await.unwrap();
        let items = match out {
            VerbOutcome::Items(i) => i,
            other @ (VerbOutcome::Item(_) | VerbOutcome::Action(_)) => {
                panic!("expected items, got {other:?}")
            }
        };
        assert!(
            items
                .items
                .iter()
                .filter(|i| i.id.manager.starts_with("fan-"))
                .count()
                == 4
        );
        assert_eq!(items.total, u64::try_from(items.items.len()).ok());

        let out = dispatch(VerbArgs::List(ListArgs {
            query: QueryArgs {
                kind: Some("vm".into()),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
        let items = match out {
            VerbOutcome::Items(i) => i,
            other @ (VerbOutcome::Item(_) | VerbOutcome::Action(_)) => {
                panic!("expected items, got {other:?}")
            }
        };
        let ours: Vec<_> = items
            .items
            .iter()
            .filter(|i| i.id.manager.starts_with("fan-"))
            .collect();
        assert_eq!(ours.len(), 3, "only vm units from fan-a/fan-b");
        assert!(ours.iter().all(|i| i.id.kind == "vm"));

        assert!(deregister_provider("fan-a"));
        assert!(deregister_provider("fan-b"));
        assert!(deregister_provider("fan-c"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_targeted_routes_to_owner() {
        register_provider(mock("rt-a", &["vm"], vec![uid("rt-a", "vm", "1")]));
        register_provider(mock("rt-b", &["vm"], vec![uid("rt-b", "vm", "2")]));

        let out = dispatch(VerbArgs::Update(UpdateArgs {
            caller: None,
            id: uid("rt-b", "vm", "2"),
            action: "start".into(),
            payload: None,
        }))
        .await
        .unwrap();
        match out {
            VerbOutcome::Action(a) => assert_eq!(a.message, "rt-b:start"),
            other @ (VerbOutcome::Items(_) | VerbOutcome::Item(_)) => {
                panic!("expected action, got {other:?}")
            }
        }

        assert!(deregister_provider("rt-a"));
        assert!(deregister_provider("rt-b"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_targeted_unknown_owner_errors() {
        let err = dispatch(VerbArgs::Delete(DeleteArgs {
            caller: None,
            id: uid("ghost@x", "vm", "999"),
        }))
        .await
        .unwrap_err();
        assert!(err.to_string().contains("no provider owns"), "got: {err}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_create_requires_explicit_provider() {
        let err = dispatch(VerbArgs::Create(CreateArgs {
            action: "provision".into(),
            payload: None,
            caller: None,
        }))
        .await
        .unwrap_err();
        assert!(err.to_string().contains("dispatch_to"), "got: {err}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_to_named_provider() {
        register_provider(mock("dt-proxmox", &["vm"], vec![]));

        let out = dispatch_to(
            "dt-proxmox",
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("dt-proxmox@c", "vm", "1"),
                action: "start".into(),
                payload: None,
            }),
        )
        .await
        .unwrap();
        match out {
            VerbOutcome::Action(a) => assert_eq!(a.message, "dt-proxmox:start"),
            other @ (VerbOutcome::Items(_) | VerbOutcome::Item(_)) => {
                panic!("expected action, got {other:?}")
            }
        }

        let err = dispatch_to("nonexistent-prov", VerbArgs::List(ListArgs::default()))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("no unit provider named"),
            "got: {err}"
        );

        assert!(deregister_provider("dt-proxmox"));
    }

    #[test]
    fn guarded_classification() {
        let id = uid("g-prov", "lxc", "100");
        assert!(action_is_guarded(&VerbArgs::Update(UpdateArgs {
            caller: None,
            id: id.clone(),
            action: "configure".into(),
            payload: None,
        })));
        assert!(action_is_guarded(&VerbArgs::Delete(DeleteArgs {
            caller: None,
            id: id.clone()
        })));
        assert!(action_is_guarded(&VerbArgs::Upsert(UpsertArgs {
            caller: None,
            id: id.clone(),
            action: "set".into(),
            payload: None,
        })));
        for action in ["start", "stop", "reboot", ACTION_BACKUP, ACTION_RESTORE] {
            assert!(
                !action_is_guarded(&VerbArgs::Update(UpdateArgs {
                    caller: None,
                    id: id.clone(),
                    action: action.into(),
                    payload: None,
                })),
                "{action} must not be guarded"
            );
        }
        assert!(!action_is_guarded(&VerbArgs::Create(CreateArgs {
            action: "provision".into(),
            payload: None,
            caller: None,
        })));
        assert!(!action_is_guarded(&VerbArgs::List(ListArgs::default())));
    }

    struct RecordingProvider {
        name: String,
        calls: Arc<std::sync::Mutex<Vec<String>>>,
        fail_backup: bool,
    }

    impl UnitProvider for RecordingProvider {
        fn name(&self) -> &str {
            &self.name
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            vec![KindDeclaration {
                kind: "lxc".into(),
                backup_spec: None,
                verbs: vec![VerbDecl::update(vec![
                    ActionDecl::new(ACTION_BACKUP),
                    ActionDecl::new("configure"),
                ])],
            }]
        }
        fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn invoke(&self, args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
            let calls = Arc::clone(&self.calls);
            let fail_backup = self.fail_backup;
            Box::pin(async move {
                if let VerbArgs::Update(u) = &args {
                    calls.lock().unwrap().push(u.action.clone());
                }
                if fail_backup && matches!(&args, VerbArgs::Update(u) if u.action == ACTION_BACKUP)
                {
                    anyhow::bail!("backup storage unreachable");
                }
                Ok(VerbOutcome::Action(ActionOutcome {
                    changed: true,
                    message: "ok".into(),
                }))
            })
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn guard_backs_up_before_mutation() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        register_provider(Arc::new(RecordingProvider {
            name: "grd-a".into(),
            calls: Arc::clone(&calls),
            fail_backup: false,
        }));

        dispatch_guarded(
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("grd-a", "lxc", "100"),
                action: "configure".into(),
                payload: None,
            }),
            true,
        )
        .await
        .unwrap();

        assert_eq!(
            *calls.lock().unwrap(),
            vec![ACTION_BACKUP.to_owned(), "configure".to_owned()],
            "backup must run before the mutation, in that order"
        );
        assert!(deregister_provider("grd-a"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn guard_aborts_mutation_when_backup_fails() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        register_provider(Arc::new(RecordingProvider {
            name: "grd-b".into(),
            calls: Arc::clone(&calls),
            fail_backup: true,
        }));

        let err = dispatch_guarded(
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("grd-b", "lxc", "100"),
                action: "configure".into(),
                payload: None,
            }),
            true,
        )
        .await
        .unwrap_err();

        assert!(
            err.to_string().contains("pre-mutation backup"),
            "got: {err}"
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![ACTION_BACKUP.to_owned()],
            "mutation must NOT run after a failed backup"
        );
        assert!(deregister_provider("grd-b"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn guard_skips_backup_when_disabled_or_unguarded() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        register_provider(Arc::new(RecordingProvider {
            name: "grd-c".into(),
            calls: Arc::clone(&calls),
            fail_backup: false,
        }));

        dispatch_guarded(
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("grd-c", "lxc", "100"),
                action: "configure".into(),
                payload: None,
            }),
            false,
        )
        .await
        .unwrap();
        dispatch_guarded(
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("grd-c", "lxc", "100"),
                action: "start".into(),
                payload: None,
            }),
            true,
        )
        .await
        .unwrap();

        assert_eq!(
            *calls.lock().unwrap(),
            vec!["configure".to_owned(), "start".to_owned()],
            "neither call should trigger a backup"
        );
        assert!(deregister_provider("grd-c"));
    }

    #[test]
    fn verb_serde_is_snake_case_round_trip() {
        for (v, s) in [
            (Verb::List, "\"list\""),
            (Verb::Detail, "\"detail\""),
            (Verb::Create, "\"create\""),
            (Verb::Update, "\"update\""),
            (Verb::Delete, "\"delete\""),
            (Verb::Upsert, "\"upsert\""),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), s);
            let round: Verb = serde_json::from_str(s).unwrap();
            assert_eq!(round, v);
        }
    }

    #[test]
    fn verb_of_covers_detail_delete_upsert() {
        assert_eq!(
            Verb::of(&VerbArgs::Detail(DetailArgs {
                id: uid("m", "vm", "1"),
                query: QueryArgs::default(),
            })),
            Verb::Detail
        );
        assert_eq!(
            Verb::of(&VerbArgs::Delete(DeleteArgs {
                caller: None,
                id: uid("m", "vm", "1"),
            })),
            Verb::Delete
        );
        assert_eq!(
            Verb::of(&VerbArgs::Upsert(UpsertArgs {
                caller: None,
                id: uid("m", "vm", "1"),
                action: "set".into(),
                payload: None,
            })),
            Verb::Upsert
        );
    }

    #[test]
    fn verbargs_tagged_serde_round_trips_every_variant() {
        let cases = vec![
            VerbArgs::List(ListArgs::default()),
            VerbArgs::Detail(DetailArgs {
                id: uid("m", "vm", "1"),
                query: QueryArgs::default(),
            }),
            VerbArgs::Create(CreateArgs {
                action: "provision".into(),
                payload: Some("{}".into()),
                caller: None,
            }),
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("m", "vm", "1"),
                action: "start".into(),
                payload: None,
            }),
            VerbArgs::Delete(DeleteArgs {
                caller: None,
                id: uid("m", "vm", "1"),
            }),
            VerbArgs::Upsert(UpsertArgs {
                caller: None,
                id: uid("m", "vm", "1"),
                action: "set".into(),
                payload: None,
            }),
        ];
        for a in &cases {
            let json = serde_json::to_string(a).unwrap();
            let round: VerbArgs = serde_json::from_str(&json).unwrap();
            assert_eq!(Verb::of(&round), Verb::of(a));
        }
        let json = serde_json::to_string(&VerbArgs::Delete(DeleteArgs {
            caller: None,
            id: uid("m", "vm", "1"),
        }))
        .unwrap();
        assert!(json.contains("\"verb\":\"delete\""), "got: {json}");
        assert!(json.contains("\"args\""), "got: {json}");
    }

    #[test]
    fn verboutcome_tagged_serde_round_trips_every_variant() {
        let items = VerbOutcome::Items(ItemsOutcome {
            items: vec![ItemOutcome::new(uid("m", "vm", "1"), "{}".into())],
            total: Some(1),
        });
        let item = VerbOutcome::Item(
            ItemOutcome::new(uid("m", "vm", "1"), "{}".into())
                .with_canonical("c")
                .with_datacenter("dc"),
        );
        let action = VerbOutcome::Action(ActionOutcome {
            changed: true,
            message: "done".into(),
        });
        for o in [items, item, action] {
            let json = serde_json::to_string(&o).unwrap();
            let round: VerbOutcome = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{round:?}"), format!("{o:?}"));
        }
    }

    #[test]
    fn upsert_args_defaults_action_to_set() {
        let json = serde_json::json!({
            "id": {"manager": "m", "kind": "cfg", "id": "k", "name": "k"}
        });
        let a: UpsertArgs = serde_json::from_value(json).unwrap();
        assert_eq!(a.action, "set");
        assert!(a.payload.is_none());
    }

    #[test]
    fn query_args_skips_none_fields() {
        let q = QueryArgs {
            search: Some("web".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&q).unwrap();
        assert!(json.contains("search"), "got: {json}");
        assert!(!json.contains("limit"), "absent fields skipped: {json}");
        let round: QueryArgs = serde_json::from_str(&json).unwrap();
        assert_eq!(round.search.as_deref(), Some("web"));
        assert!(round.limit.is_none());
    }

    #[test]
    fn unit_descriptor_serde_with_and_without_parent() {
        let d = UnitDescriptor {
            id: uid("docker@a", "container", "web"),
            verbs: vec![Verb::Detail, Verb::Delete],
            parent: Some(uid("docker@a", "host", "a")),
        };
        let round: UnitDescriptor =
            serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(round.parent.unwrap().kind, "host");
        assert_eq!(round.verbs, d.verbs);

        let bare = UnitDescriptor {
            id: uid("local", "service", "sshd"),
            verbs: vec![Verb::Detail],
            parent: None,
        };
        let json = serde_json::to_string(&bare).unwrap();
        assert!(!json.contains("parent"), "absent parent skipped: {json}");
    }

    #[test]
    fn unit_id_serde_round_trip() {
        let id = uid("proxmox@cluster-a", "lxc", "110");
        let round: UnitId = serde_json::from_str(&serde_json::to_string(&id).unwrap()).unwrap();
        assert_eq!(round, id);
    }

    #[test]
    fn source_cost_adds_locality_tier_and_peer_hops() {
        assert_eq!(source_cost(&src("m", Some("local")), 0), 0);
        assert_eq!(source_cost(&src("m", Some("lan")), 1), 2);
        assert_eq!(source_cost(&src("m", Some("tailscale")), 0), 2);
        assert_eq!(source_cost(&src("m", None), 0), 3);
        assert_eq!(source_cost(&src("m", Some("unknown-label")), 2), 5);
    }

    #[test]
    fn set_resources_result_skips_absent_and_round_trips() {
        let r = SetResourcesResult {
            memory_mib: Some(4096),
            cores: None,
            disk_gib: None,
            clamped: true,
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            json.contains("memory_mib") && json.contains("clamped"),
            "got: {json}"
        );
        assert!(!json.contains("cores"), "absent fields skipped: {json}");
        let round: SetResourcesResult = serde_json::from_str(&json).unwrap();
        assert_eq!(round, r);
    }

    #[test]
    fn item_outcome_canonical_key_and_builders() {
        let raw = ItemOutcome::new(uid("docker@a", "container", "web"), "{}".into());
        assert_eq!(raw.canonical_key(), "docker@a/container/web");
        assert!(raw.sources.is_empty() && raw.canonical.is_none());

        let with = raw.clone().with_canonical("cluster:x/container/web");
        assert_eq!(with.canonical_key(), "cluster:x/container/web");

        let dc = raw.with_datacenter("dc1");
        assert_eq!(dc.datacenter.as_deref(), Some("dc1"));
    }

    #[test]
    fn verbdecl_detail_delete_upsert_constructors() {
        let det = VerbDecl::detail();
        assert_eq!(det.verb, Verb::Detail);
        assert!(det.actions.is_empty() && det.query_schema.is_none());

        let del = VerbDecl::delete();
        assert_eq!(del.verb, Verb::Delete);
        assert!(del.actions.is_empty());

        let up = VerbDecl::upsert(vec![ActionDecl::new("set")]);
        assert_eq!(up.verb, Verb::Upsert);
        assert_eq!(up.actions.len(), 1);
        assert_eq!(up.actions[0].action, "set");
    }

    #[test]
    fn register_provider_replaces_in_place_by_name() {
        register_provider(mock("repl-x", &["vm"], vec![]));
        register_provider(mock("repl-x", &["container", "vm"], vec![]));
        let matches: Vec<_> = providers()
            .into_iter()
            .filter(|p| p.name() == "repl-x")
            .collect();
        assert_eq!(matches.len(), 1, "same name replaces rather than appends");
        assert_eq!(matches[0].declarations().len(), 2, "the replacement won");
        assert!(deregister_provider("repl-x"));
        assert!(!deregister_provider("repl-x"), "second remove is a no-op");
    }

    #[tokio::test]
    async fn dispatch_op_handles_all_ops_and_unknown() {
        let prov = MockProvider {
            name: "dop-a".into(),
            kinds: vec!["vm".into()],
            unit_ids: vec![uid("dop-a", "vm", "1")],
        };

        let decls = dispatch_op(&prov, DECLARATIONS_OP, serde_json::json!({}))
            .await
            .unwrap();
        let decls: Vec<KindDeclaration> = serde_json::from_value(decls).unwrap();
        assert_eq!(decls[0].kind, "vm");

        let units = dispatch_op(&prov, UNITS_OP, serde_json::json!({}))
            .await
            .unwrap();
        let units: Vec<UnitDescriptor> = serde_json::from_value(units).unwrap();
        assert_eq!(units[0].id.id, "1");

        let call = InvokeCall {
            args: VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("dop-a", "vm", "1"),
                action: "start".into(),
                payload: None,
            }),
        };
        let out = dispatch_op(&prov, INVOKE_OP, serde_json::to_value(&call).unwrap())
            .await
            .unwrap();
        let out: VerbOutcome = serde_json::from_value(out).unwrap();
        match out {
            VerbOutcome::Action(a) => assert_eq!(a.message, "dop-a:start"),
            other @ (VerbOutcome::Items(_) | VerbOutcome::Item(_)) => {
                panic!("expected action, got {other:?}")
            }
        }

        let err = dispatch_op(&prov, "bogus", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            err.as_str().unwrap().contains("unknown unit op"),
            "got: {err}"
        );

        let err = dispatch_op(&prov, INVOKE_OP, serde_json::json!({"nope": true}))
            .await
            .unwrap_err();
        assert!(
            err.as_str().unwrap().contains("decode invoke args"),
            "got: {err}"
        );
    }

    struct FailingProvider;
    impl UnitProvider for FailingProvider {
        fn name(&self) -> &'static str {
            "failing-op"
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            vec![]
        }
        fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
            Box::pin(async { anyhow::bail!("boom-units") })
        }
        fn invoke(&self, _args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
            Box::pin(async { anyhow::bail!("boom-invoke") })
        }
    }

    #[tokio::test]
    async fn dispatch_op_propagates_provider_errors() {
        let p = FailingProvider;
        let err = dispatch_op(&p, UNITS_OP, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(err.as_str().unwrap().contains("boom-units"), "got: {err}");

        let call = InvokeCall {
            args: VerbArgs::List(ListArgs::default()),
        };
        let err = dispatch_op(&p, INVOKE_OP, serde_json::to_value(&call).unwrap())
            .await
            .unwrap_err();
        assert!(err.as_str().unwrap().contains("boom-invoke"), "got: {err}");
    }

    struct RefusingProvider;
    impl UnitProvider for RefusingProvider {
        fn name(&self) -> &'static str {
            "refusing-op"
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            vec![]
        }
        fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn invoke(&self, _args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
            Box::pin(async {
                Err(anyhow::Error::from(crate::OrcaError::forbidden(
                    "exec in garage refused: config-hash mismatch",
                ))
                .context("docker exec"))
            })
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_unit_invoke_refusal_keeps_its_kind_across_the_plugin_boundary() {
        let thunk: InvokeThunk = Arc::new(|op: &str, args, _call| {
            let op = op.to_owned();
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(dispatch_op(&RefusingProvider, &op, args))
            })
            .join()
            .unwrap()
        });
        register_from_def("ffi-refuse".into(), thunk).unwrap();
        let p = providers()
            .into_iter()
            .find(|p| p.name() == "ffi-refuse")
            .unwrap();
        let err = p
            .invoke(VerbArgs::List(ListArgs::default()))
            .await
            .unwrap_err();
        let oe = err
            .downcast_ref::<crate::OrcaError>()
            .unwrap_or_else(|| panic!("kind lost: {err:#}"));
        assert_eq!(oe.kind, crate::ErrorKind::Forbidden);
        assert!(
            oe.message.starts_with("permission denied"),
            "{}",
            oe.message
        );
        assert!(deregister_provider("ffi-refuse"));
    }

    #[tokio::test]
    async fn dispatch_op_keeps_the_context_around_a_typed_invoke_error() {
        let call = InvokeCall {
            args: VerbArgs::List(ListArgs::default()),
        };
        let err = dispatch_op(
            &RefusingProvider,
            INVOKE_OP,
            serde_json::to_value(&call).unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(err["orca_error"]["context"], "docker exec");
        assert_eq!(err["orca_error"]["kind"], "forbidden");
    }

    #[tokio::test]
    async fn dispatch_op_encodes_an_untyped_invoke_error_as_text() {
        let call = InvokeCall {
            args: VerbArgs::List(ListArgs::default()),
        };
        let err = dispatch_op(
            &FailingProvider,
            INVOKE_OP,
            serde_json::to_value(&call).unwrap(),
        )
        .await
        .unwrap_err();
        assert!(crate::invoke_error_kind(&err).is_none());
        assert_eq!(err.as_str(), Some("boom-invoke"));
    }

    #[tokio::test]
    async fn dispatch_helpers_route_thin_build() {
        register_provider(mock("thin-a", &["vm"], vec![uid("thin-a", "vm", "1")]));
        register_provider(mock(
            "thin-b",
            &["container"],
            vec![uid("thin-b", "container", "x")],
        ));

        let vms = providers_for_kind("vm");
        assert!(vms.iter().any(|p| p.name() == "thin-a"));
        assert!(!vms.iter().any(|p| p.name() == "thin-b"));

        let units = all_units().await;
        assert!(units.iter().any(|u| u.id.manager == "thin-a"));

        let out = dispatch(VerbArgs::List(ListArgs::default())).await.unwrap();
        assert!(matches!(out, VerbOutcome::Items(_)));

        let out = dispatch(VerbArgs::Detail(DetailArgs {
            id: uid("thin-a", "vm", "1"),
            query: QueryArgs::default(),
        }))
        .await
        .unwrap();
        assert!(matches!(out, VerbOutcome::Action(_)));

        let out = dispatch(VerbArgs::Upsert(UpsertArgs {
            caller: None,
            id: uid("thin-a", "vm", "1"),
            action: "set".into(),
            payload: None,
        }))
        .await
        .unwrap();
        assert!(matches!(out, VerbOutcome::Action(_)));

        let out = dispatch_to(
            "thin-a",
            VerbArgs::Update(UpdateArgs {
                caller: None,
                id: uid("thin-a", "vm", "1"),
                action: "stop".into(),
                payload: None,
            }),
        )
        .await
        .unwrap();
        match out {
            VerbOutcome::Action(a) => assert_eq!(a.message, "thin-a:stop"),
            other @ (VerbOutcome::Items(_) | VerbOutcome::Item(_)) => {
                panic!("expected action, got {other:?}")
            }
        }

        let err = dispatch(VerbArgs::Create(CreateArgs {
            action: "provision".into(),
            payload: None,
            caller: None,
        }))
        .await
        .unwrap_err();
        assert!(err.to_string().contains("dispatch_to"), "got: {err}");

        let err = dispatch_to("nope-prov", VerbArgs::List(ListArgs::default()))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("no unit provider named"),
            "got: {err}"
        );

        let err = dispatch(VerbArgs::Delete(DeleteArgs {
            caller: None,
            id: uid("ghost@x", "vm", "9"),
        }))
        .await
        .unwrap_err();
        assert!(err.to_string().contains("no provider owns"), "got: {err}");

        assert!(deregister_provider("thin-a"));
        assert!(deregister_provider("thin-b"));
    }

    struct WeirdListProvider {
        name: String,
        err: bool,
    }
    impl UnitProvider for WeirdListProvider {
        fn name(&self) -> &str {
            &self.name
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            vec![KindDeclaration::new("wvm", vec![VerbDecl::list()])]
        }
        fn units(&self) -> BoxFuture<'_, Result<Vec<UnitDescriptor>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn invoke(&self, _args: VerbArgs) -> BoxFuture<'_, Result<VerbOutcome>> {
            let err = self.err;
            Box::pin(async move {
                if err {
                    anyhow::bail!("list boom");
                }
                Ok(VerbOutcome::Action(ActionOutcome::default()))
            })
        }
    }

    #[tokio::test]
    async fn dispatch_list_skips_erroring_and_non_list_providers() {
        register_provider(Arc::new(WeirdListProvider {
            name: "weird-nonlist".into(),
            err: false,
        }));
        register_provider(Arc::new(WeirdListProvider {
            name: "weird-err".into(),
            err: true,
        }));
        register_provider(mock(
            "weird-ok",
            &["wvm"],
            vec![uid("weird-ok", "wvm", "1")],
        ));

        let out = dispatch(VerbArgs::List(ListArgs {
            query: QueryArgs {
                kind: Some("wvm".into()),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
        let items = match out {
            VerbOutcome::Items(i) => i,
            other @ (VerbOutcome::Item(_) | VerbOutcome::Action(_)) => {
                panic!("expected items, got {other:?}")
            }
        };
        assert!(
            items.items.iter().any(|i| i.id.manager == "weird-ok"),
            "the healthy provider's unit survives the skip"
        );

        assert!(deregister_provider("weird-nonlist"));
        assert!(deregister_provider("weird-err"));
        assert!(deregister_provider("weird-ok"));
    }

    #[tokio::test]
    async fn dispatch_guarded_backs_up_delete_and_upsert_targets() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        register_provider(Arc::new(RecordingProvider {
            name: "gtd".into(),
            calls: Arc::clone(&calls),
            fail_backup: false,
        }));

        dispatch_guarded(
            VerbArgs::Delete(DeleteArgs {
                caller: None,
                id: uid("gtd", "lxc", "1"),
            }),
            true,
        )
        .await
        .unwrap();
        dispatch_guarded(
            VerbArgs::Upsert(UpsertArgs {
                caller: None,
                id: uid("gtd", "lxc", "1"),
                action: "set".into(),
                payload: None,
            }),
            true,
        )
        .await
        .unwrap();

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![ACTION_BACKUP.to_owned(), ACTION_BACKUP.to_owned()],
            "each guarded verb triggers a preceding backup"
        );

        assert!(deregister_provider("gtd"));
    }

    #[tokio::test]
    async fn all_units_skips_providers_whose_units_error() {
        register_provider(Arc::new(FailingProvider));
        register_provider(mock("au-ok", &["vm"], vec![uid("au-ok", "vm", "42")]));

        let units = all_units().await;
        assert!(
            units.iter().any(|u| u.id.manager == "au-ok"),
            "healthy provider's units survive"
        );
        assert!(
            !units.iter().any(|u| u.id.manager == "failing-op"),
            "erroring provider contributes nothing"
        );

        assert!(deregister_provider("failing-op"));
        assert!(deregister_provider("au-ok"));
    }

    #[test]
    fn merge_keeps_first_datacenter_when_later_sighting_also_has_one() {
        let items = vec![
            ItemOutcome::new(uid("proxmox@host-d", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100")
                .with_datacenter("cluster-a"),
            ItemOutcome::new(uid("proxmox@host-b", "lxc", "100"), "{}".into())
                .with_canonical("c/lxc/100")
                .with_datacenter("cluster-b"),
        ];
        let merged = merge_by_canonical(items);
        assert_eq!(merged.len(), 1);
        assert_eq!(
            merged[0].datacenter.as_deref(),
            Some("cluster-a"),
            "first-seen datacenter wins; later sighting does not clobber it"
        );
    }

    #[test]
    fn merge_gives_sourceless_item_its_own_manager_as_implicit_source() {
        let merged = merge_by_canonical(vec![ItemOutcome::new(
            uid("docker@a", "container", "web"),
            "{}".into(),
        )]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 1);
        assert_eq!(merged[0].sources[0].manager, "docker@a");
        assert!(merged[0].sources[0].locality.is_none());
    }

    #[test]
    fn group_by_datacenter_empty_input_is_empty() {
        assert!(group_by_datacenter(vec![]).is_empty());
    }

    #[test]
    fn resolve_canonical_returns_none_for_unmapped_key() {
        set_canonical_resolver(Arc::new(|k: &str| {
            (k == "known").then(|| "id-known".to_owned())
        }));
        assert_eq!(resolve_canonical("known").as_deref(), Some("id-known"));
        assert!(resolve_canonical("missing").is_none());

        let merged = merge_by_canonical(vec![ItemOutcome::new(
            uid("docker@a", "container", "web"),
            "{}".into(),
        )]);
        assert!(
            merged[0].canonical_id.is_none(),
            "unmapped dedup key resolves to no identity"
        );
    }

    #[test]
    fn action_decl_with_schemas_carries_both_schemas() {
        let decl = ActionDecl::with_schemas(
            "provision",
            Some(schemars::schema_for!(SetResourcesPayload)),
            Some(schemars::schema_for!(SetResourcesResult)),
        );
        assert_eq!(decl.action, "provision");
        assert!(decl.payload_schema.is_some());
        assert!(decl.response_schema.is_some());
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn ffi_provider_surfaces_declaration_and_units_and_outcome_errors() {
        let thunk: InvokeThunk = Arc::new(|op: &str, _args, _call| match op {
            DECLARATIONS_OP => Err(JsonRpcValue::String("no decls".into())),
            UNITS_OP => Err(JsonRpcValue::String("units exploded".into())),
            INVOKE_OP => Ok(JsonRpcValue::String("not an outcome".into())),
            other => Err(JsonRpcValue::String(format!("op {other}"))),
        });
        register_from_def("ffi-err".into(), thunk).unwrap();
        let p = providers()
            .into_iter()
            .find(|p| p.name() == "ffi-err")
            .unwrap();
        assert!(p.declarations().is_empty(), "failed declarations → empty");

        let err = p.units().await.unwrap_err();
        assert!(err.to_string().contains("units failed"), "got: {err}");

        let err = p
            .invoke(VerbArgs::List(ListArgs::default()))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("invalid outcome JSON"),
            "got: {err}"
        );

        assert!(deregister_provider("ffi-err"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn ffi_provider_surfaces_bad_units_json_and_invoke_error() {
        let thunk: InvokeThunk = Arc::new(|op: &str, _args, _call| match op {
            DECLARATIONS_OP => Ok(serde_json::to_value(Vec::<KindDeclaration>::new()).unwrap()),
            UNITS_OP => Ok(JsonRpcValue::String("not units".into())),
            INVOKE_OP => Err(JsonRpcValue::String("invoke exploded".into())),
            other => Err(JsonRpcValue::String(format!("op {other}"))),
        });
        register_from_def("ffi-err2".into(), thunk).unwrap();
        let p = providers()
            .into_iter()
            .find(|p| p.name() == "ffi-err2")
            .unwrap();

        let err = p.units().await.unwrap_err();
        assert!(err.to_string().contains("invalid units JSON"), "got: {err}");

        let err = p
            .invoke(VerbArgs::List(ListArgs::default()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invoke failed"), "got: {err}");

        assert!(deregister_provider("ffi-err2"));
    }
}
