# Plugin seams: typed generics instead of bespoke tools

Status: planned. Owner: orca core. Related: orca #1602 (service composition), #1578 (routes), #535 (unified capability seams), peacock #81 / #83.

Seams that are built are documented in the generated [seam reference](../seams/index.md); this plan covers the rest.

## The rule

A plugin is a translation layer. It implements typed seams that core owns and
registers no free commands. Core owns the verbs, the plan/apply engine, the
policy, the audits, the loops and the remediation. The plugin owns the upstream
API calls and the mapping onto the seam's types.

**Any plugin can be anything.** A plugin implements every seam it supports, and
no plugin belongs to a single category. Libation is a library and an
acquisition source. LazyLibrarian is a library and an acquisition manager.
Proxmox is a deploy provider, a host, a cluster, storage, backup, network,
identity, cert, notify, logs and task provider at once. The
[seams implemented per plugin](#seams-implemented-per-plugin) table lists them
all.

Plugins add no API surface. This document catalogs the seams plugins
implement, the disposition of each of the 1,049 bespoke plugin operations the
seams replace, the gaps, and the migration plan. None of those operations is
callable; each row names the seam verb that carries its job.

### Principles that order the work

1. **UI first.** Build the peacock UI proof of concept first and derive each
   seam's data needs from it. The frontend gets only what it needs to draw and
   interact; everything else stays server-side. Large, rarely used areas (the
   PVE firewall, SDN and Ceph) follow the UI rather than lead it.
2. **No generic unit layer.** `UnitProvider` and its free-string unit kinds are
   removed as the typed seams land. Nothing replaces them.
3. **Two MCP concepts.** orca exposes its own typed MCP, identical to the REST
   API and CLI because all three are generated from the seam verb enums. orca
   also federates arbitrary external MCP servers, whose tools are untyped. Both
   stay; the mcp plugin's federation (`run`, `sync_specs`) is kept (see
   [MCP](#24-mcp-typed-surface-and-federation)).
4. **Settings go through seams.** App settings are exposed through seams.
   Values a plugin needs set securely live in a plugin-scoped protected store
   that only that plugin can use and that never returns them to clients (see
   [Settings](#4-settings-app-settings-and-plugin-private-values)).

### How the 1,049 operations are counted

| Source | Operations |
|---|---|
| Hand-written `#[orca::tool]` functions across the 28 plugins with tools | 294 |
| `orca::object(table)!` / `#[orca::object(table(...))]` endpoint CRUD (list, detail, create, update, delete), generated in almost every plugin | 109 |
| proxmox `build.rs` api-surface table generated from `specs/proxmox.openapi.json` (one tool per PVE operation) | 646 |
| **Total** | **1,049** |

### Disposition totals

| Disposition | Tools | Meaning |
|---|---|---|
| M: maps to a seam verb | 606 | The plugin implements the verb. |
| C: covered by an existing core verb | 246 | Core already has the verb or the policy. |
| P: provider-specific | 178 | A typed capability variant on a seam, never a free command. |
| D: dead or duplicate | 19 | Deleted. |

### Tools absorbed per seam

| Seam | Tools | Seam | Tools |
|---|---|---|---|
| network (router, firewall, DHCP, NAT, SDN, interfaces, UniFi) | 175 | cert | 24 |
| **workload** (VM, LXC, Docker, Podman, Apple containers, cloud; stacks are groups) | 148 | acquire | 17 |
| instance (endpoint registry, core-only) | 132 | logs and metrics | 17 |
| storage (disks, pools, shares, mounts, replication, buckets, object clusters) | 123 | dns | 14 |
| host | 68 | task | 10 |
| backup | 41 | account | 9 |
| identity | 40 | download | 9 |
| cluster | 37 | proxy | 8 |
| library | 37 | schedule (core) | 7 |
| notify | 32 | topology, template, deploy_target, security, model, federation, web, agents, system.power (existing core) | 24 |
| health (findings and remediation, core-owned checks) | 30 | settings | 4 |
| service | 24 | home | 4 |
| deleted outright (no seam) | 15 | | |

Counts are what each seam absorbs from today's tools. They undercount the UI
value of seams such as `account`, `home` and `cost`, where the gap is that
nothing implements the seam yet. `cost` absorbs no tools because no tool
reports cost today.

## Shape every seam shares

Every seam is one trait in core, one registry, one FFI proxy, and one generated
CLI/REST/MCP surface, following the `service`/`storage`/`route` registries. Six
rules apply to all of them.

1. **A small verb enum per seam.** Each verb is a variant that carries its typed
   args and returns a typed output. There are no free `kind`/`action` strings
   and no JSON-string payloads. Today's `UnitProvider` (`contract/src/unit.rs`)
   is the opposite: `UnitId.kind` is a free string,
   `CreateArgs.action`/`UpdateArgs.action` are free strings, and `payload` is a
   JSON string. That surface is what let 1,049 tools grow. It is removed as the
   typed seams land, and no generic unit layer replaces it.
2. **Capabilities are an enum, never bools.** A provider returns
   `Vec<Capability>` (or a typed `Capabilities` struct of enums). Core refuses an
   unsupported verb before dispatch and the UI hides it. Today's bool-heavy
   declarations (`account::KindCapabilities { set_secret, regenerate,
   rollback_secret, verify }`) become enums.
3. **Ids are UUIDs.** Every object a seam returns carries a core `Id` (uuidv7)
   and a provider-native key. Callers address by `Id`, and core routes to the
   owning provider and instance.
4. **Plan, then apply.** Every mutating verb has two phases: `plan(desired) ->
   Plan<Change>` reads current state and returns a typed diff, and `apply(plan)`
   executes exactly that plan, refusing it if the state hash moved. Core owns
   dry-run, the core plan, the backup-before-change, rollback, audit and
   step-up. A plugin implements `observe` and `write`; it never implements a
   dry-run flag. `contract::plan::ExecutionPlan` is the wire form, extended with
   a typed `Change` per seam instead of `target: String, action: String`.
5. **Findings carry their remediation.** Health is one core seam (below). A
   provider reports observations; core checks produce `Finding { kind:
   FindingKind, subject: Id, severity, evidence, remediation: Remediation }`,
   where `Remediation` names a seam verb plus args, a manual step, or a
   `MissingAccess`. Every `*.status`/`*.sync`, `*_check`/`*_repair` and
   `health`/`heal` pair across the plugins collapses into this.
6. **Roles derive from the verb class** (read < request < buy < manage <
   admin, per #535). There is no per-tool `role =`/`core_planned =`.

```rust
pub trait Seam {
    const ID: SeamId;
    type Verb: VerbSet;
    type Capability: Copy + Eq + JsonSchema;
}

pub enum VerbClass { Read, Request, Buy, Manage, Admin }

pub trait VerbSet: Serialize + DeserializeOwned + JsonSchema {
    type Output: Serialize + JsonSchema;
    fn class(&self) -> VerbClass;
    fn mutates(&self) -> bool;
    fn requires(&self) -> Option<Self::Capability>;
}
```

Every provider registration is `(seam, provider, instance)` with a typed
`Capabilities` value. A plugin registers on every seam it supports, with no
limit and no category: proxmox registers `workload` (as a deploy provider),
`host`, `cluster`, `storage`, `backup`, `network`, `identity`, `cert`,
`notify`, `logs` and `task`; lazylibrarian registers `library` and `acquire`.

---

## Seam catalog

### 1. Workload (one seam for VMs, LXCs, containers, stacks and cloud)

**User rule:** "VMs and LXCs and Docker, and Podman, and Apple containers: they
are treated AS THE SAME THINGS WITH DIFFERENCES PER SYSTEM. It's one concept."
And: "that same seam should apply to aws, gcp, linode, digital ocean,
cloudflare etc. we have a generic deployment strategy."

A **workload** is one typed thing with a UUID, one lifecycle and one spec. The
runtime it runs on is a provider. The differences between runtimes are typed
capabilities and a runtime-specific typed config section, all inside this one
seam. A compose stack is a **workload group** (a multi-workload spec), not a
separate concept.

#### Deployment model (binding; supersedes anything below that conflicts)

**Rule:** "we have a deploy, plugins define how they can be
deployed (bare metal, vm, lxc, docker, podman, apple container, cloud provider),
and orca facilitates … deployment plugins answer seams that they are initiated
against … NOTHING SHOULD KNOW OR CARE ABOUT WHERE IT IS GOING, IT SHOULD JUST
DEFINE HOW IT WOULD BE DEPLOYED TO THAT PLACE." This includes k8s.

Three roles, and nothing crosses them:

1. **orca core owns the generics.** Core defines typed, vendor-free deployment
   generics and never names a vendor:
   - `Artifact`: how something can be packaged. A closed set of generic kinds,
     for example `OciImage`, `VmImage`, `RootfsTemplate`, `HostPackage`
     (bare metal) and `FunctionBundle`. Each has a typed spec: image/ref,
     entrypoint, ports, volumes, env and secret refs, resources, health, users.
   - `Target`: where it can go (a system, a cluster, or a cloud account and
     region) with a UUID. It is opaque to the artifact.
   - `Deployment = Artifact + Target + overrides`, planned (`deploy.plan`
     returns a Plan) and applied (`PATCH /v1/activities/{id}`).
   - `DeployProvider`: the seam a deployment plugin implements.
2. **Deployment-provider plugins implement the generics.** Each one declares
   the artifact kinds it accepts and the target kinds it can place them on, as
   typed capabilities, and does the vendor work:
   - **docker** (Docker and Podman engines): an `OciImage` to a system;
   - **walrus** (the existing macOS workstation plugin,
     `argyle-labs/walrus`): an `OciImage` to a macOS system as an Apple
     container;
   - **proxmox:** `VmImage` and `RootfsTemplate` (or an `OciImage` via an OCI
     to LXC conversion) to a node;
   - **k8s:** an `OciImage` to a cluster;
   - **aws / gcp / digitalocean / linode / cloudflare:** whatever their targets
     support, e.g. `OciImage` to ECS/Cloud Run/App Platform/Containers,
     `VmImage` to EC2/Compute/Droplets, `FunctionBundle` to Lambda/Cloud
     Functions/Workers;
   - **bare metal:** a `HostPackage` to a system.
3. **App plugins only declare how they can be deployed.** audiobookshelf,
   plex, the arrs and the rest declare their artifacts and nothing else.
   Most declare one `OciImage`; LXC, Apple containers and cloud container
   targets derive from it, so the plugin writes it once. A plugin adds another
   artifact kind only when it genuinely needs one (e.g. a `VmImage`). An app
   plugin never names a target, runtime or vendor, and never calls a provider
   directly. It calls the core generic (`deploy.plan`).

orca facilitates. Given an app's declared artifacts and a chosen target, core
asks the registered providers which of them accept that artifact kind for that
target kind, picks one (or offers the choice), and builds one Plan. Any plugin
(e.g. service composition, #1602) gets its deployment done by calling the core
generic, never a provider.

Consequences for the model below:
- **No vendor enum in core.** `Runtime { ProxmoxVm, Docker, AwsEc2, … }` is
  replaced by provider-declared capability records: provider id, accepted
  artifact kinds, target kinds and typed capabilities. Adding a cloud is a new
  plugin, with no core change. The Model below follows this.
- **The workload is the deployed instance.** It stays one concept (one
  lifecycle: start, stop, update, delete, snapshot, exec, logs, …) regardless
  of provider. Its runtime-specific config is the provider's typed section, and
  the provider is chosen by capability matching, not by name.
- **One `OciImage` declaration should serve docker, podman, apple, LXC, k8s
  and cloud containers.** Providers that can't run OCI directly convert it or
  refuse it with a typed reason in the plan.

#### What exists today and what it collapses into

| Today | Where | Collapses into |
|---|---|---|
| the `workloads` resource over `UnitProvider` and `RuntimeAdapter` | `projects/containers/src/lib.rs`, `reconciler.rs` | `workload.List/Detail/Deploy/Update` |
| `workloads/{id}/exec`, `files`, `packages` over the `GuestExec` seam | `projects/system-lifecycle/src/guest_exec_provider.rs`, `contract/src/guest_exec.rs` | `workload.Exec`, `workload.File`, `host.Packages` |
| `workloads/{id}/devices`; `orca admin lxc-dev-passthrough` | `projects/system-lifecycle/src/lxc_dev.rs` | `workload.Configure { devices }` behind `Capability::DevicePassthrough` |
| `UnitProvider` kinds `vm`, `lxc` (proxmox) and `container` (docker, dockge) with free-string actions (`start`, `stop`, `provision`, `backup`, `restore`, `set_resources`, …) | `contract/src/unit.rs`, `proxmox/src/unit_provider.rs`, `docker`, `dockge` | the typed `workload` verbs; `UnitProvider`, `UnitId.kind` and the unit kinds are deleted and nothing replaces them |
| `DeployTarget` + `Runtime {Docker, Podman, Lxc, Vm}` + `TargetKind {Cli, Dockge, Compose, Proxmox, Quadlet}` | `projects/deploy-target/src/lib.rs` | `DeployProvider` capability records plus `Target` (below); no runtime or vendor enum survives in core |
| `RuntimeAdapter`, `WedgeRecoverer`, `ContainerRuntime` (container runtime adapters) | `projects/container-runtime`, `projects/containers`, `plugin-toolkit/src/mount_recover.rs` | one `DeployProvider` trait; wedge recovery becomes a health finding plus its remediation |
| Three backup paths: `ServiceBackend::backup` + `BackupMethod`, the `UnitProvider` `ACTION_BACKUP`, the `BackupProvider` seam | `service`, `contract::backup`, docker | `workload.Backup` delegating to the `backup` seam; `ACTION_BACKUP` goes with `UnitProvider` |
| none: compose stacks have no seam (dockge stack units ride `UnitProvider`, `TargetKind::Compose`/`Dockge`) | docker, dockge, deploy-target | `WorkloadGroup` + `workload.Group::*` |

#### Model

```rust
pub struct Workload {
    pub id: Id,
    pub name: String,
    pub provider: ProviderId,
    pub target: TargetId,
    pub group: Option<Id>,
    pub spec: WorkloadSpec,
    pub state: WorkloadState,
}

pub enum ArtifactKind { OciImage, VmImage, RootfsTemplate, HostPackage, FunctionBundle }

pub enum TargetKind { System, Cluster, CloudAccount }

pub struct DeployProviderRecord {
    pub provider: ProviderId,
    pub accepts: Vec<ArtifactKind>,
    pub places_on: Vec<TargetKind>,
    pub capabilities: Vec<WorkloadCapability>,
    pub config_schema: ProviderConfigSchema,
}

pub struct WorkloadSpec {
    pub artifact: Artifact,
    pub resources: Resources,
    pub mounts: Vec<MountSpec>,
    pub networks: Vec<NetworkAttachment>,
    pub routes: Routes,
    pub env: Vec<EnvVar>,
    pub secrets: Vec<SecretRef>,
    pub labels: Labels,
    pub health: Option<HealthCheck>,
    pub placement: Placement,
    pub provider_config: Option<ProviderConfig>,
}

pub enum Artifact {
    OciImage { reference: ImageRef, pin: Option<Digest> },
    VmImage { image: ArtifactRef },
    RootfsTemplate { template: TemplateId },
    HostPackage { package: PackageRef },
    FunctionBundle { bundle: ArtifactRef },
}

pub struct ProviderConfig {
    pub provider: ProviderId,
    pub section: TypedSection,
}

pub struct WorkloadGroup {
    pub id: Id,
    pub name: String,
    pub members: Vec<WorkloadSpec>,
    pub depends_on: Vec<(usize, usize)>,
    pub shared_networks: Vec<NetworkAttachment>,
    pub shared_volumes: Vec<VolumeSpec>,
}
```

`EnvVar` values are literals or `SecretRef`s. `MountSpec` is the storage
seam's type. `Routes` is `utils::route::Routes`. `Resources` absorbs
`SetResourcesPayload`.

Core names no runtime and no vendor. `ArtifactKind` and `TargetKind` are the
closed generic sets from the deployment model. A provider's runtime-specific
settings (QEMU or LXC options, OCI engine flags, Apple container options, a
cloud instance class) are a `TypedSection` whose schema the provider declares
in `config_schema` and core validates at plan time. Core matches a spec to the
providers whose record accepts its artifact kind for the target's kind and
carries the capabilities the spec needs; `Workload.provider` records the one
chosen.

#### Verbs

```rust
pub enum WorkloadVerb {
    List(WorkloadQuery),
    Detail { id: Id, view: View },
    Deploy(Plan<WorkloadSpec>),
    Update { id: Id, change: SpecChange },
    Power { id: Id, op: PowerOp },
    Delete { id: Id, data: DataDisposition },
    Snapshot { id: Id, op: SnapshotOp },
    Backup { id: Id, to: BackupTargetId },
    Restore { id: Id, from: ArtifactId },
    Migrate { id: Id, to: TargetId, mode: MigrateMode },
    Clone { id: Id, name: String, to: Option<TargetId> },
    Exec { id: Id, command: Command },
    File { id: Id, op: FileOp },
    Logs { id: Id, query: LogQuery },
    Console { id: Id, kind: ConsoleKind },
    Export { id: Id, format: ExportFormat },
    Adopt { scope: AdoptScope },
    Prune { target: TargetId, what: PruneSet },
    Group(GroupVerb),
}

pub enum View { Redacted, Raw }
pub enum PowerOp { Start, Stop, Shutdown, Restart, Suspend, Resume, Reset }
pub enum SnapshotOp { List, Create { name: String }, Rollback { name: String }, Delete { name: String } }
pub enum MigrateMode { Live, Offline, Rebuild }
pub enum FileOp { Read { path: GuestPath }, Write { path: GuestPath, body: ArtifactRef } }
pub enum ConsoleKind { Serial, Vnc, Spice, Tty }
pub enum ExportFormat { Compose, Spec }
pub enum AdoptScope { All, Workload { native: String } }
pub enum GroupVerb {
    List, Detail { id: Id }, Deploy(Plan<WorkloadGroup>),
    Pin { id: Id }, PullPinned { id: Id },
    VolumeExport { id: Id }, VolumeImport { id: Id, from: ArtifactRef },
    Images { id: Id },
}
```

`Update.change` covers resources (the old `set_resources` and `guest.disk.grow`),
config, labels and tags (`guest.label.apply`), image bump, and excludes. `View::Raw`
is admin-class and is the one place raw config (cloud-init secrets, real env) is
returned. It replaces `guest.config_raw` and `container_inspect_raw`.

#### Capabilities

```rust
pub enum WorkloadCapability {
    LiveMigrate, OfflineMigrate, CrossHostMove,
    Snapshots, SnapshotWithMemory, Clone, Templates,
    DevicePassthrough, GpuPassthrough,
    Privileged, Unprivileged, Rootless, IdMappedMounts,
    MultiWorkloadGroup, HealthChecks, ImagePinning,
    Console(ConsoleKind), FileRead, FileWrite, Exec,
    HotResize, DiskGrow,
    ScaleToZero, Autoscale, Edge, Regions, ManagedVolumes, Serverless,
}
```

What each provider declares today's runtimes would support (the columns are
provider records, not core enum variants):

| Capability | proxmox (VM) | proxmox (LXC) | docker (Docker) | docker (Podman) | walrus (Apple containers) | Cloud plugins (typical) |
|---|---|---|---|---|---|---|
| LiveMigrate | yes | no (restart migrate) | no | no | no | provider-specific |
| CrossHostMove (core composite) | yes | yes | yes | yes | yes | region move |
| Snapshots | yes | yes | no | no (checkpoint optional) | no | EC2/droplet yes, serverless no |
| DevicePassthrough | PCI/USB | dev nodes | `--device` | `--device` | no | no |
| Privileged / Unprivileged | n/a | both | both | both | n/a | no |
| Rootless | n/a | n/a | optional | yes | yes | n/a |
| MultiWorkloadGroup | no | no | compose | compose/pods/quadlet | no | ECS task, App Platform, Workers bindings |
| Console | Vnc/Spice/Serial | Tty | Tty | Tty | Tty | serial on VMs only |
| ScaleToZero / Serverless | no | no | no | no | no | Lambda, Cloud Run, Workers |

Core composites built only from these verbs: `stack.move` (pin, volume export,
power stop, volume import, deploy, wait healthy, finish), same-host relocate,
`update-with-backup` (`guest.update`), the guest standard, label policy,
migration-plan, bulk power (`startall`/`stopall`/`suspendall`/`migrateall`),
and "wait until healthy". All of these exist in plugins today and move to core.

#### Plan/apply and remediation

`Deploy` and `Update` plan against the target: capacity and over-allocation
(proxmox `overallocation.rs`), mount host-path rules, idmap and bind-mount
legality (proxmox `bind_mounts.rs`, `fd_tree`), and image digests. Apply runs
backup-before-change for stateful workloads, then the runtime write, then
health-wait, with rollback to the snapshot or backup on failure. Findings this
seam's checks raise: `StaleNetworkMount`, `CgroupDelegationMissing`,
`DataRootPressure`, `ImageUpdateAvailable`, `UnmanagedWorkload` (labels),
`NoHealthcheck`, `ThinDiscardOff`, `GuestStandardMissing`, `LabelMissing`, and
`Wedged`. Each one names the workload verb that fixes it.

#### Targets and the generic deployment strategy

A deployment is **a spec plus a target, realized by a provider**.

```rust
pub enum Target {
    System { system: Id },
    Cluster { cluster: Id, node: Option<Id> },
    Cloud { account: AccountRef, region: Region, tier: Option<PricingTier> },
}
```

A target never names a runtime; the provider is chosen by capability matching
against it. `ServiceSpec.placement` (#1602) is a `Target` plus `WorkloadSpec`.
Placing audiobookshelf on a proxmox LXC, on a docker host, or on Cloud Run goes
through the same flow: build the spec, resolve the target, match providers,
plan, then apply in one composite plan with routes, shares and accounts.

#### Cloud providers

Cloud plugins are deploy providers of the same seam, one plugin per cloud. They
are not a second deployment API. The offerings below are what each plugin
declares in its provider record; none of them is a core enum variant.

| Plugin | Offerings it declares | Capabilities that differ | Routes realized | Storage and backup |
|---|---|---|---|---|
| aws | EC2 (`VmImage`), ECS/Fargate (`OciImage`), Lambda (`FunctionBundle`) | Serverless, ScaleToZero (Lambda), Autoscale, Regions, ManagedVolumes (EBS/EFS), Snapshots (EC2) | ALB/NLB, Route 53 | EBS snapshots, S3 buckets via the storage seam |
| gcp | Compute Engine (`VmImage`), Cloud Run (`OciImage`), Cloud Functions (`FunctionBundle`) | ScaleToZero (Cloud Run), Regions, ManagedVolumes | Cloud Load Balancing, Cloud DNS | PD snapshots, GCS buckets |
| linode | Instances (`VmImage`) | Regions, Snapshots (backups), ManagedVolumes | NodeBalancer, Linode DNS | Block storage, Object Storage |
| digitalocean | Droplets (`VmImage`), App Platform (`OciImage`) | Regions, Snapshots, MultiWorkloadGroup (App) | DO Load Balancer, DO DNS | Volumes, Spaces |
| cloudflare | Workers and Pages (`FunctionBundle`), Containers (`OciImage`) | Edge, Serverless, ScaleToZero, MultiWorkloadGroup (bindings) | Cloudflare DNS, Workers routes, Tunnel | R2 buckets, D1/KV as typed `ManagedVolumes` kinds |

Rules:
- Cloud credentials are `account`/`secrets` refs (`AccountRef`). They never sit
  on the spec.
- Each cloud plugin's `ProviderConfig` section is typed (instance type,
  memory/CPU class, concurrency, min/max instances, compatibility date for
  Workers). It is not a free map.
- Pricing tier and region are typed fields of `Target::Cloud`. Every cloud
  plugin implements the `cost` seam, so a plan carries its estimated cost and a
  plan to scale up says how much it adds (see [Cost](#23-cost)).
- Route realization extends to cloud load balancers and cloud DNS through the
  same `RouteRealizer` registry, opted in per route (public exposure stays an
  explicit opt-in per [[never-public-internet-one-fqdn-all-paths]]).
- ronin prod runs on Cloudflare, never on our hardware
  ([[ronin-prod-never-on-own-hardware]]). This seam is how orca manages that
  deployment: `Target::Cloud { account: cloudflare/ronin, region }`, with the
  cloudflare plugin chosen because it accepts ronin's `FunctionBundle` and
  `OciImage` artifacts, routes realized by Cloudflare DNS, and R2 buckets by
  the storage seam.

**What exists today:** no cloud deploy provider exists as a plugin. The
`s3` plugin (a generic S3 `StorageBackend`) and `garage` (self-hosted S3) cover
object storage only. Cloudflare appears in core only as a planned public-DNS
`RouteRealizer` (`contract::route`) and in caddy as an ACME DNS-challenge
provider. `tailscale` exists for tailnet routes. `walrus` exists as the macOS
workstation plugin and today registers only diagnostics checks (Homebrew,
casks, Node, disk cleanup, Spotlight, launchd, power); it does not run Apple
containers yet.

**Missing:** a `cloudflare` plugin (Workers, Pages, Containers, DNS, R2,
Tunnel; first, because ronin needs it), then `aws`, `gcp`, `linode` and
`digitalocean` plugins. Apple containers are added to `walrus`, which
implements `DeployProvider` for them (an `OciImage` on a macOS system through
the `container` CLI); there is no separate Apple plugin.

### 2. Instance (endpoint registry, core-only)

Every plugin registers upstream instances the same way, so the 109 generated
endpoint CRUD tools plus docker runtimes, caddy, pbs, ollama and mcp
hand-written CRUD (132 tools in all) become one core registry. The plugin
declares a typed connection schema: routes, auth scheme, and secret refs.

- Verbs: `List`, `Detail`, `Register`, `Update`, `Remove`, `Verify`,
  `Bootstrap`, `Adopt`.
- Capabilities: `LeastPrivilegeBootstrap` (proxmox `access_bootstrap`),
  `PrivilegeProbe` (opnsense `privileges`, proxmox `access_coverage`), and
  `RefusalHints` (proxmox `upstream_remediation` becomes a declarative
  refusal-to-grant table on the descriptor that core consults; it is not a tool).
- Plan/apply: `Register`/`Update` validate everything before the first write,
  write secrets first, and roll back the row on failure (pbs `update` does this
  by hand today).
- Remediation: `Verify` returns `MissingAccess` with the exact grant.
- Core already has `service.instance.*` and `service.instance.endpoint.*`.
  This seam is that registry, made the only one; `orca::object(table)!` is
  deleted.

### 3. Service (lifecycle and composition)

`ServiceBackend` (`projects/service`) stays the unit of composition (#1602).
Its deploy path becomes `workload.Deploy`.

- Verbs: `List`, `Detail`, `Deploy { placement: Target }`, `Upgrade { channel }`,
  `Restart`, `Status`, `Backup`, `Restore`, `Configure(Plan<ServiceSpec>)`,
  `Remove`.
- `ServiceSpec` sections, each realized by a seam: `placement` (workload),
  `routes` (route realizers: dns, proxy, network reservation, tailnet),
  `shares` (storage), `users` (account), `backup` (backup), `notify`,
  `settings`. One composite plan crosses all providers and applies
  transactionally with whole-set rollback.
- Capabilities: `ServiceCapability` (exists) loses `Deploy` (implied by having
  a `WorkloadSpec`) and gains `Upgrade`, `Restart` and `Channel(ReleaseChannel)`.
- `Status` returns a typed `ServiceStatus { version, health, info }`.
  `server_info`, immich `status` and navidrome `server_info` map here.
- Absorbs 24 tools: install/update/upgrade/backup/restore/restart for plex,
  jellyfin, homeassistant, ntfy and the docker engine.

### 4. Settings (app settings and plugin-private values)

App settings are exposed through seams. There are two kinds, and they never
mix.

**App settings (typed configuration drift).** Some app settings are not users,
routes or storage: daemon registries, Mylar form settings, Caddy persistence.
They become typed sections.

- Verbs: `Observe { section }`, `Plan { desired }`, `Apply(Plan)`.
- `SettingsSection` is an enum declared per provider family. Values are typed
  structs (`EngineRegistries { mirrors, insecure }`, `ProxyPersistence(bool)`,
  `AppSettings(Mylar3Settings)`). There is no free key/value map.
- Core holds the desired value in config, diffs it, and raises
  `Finding::SettingsDrift`.

**Plugin-private values (protected store).** When a plugin needs arbitrary
values set securely (an upstream API key it alone uses, a pairing token, a
webhook secret), that is a seam too: a plugin-scoped protected store.

- Verbs: `Private::{List, Set, Clear}`. `List` returns key names, set/unset
  state and last-set time only. No verb returns a value.
- Scope: values are keyed by `(plugin, instance, key)`. Core hands a value only
  to the owning plugin's process, at call time. No other plugin, no client
  (CLI, REST, MCP, peacock) and no log ever receives it.
- The plugin declares each key it accepts with a typed schema (name, kind,
  required, description), so `Set` is validated and the UI can draw a
  write-only field for it.
- Storage is the core secrets store; the protected store is a scoped view onto
  it, not a second secrets system.
- `Set` and `Clear` are `manage` class; a missing required key is a
  `MissingPrivateValue` finding whose remediation is `Private::Set`.

### 5. Health (findings and remediation)

This is the one way to detect and fix. It replaces every status/sync,
check/repair and health/heal pair.

- Provider side: `observe(check) -> Observation` (typed per `CheckKind`), plus
  `upstream_findings()` for apps that report their own (HA repairs, SABnzbd
  warnings).
- Core side: the check logic and the remediation ladder (plex `heal`), with
  `Probe { subject, checks }` and `Remediate { finding }`.
- `FindingKind` is a closed enum, grown as seams land: `MountInactive`,
  `StaleNetworkMount`, `LibraryRootUnmounted`, `IncompleteOnNetwork`,
  `TunnelStale`, `PresenceStale`, `MemoryPressure`, `TranscodeFallback`,
  `DatastoreUnreachable`, `Quorum`, `BackupStale`, `SettingsDrift`,
  `StuckGrab`, `PackageRepoBroken`, `SecurityExposure`, `ThinDiscardOff`,
  `CgroupDelegationMissing`, `DataRootPressure`, `VoiceNameAmbiguous`,
  `ReplicaIncomplete`, `StaleMultipart`, `FlowCollectionOff`, and others.
- Every finding names its `Remediation`, which is a seam verb call or a typed
  manual step. Remediations run through plan/apply like any other change.
- `SecurityScanner` (exists) feeds `SecurityExposure` findings (plex
  `security_audit`/`security_harden`).

### 6. Account (users and accounts in an app)

`AccountProvider` (`contract/src/account.rs`) exists with `AccountKind
{OsUser, AppUser, ApiKey, ServiceToken, SshKey}`, but **no plugin implements
it**. Audiobookshelf, Plex, Jellyfin, Komga, Navidrome, Immich, Calibre-Web,
Home Assistant, PBS and Garage all have app users or keys.

- Verbs: `List { kind }`, `Detail`, `Create { kind, principal, grants }`,
  `Update`, `Delete`, `SetSecret`, `Rotate`, `Verify`, `Grant { scope, level }`,
  `Revoke`, and `Consumers`/`ApplyConsumer` (exist).
- Typed `Grant { scope: GrantScope, level: AccessLevel }` with `GrantScope ::=
  Library(Id) | Bucket(Id) | Namespace(Id) | Datastore(Id) | Instance` and
  `AccessLevel ::= Read | Request | Write | Owner | Admin`. Garage
  `bucket.allow`/`deny` and PBS `host.enroll` ACLs become grants.
- Capabilities: enum `AccountCapability { SetSecret, Rotate, RollbackSecret,
  Verify, Grants, ImportExisting, SsoLink }`, which replaces `KindCapabilities`'
  four bools.
- Plan/apply: core is the source of record for principals (`identities::users`).
  The app is reconciled level-triggered to match it, and the plan shows
  create/disable/grant deltas per app.
- Remediation: `AccountDrift` (an app user without an orca principal, or
  missing grants).

### 7. Identity (SSO, realms, MFA, authorization)

Hydra is the fleet OIDC provider; orca's user store is the only store. This
seam drives apps that hold their own realm or ACL model.

- Verbs: `Realm::{List, Upsert, Delete, Sync}`, `Principal::{List, Detail}`,
  `Group::*`, `Role::*`, `Acl::{List, Set}`, `Mfa::{List, Enroll, Remove}`,
  `SsoClient::{Register, Rotate}`.
- Capabilities: `OidcRealm`, `LdapRealm`, `Acls`, `Roles`, `Mfa(MfaKind)`,
  `ForwardAuth`.
- Absorbs proxmox `access/*` (40 ops). Ticket, password and VNC-ticket
  plumbing is deleted (core auth owns sessions).

### 8. Library (media libraries, items, scan, metadata, series)

This merges the overlapping media seams in `projects/media`: `MediaBackend`
(list/search/library_add/remove/fix_match/units/rescan), `LibraryServer`
(scan/collection_get/set/metadata_get/set/library_state) and `SeriesManager`.
That is three ways to do one thing today.

- Verbs: `Libraries`, `Items(ItemQuery)`, `Item { id }`, `Lookup { by:
  Identity | ContentHash }`, `Scan { scope: Scope }` (returns `TaskRef`),
  `Metadata { id, kind }`, `SetMetadata(Plan<MetadataPatch>)`, `Match { id,
  provider, dry }`, `DeleteItem { id, files: FileDisposition }`, `Collections
  { kind: CollectionKind }`, `SetCollection(Plan<Collection>)`, `Sessions`,
  `Url`, `Credentials { user }`.
- `CollectionKind ::= Series | ReadList | Author | Playlist | Collection`.
- Capabilities: `MediaCapability` (exists), extended with `PruneEmptyCollections`
  (ABS has no series delete), `LockedFields` (Komga), `ContentHashLookup`
  (Immich), `RewritePaths` (Plex storage repair), and `Sessions`.
- Core owns series audit, gap math, numbering audit, dedupe selection, format
  parity, scan-status polling, and transcode classification. Today these live in
  audiobookshelf (`gaps.rs`, `audit.rs`), komga, lazylibrarian, plex and
  jellyfin.
- Plan/apply: metadata and collection edits diff against current state. A
  delete with `files: Delete` is admin plus `core_planned`.
- Providers: audiobookshelf, plex, jellyfin, komga, navidrome, immich,
  calibre-web, lazylibrarian and libation. LazyLibrarian and Libation also
  implement `acquire`.

### 9. Acquire (wanted, search, queue, import, snatched)

This merges `Requester` and `SeriesManager`.

- Verbs: `Monitored { kind }`, `Monitor { identity }` (series add), `Unmonitor`,
  `Wanted`, `Want { scope: Item | Series | All }`, `Unwant` (skip), `Search {
  scope }`, `Queue`, `History` (snatched), `Blocklist { release }`, `Import {
  from: Option<Path> }`, `Rescan`, `Status { identity }`.
- Capabilities: `Protocol(Torrent | Usenet | Store)`, `SeriesMonitoring`,
  `Formats(Vec<Format>)` (ebook plus audiobook in LazyLibrarian), and `Purchased`
  (libation and librofm as sources).
- Core owns snatched reconciliation (acquire `History` joined with download
  `History`), stuck-grab resolution, series audit, and the pacing/deadline
  drivers that grew in mylar3.
- Providers: mylar3, lazylibrarian and libation (`Purchased`). LazyLibrarian
  and Libation also implement `library`.

### 10. Download (download clients)

- Verbs: `Queue`, `History`, `Item::{Pause, Resume, Remove, Retry}`,
  `Category::{List, Upsert, Delete}`, `Paths` / `SetPaths(Plan<DownloadPaths>)`,
  `Ports` / `SetPorts`, `Server::{List, Update}`, `Warnings`.
- Capabilities: `Protocol`, `UsenetServers`, `ListenPort`, `AnnouncePort`,
  `TempPath`.
- Core aligns `SetPorts` with `vpn.PortForward` (qBittorrent's port sync with
  the PIA forwarded port is a cross-seam composite). `IncompleteOnNetwork` and
  connection-limit drift are health findings.
- `acquisition::DownloadClient` (exists, as data only) becomes this seam's
  registration.

### 11. Host and cluster

**Host**
- Verbs: `List`, `Detail`, `Facts` (`HostFactsProvider` exists), `Pressure`
  (memory/CPU/IO), `Settings::{Dns, Hosts, Time}`, `Packages::{List, Refresh,
  Upgrade}` (the packages primitive, `docs/planned/packages-primitive.md`),
  `Unit::{List, Restart}` (systemd/OpenRC), `Device::{List, Map}`,
  `Console::Open`, `Power` (`system.power` exists).
- Capabilities: `Passthrough`, `Console(ConsoleKind)`, `Subscription`.

**Cluster**
- Verbs: `Status`, `Members`, `Join`, `Leave`, `Options`, `Ha::{Resources,
  Groups, Rules, Status}`.
- Capabilities: `Quorum`, `Ha`, `Ceph`.
- `ClusterRoster` (exists) is the read side.

### 12. Storage

`StorageBackend` (exists) plus `ReplicationStatusProvider` (exists) plus
`GuestMountApplier` (exists), widened.

- Verbs:
  - `Disk::{List, Smart, Wipe, Init}`;
  - `Pool::{List, Detail, Create, Delete, SetDiscard}` (LVM, LVM-thin, ZFS,
    dir, Ceph);
  - `Content::{List, Delete}`;
  - `Share::*` and `Export::*` (exist);
  - `Mount::{List, Detail, Update, OrderBefore, Probe { Writable | Live }}`
    (core `PATCH /v1/shares/{id}` placements exist);
  - `Replication::{List, Upsert, Run, Status}`;
  - `Bucket::{List, Detail, Create, Update, Delete, SetLifecycle, AbortUploads}`;
  - `Cluster::{Status, Layout, SetLayout}`.
- Capabilities: `StorageCapability` (exists) plus `Buckets`, `Lifecycle`,
  `ObjectLayout`, `Ceph`, `ThinProvisioning`, `Replication(ReplicationKind)`.
- Plan/apply: pool and disk writes are admin plus step-up. `Wipe` requires a
  typed confirmation of the disk serial.
- Findings: `MountInactive`, `StaleNetworkMount`, `ThinDiscardOff`,
  `PoolPressure`, `ReplicaIncomplete`, `Quorum`.

### 13. Backup and restore

Today there are four backup trait families: system `BackupProvider` +
`BackupTargetProvider`, toolkit `BackupKindPlugin` + `BackupTargetPlugin`,
service `BackupMethod`, and unit `ACTION_BACKUP`. They collapse into one.

- Verbs: `Datastore::{List, Detail}`, `Namespace::{List, Create, Delete}`,
  `Group::{List, Delete}`, `Snapshot::{List, Detail, Delete, Protect}`, `Job::{List,
  Upsert, Delete, Run}` with `JobKind ::= Scheduled | Verify | Sync | Prune`,
  `Verify`, `Prune { policy }`, `Gc::{Status, Run}`, `Coverage` (what is backed
  up, how, and where), `Restore`, and `SetExcludes` (capability `FileExcludes`).
- Capabilities: `Dedup`, `Namespaces`, `Verify`, `Sync`, `Gc`, `FileExcludes`,
  `NativeAppBackups` (Home Assistant).
- Core owns retention policy (keep-last-10 fleet default), checksum verification
  ([[every-backup-has-checksum-validation]]), freshness checks, interrupted-restore
  settlement (pbs `config_recover`), and enrolment composites.

### 14. Network (router, firewall, DHCP, NAT, overlays, inventory)

- Verbs: `Reservation::{List, Upsert, Delete}`, `Forward::{List, Upsert,
  Delete}`, `Firewall::{Rule, Alias, IpSet, Group, Options}::{List, Upsert,
  Delete}`, `StaticRoute::*`, `Interface::{List, Upsert, Delete, Apply}`,
  `Overlay::{Zone, Vnet, Subnet, Ipam}::*`, `Site::List`, `Device::List`,
  `Client::List`, `Flow::{Status, Enable}`.
- Capabilities: `Dhcp`, `Nat`, `Firewall(FirewallScope)`, `Overlay`, `Sites`,
  `Flows`, `Vlan`.
- Route realization: reservations and forwards realize `lan_v4`/`lan_v6` and
  public routes through `RouteRealizer`. Like providers (OPNsense, OpenWrt,
  MikroTik, UniFi) migrate through export, plan (with a capability-mismatch
  report), then import ([[route-is-the-common-network-interface]]).
- Apply includes the provider's "reconfigure/apply staged" step. That is why
  opnsense `reconfigure` and caddy `reload` are deleted as tools.

### 15. VPN

`VpnProvider` (session, port_forward) and `TunnelProvider` (list, apply,
port_alias_set) exist.
- Verbs: `Tunnel::{List, Restart}`, `PortForward`, `Session`.
- Findings: `TunnelStale`, with remediation `Tunnel::Restart`.

### 16. DNS

- Verbs: `Record::{List, Upsert, Delete}`, `Upstream::{List, Upsert, Delete}`,
  `Resolver::{Detail, Update}`, `Status`.
- Capabilities: `Rewrites`, `HostOverrides`, `DoT`, `DoH`, `SplitHorizon`,
  `Public` (Cloudflare and cloud DNS).
- Realizes the `fqdn` and `public_fqdn` routes. The duplicate-permitting
  AdGuard `rewrite.add` is deleted; `Upsert` is the only write.

### 17. Proxy (reverse proxy)

- Verbs: `Route::{List, Upsert, Delete}`, `Config { view }`, `Status`, and `Adopt`
  (capability `Adoptable`).
- Realizes `fqdn` routes toward a `RealizeTarget`. Caddy and Traefik are the
  providers.
- Apply uses the provider's optimistic concurrency (Caddy `If-Match`) inside the
  adapter.

### 18. Certificates

- Verbs: `List`, `Ensure { names }`, `Renew`, `Account::{List, Upsert}`,
  `Challenge::{List, Upsert}` (ACME DNS plugins).
- Providers: caddy (`tls.ensure`), proxmox ACME and node certificates, core
  `pki` (exists).
- Finding: `CertExpiring`.

### 19. Notifications

`NotifyProvider` + `Backend::emit` (exist).
- Verbs: `Target::{List, Upsert, Delete}`, `Matcher::*`, `Send` (core
  `notify.send` is the only send).
- PVE `cluster/notifications` maps here as a notification source and target.
  ntfy `send` (which bypasses routing) is deleted.

### 20. Models (AI backends)

`ModelBackend` (exists; the `models` resource exists, with backend reachability in its `health`).
- Verbs: `List`, `Pull`, `Delete`, `Status { loaded }`.
- Capabilities: `Tools`, `Local`, `Gpu(GpuKind)`, `Embeddings`.
- Providers: ollama, lmstudio, whisper-ai.

### 21. Home automation

These are the facets from #535.
- Verbs: `Entity::{List, Detail}`, `Area::List`, `Command(FacetCommand)` with
  `FacetCommand ::= Light(LightCmd) | Switch(OnOff) | Cover(CoverCmd) |
  Climate(ClimateCmd) | Media(MediaCmd { device, op })`,
  `Automation::{List, Trigger, Enable, Disable}`, `Subscribe` (push, not poll).
- The free `homeassistant.service` call becomes typed facet commands. Voice-name
  audit is a core check over `Entity::List`.
- Converges with library `Url` for `play(media_unit, device)`.

### 22. Logs, metrics and tasks

- **logs**: `Query(LogQuery { source: Journal | Syslog | App | Workload(Id) |
  Task(Id), since, until, lines, grep })` and `Metrics::{Series, Export}`.
  Absorbs proxmox `host_logs`, journal, syslog, rrd; mylar3 `logs`; workload
  logs.
- **task**: `List`, `Detail` (status plus log), `Cancel`. Every long-running
  upstream op (scan, GC, sync, verify, vzdump) returns `TaskRef`. Core owns the
  wait and poll.

### 23. Cost

Cost is a seam so every deployment, service and the fleet as a whole shows what
it costs, before and after it runs.

- Verbs:
  - `Estimate(Plan)`: the expected cost of a plan, computed at plan time. Every
    `deploy.plan` and `service.Configure` plan that touches a cost provider
    carries it, so a plan shows what it adds or removes per month.
  - `Actual { scope, period }`: measured cost for a closed or current month,
    from the provider's billing data (for example Lambda invocations and
    duration, EC2 hours, R2 storage and operations).
  - `Forecast { scope, horizon }`: projected cost from the actuals to date and
    the current plan.
- `CostScope ::= Deployment(Id) | Service(Id) | Account(AccountRef) | Fleet`.
  Core attributes provider line items to deployments by the labels and ids it
  applied at deploy time, then rolls deployments up to services and the fleet.
- `Money { amount, currency }` and a typed `CostBreakdown` of line items
  (compute, storage, egress, requests, other). No free strings.
- Capabilities: `PlanEstimate`, `MeasuredActuals`, `Forecast`, `Granularity(
  Daily | Monthly)`.
- Providers: every cloud plugin (aws, gcp, linode, digitalocean, cloudflare).
  A self-hosted provider may implement it for power or amortized hardware, but
  is not required to.
- Findings: `CostOverForecast`, `CostUnattributed` (billing items core cannot
  tie to a deployment), with remediations naming the deployment to inspect or
  the label to apply.
- UI: cost appears on each deployment, on each service (the sum of its
  deployments), and fleet-wide, month to month.

### 24. MCP (typed surface and federation)

orca has two MCP concepts and keeps both.

1. **orca's own typed MCP.** Generated from the seam verb enums, exactly like
   the REST API and CLI. Every typed verb is on all three surfaces with the
   same args, output and role.
2. **Federated external MCP servers.** orca registers arbitrary external MCP
   servers and exposes their tools. Those tools are untyped by nature: their
   schemas come from the remote server. The mcp plugin implements this as the
   `federation` seam: `Server::{List, Detail, Register, Remove}` (through the
   instance registry), `Sync` (today's `sync_specs`) and `Invoke` (today's
   `run`). The McpFederation registry is planned in `CAPABILITY-REGISTRIES.md`.

Federation is not a bespoke-tool escape hatch for orca plugins. An orca plugin
reaches clients through typed seams; federation exists for MCP servers orca
does not own.

### Existing core seams that already cover tools

These seams exist, and their registration is the only surface: `TopologyCollector` (`collect_claims`), `ClusterRoster`
(`list_clusters`), `HostFactsProvider` (`get_facts`), `WebProvider` (peacock
`render`), `AgentProvider` (agents `install`), `TemplateKindProvider`,
`SecurityScanner`, `systems/{id}/power`, and `systems/{id}/schedules`.

---

## Mapping of every plugin operation

Legend: **M** maps to a seam verb, **C** is covered by an existing core verb or
policy **P** is provider-specific and becomes a typed capability, **D** is dead or
a duplicate. No operation in these tables is callable. Rows that bundle generated endpoint CRUD
show their tool count in parentheses. Former `guest`, `container` and `stack`
targets are all on the one `workload` seam.

Each plugin heading lists every seam the plugin implements, including seams no
operation maps to. The `instance` registry is core-only: every plugin with
an upstream declares its connection schema there, so it is not repeated per
plugin. Every app plugin also declares its deploy artifacts (usually one
`OciImage`) per the deployment model; that is a declaration, not a provider
role, and is not repeated either.

### Seams implemented per plugin

| Plugin | Seams implemented |
|---|---|
| proxmox | workload (deploy provider: `VmImage`, `RootfsTemplate`, `OciImage` via conversion), host, cluster, storage, backup, network, identity, cert, notify, logs, task |
| docker | workload (deploy provider: `OciImage` on Docker and Podman engines; groups), service (engine), settings, storage (mounts), health observations |
| dockge | workload (groups) |
| walrus | workload (deploy provider: `OciImage` as Apple containers), host (macOS facts and packages), health (diagnostics findings) |
| pbs | backup, account, task, health observations |
| opnsense | network, dns, vpn, health observations |
| garage | storage (buckets, object cluster), account, health observations |
| homeassistant | home, backup, storage (mounts), service, health (upstream repairs), account |
| plex | service, library, account, health observations, security |
| jellyfin | service, library, account, health observations |
| mylar3 | acquire, settings, logs, health observations |
| caddy | proxy, cert, settings |
| audiobookshelf | library, account |
| lazylibrarian | library, acquire |
| libation | library, acquire (purchased source) |
| komga | library, account |
| adguard | dns |
| sabnzbd | download, health (upstream warnings) |
| qbittorrent | download, health observations |
| navidrome | service, library, account, task |
| immich | service, library, account |
| calibre-web | library, account |
| unifi | network |
| syncthing | storage (replication) |
| ntfy | notify, service |
| ollama | model |
| lmstudio | model |
| whisper-ai | model |
| mcp | federation |
| s3 | storage (buckets) |
| traefik | proxy |
| mikrotik | network |
| tailscale | network (tailnet routes) |
| hydra | identity |
| peacock | web |
| agents | agents |
| aws, gcp, linode, digitalocean, cloudflare (new) | workload (deploy provider), cost, dns, storage (buckets and volumes), route realizers (cloud load balancers) |

Rows for plugins with no mapped operations (lmstudio, whisper-ai, s3, traefik,
mikrotik, tailscale, hydra) come from the seams this document already assigns
them. walrus's `host` and `health` rows reflect its existing diagnostics
checks.

### proxmox (684)

Seams: workload, host, cluster, storage, backup, network, identity, cert,
notify, logs, task, health observations.

Hand-written tools and endpoint CRUD:

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `access_bootstrap` | M | instance | Bootstrap | mint least-privilege runtime token |
| `access_coverage` | M | instance | Verify | returns typed MissingAccess remediation |
| `upstream_remediation` | P | instance | cap RefusalHints | declarative refusal->grant table on the descriptor; not a tool |
| `action` | M | workload | Power |  |
| `backup_job.list` | M | backup | Job::List | kind=Scheduled |
| `backup_job.upsert` | M | backup | Job::Upsert |  |
| `backup_job.delete` | M | backup | Job::Delete |  |
| `cluster_status` | M | cluster | Status |  |
| `cluster_list` | C | cluster | Status (fan-out) | core fans out over instances |
| `list_clusters` | C | cluster | ClusterRoster op | already a seam op; drop the tool face |
| `collect_claims` | C | topology | TopologyCollector op | already a seam op; drop the tool face |
| `get_facts` | C | host | HostFactsProvider op | already a seam op; drop the tool face |
| `deploy_target_upsert` | C | deploy_target | core registry | deploy-target config is core-owned |
| `deploy_target_list` | C | deploy_target | core registry |  |
| `deploy_target_delete` | C | deploy_target | core registry |  |
| `guest.config` | M | workload | Config{view=Redacted} |  |
| `guest.config_raw` | M | workload | Config{view=Raw} | admin-only enum variant, not a second tool |
| `guest.disk.grow` | M | workload | Update{resources.disk_gib} | capability DiskGrow |
| `guest.file_pull` | M | workload | File::Read | pairs with existing guest.write_file |
| `guest.label.audit` | M | health | Probe{check=GuestLabels} | core check over workload.List |
| `guest.label.apply` | M | workload | SetLabels |  |
| `guest.migration.plan` | M | workload | Migrate (plan) | core composes replacement plan |
| `guest.pxarexclude` | P | backup | cap FileExcludes | Job/guest exclude list |
| `guest.standard.audit` | C | health | Probe{check=GuestStandard} | core policy driven through workload.Exec |
| `guest.standard.apply` | C | health | Remediate | core policy driven through workload.Exec |
| `guest.update` | C | service | update-with-backup | core backup-then-update flow |
| `host_logs` | M | logs | Query{source=Journal} |  |
| `lxc_data.plan` | M | backup | Coverage | core joins workload.Detail + storage.Mount |
| `memory` | M | host | Pressure |  |
| `nodes` | M | cluster | Members |  |
| `node_detail` | C | workload | List{target=…} | workload list filtered by target |
| `thin.audit` | M | health | Probe{check=ThinDiscard} |  |
| `thin.enable_discard` | M | storage | Pool::SetDiscard | the remediation the finding names |
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |

Generated PVE API passthrough (646 ops), by area. The raw passthrough is deleted; the typed api-surface table stays as the adapter's internal client and its `reaches` declaration, with every op marked `x-orca-no-tool`.

| API area | Ops | Disposition | Seam | Verb |
|---|---|---|---|---|
| access/users, groups, roles, acl, permissions | 25 | M | identity | Principal/Group/Role/Grant CRUD |
| access/domains, openid | 9 | M | identity | Realm::{List,Upsert,Delete,Sync} |
| access/tfa | 6 | M | identity | Mfa::{List,Enroll,Remove} |
| access/ticket, vncticket, password, index | 5 | D | - | session plumbing; core auth owns it |
| cluster/acme, nodes/certificates | 23 | M | cert | Account/Plugin/Ensure/List/Renew |
| cluster/backup, backup-info, nodes/vzdump | 11 | M | backup | Job::*, Coverage, Run |
| cluster/ceph, nodes/ceph | 47 | P | storage | cap Ceph: Cluster/Pool/Osd/Mon/Mds |
| cluster/config, cluster/options | 12 | M | cluster | Join/Members/Options |
| cluster/ha | 21 | M | cluster | Ha::{Resources,Groups,Rules,Status} |
| cluster/firewall, nodes/firewall, qemu+lxc firewall | 86 | M | network | Firewall::{Rule,Alias,IpSet,Group,Options,Log} |
| cluster/sdn, nodes/sdn | 72 | P | network | cap Overlay: Zone/Vnet/Subnet/Ipam/Controller |
| cluster/notifications | 31 | M | notify | Target/Matcher (pve as notify source) |
| cluster/metrics, rrd/rrddata (node, qemu, lxc) | 13 | M | logs | Metrics::{Export,Series} |
| cluster/log, cluster/tasks, nodes/tasks | 7 | M | task | List/Detail/Cancel |
| nodes/journal, nodes/syslog | 2 | M | logs | Query{source=Journal|Syslog} |
| cluster/jobs | 7 | C | schedule | core schedule + identity Realm::Sync |
| cluster/replication, nodes/replication | 10 | M | storage | Replication::* |
| cluster/resources, status, index, nextid | 4 | C | topology | workload list / topology already cover |
| cluster/mapping, nodes/hardware | 21 | P | host | cap Passthrough: Device::{List,Map} |
| cluster/bulk-action, nodes/startall/stopall/suspendall/migrateall | 10 | C | workload | core fan-out over workload.Power/Migrate |
| nodes/wakeonlan | 1 | C | system.power | exists |
| nodes index/status/version/time/dns/hosts/config/subscription/capabilities/report/netstat, /version | 26 | M | host | Detail/Settings/Capabilities |
| nodes/apt | 8 | M | host | Packages::{List,Refresh,Upgrade} (packages primitive) |
| nodes/services | 7 | M | host | Unit::{List,Restart} |
| nodes/network | 7 | M | network | Interface::{List,Upsert,Delete,Apply} |
| nodes/disks | 18 | M | storage | Disk::{List,Smart,Wipe,Init} + Pool::Create |
| nodes/storage, /storage, nodes/scan | 32 | M | storage | Pool::*, Content::*, Scan |
| nodes/aplinfo, query-oci-repo-tags, query-url-metadata | 4 | C | template | TemplateKindProvider exists |
| nodes/execute | 1 | D | - | batch passthrough |
| nodes termproxy/vncshell/vncwebsocket/spiceshell | 4 | P | host | cap Console: Console::Open |
| pools | 7 | P | workload | cap ResourcePools: Pool::* |
| qemu/lxc index + create/delete | 8 | M | workload | List/Detail/Create/Delete |
| qemu/lxc status | 17 | M | workload | Power{Start|Stop|Shutdown|Reboot|Suspend|Resume|Reset} |
| qemu/lxc config, pending, cloudinit | 10 | M | workload | Config / Configure |
| qemu/lxc clone, template, feature | 6 | M | workload | Clone / ToTemplate |
| qemu/lxc migrate, remote_migrate | 6 | M | workload | Migrate |
| qemu/lxc mtunnel, mtunnelwebsocket | 4 | D | - | migration internals |
| qemu/lxc snapshot | 14 | M | workload | Snapshot::{List,Create,Rollback,Delete} |
| qemu/lxc resize, move_disk, move_volume, unlink | 5 | M | workload | Update{resources} / Disk::{Move,Detach} |
| qemu/agent | 27 | C | workload | Exec / File (the existing GuestExec seam collapses into them) |
| lxc/interfaces | 1 | M | workload | Detail{interfaces} |
| qemu/lxc vncproxy/vncwebsocket/spiceproxy/termproxy | 8 | P | workload | cap Console: Console::Open |
| qemu monitor, sendkey, dbus-vmstate | 3 | D | - | raw hypervisor internals |

### docker (40)

Seams: workload (Docker and Podman; groups), service, settings, storage
(mounts), health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | runtime registry CRUD |
| `install` | C | service | Deploy | engine is a service on a host |
| `engine_update` | C | service | Upgrade |  |
| `backup` | C | service | Backup |  |
| `restore` | C | service | Restore |  |
| `container_inspect` | M | workload | Detail{view=Redacted} |  |
| `container_inspect_raw` | M | workload | Detail{view=Raw} |  |
| `container_compose` | M | workload | Export{format=Compose} |  |
| `container_delete` | M | workload | Delete |  |
| `engine_resources` | M | workload | List{kind=Volume|Network} |  |
| `prune` | M | workload | Prune |  |
| `image_status` | M | workload | Group::Images (update status) |  |
| `daemon_config` | M | settings | Observe{section=EngineRegistries} |  |
| `daemon_config_update` | M | settings | Apply{section=EngineRegistries} |  |
| `buildkit_guard` | M | health | Probe{check=DataRootPressure} | remediation=workload.Prune |
| `host_probe` | M | health | Probe{check=CgroupDelegation} |  |
| `host_prepare` | M | health | Remediate{CgroupDelegation} |  |
| `label_audit` | C | health | Probe{check=OwnershipLabels} | core check over workload.List |
| `manageability_audit` | C | health | Probe{check=Manageability} | core check over workload.List |
| `mount_check` | M | health | Probe{check=StaleNetworkMount} |  |
| `mount_gate` | M | storage | Mount::OrderBefore | remediation the finding names |
| `path_writable` | M | storage | Mount::Probe{Writable} |  |
| `stack_adopt` | M | workload | Group::Adopt{scope=All} |  |
| `stack_adopt_container` | M | workload | Group::Adopt{scope=Container} |  |
| `stack_allow` | C | workload | policy (core store) | grants are core policy |
| `stack_grants` | C | workload | policy (core store) |  |
| `stack_bindings` | M | workload | Group::Detail{bindings} |  |
| `stack_manifest` | M | workload | Group::Pin |  |
| `stack_pull_pinned` | M | workload | Group::PullPinned |  |
| `stack_volumes_export` | M | workload | Group::Volume::Export |  |
| `stack_volumes_import` | M | workload | Group::Volume::Import |  |
| `stack_move_export` | C | workload | core composite stack.move |  |
| `stack_move_import` | C | workload | core composite stack.move |  |
| `stack_move_finish` | C | workload | core composite stack.move |  |
| `stack_relocate` | C | workload | core composite stack.move{same host} |  |
| `stack_wait_healthy` | C | workload | core wait over workload.Group::Detail | poll loop is core |

### pbs (33)

Seams: backup, account, task, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | 2 generated + 3 hand-written CRUD |
| `datastore.list` | M | backup | Datastore::List |  |
| `datastore.detail` | M | backup | Datastore::Detail |  |
| `datastore.health` | M | health | Probe{check=DatastoreReachable} |  |
| `namespace.list` | M | backup | Namespace::List |  |
| `namespace.create` | M | backup | Namespace::Create |  |
| `namespace.delete` | M | backup | Namespace::Delete |  |
| `group.list` | M | backup | Group::List |  |
| `group.delete` | M | backup | Group::Delete |  |
| `snapshot.list` | M | backup | Snapshot::List |  |
| `prune` | M | backup | Prune |  |
| `gc.detail` | M | backup | Gc::Status |  |
| `gc.run` | M | backup | Gc::Run |  |
| `sync_job.list` | M | backup | Job::List{kind=Sync} |  |
| `sync_job.create` | M | backup | Job::Upsert{kind=Sync} |  |
| `sync_job.update` | M | backup | Job::Upsert{kind=Sync} |  |
| `sync_job.run` | M | backup | Job::Run |  |
| `verify_job.list` | M | backup | Job::List{kind=Verify} |  |
| `verify_job.create` | M | backup | Job::Upsert{kind=Verify} |  |
| `verify_job.update` | M | backup | Job::Upsert{kind=Verify} |  |
| `verify_job.ensure` | D | backup | (= Job::Upsert) | duplicate of upsert |
| `verify_job.run` | M | backup | Job::Run |  |
| `task.list` | M | task | List |  |
| `task.detail` | M | task | Detail |  |
| `host.enroll` | M | account | Create{kind=ServiceToken, grants} | core enrolment composite |
| `host.revoke` | M | account | Delete |  |
| `config_backup.detail` | C | backup | `activities` ([gap](../dev/api-cutover-gaps/slices/storage.md#backupdetail)) | BackupKindPlugin already registered |
| `config_restore` | C | backup | `activities` ([gap](../dev/api-cutover-gaps/slices/storage.md#backuprestore)) |  |
| `config_recover` | C | backup | `activities` restore, resume/rollback ([gap](../dev/api-cutover-gaps/slices/storage.md#backuprestore)) | interrupted-restore settlement is core txn |

### opnsense (26)

Seams: network, dns, vpn, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `status` | M | dns | Status |  |
| `reconfigure` | D | - | - | internal step of every Apply |
| `unbound.hostoverride.list` | M | dns | Record::List |  |
| `unbound.hostoverride.set` | M | dns | Record::Upsert |  |
| `unbound.hostoverride.delete` | M | dns | Record::Delete |  |
| `unbound.dot.list` | M | dns | Upstream::List |  |
| `unbound.dot.set` | M | dns | Upstream::Upsert |  |
| `unbound.dot.delete` | M | dns | Upstream::Delete |  |
| `dhcp.reservation.list` | M | network | Reservation::List |  |
| `dhcp.reservation.set` | M | network | Reservation::Upsert |  |
| `dhcp.reservation.delete` | M | network | Reservation::Delete |  |
| `nat.forward.list` | M | network | Forward::List |  |
| `nat.forward.set` | M | network | Forward::Upsert |  |
| `nat.forward.delete` | M | network | Forward::Delete |  |
| `pia.forwarded_port` | C | vpn | VpnProvider::port_forward | seam exists |
| `wireguard.handshakes` | C | vpn | TunnelProvider::list | seam exists |
| `vpn.health` | M | health | Probe{check=TunnelStale} |  |
| `vpn.heal` | M | vpn | Tunnel::Restart | remediation the finding names |
| `netflow.health` | P | health | Probe{check=FlowCollection} | network cap Flows |
| `netflow.repair` | P | network | cap Flows: Flow::Enable |  |
| `privileges` | C | instance | Verify |  |

### garage (23)

Seams: storage (buckets, object cluster), account, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `cluster.status` | M | storage | Cluster::Status{kind=Object} |  |
| `cluster.health` | M | health | Probe{check=Quorum} |  |
| `layout.detail` | P | storage | cap ObjectLayout: Cluster::Layout |  |
| `layout.apply` | P | storage | cap ObjectLayout: Cluster::SetLayout |  |
| `bucket.list` | M | storage | Bucket::List |  |
| `bucket.detail` | M | storage | Bucket::Detail |  |
| `bucket.create` | M | storage | Bucket::Create |  |
| `bucket.update` | M | storage | Bucket::Update{quota} |  |
| `bucket.delete` | M | storage | Bucket::Delete |  |
| `bucket.lifecycle` | P | storage | cap Lifecycle: Bucket::SetLifecycle |  |
| `bucket.cleanup_uploads` | M | health | Remediate{StaleMultipart} |  |
| `bucket.allow` | M | account | Grant{scope=Bucket} |  |
| `bucket.deny` | M | account | Revoke{scope=Bucket} |  |
| `key.list` | M | account | List{kind=ApiKey} |  |
| `key.detail` | M | account | Detail |  |
| `key.create` | M | account | Create{kind=ApiKey} |  |
| `key.import` | M | account | Create{from=SecretRef} |  |
| `key.delete` | M | account | Delete |  |

### homeassistant (21)

Seams: home, backup, storage (mounts), service, account, health (upstream
repairs).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `entities` | M | home | Entity::List |  |
| `entity` | M | home | Entity::Detail |  |
| `automations` | M | home | Automation::List |  |
| `service` | M | home | Command (typed facet) | free service call becomes typed facet commands |
| `voice-audit` | C | health | Probe{check=VoiceNames} | core check over home.Entity |
| `backups` | M | backup | Snapshot::List{provider=native} |  |
| `backup-status` | M | backup | Job::List |  |
| `backup-check` | C | health | Probe{check=BackupFreshness} | core check over backup.Snapshot |
| `mount-list` | M | storage | Mount::List |  |
| `mount-repair` | M | storage | Mount::Update |  |
| `mount-heal` | C | health | Remediate{MountInactive} | core loop over Mount::Update |
| `repairs-list` | M | health | Probe{source=Upstream} | upstream-reported findings |
| `install` | C | service | Deploy |  |
| `upgrade` | C | service | Upgrade |  |
| `backup` | C | service | Backup |  |
| `restore` | C | service | Restore |  |

### plex (19)

Seams: service, library, account, security, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (4)` | C | instance | List/Detail/Register/Update/Remove | 4 counted in the inventory |
| `install` | C | service | Deploy |  |
| `update` | C | service | Upgrade |  |
| `backup` | C | service | Backup |  |
| `restore` | C | service | Restore |  |
| `restart` | M | service | Restart |  |
| `server_info` | M | service | Status |  |
| `libraries` | M | library | Libraries |  |
| `transcode_health` | M | library | Sessions | core classifies direct/hw/sw |
| `storage_check` | M | health | Probe{check=LibraryRootMount} |  |
| `storage_repair` | P | library | cap RewritePaths: Library::Relocate | remediation |
| `discover` | P | health | Probe{check=PresenceStale} | plex.tv announce; finding kind |
| `heal` | C | health | Remediate (ladder) | ladder is core |
| `apt_repo_repair` | P | health | Remediate{PackageRepoBroken} | host packages finding |
| `security_audit` | C | security | SecurityScanner::scan | seam exists |
| `security_harden` | C | security | finding remediation |  |

### mylar3 (18)

Seams: acquire, settings, logs, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `status` | M | health | Probe{check=SettingsDrift|StuckGrab} |  |
| `configure` | M | settings | Apply{section=AppSettings} |  |
| `logs` | M | logs | Query{source=App} |  |
| `wanted.list` | M | acquire | Wanted |  |
| `issue.queue` | M | acquire | Want{scope=Item} |  |
| `issue.fail` | M | acquire | Blocklist |  |
| `series.search` | M | acquire | Search |  |
| `series.add` | M | acquire | Monitor |  |
| `series.want` | M | acquire | Want{scope=Series} |  |
| `series.audit` | C | acquire | core series audit | gap math is core |
| `backlog.process` | M | acquire | Import |  |
| `snatched.reconcile` | C | acquire | core: acquire.History x download.History | cross-seam join |
| `snatched.resolve` | C | acquire | core remediation via Blocklist |  |

### caddy (16)

Seams: proxy, cert, settings.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | 4 hand-written + 1 generated |
| `status` | M | proxy | Status |  |
| `config.get` | M | proxy | Config{view=Redacted} |  |
| `config.export` | D | proxy | (= Config{view=Redacted}) | duplicate read |
| `config.persist` | M | settings | Apply{section=ProxyPersistence} |  |
| `adopt` | P | proxy | cap Adoptable: Adopt |  |
| `reload` | D | - | - | internal step of Apply |
| `route.list` | M | proxy | Route::List |  |
| `route.set` | M | proxy | Route::Upsert |  |
| `route.create` | D | proxy | (= Route::Upsert) | duplicate |
| `route.delete` | M | proxy | Route::Delete |  |
| `tls.ensure` | M | cert | Ensure |  |

### audiobookshelf (15)

Seams: library, account.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `libraries.list` | M | library | Libraries |  |
| `library.scan` | M | library | Scan |  |
| `items.list` | M | library | Items |  |
| `series.list` | M | library | Collections{kind=Series} |  |
| `item.update` | M | library | SetMetadata |  |
| `item.delete` | M | library | DeleteItem |  |
| `item.match` | M | library | Match |  |
| `series.prune` | P | library | cap PruneEmptyCollections | ABS has no series delete; quirk stays in adapter |
| `series.audit` | C | library | core series audit | needs library.Match{dry} |
| `series.gaps` | C | library | core gap math |  |

### jellyfin (14)

Seams: service, library, account, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (4)` | C | instance | List/Detail/Register/Update/Remove | 4 counted in the inventory |
| `install` | C | service | Deploy |  |
| `update` | C | service | Upgrade |  |
| `backup` | C | service | Backup |  |
| `restore` | C | service | Restore |  |
| `server_info` | M | service | Status |  |
| `libraries` | M | library | Libraries |  |
| `transcode_health` | M | library | Sessions |  |
| `memory_guard` | M | health | Probe{check=MemoryPressure} | remediation=service.Restart |
| `storage_check` | M | health | Probe{check=LibraryRootMount} |  |
| `storage_repair` | M | library | Scan | remediation the finding names |

### lazylibrarian (13)

Seams: library, acquire. LazyLibrarian holds its own ebook and audiobook
library and manages acquisition into it, so it is both.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `authors.list` | M | acquire | Monitored{kind=Author} | the same authors are library `Collections{kind=Author}` |
| `books.list` | M | acquire | Monitored{kind=Book} | the same books are library `Items` |
| `parity.list` | C | acquire | core format parity |  |
| `books.want` | M | acquire | Want |  |
| `books.skip` | M | acquire | Unwant |  |
| `wanted.search` | M | acquire | Search{scope=Wanted} |  |
| `library.scan` | M | library | Scan |  |
| `downloads.process` | M | acquire | Import |  |

### komga (12)

Seams: library, account.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `library.scan` | M | library | Scan |  |
| `library.audit` | C | library | core numbering audit |  |
| `books.renumber` | M | library | SetMetadata | core computes the numbers |
| `books.dedupe` | M | library | DeleteItem | core picks survivors |
| `readlist.sync` | M | library | SetCollection{kind=ReadList} |  |
| `series.metadata` | M | library | Metadata{kind=Series} |  |
| `series.metadata_set` | M | library | SetMetadata{kind=Series, lock} |  |

### adguard (12)

Seams: dns.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `status` | M | dns | Status |  |
| `rewrite.list` | M | dns | Record::List |  |
| `rewrite.set` | M | dns | Record::Upsert |  |
| `rewrite.add` | D | dns | (= Record::Upsert) | allows duplicates; unsafe twin |
| `rewrite.delete` | M | dns | Record::Delete |  |
| `dns_config.get` | M | dns | Resolver::Detail |  |
| `dns_config.set` | M | dns | Resolver::Update |  |

### sabnzbd (11)

Seams: download, health (upstream warnings).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `incomplete.status` | M | health | Probe{check=IncompleteOnNetwork} |  |
| `incomplete.sync` | M | download | SetPaths | remediation |
| `servers.status` | P | download | cap UsenetServers: Server::List |  |
| `servers.probe` | P | download | cap UsenetServers: Server::List{live} |  |
| `servers.sync` | P | download | cap UsenetServers: Server::Update |  |
| `warnings.status` | M | health | Probe{source=Upstream} |  |

### qbittorrent (11)

Seams: download, health observations.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `listen_port.status` | P | download | cap ListenPort: Ports |  |
| `listen_port.sync` | P | download | cap ListenPort: SetPorts | core aligns with vpn.PortForward |
| `temp_path.status` | M | health | Probe{check=IncompleteOnNetwork} |  |
| `temp_path.sync` | M | download | SetPaths |  |
| `categories.status` | M | download | Category::List |  |
| `categories.sync` | M | download | Category::Upsert |  |

### navidrome (10)

Seams: service, library, account, task.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `server_info` | M | service | Status |  |
| `libraries` | M | library | Libraries |  |
| `library.scan` | M | library | Scan |  |
| `library.scan_status` | M | task | Detail | Scan returns a TaskRef |
| `now_playing` | M | library | Sessions |  |

### immich (10)

Seams: service, library, account.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `status` | M | service | Status |  |
| `assets.stats` | M | library | Libraries (counts) |  |
| `trash.list` | M | library | Items{state=Trashed} |  |
| `assets.check` | P | library | cap ContentHashLookup: Lookup |  |
| `assets.scan` | C | library | core walk+hash then Lookup | fd-safe walk is core |

### calibre-web (9)

Seams: library, account.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `books.list` | M | library | Items |  |
| `series.list` | M | library | Collections{kind=Series} |  |
| `authors.list` | M | library | Collections{kind=Author} |  |
| `library.refresh` | M | library | Scan |  |

### unifi (8)

Seams: network.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `sites` | P | network | cap Sites: Site::List |  |
| `devices` | M | network | Device::List |  |
| `clients` | M | network | Client::List |  |

### syncthing (8)

Seams: storage (replication).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `folders.health` | C | storage | ReplicationStatusProvider | seam exists |
| `ignore_perms.sync` | M | storage | Replication::Update{ignore_perms} |  |
| `ignores.check_pbs` | C | health | Probe{check=ReplicaCompleteness} | cross-plugin policy is core |

### ntfy (8)

Seams: notify, service.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `send` | C | notify | notify.send | bypass of routing; delete |
| `install` | C | service | Deploy |  |
| `upgrade` | C | service | Upgrade |  |

### ollama (7)

Seams: model.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | 2 hand-written + 3 generated |
| `models.list` | C | model | model.list |  |
| `status` | M | model | Status{loaded} |  |

### mcp (7)

Seams: federation (external MCP servers; kept, see
[MCP](#24-mcp-typed-surface-and-federation)).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `list/detail/update/delete (4)` | C | instance | List/Detail/Register/Remove |  |
| `health` | C | instance | Verify |  |
| `sync_specs` | M | federation | Sync |  |
| `run` | M | federation | Invoke | kept: invokes a federated external MCP tool |

### libation (7)

Seams: library, acquire. Libation holds the purchased Audible library and is
the acquisition source that feeds it into the ebook and audiobook pipeline
(capability `Purchased`).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |
| `library.list` | M | library | Items | purchased-store inventory; the same items are acquire `History` for the purchased source |
| `library.summary` | C | library | core aggregate over Items |  |

### dockge (5)

Seams: workload (groups).

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `endpoint list/detail/create/update/delete (5)` | C | instance | List/Detail/Register/Update/Remove | generic orca::object(table) CRUD |

### peacock (1)

Seams: web.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `render` | C | web | WebProvider::render | registration, not a tool |

### agents (1)

Seams: agents.

| Operation | Disposition | Seam | Verb | Note |
|---|---|---|---|---|
| `install` | C | agents | agents.install (core) | AgentProvider registration |
---

## Gaps: seams core lacks today, in priority order

Priority weighs the tools each gap unlocks against its UI value (peacock
service and topology pages). The UI proof of concept decides what each seam
must return; audiobookshelf users and service composition are the first seams
it drives.

| # | Gap | State today | Unlocks |
|---|---|---|---|
| 1 | **App users (account seam implementations), starting with audiobookshelf** | `AccountProvider` exists, but zero plugins implement it, and its capabilities are four bools | 9 tools directly, plus per-app user management for every media app, the "users" section of `ServiceSpec`, and per-user join/SSO info (#535) |
| 2 | **Service composition (#1602)** | `ServiceBackend` exists; there is no `ServiceSpec`, no composite cross-provider plan, and no transactional apply | 24 lifecycle tools, plus the single service page that drives placement, IP, FQDN, tailnet, shares and users from one plan |
| 3 | **Workload seam (one concept) and `DeployProvider`** | Split across `container.*`, `guest.*`, `lxc.dev_passthrough`, `UnitProvider` free-string kinds, `DeployTarget`/`TargetKind`, `RuntimeAdapter`, and docker `stack_*` | 148 tools, one workload page for VMs, LXCs, containers and groups, the placement section of #1602, cloud providers and Apple containers (walrus); `UnitProvider` deleted |
| 4 | **Instance registry as the only endpoint store** | `service.instance.endpoint.*` exists alongside per-plugin `orca::object(table)!` tables | 132 tools deleted; one instance page per plugin |
| 5 | **Route realizers in plugins** | `RouteRealizer` exists, but no plugin implements it; adguard, caddy and opnsense expose bespoke record/route/reservation tools instead | dns (14), proxy (8), and network reservation and forward (6), plus the routes section of #1602 and like-provider migration |
| 6 | **Health findings with remediation** | `contract::remediation` has `Remediation`/`MissingAccess`, but there is no `FindingKind`, no check registry, and no remediation ladder | 30 tools directly; replaces about 60 status/sync and check/repair tools spread across the seams; "every problem shows its remediation" in the UI |
| 7 | **Network seam (firewall, overlay, interfaces, inventory)** | No seam | 175 tools (mostly the PVE firewall and SDN, plus OPNsense and UniFi) |
| 8 | **Storage widening (disks, pools, buckets, object clusters)** | `StorageBackend` covers shares, exports and mounts | 123 tools (PVE storage, disks and Ceph, Garage buckets, HA and docker mounts) |
| 9 | **Backup consolidation** | Four trait families (`BackupProvider`/`BackupTargetProvider`, `BackupKindPlugin`/`BackupTargetPlugin`, `BackupMethod`, `ACTION_BACKUP`) | 41 tools; one backup page |
| 10 | **Library and acquire merge** | Three overlapping media seams (`MediaBackend`, `LibraryServer`/`Requester`, `SeriesManager`); gap and audit logic still in plugins | 54 tools; media management in orca's own UI |
| 11 | **Identity, cert, host/cluster, notify sources, logs/metrics, task** | Partial (`pki`, `notify`, `ClusterRoster`, `HostFactsProvider`) | 40 + 24 + 105 + 32 + 27 tools |
| 12 | **Download client seam** | `acquisition::DownloadClient` is data only | 9 tools, plus the qBittorrent-to-VPN port composite |
| 13 | **Home facets** | Nothing beyond a free service call | 4 tools, plus the `play(media, device)` convergence (#535) |
| 14 | **Typed settings sections and the plugin-private protected store** | None; plugins that need private values keep them in ad-hoc config | 4 tools, every drift finding, and write-only secure fields per plugin in the UI |
| 15 | **Cloud deploy providers (Cloudflare first) and Apple containers in walrus** | No cloud plugin; walrus registers diagnostics only | ronin prod managed by orca; macOS members run containers |
| 16 | **Cost seam** | None; no plugin reports cost | estimate on every plan, monthly actuals and forecast per deployment, per service and fleet-wide |

---

## Toolkit registration and tests

There is no enforcement mechanism. Plugins stop having bespoke tools because
every one is migrated onto seams, not because a gate refuses them.

### Registration (toolkit API)
- `plugin_toolkit::plugin::Plugin` gains one registration method,
  `.implements::<S: Seam>(provider, capabilities)`. A plugin calls it once per
  seam it supports. The per-seam methods (`.service`, `.storage`, `.media`,
  `.unit`, `.account`, …) collapse into it, and `.unit` goes away with
  `UnitProvider`.
- The CLI/REST/MCP surface for a seam is generated in core from the seam's verb
  enum. A plugin contributes schemas only through the typed `Capability`
  values, its declared `ProviderConfig` section schema, and the
  `SettingsSection` variants and protected-store keys it declares.
- The plugin `Hello` manifest carries `Vec<SeamRegistration { seam: SeamId,
  provider, capabilities }>` alongside any remaining tools while migration is
  under way.
- Generated api-surface tables such as proxmox's stay as the adapter's typed
  internal client and its `reaches` declaration, with every op marked
  `x-orca-no-tool`.

### Final cleanup
Once no plugin uses them, `Plugin::tools(prefixes)`, `#[orca::tool]`,
`#[orca::tool(endpoint = make_client)]` and `orca::object(table)!` are removed from the toolkit's
public API, and `plugin-proto` drops the tool field. `orca::tool` stays a
core-internal macro used only by core seam surfaces. This is cleanup of dead
API, not a gate.

### Tests
A toolkit seam conformance kit, `seam_conformance!(Workload, MyProvider)`, that
every plugin runs in its own tests for each seam it implements. It checks:
- plan/apply idempotency (applying a plan twice is a no-op);
- a stale plan is refused;
- an unsupported capability is refused before transport;
- `View::Redacted` never carries secrets;
- protected-store values never appear in any verb output;
- every finding names a remediation.

---

## Migration plan (one continuous stream)

Migration is one stream of work, not gated phases. It starts with the UI and
keeps going until every plugin implements seams and no bespoke tool is left.
Each step is a core seam PR followed by the plugin PRs that implement it, and
each plugin PR deletes the bespoke tools it replaces. Every plugin is fully
migrated; a plugin that implements several seams is touched in each step that
covers one of them.

The stream, in order:

1. **UI proof of concept first.** Build the peacock service, topology and
   workload pages as a proof of concept against today's data, and record what
   each page draws and which actions it takes. That record is the data
   contract: each seam returns what the UI needs to draw and interact, and
   everything else stays server-side.
2. **Seam contract.** `Seam`, `VerbSet`, `VerbClass`, the `Plan<Change>`/apply
   engine, `Finding`/`Remediation`, `.implements::<S>()`, the surface generated
   from verb enums (typed MCP, REST and CLI alike), and the conformance kit.
3. **Instance registry** becomes the only endpoint store, with
   `Verify`/`Bootstrap`/`RefusalHints`. Every plugin drops `orca::object(table)!`
   and hand CRUD; proxmox `access_*` and `upstream_remediation`, opnsense
   `privileges`, mcp `health`. (132 tools.)
4. **Account seam**: enum capabilities, `Grant`, reconcile from
   `identities::users`. Audiobookshelf users first, then plex, jellyfin, komga,
   navidrome, immich, calibre-web and homeassistant; garage keys and grants;
   pbs `host.enroll`/`revoke`. (9 tools, plus user management for every app.)
5. **Service composition (#1602)**: `ServiceSpec`, the composite plan across
   seams, transactional apply with whole-set rollback. plex, jellyfin,
   homeassistant, ntfy and the docker engine. (24 tools.)
6. **Health and settings**: `FindingKind`, the check registry, the remediation
   ladder, upstream findings, typed settings sections, and the plugin-private
   protected store. sabnzbd, qbittorrent, mylar3, opnsense vpn/netflow,
   syncthing, homeassistant repairs/voice/backup-check, plex and jellyfin
   storage/memory/discover/apt/heal, docker audits, proxmox thin/labels/standard,
   and walrus's diagnostics checks. (About 34 tools.)
7. **Workload seam and `DeployProvider`**: `Workload`, `Artifact`, `Target`,
   provider capability records and matching; collapse `container.*`, `guest.*`,
   `lxc.dev_passthrough`, `DeployTarget` and `RuntimeAdapter`; core composites
   (move, relocate, update-with-backup, bulk power, wait-healthy). Delete
   `UnitProvider` and its unit kinds as proxmox, docker and dockge move off
   them. proxmox (hand guest tools plus the generated qemu/lxc/pools/bulk
   areas, about 130), docker for Docker and Podman with stacks as groups, and
   dockge (about 30). walrus implements `DeployProvider` for Apple containers.
8. **Route realizers**: dns, proxy, and network reservation/forward. adguard,
   opnsense (unbound, kea, nat), caddy (route, config, tls), traefik, mikrotik.
   (About 34 tools.)
9. **Library and acquire**: one library seam with core audits and gaps, plus
   the acquire and download seams with snatched reconcile in core.
   audiobookshelf, komga, calibre-web, navidrome, immich, plex, jellyfin,
   lazylibrarian (library and acquire), libation (library and acquire), mylar3,
   sabnzbd and qbittorrent. (About 63 tools.)
10. **Backup consolidation** into one trait: pbs, proxmox vzdump jobs,
    homeassistant native backups; delete the four old trait families. (About
    41 tools.)
11. **Storage widening** for what the UI uses: disks, pools, buckets,
    replication and mounts. proxmox disks/storage/replication, garage, s3,
    syncthing, homeassistant mounts, docker mount tools.
12. **Host, cluster, logs/metrics and task**: proxmox
    nodes/apt/services/journal/rrd/tasks/cluster/HA/mapping, pbs tasks, mylar3
    logs, navidrome scan status, walrus host facts. (About 130 tools.)
13. **Identity, cert and notify sources**: proxmox access areas, hydra, caddy
    `tls.ensure`, proxmox ACME/certs/notifications, ntfy `send`. (About 96
    tools.)
14. **Home facets** (homeassistant, 4 tools) and the model, federation, web and
    agents registrations (ollama, lmstudio, whisper-ai, mcp with `run` and
    `sync_specs` kept as federation, peacock, agents; about 8 tools).
15. **Cloud deploy providers and cost**: `Target::Cloud`, provider config
    sections, cloud route realizers, and the cost seam (estimate at plan time,
    monthly actuals, forecast; per deployment, per service and fleet-wide). The
    cloudflare plugin first for ronin, then aws, gcp, linode and digitalocean.
16. **Large, rarely used PVE areas after the UI covers them**: firewall (86),
    SDN (72) and Ceph (47), plus the network interface and UniFi/OPNsense
    inventory areas, as network and storage capabilities. Each lands once the
    UI has a page for it.
17. **Proxmox api-surface**: every op marked `x-orca-no-tool`; the remaining
    passthrough is deleted.
18. **Final cleanup**: with no plugin using them, remove `.tools()`,
    `#[orca::tool]`, `#[orca::tool(endpoint = make_client)]` and `orca::object(table)!` from the
    toolkit's public API and the tool field from `plugin-proto`.

The end state is simply that no bespoke tools are left. The "about" figures
come from the mapping table above and shift by a few where a tool is split
across steps.

---

## Decisions

Recorded from the user's review of this document (PR #1610):

1. **Two MCP concepts stay.** orca's own typed MCP matches the API and CLI; the
   mcp plugin's federation of external MCP servers, including `run`, is kept.
2. **Plugin-private settings are a seam**: a plugin-scoped protected store
   whose values only that plugin can use and that are never returned to
   clients. App settings are exposed through seams.
3. **UI first.** The UI proof of concept comes first and sets the data
   contract. Large, rarely used PVE areas (firewall, SDN, Ceph) follow the UI.
4. **No generic unit layer.** `UnitProvider` and its unit kinds are removed as
   seams land; nothing replaces them.
5. **Cost is a seam**: estimate at plan time, measured monthly actuals and a
   forecast, implemented by cloud providers and shown per deployment, per
   service and fleet-wide.
6. **Apple containers live in walrus**, which implements `DeployProvider` for
   them. There is no new repo.
7. **No enforcement mechanism.** No loader refusal, no allowlist. The plan is
   to migrate every plugin until none have bespoke tools; removing the tool API
   from the toolkit is the final cleanup.
8. **Any plugin can be anything.** A plugin implements every seam it supports.
   Libation and LazyLibrarian are each library and acquisition.
9. **One plugin per cloud**, and no vendor enum in core (the deployment model).

## Open questions for the user

1. **Typed app settings schema**: provider config sections are
   provider-declared and core-validated. Should app `SettingsSection` values
   (such as `Mylar3Settings`) follow the same rule, or be structs core defines?
2. **Billable plans**: should a plan that creates billable cloud resources
   require the `buy` verb class, so it needs that grant?
3. **Apple containers placement**: which macOS members should walrus offer as
   Apple container targets?
