use contract::ToolCtx;
use derive_tool::orca_tool;
use serde::Serialize;
use storage::MountHealth;
use system::host::DiskTone;
use system_storage::shares::EndpointEntry as ShareEntry;
use system_storage::storage_tools::MountView;
use uuid::Uuid;

use crate::args::{MountIdArgs, ScopeArgs};
use crate::build::{
    Concern, TOP_ATTENTION, attention, automatic, count, fact, headline, health_of, manual, of_ref,
    remediation, status, target, txt, word,
};
use crate::model::{
    Attention, DestinationKind, DiskGroup, DiskList, DiskView, FolderLocationView, HealthLevel,
    ItemKey, MountDetail, MountList, MountProtocol, MountSource, MountSummary, Progress, RefKind,
    ReplicationList, ReplicationPair, RichText, ScopeOption, Series, SeriesPoint, StorageOverview,
    StorageSystemRow, Tone,
};
use crate::source::{Member, NoFilter, fetch, fetch_all, is_local, subject, system_ref, v7};

fn scopes(roster: &[Member], current: Option<Uuid>) -> Vec<ScopeOption> {
    let mut out = vec![ScopeOption {
        id: None,
        label: txt("Fleet"),
        current: current.is_none(),
    }];
    out.extend(roster.iter().filter_map(|m| {
        subject(RefKind::System, &m.id, &m.label).map(|r| ScopeOption {
            id: Some(r.id),
            current: current == Some(r.id),
            label: vec![of_ref(&r)],
        })
    }));
    out
}

fn titled(what: &str, roster: &[Member], scope: Option<Uuid>) -> RichText {
    roster
        .iter()
        .filter_map(|m| subject(RefKind::System, &m.id, &m.label))
        .find(|r| Some(r.id) == scope)
        .map_or_else(
            || txt(what),
            |r| vec![word(&format!("{what} on ")), of_ref(&r)],
        )
}

fn in_scope(m: &Member, scope: Option<Uuid>) -> bool {
    scope.is_none_or(|s| v7(&m.id) == Some(s))
}

const fn mount_state(h: MountHealth) -> (&'static str, Tone, HealthLevel) {
    match h {
        MountHealth::Ok => ("mounted", Tone::Success, HealthLevel::Ok),
        MountHealth::Stale => ("stale", Tone::Error, HealthLevel::Critical),
        MountHealth::Missing => ("not mounted", Tone::Error, HealthLevel::Critical),
        MountHealth::Timeout => ("timed out", Tone::Warning, HealthLevel::Warn),
        MountHealth::Error => ("failing", Tone::Error, HealthLevel::Critical),
        MountHealth::WriteDenied => ("refusing writes", Tone::Warning, HealthLevel::Warn),
        MountHealth::Unknown => ("not reported", Tone::Neutral, HealthLevel::Unknown),
    }
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
struct Remount<'a> {
    id: &'a str,
    trigger: bool,
}

fn mount_remedy(m: &MountView) -> Option<contract::remediation::Remedy> {
    let remount = |cause: &str| {
        automatic(
            "Remount it",
            cause,
            "storage.mount.update",
            &Remount {
                id: &m.id,
                trigger: true,
            },
        )
    };
    match m.health {
        MountHealth::Ok => None,
        MountHealth::Stale => Some(remount(
            "The server stopped answering for this mount, so reads and writes hang.",
        )),
        MountHealth::Missing => Some(remount(
            "Nothing is mounted at the target path, so apps see an empty folder.",
        )),
        MountHealth::Timeout => Some(remount(
            "The mount did not answer in time when orca last checked it.",
        )),
        MountHealth::Error => Some(remount("The mount failed when orca last checked it.")),
        MountHealth::WriteDenied => Some(manual(
            "How to allow writes again",
            "The share is mounted but refuses writes from this host; a remount does not fix it.",
            &[(
                "Fix the share's permissions",
                "On the storage server, give the mounting account write access to the share again.",
            )],
        )),
        MountHealth::Unknown => Some(manual(
            "How to get its state",
            "The host that owns this mount has not reported it yet.",
            &[(
                "Check the host",
                "Make sure the host is on and orca runs there; its mounts report within a minute.",
            )],
        )),
    }
}

fn protocol(share: Option<&ShareEntry>) -> Option<MountProtocol> {
    share.and_then(|s| MountProtocol::of_fstype(&s.fstype))
}

