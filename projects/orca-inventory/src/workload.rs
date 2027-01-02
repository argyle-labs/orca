use contract::diagnostics::audits;
use std::collections::HashMap;
use std::sync::RwLock;
use utils::sync::RwLockExt;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Health, HealthState, Singleton, Versioned};
use contract::channel::Channel;
use contract::resource::{
    ChangeFeed, Listed, Placement, Resource, ResourceStore, SearchText, Watchable,
};
use contract::topology::Routes;
use contract::tz::Tz;
use mesh::{MeshInstance, SystemState};
use utils::BoxFuture;
use utils::id::{Id, StoredId};

use crate::{ClaimNode, canonicalize_instances, place_claims, place_peers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InheritedSettings {
    pub channel: Channel,
    pub timezone: Option<Tz>,
    pub auto_update: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct InheritedSettingsSource {
    pub load: for<'a> fn(&'a ToolCtx) -> BoxFuture<'a, Result<InheritedSettings>>,
}

inventory::collect!(InheritedSettingsSource);

async fn defaults(ctx: &ToolCtx) -> Result<InheritedSettings> {
    let source = inventory::iter::<InheritedSettingsSource>
        .into_iter()
        .next()
        .ok_or_else(|| contract::swr::warming("workload defaults"))?;
    (source.load)(ctx).await
}

#[orca::object(eq, ord, description = "The id of a workload.")]
#[orca(transparent)]
pub struct WorkloadId(pub StoredId);

#[orca::object(
    args,
    copy,
    eq,
    ord,
    default,
    description = "What a workload is. It never changes; switching kinds is a migration."
)]
pub enum WorkloadKind {
    Machine,
    Vm,
    Lxc,
    Docker,
    Podman,
    Cloud,
    #[orca(
        description = "Something orca uses but does not run: an indexer, B2, a remote provider."
    )]
    External,
    Runner,
    Agent,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "Whether a workload is running."
)]
pub enum WorkloadState {
    Running,
    Stopped,
    Paused,
    Asleep,
    #[orca(description = "A wake is in flight.")]
    Waking,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca::object(eq, description = "A share mounted into a workload.")]
