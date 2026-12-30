use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Finding, Health, HealthState, IsEmpty, Singleton, SortDir, Versioned};
use contract::channel::Channel;
use contract::paging::Page;
use contract::resource::{Placement, Query, Resource};
use contract::topology::Routes;
use mesh::{MeshInstance, SystemState};
use utils::BoxFuture;
use utils::id::Id;

use crate::{ClaimNode, canonicalize_instances, place_claims, place_peers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InheritedSettings {
    pub channel: Channel,
    pub timezone: Option<String>,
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

#[derive::orca_struct(eq, ord, description = "The id of a workload.")]
#[orca(transparent)]
pub struct WorkloadId(pub String);

#[derive::orca_struct(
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

#[derive::orca_struct(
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

#[derive::orca_struct(eq, description = "A share mounted into a workload.")]
pub struct WorkloadMount {
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive::orca_struct(eq, description = "A disk attached to a workload.")]
pub struct WorkloadDisk {
    pub name: String,
    #[orca(optional)]
    pub size_bytes: Option<u64>,
}

#[derive::orca_struct(eq, default, copy, description = "The compute a workload has.")]
pub struct WorkloadHardware {
    #[orca(optional)]
    pub cpus: Option<u32>,
    #[orca(optional)]
    pub memory_bytes: Option<u64>,
}

#[derive::orca_struct(eq, description = "A host device passed through to a workload.")]
pub struct WorkloadPassthrough {
    pub device: String,
    pub kind: String,
}

#[derive::orca_struct(
    description = "Anything orca runs or uses, in one tree linked by `parent`: machines, guests, containers, cloud and external services."
)]
pub struct Workload {
    pub id: WorkloadId,
    pub name: String,
    #[orca(
        optional,
        description = "The workload this one runs on; `null` at the root."
    )]
    pub parent: Option<WorkloadId>,
    pub kind: WorkloadKind,
    #[orca(description = "This workload is an orca system.")]
    pub member: bool,
    #[orca(optional, description = "The plugin that reports this workload.")]
    pub plugin: Option<String>,
    pub state: WorkloadState,
    pub versioned: Versioned,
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
    pub timezone: Option<String>,
    #[orca(
        optional,
        description = "This workload's auto-update; `null` follows the settings."
    )]
    pub auto_update: Option<bool>,
    pub effective_channel: Channel,
    #[orca(optional, description = "`null` is the system's local time.")]
    pub effective_timezone: Option<String>,
    pub effective_auto_update: bool,
    #[orca(optional)]
    pub area_id: Option<String>,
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
    #[orca(
        optional,
        description = "Unix seconds this workload was last observed."
    )]
    pub updated_at: Option<i64>,
}

#[derive::orca_struct(args, default, description = "Which workloads a list returns.")]
pub struct WorkloadFilter {
    #[arg(long)]
    #[orca(
        optional,
        description = "Only the direct children of this workload id."
    )]
    pub parent: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub kind: Option<WorkloadKind>,
    #[arg(long)]
    #[orca(optional)]
    pub member: Option<bool>,
    #[arg(long)]
    #[orca(optional)]
    pub plugin: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub state: Option<WorkloadState>,
    #[arg(long)]
    #[orca(optional)]
    pub health: Option<HealthState>,
    #[arg(long)]
    #[orca(optional)]
    pub area_id: Option<Id>,
}

impl IsEmpty for WorkloadFilter {
    fn is_empty(&self) -> bool {
        self.parent.is_none()
            && self.kind.is_none()
            && self.member.is_none()
            && self.plugin.is_none()
            && self.state.is_none()
            && self.health.is_none()
            && self.area_id.is_none()
    }
}

impl WorkloadFilter {
    fn matches(&self, workload: &Workload) -> bool {
        let parent = workload.parent.as_ref().map(|p| p.0.as_str());
        self.parent.as_deref().is_none_or(|p| parent == Some(p))
            && self.kind.is_none_or(|k| workload.kind == k)
            && self.member.is_none_or(|m| workload.member == m)
            && self
                .plugin
                .as_deref()
                .is_none_or(|p| workload.plugin.as_deref() == Some(p))
            && self.state.is_none_or(|s| workload.state == s)
            && self.health.is_none_or(|h| workload.health.state == h)
            && self
                .area_id
                .as_deref()
                .is_none_or(|a| workload.area_id.as_deref() == Some(a))
    }
}

#[derive::orca_struct(args, copy, eq, description = "What a workload list is ordered by.")]
pub enum WorkloadSortKey {
    Name,
    Kind,
    Health,
    UpdatedAt,
}

#[derive::orca_struct(args, no_default, description = "Address a workload by id.")]
pub struct WorkloadKey {
    #[arg(long)]
    pub id: Id,
}