#[must_use]
pub(crate) fn mount_summary(
    m: &MountView,
    roster: &[Member],
    shares: &[ShareEntry],
    ctx: &ToolCtx,
) -> Option<MountSummary> {
    let (label, tone, health) = mount_state(m.health);
    let share = shares.iter().find(|x| x.id == m.share.id);
    let mount = subject(RefKind::Mount, &m.id, &m.name)?;
    let share_ref = subject(
        RefKind::Share,
        &m.share.id,
        share.map_or(&m.name, |x| x.name.as_str()),
    )?;
    let host = system_ref(roster, &m.host.id);
    let key = ItemKey::entity(mount.id);
    let sources: Vec<MountSource> = m
        .routes
        .iter()
        .zip(1..)
        .map(
            |(r, rank): (&system_storage::storage_tools::MountRoute, usize)| MountSource {
                key: key.under(&format!("{}:{}", r.kind, r.value)),
                rank,
                server: system_ref(roster, &r.value),
                kind_label: utils::route::RouteKind::parse(&r.kind)
                    .map_or_else(|| r.kind.clone(), |k| k.label().to_owned()),
                path: r.path.clone().unwrap_or_default(),
                status: match (r.enabled, r.active.as_ref()) {
                    (false, _) => status("turned off", Tone::Neutral),
                    (true, Some(a)) if a.drift => status("in use, options drifted", Tone::Warning),
                    (true, Some(_)) => status("in use", Tone::Success),
                    (true, None) => status("standby", Tone::Neutral),
                },
            },
        )
        .collect();
    let remediation_view = mount_remedy(m).map(|remedy| {
        remediation(
            &Concern {
                key: key.clone(),
                health,
                title: vec![
                    of_ref(&share_ref),
                    word(&format!(" is {label} on ")),
                    crate::build::named(host.as_ref(), &m.host.id),
                ],
                remedy,
            },
            ctx,
        )
    });
    Some(MountSummary {
        mount,
        share: share_ref,
        host,
        target: m.target.clone(),
        protocol: protocol(share),
        status: status(label, tone),
        health,
        sources,
        remediation: remediation_view,
    })
}

fn mount_attention(mounts: &[MountSummary]) -> Vec<Attention> {
    mounts
        .iter()
        .filter_map(|m| {
            m.remediation.clone().map(|remedy| Attention {
                remedy,
                target: target(DestinationKind::Mount, Some(m.mount.id)),
            })
        })
        .collect()
}

#[must_use]
pub(crate) fn mount_list(
    mounts: &[MountView],
    roster: &[Member],
    shares: &[ShareEntry],
    scope: Option<Uuid>,
    ctx: &ToolCtx,
) -> MountList {
    let summaries: Vec<MountSummary> = mounts
        .iter()
        .filter(|m| scope.is_none_or(|s| v7(&m.host.id) == Some(s)))
        .filter_map(|m| mount_summary(m, roster, shares, ctx))
        .collect();
    let mut found = mount_attention(&summaries);
    let found_count = found.len();
    let health = health_of(&found);
    found.truncate(TOP_ATTENTION);
    MountList {
        title: titled("Mounts", roster, scope),
        scopes: scopes(roster, scope),
        health,
        headline: headline(
            found_count,
            &format!(
                "{} · all mounted",
                count(summaries.len(), "mount", "mounts")
            ),
        ),
        attention: found,
        mounts: summaries,
    }
}

const fn disk_health(tone: DiskTone) -> HealthLevel {
    match tone {
        DiskTone::Ok => HealthLevel::Ok,
        DiskTone::Warn => HealthLevel::Warn,
        DiskTone::Critical => HealthLevel::Critical,
    }
}

fn usage(d: &system::host::DiskPressure) -> Progress {
    Progress {
        percent: f64::from(d.used_pct),
        label: vec![
            word(&format!("{}% of ", d.used_pct)),
            crate::build::addr(&d.path),
        ],
    }
}

pub(crate) const FREE_UP_SPACE: &str = "Free up space\u{2026}";

#[derive::orca_struct(serialize_only, no_schema, no_clone, no_debug)]
#[serde(rename_all = "camelCase")]
struct CleanupArgs<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    system_id: Option<&'a str>,
    classes: &'a [system_storage::disk_guard::CleanupClass],
}

pub(crate) fn low_disk(member: &Member) -> Option<(&system::host::DiskPressure, HealthLevel)> {
    let disk = member.disk.as_ref()?;
    let health = disk_health(disk.tone);
    (health != HealthLevel::Ok).then_some((disk, health))
}