pub struct WorkloadMount {
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[orca::object(eq, description = "A disk attached to a workload.")]
pub struct WorkloadDisk {
    pub name: String,
    #[orca(optional)]
    pub size_bytes: Option<u64>,
}

#[orca::object(eq, default, copy, description = "The compute a workload has.")]
pub struct WorkloadHardware {
    #[orca(optional)]
    pub cpus: Option<u32>,
    #[orca(optional)]
    pub memory_bytes: Option<u64>,
}

#[orca::object(eq, description = "What sort of host device is passed through.")]
pub enum PassthroughKind {
    Usb,
    Pci,
    Gpu,
    Serial,
    Block,
    Net,
    #[orca(untagged)]
    Other(String),
}

#[orca::object(eq, description = "A host device passed through to a workload.")]
pub struct WorkloadPassthrough {
    pub device: String,
    pub kind: PassthroughKind,
}

#[orca::object(
    description = "Anything orca runs or uses, in one tree linked by `parent`: machines, guests, containers, cloud and external services.",
    filter(name = WorkloadFilter, description = "Which workloads a list returns."),
    sort(name = WorkloadSortKey, description = "What a workload list is ordered by."),
    resource = "workloads",
    view(group = Systems, order = 2, columns = ["name", "state", "kind", "parent", "versioned.version"]),
    federated,
    verbs(list, get, watch),
)]
pub struct Workload {
    #[orca(search)]
    pub id: WorkloadId,
    #[orca(sort(default, ci), search)]
    pub name: String,
    #[orca(
        optional,
        description = "The workload this one runs on; `null` at the root.",
        filter(
            ty = String,
            with = runs_on,
            description = "Only the direct children of this workload id."
        )
    )]
    #[schemars(extend("x-orca-ref" = "workload"))]
    pub parent: Option<WorkloadId>,
    #[orca(filter, sort)]
    pub kind: WorkloadKind,
    #[orca(description = "This workload is an orca system.", filter)]
    pub member: bool,
    #[orca(
        optional,
        description = "The plugin that reports this workload.",
        filter,
        search
    )]
    pub plugin: Option<String>,
    #[orca(filter)]
    pub state: WorkloadState,
    pub versioned: Versioned,
    #[orca(
        filter(on = state, name = health, ty = HealthState),
        sort(on = state, name = Health)
    )]
    pub health: Health,
    #[orca(
        optional,
        description = "This workload's channel; `null` follows the settings."
    )]
    pub channel: Option<Channel>,
    #[orca(
        optional,
        description = "This workload's IANA timezone; `null` follows the settings."
    )]
    pub timezone: Option<Tz>,
    #[orca(
        optional,
        description = "This workload's auto-update; `null` follows the settings."
    )]
    pub auto_update: Option<bool>,
    pub effective_channel: Channel,
    #[orca(optional, description = "`null` is the system's local time.")]
    pub effective_timezone: Option<Tz>,
    pub effective_auto_update: bool,
    #[orca(optional, filter(ty = Id, with = in_area))]
    pub area_id: Option<Id>,
    #[orca(default)]
    pub routes: Routes,
    #[orca(default)]
    pub mounts: Vec<WorkloadMount>,
    #[orca(default)]
    pub disks: Vec<WorkloadDisk>,
    #[orca(default)]
    pub hardware: WorkloadHardware,
    #[orca(default)]
    pub passthrough: Vec<WorkloadPassthrough>,
    #[orca(optional, description = "When this workload was last observed.", sort)]
    pub updated_at: Option<utils::time::Timestamp>,
}

fn runs_on(workload: &Workload, parent: &str) -> bool {
    let wanted = StoredId::stored(parent.to_owned());
    workload.parent.as_ref().is_some_and(|p| p.0 == wanted)
}

fn in_area(workload: &Workload, area: &Id) -> bool {
    workload.area_id.as_ref() == Some(area)
}

impl SearchText for WorkloadId {
    fn search_text(&self) -> &str {
        &self.0
    }
}

#[orca::object(args, no_default, description = "Address a workload by id.")]
pub struct WorkloadKey {
    #[arg(long)]
    pub id: Id,
}

impl Watchable for Workload {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(&["mesh_peers"])
    }
}

impl Resource for Workload {
    type Item = Self;
    type Filter = WorkloadFilter;
    type SortKey = WorkloadSortKey;
    type Store = Self;
    type Key = WorkloadKey;
    type Draft = Singleton;
    type Changes = Singleton;

    fn get(key: WorkloadKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { find(load(ctx).await?, &key.id) })
    }

    fn placement(id: &str) -> Placement {
        PLACEMENTS
            .read_now()
            .as_ref()
            .and_then(|index| index.get(&StoredId::stored(id.to_owned())).cloned())
            .unwrap_or_default()
    }
}

impl ResourceStore<Self> for Workload {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((load(ctx).await?, Vec::new())) })
    }
}

static PLACEMENTS: RwLock<Option<HashMap<StoredId, Placement>>> = RwLock::new(None);

fn remember_placements(workloads: &[Workload]) {
    let index = workloads
        .iter()
        .map(|w| {
            let placement = Placement {
                parent: w.parent.as_ref().map(|p| p.0.clone()),
                member: w.member,
            };
            (w.id.0.clone(), placement)
        })
        .collect();
    *PLACEMENTS.write_now() = Some(index);
}

fn audited(workload: &Workload, provider: &str, finding: &str) -> bool {
    let mut parts = finding.split(':');
    let (first, second) = (parts.next(), parts.next());
    match provider {
        audits::DISK_LOGS => workload.member && first == Some(workload.name.as_str()),
        audits::BACKUP_SAFETY | audits::CONTAINER_PUBLISH => second == Some(workload.name.as_str()),
        _ => false,
    }
}