tool_registry::orca_resource!(collection Workload = "workloads", [list, get]);

impl Resource for Workload {
    type Item = Self;
    type Filter = WorkloadFilter;
    type SortKey = WorkloadSortKey;
    type Key = WorkloadKey;
    type Draft = Singleton;
    type Changes = Singleton;

    fn list(query: Query<Self>, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move { Ok(page(load(ctx).await?, &query)) })
    }

    fn get(key: WorkloadKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { find(load(ctx).await?, &key.id) })
    }

    fn placement(id: &str) -> Placement {
        PLACEMENTS
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|index| index.get(id).cloned())
            .unwrap_or_default()
    }
}

static PLACEMENTS: RwLock<Option<HashMap<String, Placement>>> = RwLock::new(None);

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
    *PLACEMENTS.write().unwrap_or_else(PoisonError::into_inner) = Some(index);
}

async fn load(ctx: &ToolCtx) -> Result<Vec<Workload>> {
    let settings = defaults(ctx).await?;
    let instances = mesh::collect_mesh_instances().await?.members;
    let workloads = assemble(&instances, &settings);
    remember_placements(&workloads);
    Ok(workloads)
}

fn find(workloads: Vec<Workload>, id: &str) -> Result<Workload> {
    workloads.into_iter().find(|w| w.id.0 == id).ok_or_else(|| {
        contract::OrcaError::not_found(format!("no workload has the id `{id}`"))
            .with_code("workloads.not_found")
            .into()
    })
}

fn page(mut workloads: Vec<Workload>, query: &Query<Workload>) -> Page<Workload> {
    workloads.retain(|w| query.filter.matches(w));
    let (key, dir) = query
        .sort
        .as_ref()
        .map_or((WorkloadSortKey::Name, SortDir::Asc), |s| (s.key, s.dir));
    workloads.sort_by(|a, b| {
        let order = compare(a, b, key);
        match dir {
            SortDir::Asc => order,
            SortDir::Desc => order.reverse(),
        }
    });
    contract::paging::ListQuery {
        search: query.q.clone(),
        page: query.page_params(),
    }
    .apply(workloads, |w| {
        [
            w.name.as_str(),
            w.id.0.as_str(),
            w.plugin.as_deref().unwrap_or_default(),
        ]
    })
}

fn compare(a: &Workload, b: &Workload, key: WorkloadSortKey) -> Ordering {
    match key {
        WorkloadSortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        WorkloadSortKey::Kind => a.kind.cmp(&b.kind),
        WorkloadSortKey::Health => a.health.state.cmp(&b.health.state),
        WorkloadSortKey::UpdatedAt => a.updated_at.cmp(&b.updated_at),
    }
    .then_with(|| a.id.cmp(&b.id))
}

struct Overrides {
    channel: Option<Channel>,
    timezone: Option<String>,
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
    updated_at: Option<i64>,
}