pub(crate) fn low_disk_label(member: &Member, disk: &system::host::DiskPressure) -> String {
    disk.avail_gb.map_or_else(
        || format!("Disk low on {}: {}% used", member.label, disk.used_pct),
        |gb| format!("Disk low on {}: {gb} GB free", member.label),
    )
}

pub(crate) fn cleanup_remedy(
    member: &Member,
    disk: &system::host::DiskPressure,
) -> contract::Remedy {
    let args = CleanupArgs {
        system_id: (!is_local(member)).then_some(member.id.as_str()),
        classes: &system_storage::disk_guard::CleanupClass::SAFE,
    };
    automatic(
        FREE_UP_SPACE,
        &format!(
            "{}% of {} is used. Writes fail once it fills. The cleanup removes only rebuildable data and shows exactly what it frees before it runs.",
            disk.used_pct, disk.path
        ),
        system_storage::disk_guard::CLEANUP_TOOL,
        &args,
    )
}

pub(crate) fn disk_finding(member: &Member) -> Option<Concern> {
    let (disk, health) = low_disk(member)?;
    let system = subject(RefKind::System, &member.id, &member.label)?;
    Some(Concern {
        key: ItemKey::entity(system.id).under("disk"),
        health,
        title: txt(&low_disk_label(member, disk)),
        remedy: cleanup_remedy(member, disk),
    })
}

struct DiskAttention {
    found: Vec<Attention>,
    found_count: usize,
    health: HealthLevel,
}

fn disks_in<'a>(
    roster: &'a [Member],
    scope: Option<Uuid>,
    ctx: &ToolCtx,
) -> (Vec<&'a Member>, DiskAttention) {
    let members: Vec<&Member> = roster.iter().filter(|m| in_scope(m, scope)).collect();
    let mut found: Vec<Attention> = members
        .iter()
        .filter_map(|m| disk_finding(m))
        .map(|f| attention(&f, target(DestinationKind::Disks, scope), ctx))
        .collect();
    let found_count = found.len();
    let health = health_of(&found);
    found.truncate(TOP_ATTENTION);
    (
        members,
        DiskAttention {
            found,
            found_count,
            health,
        },
    )
}

fn usage_history(
    roster: &[Member],
    scope: Option<Uuid>,
    history: &system_ops::history_tools::SystemHistoryOutput,
) -> Vec<Series> {
    let Some(local) = roster
        .iter()
        .find(|m| is_local(m))
        .filter(|m| in_scope(m, scope))
    else {
        return Vec::new();
    };
    let Some(system) = subject(RefKind::System, &local.id, &local.label) else {
        return Vec::new();
    };
    let mut points: Vec<SeriesPoint> = history
        .points
        .iter()
        .filter_map(|p| {
            let total = p.fs_total_gb.filter(|t| *t > 0)?;
            let used = p.fs_used_gb?;
            Some(SeriesPoint {
                at: p.ts.saturating_mul(1000),
                value: f64::from(u32::try_from(used.saturating_mul(100) / total).unwrap_or(100)),
            })
        })
        .collect();
    points.sort_by_key(|p| p.at);
    if points.is_empty() {
        return Vec::new();
    }
    vec![Series {
        key: ItemKey::entity(system.id).under("disk"),
        label: vec![word("Disk used on "), of_ref(&system)],
        points,
    }]
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StorageInputs<'a> {
    pub(crate) mounts: &'a MountList,
    pub(crate) roster: &'a [Member],
    pub(crate) shares: usize,
    pub(crate) history: &'a system_ops::history_tools::SystemHistoryOutput,
}

#[must_use]
pub(crate) fn storage_overview(
    inputs: &StorageInputs<'_>,
    scope: Option<Uuid>,
    ctx: &ToolCtx,
) -> StorageOverview {
    let StorageInputs {
        mounts,
        roster,
        shares,
        history,
    } = *inputs;
    let (
        members,
        DiskAttention {
            found,
            found_count,
            health,
        },
    ) = disks_in(roster, scope, ctx);
    let health = health.max(mounts.health);
    let systems = members
        .iter()
        .filter_map(|member| {
            let system = subject(RefKind::System, &member.id, &member.label)?;
            Some(StorageSystemRow {
                health: member
                    .disk
                    .as_ref()
                    .map_or(HealthLevel::Unknown, |d| disk_health(d.tone)),
                usage: member.disk.as_ref().map(usage),
                mounts: mounts
                    .mounts
                    .iter()
                    .filter(|x| x.host.as_ref().is_some_and(|h| h.id == system.id))
                    .count(),
                system,
            })
        })
        .collect();
    StorageOverview {
        title: titled("Storage", roster, scope),
        scopes: scopes(roster, scope),
        health,
        headline: headline(found_count, &count(members.len(), "system", "systems")),
        tiles: vec![
            crate::model::Tile {
                target: Some(target(DestinationKind::Mounts, scope)),
                ..crate::build::tile("mounts", "Mounts", mounts.mounts.len(), mounts.health)
            },
            crate::build::tile("shares", "Shares", shares, HealthLevel::Ok),
        ],
        attention: found,
        systems,
        history: usage_history(roster, scope, history),
    }
}

