use std::collections::BTreeMap;

use utils::serde::Deserialize as _;
use utils::serde::de::value::MapAccessDeserializer;
use utils::serde::de::{self, MapAccess, Unexpected};

use crate::by_type::{ByTomlType, deserialize_by_toml_type};

use crate::common::{
    AutoUpdate, CredentialDecl, EndpointDecl, InterfaceName, MountAccess, PluginConfig,
    ReleaseChannel, Repo, RouteDecl, RuntimeId, SecretRefDecl, Slug, Vlan,
};
use crate::network::Wifi;
use crate::storage::ExportProtocol;

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum SystemKind {
    ProxmoxNode,
    Lxc,
    Vm,
    Unraid,
    Workstation,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "kebab-case",
    description = "A role adds fields and permissions: `storage` may be a dataset provider, `orca-entry` serves the fleet's front door, `gateway` routes the fleet's networks."
)]
pub enum SystemRole {
    Storage,
    OrcaEntry,
    Gateway,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Power {
    pub ups: Vec<String>,
    #[orca(optional)]
    pub sleep_when_idle: Option<bool>,
    #[orca(optional)]
    pub wake_on_lan: Option<bool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Tailscale {
    #[orca(optional)]
    pub exit_node: Option<bool>,
    #[orca(default)]
    pub advertise_routes: Vec<String>,
    #[orca(default)]
    pub tags: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct OrcaUi {
    #[orca(optional)]
    pub enabled: Option<bool>,
    #[orca(optional)]
    pub plugin: Option<Slug>,
    #[orca(optional)]
    pub route: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct OrcaInstall {
    #[orca(optional)]
    pub installed: Option<bool>,
    #[orca(optional)]
    pub channel: Option<ReleaseChannel>,
    #[orca(optional)]
    pub auto_update: Option<AutoUpdate>,
    #[orca(optional)]
    pub ui: Option<OrcaUi>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Interface {
    pub name: InterfaceName,
    pub network: String,
    #[orca(optional)]
    pub mac: Option<String>,
    #[orca(optional)]
    pub speed: Option<String>,
    #[orca(optional)]
    pub wake: Option<bool>,
    #[orca(optional)]
    pub vlan: Option<Vlan>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum ContainerDriver {
    Bridge,
    Macvlan,
    Ipvlan,
    Internal,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct AddressPool {
    #[orca(optional)]
    pub subnet: Option<String>,
    #[orca(optional)]
    pub gateway: Option<String>,
    #[orca(optional)]
    pub range: Option<String>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A container network on this system, for either engine, shared by several workloads or tied to the host. A network private to one app belongs to its plugin manifest."
)]
#[orca(deny_unknown)]
pub struct ContainerNetwork {
    pub name: Slug,
    pub driver: ContainerDriver,
    #[orca(optional)]
    pub parent: Option<String>,
    #[orca(optional)]
    pub network: Option<String>,
    #[orca(optional)]
    pub egress: Option<String>,
    #[orca(optional)]
    pub ipv4: Option<AddressPool>,
    #[orca(optional)]
    pub ipv6: Option<AddressPool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct RelativeCores {
    pub of_host: String,
    #[orca(optional)]
    pub reserve: Option<u32>,
}

#[derive::orca_struct(
    eq,
    serialize_only,
    verbatim,
    description = "A fixed core count, or a share of the host: `{ of_host = \"all\", reserve = 2 }`, `{ of_host = \"75%\" }`."
)]
#[orca(untagged)]
pub enum Cores {
    Fixed(u32),
    Relative(RelativeCores),
}

impl ByTomlType for Cores {
    const EXPECTING: &'static str = "a core count or a `{ of_host, reserve }` table";

    fn from_integer<E: de::Error>(count: i64) -> Result<Self, E> {
        u32::try_from(count)
            .map(Self::Fixed)
            .map_err(|_| E::invalid_value(Unexpected::Signed(count), &Self::EXPECTING))
    }

    fn from_table<'de, A: MapAccess<'de>>(table: A) -> Result<Self, A::Error> {
        RelativeCores::deserialize(MapAccessDeserializer::new(table)).map(Self::Relative)
    }
}

deserialize_by_toml_type!(Cores);

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Resources {
    #[orca(optional)]
    pub cores: Option<Cores>,
    #[orca(optional)]
    pub memory: Option<String>,
    #[orca(optional)]
    pub cpu_weight: Option<u32>,
}

pub const DEFAULT_ROUTE: &str = "lan";
pub const TAILNET: &str = "tailnet";

#[must_use]
pub fn default_routes() -> Vec<RouteDecl> {
    vec![RouteDecl::FleetNetwork(DEFAULT_ROUTE.to_owned())]
}

const fn on_tailnet() -> bool {
    true
}

fn with_tailnet(routes: &[RouteDecl], tailnet: bool) -> Vec<RouteDecl> {
    let declared = |route: &RouteDecl| match route {
        RouteDecl::FleetNetwork(network) => network == TAILNET,
        RouteDecl::Pinned(address) => address.network == TAILNET,
    };
    let mut resolved = routes.to_vec();
    if tailnet && !routes.iter().any(declared) {
        resolved.push(RouteDecl::FleetNetwork(TAILNET.to_owned()));
    }
    resolved
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "What this system's workloads get when they leave a field out."
)]
#[orca(deny_unknown)]
pub struct WorkloadDeclDefaults {
    pub kind: RuntimeId,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct System {
    pub name: Slug,
    pub kind: SystemKind,
    #[orca(default)]
    pub runtimes: Vec<RuntimeId>,
    #[orca(optional)]
    pub default_workload: Option<WorkloadDeclDefaults>,
    #[orca(default)]
    pub roles: Vec<SystemRole>,
    #[orca(optional)]
    pub vmid: Option<u32>,
    #[orca(default = "default_routes")]
    pub routes: Vec<RouteDecl>,
    #[orca(default = "on_tailnet")]
    pub tailnet: bool,
    #[orca(optional)]
    pub power: Option<Power>,
    #[orca(optional)]
    pub orca: Option<OrcaInstall>,
    #[orca(optional)]
    pub tailscale: Option<Tailscale>,
    #[orca(flatten)]
    pub runs: Runs,
}

impl System {
    #[must_use]
    pub fn resolved_routes(&self) -> Vec<RouteDecl> {
        with_tailnet(&self.routes, self.tailnet)
    }
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "`…/<name>/system.toml`: a machine, or a workload that runs its own things. Its parent is the system or cluster whose folder holds it. Its `kind` says how it runs on its parent. `[system.default_workload]` fills in what its workloads leave out. `runtimes` lists what it provides; its plugins' manifests derive this, and declaring it overrides them."
)]
#[orca(deny_unknown)]
pub struct SystemFile {
    pub system: System,
    #[orca(default)]
    pub container_network: Vec<ContainerNetwork>,
    #[orca(flatten)]
    pub body: WorkloadBody,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Fronts {
    pub workload: String,
    pub network: String,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A port this thing serves, declared for things without a plugin manifest."
)]
#[orca(deny_unknown)]
pub struct ServedPort {
    pub port: u16,
    pub protocol: PortProtocol,
    pub name: Slug,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "What a workload runs: its image, the plugin that manages it, the workload it fronts and the ports it serves."
)]
pub struct Runs {
    #[orca(optional)]
    pub image: Option<String>,
    #[orca(optional)]
    pub plugin: Option<Slug>,
    #[orca(optional)]
    pub fronts: Option<Fronts>,
    #[orca(default)]
    pub serves: Vec<ServedPort>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct WorkloadDecl {
    #[orca(optional)]
    pub name: Option<Slug>,
    #[orca(optional)]
    pub kind: Option<RuntimeId>,
    #[orca(default)]
    pub roles: Vec<SystemRole>,
    #[orca(optional)]
    pub vmid: Option<u32>,
    #[orca(default = "default_routes")]
    pub routes: Vec<RouteDecl>,
    #[orca(default = "on_tailnet")]
    pub tailnet: bool,
    #[orca(optional)]
    pub power: Option<Power>,
    #[orca(optional)]
    pub tailscale: Option<Tailscale>,
    #[orca(flatten)]
    pub runs: Runs,
}

impl WorkloadDecl {
    #[must_use]
    pub fn resolved_name(&self) -> Option<&Slug> {
        self.name.as_ref().or(self.runs.plugin.as_ref())
    }

    #[must_use]
    pub fn resolved_routes(&self) -> Vec<RouteDecl> {
        with_tailnet(&self.routes, self.tailnet)
    }
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Attach {
    pub network: String,
    #[orca(optional)]
    pub ipv4: Option<String>,
    #[orca(optional)]
    pub ipv6: Option<String>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A dataset mounted into the workload, through a named export (or a protocol orca picks an export for), or directly when the workload's system provides the dataset (`local = true`). Without `credential` the export's default is used."
)]
#[orca(deny_unknown)]
pub struct DatasetMount {
    pub dataset: String,
    #[orca(optional)]
    pub export: Option<String>,
    #[orca(optional)]
    pub protocol: Option<ExportProtocol>,
    #[orca(optional)]
    pub at: Option<String>,
    #[orca(optional)]
    pub access: Option<MountAccess>,
    #[orca(optional)]
    pub credential: Option<CredentialDecl>,
    #[orca(optional)]
    pub local: Option<bool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Appdata {
    #[orca(optional)]
    pub at: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SlotBinding {
    pub dataset: String,
    #[orca(optional)]
    pub access: Option<MountAccess>,
    #[orca(optional)]
    pub credential: Option<CredentialDecl>,
    #[orca(optional)]
    pub export: Option<String>,
    #[orca(optional)]
    pub local: Option<bool>,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "What fills a plugin's mount slot: a dataset name, or `{ dataset, access, credential, export, local }`; `local = true` mounts it directly on the dataset's primary or secondary. The plugin's manifest owns the container path."
)]
#[orca(untagged)]
pub enum MountBinding {
    Dataset(String),
    Bound(SlotBinding),
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`[override]`: a deliberate departure from any of the plugin manifest's defaults (image, port, appdata, mount-slot paths, resources); `reason` says why."
)]
#[orca(deny_unknown)]
pub struct ManifestOverride {
    #[orca(optional)]
    pub image: Option<String>,
    #[orca(optional)]
    pub port: Option<u16>,
    #[orca(optional)]
    pub appdata: Option<String>,
    #[orca(default)]
    pub mounts: BTreeMap<String, String>,
    #[orca(optional)]
    pub resources: Option<Resources>,
    pub reason: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct WorkloadBackup {
    #[orca(rename = "type")]
    pub backup_type: String,
    pub targets: Vec<String>,
    #[orca(default)]
    pub paths: Vec<String>,
    #[orca(optional)]
    pub dataset: Option<String>,
    #[orca(optional)]
    pub schedule: Option<String>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum PortProtocol {
    Tcp,
    Udp,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ForwardTo {
    pub workload: String,
    #[orca(optional)]
    pub port: Option<u16>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A port forward from `network` (wan) to the workload. `port` is the outside port; `to.port` defaults to the service's port."
)]
#[orca(deny_unknown)]
pub struct Forward {
    pub network: String,
    pub port: u16,
    pub protocol: PortProtocol,
    pub to: ForwardTo,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct BroughtPlugin {
    pub config: PluginConfig,
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "`…/workloads/<name>.toml`: one VM, LXC or container. Its parent is the system whose `workloads/` folder holds it. Without `kind` it runs as its parent's `default_workload.kind`. With a `plugin` it is a placement: the plugin's manifest supplies image, ports and container paths."
)]
#[orca(deny_unknown)]
pub struct WorkloadFile {
    pub workload: WorkloadDecl,
    #[orca(flatten)]
    pub body: WorkloadBody,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct DatasetCache {
    pub dataset: String,
    #[orca(optional)]
    pub budget: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct EndpointCache {
    pub endpoint: EndpointDecl,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct VolumeCache {
    pub volume: String,
    #[orca(optional)]
    pub budget: Option<String>,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A runner's build cache: a dataset or a host volume (each with an optional size budget), or a cache service endpoint."
)]
#[orca(untagged)]
pub enum RunnerCache {
    Dataset(DatasetCache),
    Volume(VolumeCache),
    Endpoint(EndpointCache),
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A CI runner registered with a forge (a release source name): the labels it serves, how many jobs run at once, its cache, the network its jobs egress through, and how long a stopping runner waits for jobs to finish."
)]
#[orca(deny_unknown)]
pub struct CiRunner {
    pub name: Slug,
    pub forge: String,
    #[orca(default)]
    pub labels: Vec<String>,
    #[orca(optional)]
    pub capacity: Option<u32>,
    #[orca(optional)]
    pub cache: Option<RunnerCache>,
    #[orca(optional)]
    pub egress: Option<String>,
    #[orca(optional)]
    pub stop_grace: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Ci {
    #[orca(default)]
    pub runner: Vec<CiRunner>,
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "What a workload carries, whether it is one file or a folder with its own system.toml: resources, interfaces, attachments, mounts (`[[mount]]` without a plugin, `[mounts]` slots with one), an `[override]`, appdata, backups, forwards, secrets, CI runners, the SSIDs a Wi-Fi controller serves and the plugin it brings."
)]
pub struct WorkloadBody {
    #[orca(optional)]
    pub resources: Option<Resources>,
    #[orca(default)]
    pub interface: Vec<Interface>,
    #[orca(default)]
    pub attach: Vec<Attach>,
    #[orca(default)]
    pub mount: Vec<DatasetMount>,
    #[orca(default)]
    pub mounts: BTreeMap<String, MountBinding>,
    #[orca(optional, rename = "override")]
    pub manifest_override: Option<ManifestOverride>,
    #[orca(optional)]
    pub appdata: Option<Appdata>,
    #[orca(default)]
    pub backup: Vec<WorkloadBackup>,
    #[orca(default)]
    pub forward: Vec<Forward>,
    #[orca(default)]
    pub secrets: BTreeMap<String, SecretRefDecl>,
    #[orca(optional)]
    pub ci: Option<Ci>,
    #[orca(optional)]
    pub wifi: Option<Wifi>,
    #[orca(optional)]
    pub plugin: Option<BroughtPlugin>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct StandalonePlugin {
    pub name: Slug,
    #[orca(optional)]
    pub version: Option<String>,
    #[orca(default)]
    pub channel: ReleaseChannel,
    #[orca(optional)]
    pub auto_update: Option<AutoUpdate>,
    #[orca(flatten)]
    pub resolution: PluginResolution,
    #[orca(default)]
    pub run_on: Vec<String>,
}

#[derive::orca_struct(
    eq,
    serialize_only,
    verbatim,
    description = "Where a standalone plugin resolves from: the fleet's sources in order, one `source` only, or an exact `repo`."
)]
#[orca(untagged)]
pub enum PluginResolution {
    Fleet,
    Source(String),
    Repo(Repo),
}

#[derive::orca_struct(deserialize_only, no_schema, rename_all = "snake_case")]
struct ResolutionFields {
    #[orca(optional)]
    source: Option<String>,
    #[orca(optional)]
    repo: Option<Repo>,
}

impl<'de> utils::serde::Deserialize<'de> for PluginResolution {
    fn deserialize<D: utils::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match ResolutionFields::deserialize(deserializer)? {
            ResolutionFields {
                source: None,
                repo: None,
            } => Ok(Self::Fleet),
            ResolutionFields {
                source: Some(source),
                repo: None,
            } => Ok(Self::Source(source)),
            ResolutionFields {
                source: None,
                repo: Some(repo),
            } => Ok(Self::Repo(repo)),
            ResolutionFields { .. } => Err(de::Error::custom(
                "`[plugin]` declares both `source` and `repo`; keep one",
            )),
        }
    }
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "`…/plugins/<name>.toml`: a standalone plugin on the enclosing system or cluster; the file existing is the declaration. Without `version` it tracks the newest release on its channel, which defaults to `stable` regardless of the fleet's channel. It resolves by name from the fleet's sources in order, from one `source` only, or from an exact `repo`."
)]
#[orca(deny_unknown)]
pub struct PluginFile {
    pub plugin: StandalonePlugin,
    #[orca(optional)]
    pub config: Option<PluginConfig>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ClusterStorage {
    pub name: Slug,
    pub kind: Slug,
    pub dataset: String,
}

#[derive::orca_struct(
    copy,
    eq,
    verbatim,
    description = "`true`: the only value `members` takes."
)]
#[serde(try_from = "bool", into = "bool")]
pub struct AllMembers;

impl TryFrom<bool> for AllMembers {
    type Error = &'static str;

    fn try_from(members: bool) -> Result<Self, Self::Error> {
        members
            .then_some(Self)
            .ok_or("`members = false` reaches nothing; use an endpoint")
    }
}

impl From<AllMembers> for bool {
    fn from(_: AllMembers) -> Self {
        true
    }
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ClusterMembers {
    pub members: AllMembers,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "How to reach a cluster: `{ members = true }` tries every node in the cluster folder in fallback order, or any endpoint."
)]
#[orca(untagged)]
pub enum ClusterEndpoint {
    Members(ClusterMembers),
    Endpoint(EndpointDecl),
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Cluster {
    pub name: Slug,
    pub kind: Slug,
    pub endpoint: ClusterEndpoint,
    pub credential: CredentialDecl,
    #[orca(default)]
    pub storage: Vec<ClusterStorage>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`<cluster>/cluster.toml`: a cluster of nodes; its folder holds the member systems."
)]
#[orca(deny_unknown)]
pub struct ClusterFile {
    pub cluster: Cluster,
}