fn workload(
    observed: WorkloadReading,
    overrides: Overrides,
    settings: &InheritedSettings,
) -> Workload {
    let effective_channel = overrides.channel.unwrap_or(settings.channel);
    Workload {
        id: WorkloadId(observed.id),
        name: observed.name,
        parent: observed.parent.map(WorkloadId),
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
        effective_timezone: overrides
            .timezone
            .clone()
            .or_else(|| settings.timezone.clone()),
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

fn assemble(instances: &[MeshInstance], settings: &InheritedSettings) -> Vec<Workload> {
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
            channel: inst.channel.as_deref().and_then(Channel::parse),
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
                "workload.unreachable",
                inst,
                "the last probe failed",
            ),
        ),
        SystemState::Stale => (
            WorkloadState::Unknown,
            unwell(
                HealthState::Unknown,
                "workload.stale",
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

fn unwell(state: HealthState, id: &str, inst: &MeshInstance, fallback: &str) -> Health {
    let fix = contract::ManualSteps::new(format!("{} is not answering", inst.label))
        .step(
            "Check the system",
            "Confirm it is powered on and orca is running on it.",
        )
        .command(format!("orca workloads get {}", inst.peer_id));
    Health {
        state,
        findings: vec![Finding {
            id: id.to_owned(),
            cause: inst.error.clone().unwrap_or_else(|| fallback.to_owned()),
            remediation: vec![fix.into()],
            dismissed: false,
        }],
    }
}

fn guest(claim: ClaimNode, parent: String) -> Option<WorkloadReading> {
    let id = claim.identity.id()?.as_str().to_owned();
    let kind = match claim.kind.as_str() {
        "vm" => WorkloadKind::Vm,
        "lxc" => WorkloadKind::Lxc,
        "container" if claim.provider == "podman" => WorkloadKind::Podman,
        "container" => WorkloadKind::Docker,
        _ => WorkloadKind::Unknown,
    };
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
    use contract::api::{ListQuery, Sort};
    use contract::topology::TopologyClaim;

    const VM_UUID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";
    const APP_UUID: &str = "01890a5d-ac96-774b-bcce-b302099a8058";

    fn settings() -> InheritedSettings {
        InheritedSettings {
            timezone: Some("America/Chicago".to_owned()),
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
        desk.last_checked = Some(1_760_000_900);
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

    fn ids(page: &Page<Workload>) -> Vec<&str> {
        page.items.iter().map(|w| w.id.0.as_str()).collect()
    }

    #[test]
    fn members_and_guests_form_one_tree() {
        let all = assemble(&fleet(), &settings());
        let freyr = find(all.clone(), "freyr").expect("freyr");
        assert_eq!(freyr.kind, WorkloadKind::Vm);
        assert!(freyr.member);
        assert_eq!(freyr.parent, Some(WorkloadId("thor".into())));
        let adguard = find(all.clone(), APP_UUID).expect("adguard");
        assert_eq!(adguard.kind, WorkloadKind::Lxc);
        assert!(!adguard.member);
        assert_eq!(adguard.plugin.as_deref(), Some("proxmox"));
        assert_eq!(adguard.state, WorkloadState::Running);
        assert!(find(all.clone(), VM_UUID).is_err());
        assert_eq!(find(all, "loki").expect("loki").kind, WorkloadKind::Machine);
    }

    #[test]
    fn a_missing_id_is_not_found() {
        let error = find(assemble(&fleet(), &settings()), "nope").unwrap_err();
        let code = error
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.clone());
        assert_eq!(code.as_deref(), Some("workloads.not_found"));
    }

    #[test]
    fn effective_values_fall_back_to_the_settings() {
        let all = assemble(&fleet(), &settings());
        let freyr = find(all.clone(), "freyr").expect("freyr");
        assert_eq!(freyr.channel, Some(Channel::Beta));
        assert_eq!(freyr.effective_channel, Channel::Beta);
        assert_eq!(freyr.versioned.channel, Channel::Beta);
        let loki = find(all, "loki").expect("loki");
        assert_eq!(loki.channel, None);
        assert_eq!(loki.effective_channel, Channel::Stable);
        assert_eq!(loki.timezone, None);
        assert_eq!(loki.effective_timezone.as_deref(), Some("America/Chicago"));
        assert_eq!(loki.auto_update, None);
        assert!(loki.effective_auto_update);
    }

    #[test]
    fn an_unreachable_member_carries_its_finding() {
        let freyr = find(assemble(&fleet(), &settings()), "freyr").expect("freyr");
        assert_eq!(freyr.health.state, HealthState::Down);
        assert_eq!(
            freyr.health.findings.first().map(|f| f.id.as_str()),
            Some("workload.unreachable")
        );
    }

    #[test]
    fn list_filters_searches_sorts_and_pages() {
        let all = assemble(&fleet(), &settings());
        let members = page(
            all.clone(),
            &query(WorkloadFilter {
                member: Some(true),
                ..WorkloadFilter::default()
            }),
        );
        assert_eq!(ids(&members), ["freyr", "loki", "thor"]);

        let children = page(
            all.clone(),
            &query(WorkloadFilter {
                parent: Some("thor".into()),
                ..WorkloadFilter::default()
            }),
        );
        assert_eq!(ids(&children), [APP_UUID, "freyr"]);

        let mut searched = query(WorkloadFilter::default());
        searched.q = Some("ADG".into());
        assert_eq!(ids(&page(all.clone(), &searched)), [APP_UUID]);

        let mut by_update = query(WorkloadFilter {
            member: Some(true),
            ..WorkloadFilter::default()
        });
        by_update.sort = Some(Sort {
            key: WorkloadSortKey::UpdatedAt,
            dir: SortDir::Desc,
        });
        by_update.limit = Some(1);
        let first = page(all.clone(), &by_update);
        assert_eq!(ids(&first), ["loki"]);
        assert_eq!(first.total, Some(3));
        by_update.cursor = first.next_cursor;
        assert_eq!(ids(&page(all, &by_update)).len(), 1);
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
        remember_placements(&assemble(&fleet(), &settings()));
        assert_eq!(
            Workload::placement("freyr"),
            Placement {
                parent: Some("thor".into()),
                member: true,
            }
        );
        assert_eq!(
            Workload::placement(APP_UUID),
            Placement {
                parent: Some("thor".into()),
                member: false,
            }
        );
        assert_eq!(Workload::placement("unknown"), Placement::default());
    }
}