#[must_use]
pub(crate) fn disk_list(roster: &[Member], scope: Option<Uuid>, ctx: &ToolCtx) -> DiskList {
    let (
        members,
        DiskAttention {
            found,
            found_count,
            health,
        },
    ) = disks_in(roster, scope, ctx);
    DiskList {
        title: titled("Disks", roster, scope),
        scopes: scopes(roster, scope),
        health,
        headline: headline(found_count, "Every disk has room"),
        attention: found,
        groups: members
            .iter()
            .filter_map(|m| {
                let system = subject(RefKind::System, &m.id, &m.label)?;
                Some(DiskGroup {
                    disks: m
                        .disk
                        .iter()
                        .map(|d| DiskView {
                            key: ItemKey::entity(system.id).under(&d.path),
                            mounted_at: d.path.clone(),
                            health: disk_health(d.tone),
                            usage: usage(d),
                            smart: status("SMART not reported", Tone::Neutral),
                        })
                        .collect(),
                    system,
                })
            })
            .collect(),
    }
}

fn pair(
    r: &system_storage::replication::EndpointEntry,
    roster: &[Member],
    ctx: &ToolCtx,
) -> Option<ReplicationPair> {
    let pair = subject(RefKind::Replication, &r.id, &r.name)?;
    let (state, health) = if r.enabled {
        (
            status("sync state not reported", Tone::Neutral),
            HealthLevel::Unknown,
        )
    } else {
        (status("paused", Tone::Neutral), HealthLevel::Ok)
    };
    let remediation_view = (health == HealthLevel::Unknown).then(|| {
        remediation(
            &Concern {
                key: ItemKey::entity(pair.id).under("unknown"),
                health,
                title: vec![
                    word("orca cannot see whether "),
                    of_ref(&pair),
                    word(" is in sync"),
                ],
                remedy: manual(
                    "How to see its sync state",
                    &format!("No {} adapter reports sync state to orca yet.", r.provider),
                    &[(
                        "Add the adapter",
                        &format!("Install the plugin that reports {} sync state.", r.provider),
                    )],
                ),
            },
            ctx,
        )
    });
    Some(ReplicationPair {
        engine: r.provider.clone(),
        folder: r.folder.clone(),
        locations: r
            .routes
            .iter()
            .map(|x| FolderLocationView {
                system: system_ref(roster, &x.value),
                name: x.value.clone(),
                path: x.path.clone().unwrap_or_default(),
            })
            .collect(),
        status: state,
        health,
        remediation: remediation_view,
        pair,
    })
}

#[must_use]
pub(crate) fn replication_list(
    endpoints: &[system_storage::replication::EndpointEntry],
    roster: &[Member],
    scope: Option<Uuid>,
    ctx: &ToolCtx,
) -> ReplicationList {
    let pairs: Vec<ReplicationPair> = endpoints
        .iter()
        .filter_map(|r| pair(r, roster, ctx))
        .filter(|p| {
            scope.is_none_or(|s| {
                p.locations
                    .iter()
                    .any(|l| l.system.as_ref().is_some_and(|x| x.id == s))
            })
        })
        .collect();
    let mut found: Vec<Attention> = pairs
        .iter()
        .filter_map(|p| {
            p.remediation.clone().map(|remedy| Attention {
                remedy,
                target: target(DestinationKind::Replication, Some(p.pair.id)),
            })
        })
        .collect();
    let found_count = found.len();
    let health = health_of(&found);
    found.truncate(TOP_ATTENTION);
    ReplicationList {
        title: titled("Replication", roster, scope),
        scopes: scopes(roster, scope),
        health,
        headline: headline(
            found_count,
            &count(pairs.len(), "replication pair", "replication pairs"),
        ),
        attention: found,
        pairs,
    }
}

#[derive::orca_struct(serialize_only, no_schema, copy, verbatim)]
struct History {
    limit: usize,
}