pub(crate) async fn load(ctx: &ToolCtx) -> Result<Vec<Workload>> {
    let settings = defaults(ctx).await?;
    let instances = mesh::collect_mesh_instances().await?.members;
    let audits = notifications::dismissable::OpenAudits::load(&[
        audits::CONTAINER_PUBLISH,
        audits::BACKUP_SAFETY,
        audits::DISK_LOGS,
    ])?;
    let workloads: Vec<Workload> = assemble(&instances, settings)
        .into_iter()
        .map(|mut w| {
            w.health = audits.health(std::mem::take(&mut w.health), |provider, finding| {
                audited(&w, provider, finding)
            });
            w
        })
        .collect();
    remember_placements(&workloads);
    Ok(workloads)
}

fn find(workloads: Vec<Workload>, id: &str) -> Result<Workload> {
    let wanted = StoredId::stored(id.to_owned());
    workloads
        .into_iter()
        .find(|w| w.id.0 == wanted)
        .ok_or_else(|| {
            contract::OrcaError::not_found(format!("no workload has the id `{id}`"))
                .with_code(contract::ErrorCode::WorkloadsNotFound)
                .into()
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecTarget {
    pub kind: WorkloadKind,
    pub native_id: String,
    pub provider_instance: String,
    pub host: String,
}

pub async fn exec_target(id: &str) -> Result<ExecTarget> {
    let instances = mesh::collect_mesh_instances().await?.members;
    exec_target_in(&instances, id).ok_or_else(|| {
        contract::OrcaError::not_found(format!("no guest or container has the id `{id}`"))
            .with_code(contract::ErrorCode::WorkloadsNotFound)
            .into()
    })
}

fn exec_target_in(instances: &[MeshInstance], id: &str) -> Option<ExecTarget> {
    let instances = canonicalize_instances(instances);
    let wanted = StoredId::stored(id.to_owned());
    let guests: Vec<(String, ClaimNode)> = place_claims(&instances, &[])
        .into_iter()
        .flat_map(|(parent, claims)| claims.into_iter().map(move |c| (parent.clone(), c)))
        .filter(|(_, c)| guest_kind(c) != WorkloadKind::Unknown)
        .collect();
    let by_uuid = guests.iter().find(|(_, c)| {
        c.identity
            .id()
            .is_some_and(|u| StoredId::stored(u.as_str().to_owned()) == wanted)
    });
    let mut by_native = guests.iter().filter(|(_, c)| c.native_id == id);
    let (parent, claim) = by_uuid.or_else(|| {
        let only = by_native.next()?;
        by_native.next().is_none().then_some(only)
    })?;
    let host = instances.iter().find(|i| &i.peer_id == parent).map_or_else(
        || parent.clone(),
        |i| {
            i.system
                .as_ref()
                .and_then(|s| s.hostname.clone())
                .unwrap_or_else(|| i.label.clone())
        },
    );
    Some(ExecTarget {
        kind: guest_kind(claim),
        native_id: claim.native_id.clone(),
        provider_instance: claim.provider_instance.clone(),
        host,
    })
}

#[derive(Clone, Copy)]
struct Overrides {
    channel: Option<Channel>,
    timezone: Option<Tz>,
    auto_update: Option<bool>,
}

impl Overrides {
    const NONE: Self = Self {
        channel: None,
        timezone: None,
        auto_update: None,
    };
}

struct WorkloadReading {
    id: String,
    name: String,
    parent: Option<String>,
    kind: WorkloadKind,
    member: bool,
    plugin: Option<String>,
    state: WorkloadState,
    health: Health,
    version: String,
    available: Option<String>,
    pin: Option<String>,
    routes: Routes,
    updated_at: Option<utils::time::Timestamp>,
}

fn workload(
    observed: WorkloadReading,
    overrides: Overrides,
    settings: InheritedSettings,
) -> Workload {
    let effective_channel = overrides.channel.unwrap_or(settings.channel);
    Workload {
        id: WorkloadId(StoredId::stored(observed.id)),
        name: observed.name,
        parent: observed.parent.map(|p| WorkloadId(StoredId::stored(p))),
        kind: observed.kind,
        member: observed.member,
        plugin: observed.plugin,
        state: observed.state,
        versioned: Versioned {
            version: observed.version,
            available: observed.available,
            channel: effective_channel,
            pin: observed.pin,
        },
        health: observed.health,
        effective_timezone: overrides.timezone.or(settings.timezone),
        effective_auto_update: overrides.auto_update.unwrap_or(settings.auto_update),
        effective_channel,
        channel: overrides.channel,
        timezone: overrides.timezone,
        auto_update: overrides.auto_update,
        area_id: None,
        routes: observed.routes,
        mounts: Vec::new(),
        disks: Vec::new(),
        hardware: WorkloadHardware::default(),
        passthrough: Vec::new(),
        updated_at: observed.updated_at,
    }
}

fn assemble(instances: &[MeshInstance], settings: InheritedSettings) -> Vec<Workload> {
    let instances = canonicalize_instances(instances);
    let guest_kinds = guest_kinds_by_mac(&instances);
    let (_, children_of) = place_peers(&instances);
    let parent_of: HashMap<&str, &str> = children_of
        .iter()
        .flat_map(|(parent, kids)| {
            kids.iter()
                .map(move |k| (k.peer_id.as_str(), parent.as_str()))
        })
        .collect();
    let members = instances.iter().map(|inst| {
        let parent = parent_of
            .get(inst.peer_id.as_str())
            .map(|p| (*p).to_owned());
        let overrides = Overrides {
            channel: inst
                .channel
                .as_deref()
                .and_then(|c| Channel::from_marker(c).ok()),
            ..Overrides::NONE
        };
        workload(member(inst, parent, &guest_kinds), overrides, settings)
    });
    let guests = place_claims(&instances, &[])
        .into_iter()
        .flat_map(|(parent, claims)| claims.into_iter().map(move |c| (parent.clone(), c)))
        .filter_map(|(parent, claim)| guest(claim, parent))
        .map(|observed| workload(observed, Overrides::NONE, settings));
    members.chain(guests).collect()
}

fn guest_kinds_by_mac(instances: &[MeshInstance]) -> HashMap<String, WorkloadKind> {
    instances
        .iter()
        .filter_map(|inst| inst.system.as_ref())
        .flat_map(|sys| sys.claims.iter().flatten())
        .filter_map(|claim| {
            let kind = match claim.kind.as_str() {
                "vm" => WorkloadKind::Vm,
                "lxc" => WorkloadKind::Lxc,
                _ => return None,
            };
            Some(claim.macs.iter().map(move |mac| (mac.to_lowercase(), kind)))
        })
        .flatten()
        .collect()
}

fn member(
    inst: &MeshInstance,
    parent: Option<String>,
    guest_kinds: &HashMap<String, WorkloadKind>,
) -> WorkloadReading {
    let system = inst.system.as_ref();
    let kind = system
        .into_iter()
        .flat_map(|sys| &sys.macs)
        .find_map(|mac| guest_kinds.get(&mac.to_lowercase()).copied())
        .unwrap_or(WorkloadKind::Machine);
    let (state, health) = member_condition(inst);
    WorkloadReading {
        id: inst.peer_id.clone(),
        name: system
            .and_then(|sys| sys.hostname.clone())
            .unwrap_or_else(|| inst.label.clone()),
        parent,
        kind,
        member: true,
        plugin: None,
        state,
        health,
        version: inst.version.clone().unwrap_or_default(),
        available: inst.update_latest.clone().filter(|_| inst.update_available),
        pin: inst.pinned_to.clone(),
        routes: Routes::new(),
        updated_at: inst.last_checked,
    }
}

fn member_condition(inst: &MeshInstance) -> (WorkloadState, Health) {
    if inst.role == "local" {
        return (WorkloadState::Running, healthy(HealthState::Ok));
    }
    match inst.state {
        SystemState::Up => (WorkloadState::Running, healthy(HealthState::Ok)),
        SystemState::Asleep => (WorkloadState::Asleep, healthy(HealthState::Ok)),
        SystemState::Busy => (WorkloadState::Waking, healthy(HealthState::Degraded)),
        SystemState::Unreachable => (
            WorkloadState::Unknown,
            unwell(
                HealthState::Down,
                "unreachable",
                inst,
                "the last probe failed",
            ),
        ),
        SystemState::Stale => (
            WorkloadState::Unknown,
            unwell(
                HealthState::Unknown,
                "stale",
                inst,
                "orca has no fresh observation of this system",
            ),
        ),
    }
}

const fn healthy(state: HealthState) -> Health {
    Health {
        state,
        findings: Vec::new(),
    }
}

fn unwell(state: HealthState, kind: &str, inst: &MeshInstance, fallback: &str) -> Health {
    let fix = contract::ManualSteps::new(format!("{} is not answering", inst.label))
        .step(
            "Check the system",
            "Confirm it is powered on and orca is running on it.",
        )
        .command(format!("orca workloads get {}", inst.peer_id));
    Health {
        state,
        findings: vec![
            contract::diagnostics::finding(
                kind,
                inst.peer_id.as_str(),
                contract::Severity::Crit,
                inst.error.clone().unwrap_or_else(|| fallback.to_owned()),
                "",
            )
            .fix(fix),
        ],
    }
}

fn guest_kind(claim: &ClaimNode) -> WorkloadKind {
    match claim.kind.as_str() {
        "vm" => WorkloadKind::Vm,
        "lxc" => WorkloadKind::Lxc,
        "container" if claim.provider == "podman" => WorkloadKind::Podman,
        "container" => WorkloadKind::Docker,
        _ => WorkloadKind::Unknown,
    }
}

fn guest(claim: ClaimNode, parent: String) -> Option<WorkloadReading> {
    let id = claim.identity.id()?.as_str().to_owned();
    let kind = guest_kind(&claim);
    let state = match claim.state.as_deref() {
        Some("running") => WorkloadState::Running,
        Some("stopped" | "exited") => WorkloadState::Stopped,
        Some("paused") => WorkloadState::Paused,
        _ => WorkloadState::Unknown,
    };
    let health = match state {
        WorkloadState::Running => HealthState::Ok,
        WorkloadState::Stopped
        | WorkloadState::Paused
        | WorkloadState::Asleep
        | WorkloadState::Waking
        | WorkloadState::Unknown => HealthState::Unknown,
    };
    Some(WorkloadReading {
        id,
        name: claim.label,
        parent: Some(parent),
        kind,
        member: false,
        plugin: Some(claim.provider),
        state,
        health: healthy(health),
        version: String::new(),
        available: None,
        pin: None,
        routes: claim.routes,
        updated_at: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{inst, with_iface_mac};
    use contract::api::{IsEmpty, ListQuery, Sort, SortDir};
    use contract::paging::{Page, paged};
    use contract::resource::Query;
    use contract::topology::TopologyClaim;

    const VM_UUID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";
    const APP_UUID: &str = "01890a5d-ac96-774b-bcce-b302099a8058";

    fn settings() -> InheritedSettings {
        InheritedSettings {
            timezone: Some(Tz::AmericaChicago),
            channel: Channel::Stable,
            auto_update: true,
        }
    }

    fn claiming(mut host: MeshInstance, claim: TopologyClaim) -> MeshInstance {
        if let Some(sys) = host.system.as_mut() {
            sys.claims.get_or_insert_default().push(claim);
        }
        host
    }

    fn fleet() -> Vec<MeshInstance> {
        let hypervisor = claiming(
            claiming(
                inst("thor", "local", "thor"),
                TopologyClaim {
                    kind: "vm".into(),
                    id: "100".into(),
                    uuid: VM_UUID.into(),
                    name: "freyr".into(),
                    macs: vec!["aa:bb:cc:00:00:01".into()],
                    provider: "proxmox".into(),
                    provider_instance: "thor".into(),
                    ..Default::default()
                },
            ),
            TopologyClaim {
                kind: "lxc".into(),
                id: "101".into(),
                uuid: APP_UUID.into(),
                name: "adguard".into(),
                provider: "proxmox".into(),
                provider_instance: "thor".into(),
                state: Some("running".into()),
                ..Default::default()
            },
        );
        let mut guest_member =
            with_iface_mac(inst("freyr", "system", "freyr"), "AA:BB:CC:00:00:01");
        guest_member.channel = Some("beta".into());
        guest_member.state = SystemState::Unreachable;
        let mut desk = inst("loki", "system", "loki");
        desk.last_checked = Some(utils::time::Timestamp::at_unix_seconds(1_760_000_900));
        vec![hypervisor, guest_member, desk]
    }

    fn query(filter: WorkloadFilter) -> Query<Workload> {
        ListQuery {
            cursor: None,
            limit: None,
            q: None,
            filter,
            sort: None,
        }
    }

    fn listed(all: Vec<Workload>, query: &Query<Workload>) -> Page<Workload> {
        paged::<Workload>(all, query).expect("a page")
    }

    fn ids(page: &Page<Workload>) -> Vec<&str> {
        page.items.iter().map(|w| w.id.0.as_str()).collect()
    }

    #[test]
    fn members_and_guests_form_one_tree() {
        let all = assemble(&fleet(), settings());
        let freyr = find(all.clone(), "freyr").expect("freyr");
        assert_eq!(freyr.kind, WorkloadKind::Vm);
        assert!(freyr.member);
        assert_eq!(
            freyr.parent,
            Some(WorkloadId(StoredId::stored("thor".to_owned())))
        );
        let adguard = find(all.clone(), APP_UUID).expect("adguard");
        assert_eq!(adguard.kind, WorkloadKind::Lxc);
        assert!(!adguard.member);
        assert_eq!(adguard.plugin.as_deref(), Some("proxmox"));
        assert_eq!(adguard.state, WorkloadState::Running);
        assert_eq!(
            find(all.clone(), &APP_UUID.to_uppercase())
                .expect("upper")
                .id,
            adguard.id
        );
        assert_eq!(
            find(all.clone(), &APP_UUID.replace('-', ""))
                .expect("bare")
                .id,
            adguard.id
        );
        assert!(find(all.clone(), VM_UUID).is_err());
        assert_eq!(find(all, "loki").expect("loki").kind, WorkloadKind::Machine);
    }

    #[test]
    fn an_exec_target_resolves_by_uuid_or_native_id_to_its_host() {
        let docker = claiming(
            inst("freyr-peer", "system", "freyr"),
            TopologyClaim {
                kind: "container".into(),
                id: "syncthing".into(),
                uuid: "01890a5d-ac96-774b-bcce-b302099a8059".into(),
                name: "syncthing".into(),
                provider: "docker".into(),
                provider_instance: "freyr".into(),
                ..Default::default()
            },
        );
        let mut all = fleet();
        all.push(docker);
        let lxc = exec_target_in(&all, APP_UUID).expect("lxc by uuid");
        assert_eq!(
            lxc,
            ExecTarget {
                kind: WorkloadKind::Lxc,
                native_id: "101".into(),
                provider_instance: "thor".into(),
                host: "thor".into(),
            }
        );
        assert_eq!(exec_target_in(&all, "101"), Some(lxc));
        let container = exec_target_in(&all, "syncthing").expect("container by name");
        assert_eq!(container.kind, WorkloadKind::Docker);
        assert_eq!(container.host, "freyr");
        assert!(exec_target_in(&all, "loki").is_none());
    }

    #[test]
    fn an_ambiguous_native_id_resolves_to_nothing() {
        let twin = claiming(
            inst("baldur", "system", "baldur"),
            TopologyClaim {
                kind: "lxc".into(),
                id: "101".into(),
                name: "other".into(),
                provider: "proxmox".into(),
                provider_instance: "baldur".into(),
                ..Default::default()
            },
        );
        let mut all = fleet();
        all.push(twin);
        assert!(exec_target_in(&all, "101").is_none());
        assert_eq!(
            exec_target_in(&all, APP_UUID).map(|t| t.host),
            Some("thor".into())
        );
    }

    #[test]
    fn an_unknown_passthrough_kind_round_trips_exactly() {
        let kind: PassthroughKind = serde_json::from_str("\"Thunderbolt\"").unwrap();
        assert_eq!(kind, PassthroughKind::Other("Thunderbolt".to_owned()));
        assert_eq!(serde_json::to_string(&kind).unwrap(), "\"Thunderbolt\"");
        let usb = serde_json::to_string(&PassthroughKind::Usb).unwrap();
        assert_eq!(
            serde_json::from_str::<PassthroughKind>(&usb).unwrap(),
            PassthroughKind::Usb
        );
    }

    #[test]
    fn a_missing_id_is_not_found() {
        let error = find(assemble(&fleet(), settings()), "nope").unwrap_err();
        let code = error
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.as_ref().map(ToString::to_string));
        assert_eq!(code.as_deref(), Some("workloads.not_found"));
    }

    #[test]
    fn effective_values_fall_back_to_the_settings() {
        let all = assemble(&fleet(), settings());
        let freyr = find(all.clone(), "freyr").expect("freyr");
        assert_eq!(freyr.channel, Some(Channel::Beta));
        assert_eq!(freyr.effective_channel, Channel::Beta);
        assert_eq!(freyr.versioned.channel, Channel::Beta);
        let loki = find(all, "loki").expect("loki");
        assert_eq!(loki.channel, None);
        assert_eq!(loki.effective_channel, Channel::Stable);
        assert_eq!(loki.timezone, None);
        assert_eq!(loki.effective_timezone, Some(Tz::AmericaChicago));
        assert_eq!(loki.auto_update, None);
        assert!(loki.effective_auto_update);
    }

    #[test]
    fn an_unreachable_member_carries_its_finding() {
        let freyr = find(assemble(&fleet(), settings()), "freyr").expect("freyr");
        assert_eq!(freyr.health.state, HealthState::Down);
        assert_eq!(
            freyr.health.findings.first().map(|f| f.kind.0.as_str()),
            Some("unreachable")
        );
    }

    #[test]
    fn list_filters_searches_sorts_and_pages() {
        let all = assemble(&fleet(), settings());
        let members = listed(
            all.clone(),
            &query(WorkloadFilter {
                member: Some(true),
                ..WorkloadFilter::default()
            }),
        );
        assert_eq!(ids(&members), ["freyr", "loki", "thor"]);

        let children = listed(
            all.clone(),
            &query(WorkloadFilter {
                parent: Some("thor".into()),
                ..WorkloadFilter::default()
            }),
        );
        assert_eq!(ids(&children), [APP_UUID, "freyr"]);

        let mut searched = query(WorkloadFilter::default());
        searched.q = Some("ADG".into());
        assert_eq!(ids(&listed(all.clone(), &searched)), [APP_UUID]);

        let mut by_update = query(WorkloadFilter {
            member: Some(true),
            ..WorkloadFilter::default()
        });
        by_update.sort = Some(Sort {
            key: WorkloadSortKey::UpdatedAt,
            dir: SortDir::Desc,
        });
        by_update.limit = Some(1);
        let first = listed(all.clone(), &by_update);
        assert_eq!(ids(&first), ["loki"]);
        assert_eq!(first.total, Some(3));
        by_update.cursor = first.next_cursor;
        assert_eq!(ids(&listed(all, &by_update)).len(), 1);
    }

    #[test]
    fn every_sort_pages_through_inserts_without_duplicates_or_skips() {
        use orca::clap::ValueEnum;
        for key in WorkloadSortKey::value_variants() {
            for dir in [SortDir::Asc, SortDir::Desc] {
                let mut all = assemble(&fleet(), settings());
                let original: Vec<String> =
                    all.iter().map(|w| w.id.0.as_str().to_owned()).collect();
                let mut walking = query(WorkloadFilter::default());
                walking.sort = Some(Sort { key: *key, dir });
                walking.limit = Some(1);
                let mut seen = Vec::new();
                loop {
                    let page = listed(all.clone(), &walking);
                    seen.extend(ids(&page).into_iter().map(str::to_owned));
                    let mut inserted = all[0].clone();
                    inserted.id = WorkloadId(StoredId::stored(format!("inserted-{}", seen.len())));
                    all.push(inserted);
                    match page.next_cursor {
                        Some(next) => walking.cursor = Some(next),
                        None => break,
                    }
                }
                let mut unique = seen.clone();
                unique.sort();
                unique.dedup();
                assert_eq!(unique.len(), seen.len(), "{key:?} {dir:?}: {seen:?}");
                assert!(
                    original.iter().all(|id| seen.contains(id)),
                    "{key:?} {dir:?}: {seen:?}"
                );
            }
        }
    }

    #[test]
    fn a_cursor_from_another_order_or_garbage_is_an_invalid_cursor() {
        let all = assemble(&fleet(), settings());
        let mut by_name = query(WorkloadFilter::default());
        by_name.limit = Some(1);
        let cursor = listed(all.clone(), &by_name).next_cursor;
        let rejected = |cursor: Option<String>, sort: Option<Sort<WorkloadSortKey>>| {
            let mut asked = query(WorkloadFilter::default());
            asked.cursor = cursor;
            asked.sort = sort;
            paged::<Workload>(all.clone(), &asked).err().and_then(|e| {
                e.downcast_ref::<contract::OrcaError>()
                    .and_then(|e| e.field.clone())
            })
        };
        let cursor_field = Some("cursor".to_owned());
        assert_eq!(
            rejected(
                cursor.clone(),
                Some(Sort {
                    key: WorkloadSortKey::UpdatedAt,
                    dir: SortDir::Asc
                })
            ),
            cursor_field
        );
        assert_eq!(
            rejected(
                cursor.clone(),
                Some(Sort {
                    key: WorkloadSortKey::Name,
                    dir: SortDir::Desc
                })
            ),
            cursor_field
        );
        assert_eq!(rejected(Some("garbage".to_owned()), None), cursor_field);
        assert_eq!(rejected(cursor, None), None);
    }

    #[test]
    fn an_empty_filter_is_empty() {
        assert!(WorkloadFilter::default().is_empty());
        let filter = WorkloadFilter {
            health: Some(HealthState::Ok),
            ..WorkloadFilter::default()
        };
        assert!(!filter.is_empty());
    }

    #[test]
    fn placement_follows_parent_and_member() {
        remember_placements(&assemble(&fleet(), settings()));
        assert_eq!(
            Workload::placement("freyr"),
            Placement {
                parent: Some(StoredId::stored("thor".to_owned())),
                member: true,
            }
        );
        assert_eq!(
            Workload::placement(APP_UUID),
            Placement {
                parent: Some(StoredId::stored("thor".to_owned())),
                member: false,
            }
        );
        assert_eq!(Workload::placement("unknown"), Placement::default());
    }
}