async fn mount_inputs(
    ctx: &ToolCtx,
) -> anyhow::Result<(Vec<MountView>, Vec<Member>, Vec<ShareEntry>)> {
    tokio::try_join!(
        Box::pin(fetch::<_, Vec<MountView>>(
            "storage.mount.list",
            &NoFilter {},
            ctx
        )),
        crate::source::roster(ctx),
        fetch_all::<_, system_storage::storage_tools::StorageShareRegisteredList>(
            "storage.share.list",
            &NoFilter {},
            ctx
        ),
    )
}

#[orca_tool(id = "019b5818-cb2e-7b5f-aad6-11875ba6805a", domain = "storage", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list", "system.history"], description = "Storage for the fleet or one system: each system's disk use and mount count, mounts and shares at a glance, disks filling up as attention, and this system's disk use over time.")]
async fn storage_overview_verb(args: ScopeArgs, ctx: &ToolCtx) -> anyhow::Result<StorageOverview> {
    let ((mounts, roster, shares), history) = tokio::try_join!(
        Box::pin(mount_inputs(ctx)),
        fetch::<_, system_ops::history_tools::SystemHistoryOutput>(
            "system.history",
            &History { limit: 720 },
            ctx
        ),
    )?;
    let list = mount_list(&mounts, &roster, &shares, args.scope_id, ctx);
    Ok(storage_overview(
        &StorageInputs {
            mounts: &list,
            roster: &roster,
            shares: shares.len(),
            history: &history,
        },
        args.scope_id,
        ctx,
    ))
}

#[orca_tool(id = "019b5802-f846-731d-8ca2-32df55008658", domain = "storage.mount", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list"], description = "Every mount for the fleet or one system, with its sources in rank order, its health and the fix for any that is not mounted.")]
async fn storage_mount_overview_verb(args: ScopeArgs, ctx: &ToolCtx) -> anyhow::Result<MountList> {
    let (mounts, roster, shares) = Box::pin(mount_inputs(ctx)).await?;
    Ok(mount_list(&mounts, &roster, &shares, args.scope_id, ctx))
}

#[orca_tool(id = "019b57bb-2737-7c75-8dd3-891e5d6a8256", domain = "storage.mount", verb = "view", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list"], description = "One mount: its sources in rank order, its health, where it is mounted and how.")]
async fn storage_mount_view_verb(args: MountIdArgs, ctx: &ToolCtx) -> anyhow::Result<MountDetail> {
    let (mounts, roster, shares) = Box::pin(mount_inputs(ctx)).await?;
    let m = mounts
        .iter()
        .find(|m| v7(&m.id) == Some(args.mount_id))
        .ok_or_else(|| contract::OrcaError::not_found("This mount is not in this fleet"))?;
    let summary = mount_summary(m, &roster, &shares, ctx).ok_or_else(|| {
        contract::OrcaError::internal(format!("mount {} has no UUIDv7 share", m.id))
    })?;
    Ok(MountDetail {
        rank_note: txt("orca mounts the first live source and fails over down the list."),
        facts: vec![
            fact(
                "target",
                "Mounted at",
                vec![crate::build::addr(&summary.target)],
            ),
            fact(
                "protocol",
                "Protocol",
                txt(summary
                    .protocol
                    .map_or("not reported", MountProtocol::label)),
            ),
            fact(
                "managed",
                "Managed",
                txt(if m.enabled { "yes" } else { "turned off" }),
            ),
        ],
        summary,
    })
}

#[orca_tool(id = "019b57a2-41b6-7b1c-b8b3-b3cb5be0b041", domain = "storage.replication", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.replication.list", "system.list"], description = "Every replication pair for the fleet or one system: its engine, folder and where each copy lives. A pair whose sync state no adapter reports is attention.")]
async fn storage_replication_overview_verb(
    args: ScopeArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<ReplicationList> {
    let (endpoints, roster) = tokio::try_join!(
        fetch_all::<_, system_storage::replication::StorageReplicationListOutput>(
            "storage.replication.list",
            &NoFilter {},
            ctx
        ),
        crate::source::roster(ctx),
    )?;
    Ok(replication_list(&endpoints, &roster, args.scope_id, ctx))
}

#[orca_tool(id = "019b57eb-31d4-7be5-b92b-c5f8583a9fb8", domain = "storage.disk", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["system.list"], description = "Each system's fullest disk and how full it is. SMART is not reported by any provider yet.")]
async fn storage_disk_overview_verb(args: ScopeArgs, ctx: &ToolCtx) -> anyhow::Result<DiskList> {
    Ok(disk_list(
        &crate::source::roster(ctx).await?,
        args.scope_id,
        ctx,
    ))
}
