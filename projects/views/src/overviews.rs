use chrono::DateTime;
use derive_tool::orca_tool;

use crate::actions::{PlanAction, plan};
use crate::args::{MountIdArgs, NoViewArgs, PluginIdArgs, ScopeArgs};
use crate::build::{
    RowParts, Trouble, addr, attention, breakdown, fact, facts, headline, id_of, link, of_ref,
    page, reference, remediation, row, rows, slice, status, target, tile, txt, word, worst,
};
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, ChartSlice, DestinationKind, FolderLocationView,
    HealthLevel, MountDetail, MountList, MountProtocol, MountSource, MountSummary, Progress,
    ProtocolView, RefKind, ReplicationEndpoint, ReplicationFolderView, ReplicationList,
    ReplicationPair, ScopeOption, SeamPage, Series, SeriesPoint, StorageOverview, StorageSystemRow,
    Tone, Wording,
};
use crate::source::{
    Accounts, Backup, Backups, ConfigStatus, History, HistoryQuery, Instances, MediaProviders,
    MountRow, Nothing, Notifications, Plugins, ReplicationRow, Replications, RolloutArtifact,
    RolloutQuery, Rollouts, Roster, Secrets, Shares, fetch,
};

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct Paging {
    limit: u32,
}

const PAGE: Paging = Paging { limit: 500 };

fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = n;
    let mut unit = 0_usize;
    let mut rest = 0_u64;
    while value >= 1000 && unit + 1 < UNITS.len() {
        rest = value % 1000;
        value /= 1000;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("B");
    if value < 100 && unit > 0 {
        format!("{value}.{} {name}", rest / 100)
    } else {
        format!("{value} {name}")
    }
}

fn when(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M UTC").to_string())
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupRun {
    kind: String,
    instance: String,
}

fn back_up_again(r: &Backup, ctx: &contract::ToolCtx) -> Option<AllowedAction> {
    plan(
        ctx,
        PlanAction {
            verb: "backup.run",
            label: "Back up again",
            aria: txt(&format!("Back up {} {} again", r.kind, r.instance)),
            intent: ActionIntent::Primary,
        },
        &BackupRun {
            kind: r.kind.clone(),
            instance: r.instance.clone(),
        },
    )
}

fn backup_findings(b: &Backups, ctx: &contract::ToolCtx) -> Vec<crate::model::Attention> {
    let mut found = Vec::new();
    for (i, e) in b.system_errors.iter().enumerate() {
        found.push(attention(
            &format!("backup:error:{i}"),
            Trouble {
                health: HealthLevel::Warn,
                title: txt("A system did not answer for its backups"),
                cause: txt(e),
                remedies: vec![link(
                    &format!("backup:error:{i}:systems"),
                    "Check systems",
                    txt("Check which systems answer"),
                    target(DestinationKind::Systems, None),
                )],
            },
            target(DestinationKind::Backups, None),
        ));
    }
    let unverified = b.backups.iter().filter(|r| r.checksum.is_none()).count();
    if let Some(first) = b.backups.iter().find(|r| r.checksum.is_none()) {
        found.push(attention(
            "backup:unverified",
            Trouble {
                health: HealthLevel::Warn,
                title: txt(&match unverified {
                    1 => "1 backup has no checksum".to_owned(),
                    n => format!("{n} backups have no checksum"),
                }),
                cause: txt(
                    "Without a recorded checksum a backup cannot be verified before it is restored.",
                ),
                remedies: back_up_again(first, ctx).into_iter().collect(),
            },
            target(DestinationKind::Backups, None),
        ));
    }
    found
}

fn backup_row(r: &Backup, ctx: &contract::ToolCtx) -> crate::model::Row {
    let mut line = row(
        &r.id,
        txt(&format!("{} · {}", r.kind, r.instance)),
        txt(&format!(
            "{} · {} · on {}",
            when(r.created_ms),
            bytes(r.size_bytes),
            r.system
        )),
        RowParts {
            status: Some(if r.checksum.is_some() {
                status("checksum recorded", Tone::Success)
            } else {
                status("no checksum", Tone::Warning)
            }),
            ..RowParts::default()
        },
    );
    line.actions = back_up_again(r, ctx).into_iter().collect();
    line
}

#[must_use]
pub(crate) fn backups(b: &Backups, ctx: &contract::ToolCtx) -> SeamPage {
    let unverified = b.backups.iter().filter(|r| r.checksum.is_none()).count();
    let mut out = page(
        "Backups",
        "What is backed up, where, when, and whether its checksum is recorded",
        backup_findings(b, ctx),
        "Every system answered",
    );
    out.tiles = vec![
        tile("backups", "Backups", b.backups.len(), HealthLevel::Ok),
        tile(
            "unverified",
            "Without a checksum",
            unverified,
            if unverified > 0 {
                HealthLevel::Warn
            } else {
                HealthLevel::Ok
            },
        ),
    ];
    out.blocks = vec![
        breakdown(
            "checksums",
            "Checksums",
            vec![
                slice(
                    "recorded",
                    "Checksum recorded",
                    b.backups.len() - unverified,
                    Tone::Success,
                ),
                slice("missing", "No checksum", unverified, Tone::Warning),
            ],
        ),
        rows(
            "backups",
            "Backups",
            b.backups.iter().map(|r| backup_row(r, ctx)).collect(),
            "Nothing is backed up yet",
        ),
    ];
    out
}

#[must_use]
pub(crate) fn accounts(a: &Accounts) -> SeamPage {
    let mut out = page(
        "Users",
        "Accounts orca manages in every app",
        Vec::new(),
        "All accounts as recorded",
    );
    out.headline = txt(&format!("{} accounts", a.accounts.len()));
    out.blocks = vec![rows(
        "accounts",
        "Accounts",
        a.accounts
            .iter()
            .map(|acc| {
                let person = reference(RefKind::Person, &acc.id, &acc.name);
                row(
                    &acc.id,
                    vec![of_ref(&person)],
                    txt(&format!(
                        "{} · {}",
                        acc.kind.replace('_', " "),
                        acc.provider
                    )),
                    RowParts {
                        status: Some(if acc.enabled {
                            status("enabled", Tone::Success)
                        } else {
                            status("disabled", Tone::Neutral)
                        }),
                        badges: acc.roles.iter().map(|r| status(r, Tone::Info)).collect(),
                        ..RowParts::default()
                    },
                )
            })
            .collect(),
        "No accounts are recorded yet",
    )];
    out
}

#[must_use]
pub(crate) fn libraries(m: &MediaProviders) -> SeamPage {
    let mut out = page(
        "Libraries",
        "Every media library, whichever app serves it",
        Vec::new(),
        "All libraries as registered",
    );
    out.headline = txt(&format!("{} libraries", m.providers.len()));
    out.blocks = vec![rows(
        "libraries",
        "Libraries",
        m.providers
            .iter()
            .map(|p| {
                row(
                    &format!("library:{}:{}", p.name, p.media_type),
                    txt(&p.media_type.replace('_', " ")),
                    txt(&p.name),
                    RowParts {
                        badges: p.roles.iter().map(|r| status(r, Tone::Info)).collect(),
                        ..RowParts::default()
                    },
                )
            })
            .collect(),
        "No media apps are registered yet",
    )];
    out
}

#[must_use]
pub(crate) fn notifications(n: &Notifications) -> SeamPage {
    let active: Vec<_> = n
        .notifications
        .iter()
        .filter(|x| x.state == "active")
        .collect();
    let attention_items = active
        .iter()
        .filter(|x| x.severity == "error" || x.severity == "critical")
        .map(|x| {
            attention(
                &format!("notify:{}", x.key),
                Trouble {
                    health: if x.severity == "critical" {
                        HealthLevel::Critical
                    } else {
                        HealthLevel::Warn
                    },
                    title: txt(&x.title),
                    cause: txt(x
                        .body
                        .as_deref()
                        .unwrap_or(&format!("Raised by {}.", x.source))),
                    remedies: vec![link(
                        &format!("notify:{}:systems", x.key),
                        "Check systems",
                        txt(&format!("Check the systems behind {}", x.title)),
                        target(DestinationKind::Systems, None),
                    )],
                },
                target(DestinationKind::Notifications, None),
            )
        })
        .collect();
    let mut out = page(
        "Notifications",
        "What orca has raised, newest first",
        attention_items,
        "Nothing needs attention",
    );
    out.blocks = vec![rows(
        "notifications",
        "Notifications",
        n.notifications
            .iter()
            .map(|x| {
                let tone = match x.severity.as_str() {
                    "critical" | "error" => Tone::Error,
                    "warn" => Tone::Warning,
                    _ => Tone::Info,
                };
                row(
                    &x.key,
                    txt(&x.title),
                    txt(&format!("{} · {}", x.source, when(x.created_at))),
                    RowParts {
                        status: Some(status(
                            &x.state,
                            if x.state == "active" {
                                tone
                            } else {
                                Tone::Neutral
                            },
                        )),
                        badges: vec![status(&x.severity, tone)],
                        ..RowParts::default()
                    },
                )
            })
            .collect(),
        "No notifications",
    )];
    out
}

#[must_use]
pub(crate) fn secrets(s: &Secrets) -> SeamPage {
    let mut out = page(
        "Secrets",
        "Secret references and where they are kept; values stay in the store",
        Vec::new(),
        "All references as recorded",
    );
    out.headline = txt(&format!("{} secrets", s.secrets.len()));
    out.blocks = vec![rows(
        "secrets",
        "Secrets",
        s.secrets
            .iter()
            .map(|x| {
                let r = reference(RefKind::Secret, &format!("secret:{}", x.name), &x.name);
                let mut summary = x.backend.clone();
                if let Some(d) = &x.description {
                    summary = format!("{summary} · {d}");
                }
                row(
                    &format!("secret:{}", x.name),
                    vec![of_ref(&r)],
                    txt(&summary),
                    RowParts {
                        status: Some(status(
                            &format!(
                                "updated {}",
                                x.updated_at.get(..10).unwrap_or(&x.updated_at)
                            ),
                            Tone::Neutral,
                        )),
                        ..RowParts::default()
                    },
                )
            })
            .collect(),
        "No secrets are recorded yet",
    )];
    out
}

fn plugin_status(raw: &str) -> crate::model::Status {
    match raw {
        "loaded" => status("loaded", Tone::Success),
        "failed" => status("failed", Tone::Error),
        "installed" => status("installed", Tone::Info),
        other => status(other, Tone::Neutral),
    }
}

#[must_use]
pub(crate) fn plugins(p: &Plugins) -> SeamPage {
    let failed: Vec<_> = p.plugins.iter().filter(|x| x.status == "failed").collect();
    let attention_items = failed
        .iter()
        .map(|x| {
            let to = target(
                DestinationKind::Plugin,
                Some(id_of(&format!("plugin:{}", x.name))),
            );
            attention(
                &format!("plugin:{}", x.name),
                Trouble {
                    health: HealthLevel::Warn,
                    title: txt(&format!("{} did not load", x.name)),
                    cause: txt("A plugin that fails to load serves none of its tools until it loads again."),
                    remedies: vec![link(
                        &format!("plugin:{}:open", x.name),
                        "Open the plugin",
                        txt(&format!("Open the plugin {}", x.name)),
                        to,
                    )],
                },
                to,
            )
        })
        .collect();
    let mut out = page(
        "Plugins",
        "Installed and available plugins",
        attention_items,
        "Every installed plugin loaded",
    );
    out.blocks = vec![rows(
        "plugins",
        "Plugins",
        p.plugins
            .iter()
            .map(|x| {
                row(
                    &format!("plugin:{}", x.name),
                    txt(&x.name),
                    txt(&format!(
                        "{} · {} tools{}",
                        x.installed_version
                            .clone()
                            .unwrap_or_else(|| "not installed".to_owned()),
                        x.tool_count,
                        if x.sideloaded { " · sideloaded" } else { "" }
                    )),
                    RowParts {
                        status: Some(plugin_status(&x.status)),
                        link: Some(target(
                            DestinationKind::Plugin,
                            Some(id_of(&format!("plugin:{}", x.name))),
                        )),
                        ..RowParts::default()
                    },
                )
            })
            .collect(),
        "No plugins",
    )];
    out
}

#[must_use]
pub(crate) fn plugin(p: &Plugins, id: uuid::Uuid) -> Option<SeamPage> {
    let x = p
        .plugins
        .iter()
        .find(|x| id_of(&format!("plugin:{}", x.name)) == id)?;
    let mut out = page(
        &x.name,
        "Plugin",
        Vec::new(),
        &plugin_status(&x.status).label,
    );
    out.blocks = vec![facts(
        "facts",
        "Plugin",
        vec![
            fact(
                "version",
                "Version",
                txt(x.installed_version.as_deref().unwrap_or("not installed")),
            ),
            fact("status", "Status", txt(&x.status)),
            fact("tools", "Tools", txt(&x.tool_count.to_string())),
            fact(
                "sideloaded",
                "Sideloaded",
                txt(if x.sideloaded { "yes" } else { "no" }),
            ),
        ],
    )];
    Some(out)
}

fn change_findings(s: &ConfigStatus) -> Vec<crate::model::Attention> {
    let mut attention_items = Vec::new();
    if let Some(held) = &s.held {
        attention_items.push(attention(
            "config:held",
            Trouble {
                health: HealthLevel::Warn,
                title: txt(&format!(
                    "Commit {} is held for approval",
                    held.plan.commit.get(..7).unwrap_or(&held.plan.commit)
                )),
                cause: txt(&format!(
                    "{} changes wait for an approver with the authority the commit needs.",
                    held.plan.changes.len()
                )),
                remedies: vec![link(
                    "config:held:actions",
                    "Review approvals",
                    txt("Review what waits for approval"),
                    target(DestinationKind::Actions, None),
                )],
            },
            target(DestinationKind::Changes, None),
        ));
    }
    if !s.daemon_live {
        attention_items.push(attention(
            "config:liveness",
            Trouble {
                health: HealthLevel::Warn,
                title: txt("The config source loop is not running"),
                cause: txt(if s.liveness.is_empty() {
                    "This system does not follow the config repo until the loop runs."
                } else {
                    &s.liveness
                }),
                remedies: vec![link(
                    "config:liveness:systems",
                    "Check this system",
                    txt("Check this system"),
                    target(DestinationKind::Systems, None),
                )],
            },
            target(DestinationKind::Changes, None),
        ));
    }
    attention_items
}

#[must_use]
pub(crate) fn changes(s: &ConfigStatus) -> SeamPage {
    let attention_items = change_findings(s);
    let mut out = page(
        "Config changes",
        "Declared state from the config repo, and what this system applied",
        attention_items,
        "In step with the config repo",
    );
    let mut items = vec![
        fact(
            "repo",
            "Repo",
            s.repo
                .as_ref()
                .map_or_else(|| txt("not configured"), |r| vec![addr(&r.url)]),
        ),
        fact(
            "branch",
            "Branch",
            txt(s.repo.as_ref().map_or("none", |r| r.branch.as_str())),
        ),
        fact(
            "checkout",
            "Checkout",
            txt(if s.checkout_present {
                "present"
            } else {
                "missing"
            }),
        ),
        fact("head", "Head", txt(s.head.as_deref().unwrap_or("none"))),
        fact(
            "applied",
            "Applied",
            txt(s.applied_commit.as_deref().unwrap_or("nothing yet")),
        ),
        fact(
            "objects",
            "Declared objects",
            txt(&s.live_config_rows.to_string()),
        ),
    ];
    if s.head.is_some() && s.head != s.applied_commit {
        items.push(fact("drift", "Pending", txt("head is not applied yet")));
    }
    out.blocks = vec![facts("repo", "Config repo", items)];
    out
}

fn artifact_name(a: &RolloutArtifact) -> String {
    match a {
        RolloutArtifact::Orca => "orca".to_owned(),
        RolloutArtifact::Plugin { name } => name.clone(),
    }
}

fn rollout_row(p: &crate::source::RolloutRow) -> crate::model::Row {
    let tone = match p.state.as_str() {
        "completed" => Tone::Success,
        "halted" => Tone::Error,
        "paused" => Tone::Warning,
        "rolling" => Tone::Info,
        _ => Tone::Neutral,
    };
    let ring = p
        .current_ring
        .as_deref()
        .map_or_else(String::new, |r| format!(" · ring {r}"));
    row(
        &p.id,
        txt(&format!(
            "{} {} · {}",
            artifact_name(&p.artifact),
            p.version,
            p.channel
        )),
        txt(&format!(
            "{} healthy · {} failed · {} held{ring}",
            p.healthy, p.failed, p.held
        )),
        RowParts {
            status: Some(status(&p.state, tone)),
            progress: (p.targets > 0).then(|| Progress {
                percent: f64::from(u32::try_from(p.healthy * 100 / p.targets).unwrap_or(100)),
                label: txt(&format!("{} of {}", p.healthy, p.targets)),
            }),
            ..RowParts::default()
        },
    )
}

fn release_row(w: &crate::source::WatchedRelease) -> crate::model::Row {
    row(
        &format!("release:{}:{}", artifact_name(&w.artifact), w.channel),
        txt(&format!("{} · {}", artifact_name(&w.artifact), w.channel)),
        txt(w.latest.as_deref().unwrap_or("no release seen")),
        RowParts {
            status: Some(w.error.as_deref().map_or_else(
                || status("watching", Tone::Success),
                |e| status(e, Tone::Warning),
            )),
            ..RowParts::default()
        },
    )
}

#[must_use]
pub(crate) fn rollouts(r: &Rollouts) -> SeamPage {
    let attention_items = r
        .plans
        .iter()
        .filter(|p| p.state == "halted")
        .map(|p| {
            attention(
                &format!("rollout:{}", p.id),
                Trouble {
                    health: HealthLevel::Critical,
                    title: txt(&format!(
                        "{} {} is halted",
                        artifact_name(&p.artifact),
                        p.version
                    )),
                    cause: txt(&format!(
                        "{} of {} systems failed, so the release stopped before the next ring.",
                        p.failed, p.targets
                    )),
                    remedies: vec![link(
                        &format!("rollout:{}:releases", p.id),
                        "Open releases",
                        txt(&format!("Open the {} release", artifact_name(&p.artifact))),
                        target(DestinationKind::Releases, None),
                    )],
                },
                target(DestinationKind::Rollouts, None),
            )
        })
        .collect();
    let mut out = page(
        "Rollouts",
        "How releases reach the fleet",
        attention_items,
        "No rollout needs attention",
    );
    out.blocks = vec![
        rows(
            "plans",
            "Rollouts",
            r.plans.iter().map(rollout_row).collect(),
            "No rollouts yet",
        ),
        rows(
            "releases",
            "Watched releases",
            r.releases.iter().map(release_row).collect(),
            "No release channels are watched",
        ),
    ];
    out
}

fn system_name(roster: &Roster, id: &str) -> String {
    roster
        .members
        .iter()
        .find(|m| m.id == id)
        .map_or_else(|| id.to_owned(), |m| m.label.clone())
}

fn scopes(roster: &Roster, current: Option<uuid::Uuid>) -> Vec<ScopeOption> {
    let mut out = vec![ScopeOption {
        id: None,
        label: txt("Fleet"),
        current: current.is_none(),
    }];
    out.extend(roster.members.iter().map(|m| ScopeOption {
        id: Some(id_of(&m.id)),
        label: vec![of_ref(&reference(RefKind::System, &m.id, &m.label))],
        current: current == Some(id_of(&m.id)),
    }));
    out
}

fn titled(word_text: &str, roster: &Roster, scope: Option<uuid::Uuid>) -> Wording {
    roster
        .members
        .iter()
        .find(|m| Some(id_of(&m.id)) == scope)
        .map_or_else(
            || txt(word_text),
            |m| {
                vec![
                    word(&format!("{word_text} on ")),
                    of_ref(&reference(RefKind::System, &m.id, &m.label)),
                ]
            },
        )
}

fn mount_health(raw: &str) -> (crate::model::Status, HealthLevel) {
    match raw {
        "ok" => (status("mounted", Tone::Success), HealthLevel::Ok),
        "stale" => (status("stale", Tone::Error), HealthLevel::Critical),
        "missing" => (status("missing", Tone::Error), HealthLevel::Critical),
        "timeout" => (status("timed out", Tone::Warning), HealthLevel::Warn),
        "error" => (status("error", Tone::Error), HealthLevel::Critical),
        "write_denied" => (status("writes denied", Tone::Warning), HealthLevel::Warn),
        _ => (status("unknown", Tone::Neutral), HealthLevel::Unknown),
    }
}

fn mount_cause(raw: &str) -> &'static str {
    match raw {
        "stale" => "The server stopped answering for this mount, so reads and writes hang.",
        "missing" => "Nothing is mounted at the target path, so apps see an empty folder.",
        "timeout" => "The mount did not answer in time when orca last checked it.",
        "write_denied" => "The share is mounted but refuses writes from this host.",
        "error" => "The mount failed when orca last checked it.",
        _ => "orca has not been able to check this mount.",
    }
}

fn protocol_of(fstype: Option<&str>) -> ProtocolView {
    match fstype {
        Some("cifs" | "smb") => ProtocolView {
            kind: MountProtocol::Smb3,
            label: "SMB".to_owned(),
        },
        _ => ProtocolView {
            kind: MountProtocol::Nfs4,
            label: "NFS".to_owned(),
        },
    }
}

#[must_use]
pub(crate) fn mount_summary(m: &MountRow, roster: &Roster, shares: &Shares) -> MountSummary {
    let (s, health) = mount_health(&m.health);
    let share = shares.shares.iter().find(|x| x.id == m.share.id);
    let share_ref = reference(
        RefKind::Share,
        &m.share.id,
        share.map_or(&m.name, |x| x.name.as_str()),
    );
    let host = reference(
        RefKind::System,
        &m.host.id,
        &system_name(roster, &m.host.id),
    );
    let sources: Vec<MountSource> = m
        .routes
        .iter()
        .enumerate()
        .map(|(i, r)| MountSource {
            id: id_of(&format!("{}:source:{i}", m.id)),
            rank: i64::try_from(i + 1).unwrap_or(i64::MAX),
            server: reference(RefKind::System, &format!("route:{}", r.value), &r.value),
            address: r.value.clone(),
            path: r.path.clone().unwrap_or_default(),
            status: match (r.enabled, r.active) {
                (false, _) => status("disabled", Tone::Neutral),
                (true, Some(a)) if a.drift => status("active, options drifted", Tone::Warning),
                (true, Some(_)) => status("active", Tone::Success),
                (true, None) => status(&r.kind.replace('_', " "), Tone::Neutral),
            },
            latency_ms: None,
            replication: None,
            actions: Vec::new(),
        })
        .collect();
    let active = sources
        .iter()
        .find(|x| x.status.tone == Tone::Success || x.status.tone == Tone::Warning);
    MountSummary {
        id: id_of(&m.id),
        protocol: protocol_of(share.and_then(|x| x.fstype.as_deref())),
        headline: active.map_or_else(|| txt(&s.label), |a| vec![word("From "), addr(&a.address)]),
        remediation: (health != HealthLevel::Ok).then(|| {
            remediation(
                &format!("{}:health", m.id),
                Trouble {
                    health,
                    title: vec![
                        of_ref(&share_ref),
                        word(&format!(" is {} on ", s.label)),
                        of_ref(&host),
                    ],
                    cause: txt(mount_cause(&m.health)),
                    remedies: vec![link(
                        &format!("{}:host", m.id),
                        "Check the host",
                        vec![word("Check "), of_ref(&host)],
                        target(DestinationKind::Systems, Some(host.id)),
                    )],
                },
            )
        }),
        status: s,
        overall: health,
        share: share_ref,
        host,
        target: m.target.clone(),
        sources,
        contexts: Vec::new(),
        last_event: None,
    }
}

fn mount_attention(mounts: &[MountSummary]) -> Vec<crate::model::Attention> {
    mounts
        .iter()
        .filter(|m| m.overall != HealthLevel::Ok)
        .map(|m| {
            let to = target(DestinationKind::Mount, Some(m.id));
            let (cause, remedies) = m.remediation.as_ref().map_or_else(
                || (txt(&m.status.label), Vec::new()),
                |r| (r.cause.clone().unwrap_or_default(), r.actions.clone()),
            );
            let mut remedies = remedies;
            remedies.insert(
                0,
                link(
                    &format!("{}:open", m.id),
                    "Open the mount",
                    vec![word("Open the mount of "), of_ref(&m.share)],
                    to,
                ),
            );
            attention(
                &format!("mount:{}", m.id),
                Trouble {
                    health: m.overall,
                    title: vec![
                        of_ref(&m.share),
                        word(&format!(" is {} on ", m.status.label)),
                        of_ref(&m.host),
                    ],
                    cause,
                    remedies,
                },
                to,
            )
        })
        .collect()
}

#[must_use]
pub(crate) fn mount_list(
    mounts: &[MountRow],
    roster: &Roster,
    shares: &Shares,
    scope: Option<uuid::Uuid>,
) -> MountList {
    let summaries: Vec<MountSummary> = mounts
        .iter()
        .filter(|m| scope.is_none_or(|s| id_of(&m.host.id) == s))
        .map(|m| mount_summary(m, roster, shares))
        .collect();
    let attention_items = mount_attention(&summaries);
    MountList {
        title: titled("Mounts", roster, scope),
        scopes: scopes(roster, scope),
        health: worst(attention_items.iter().map(|a| a.health)),
        headline: headline(
            attention_items.len(),
            &format!("{} mounts · all mounted", summaries.len()),
        ),
        attention: attention_items,
        mounts: summaries,
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn mount_detail(m: &MountRow, roster: &Roster, shares: &Shares) -> MountDetail {
    let s = mount_summary(m, roster, shares);
    MountDetail {
        rank_note: txt("orca mounts the first live source and fails over down the list."),
        rank: AllowedAction {
            id: format!("{}:rank", s.id),
            label: txt("Save order"),
            aria_label: vec![word("Save order for share "), of_ref(&s.share)],
            intent: ActionIntent::Primary,
            available: false,
            reason: Some(txt("Re-ranking sources is not built yet (orca#1587).")),
            opens: ActionOpens::Plan,
        },
        facts: vec![
            fact("target", "Mounted at", vec![addr(&s.target)]),
            fact("protocol", "Protocol", txt(&s.protocol.label)),
            fact(
                "enabled",
                "Managed",
                txt(if m.enabled { "yes" } else { "disabled" }),
            ),
        ],
        events: Vec::new(),
        suggestions: Vec::new(),
        actions: Vec::new(),
        id: s.id,
        share: s.share,
        host: s.host,
        target: s.target,
        protocol: s.protocol,
        status: s.status,
        overall: s.overall,
        headline: s.headline,
        sources: s.sources,
        contexts: s.contexts,
        last_event: s.last_event,
        remediation: s.remediation,
    }
}

const FULL_PCT: u8 = 90;

const fn usage_tone(used: u8) -> Tone {
    if used >= FULL_PCT {
        Tone::Error
    } else if used >= 75 {
        Tone::Warning
    } else {
        Tone::Success
    }
}

fn disk_attention(member: &crate::source::Member) -> Option<crate::model::Attention> {
    let disk = member.disk.as_ref().filter(|d| d.used_pct >= FULL_PCT)?;
    let system = reference(RefKind::System, &member.id, &member.label);
    Some(attention(
        &format!("disk:{}", member.id),
        Trouble {
            health: HealthLevel::Warn,
            title: vec![
                word("The disk of "),
                of_ref(&system),
                word(" is almost full"),
            ],
            cause: vec![
                word(&format!("{}% of ", disk.used_pct)),
                addr(&disk.path),
                word(" is used. Writes fail once it fills."),
            ],
            remedies: vec![link(
                &format!("disk:{}:system", member.id),
                "Check the system",
                vec![word("Check "), of_ref(&system)],
                target(DestinationKind::Systems, Some(system.id)),
            )],
        },
        target(DestinationKind::Storage, Some(system.id)),
    ))
}

fn usage_history(roster: &Roster, history: Option<&History>) -> Vec<Series> {
    let (Some(local), Some(h)) = (roster.members.iter().find(|m| m.is_local()), history) else {
        return Vec::new();
    };
    let mut points: Vec<SeriesPoint> = h
        .points
        .iter()
        .filter_map(|p| {
            let total = p.fs_total_gb.filter(|t| *t > 0)?;
            let used = p.fs_used_gb?;
            let pct = u32::try_from(used.saturating_mul(100) / total).unwrap_or(100);
            Some(SeriesPoint {
                at: p.ts.saturating_mul(1000),
                value: f64::from(pct),
            })
        })
        .collect();
    points.sort_by_key(|p| p.at);
    if points.is_empty() {
        return Vec::new();
    }
    vec![Series {
        id: format!("disk:{}", local.id),
        label: vec![
            word("Disk used on "),
            of_ref(&reference(RefKind::System, &local.id, &local.label)),
        ],
        points,
    }]
}

#[must_use]
pub(crate) fn storage_overview(
    mounts: &[MountRow],
    roster: &Roster,
    shares: &Shares,
    scope: Option<uuid::Uuid>,
    history: Option<&History>,
) -> StorageOverview {
    let list = mount_list(mounts, roster, shares, scope);
    let members: Vec<&crate::source::Member> = roster
        .members
        .iter()
        .filter(|m| scope.is_none_or(|s| id_of(&m.id) == s))
        .collect();
    let mut found = list.attention.clone();
    found.extend(members.iter().filter_map(|m| disk_attention(m)));
    let count = found.len();
    let health = worst(found.iter().map(|a| a.health));
    found.truncate(crate::build::TOP_ATTENTION);
    let usage: Vec<ChartSlice> = members
        .iter()
        .filter_map(|m| {
            let disk = m.disk.as_ref()?;
            Some(ChartSlice {
                id: m.id.clone(),
                label: vec![of_ref(&reference(RefKind::System, &m.id, &m.label))],
                value: f64::from(disk.used_pct),
                tone: usage_tone(disk.used_pct),
                target: Some(target(DestinationKind::Storage, Some(id_of(&m.id)))),
            })
        })
        .collect();
    let systems: Vec<StorageSystemRow> = roster
        .members
        .iter()
        .filter(|m| scope.is_none_or(|s| id_of(&m.id) == s))
        .map(|member| {
            let count = list
                .mounts
                .iter()
                .filter(|x| x.host.id == id_of(&member.id))
                .count();
            let used = member.disk.as_ref().map_or(0, |d| d.used_pct);
            StorageSystemRow {
                system: reference(RefKind::System, &member.id, &member.label),
                health: if used >= FULL_PCT {
                    HealthLevel::Warn
                } else {
                    HealthLevel::Ok
                },
                usage: Progress {
                    percent: f64::from(used),
                    label: txt(&member.disk.as_ref().map_or_else(
                        || "disk not reported".to_owned(),
                        |d| format!("{used}% of {}", d.path),
                    )),
                },
                summary: txt(&format!("{count} mounts")),
                headline: txt(if used >= FULL_PCT {
                    "Disk almost full"
                } else {
                    "Healthy"
                }),
            }
        })
        .collect();
    StorageOverview {
        title: titled("Storage", roster, scope),
        scopes: scopes(roster, scope),
        health,
        headline: headline(
            count,
            &format!("{} mounts · all mounted", list.mounts.len()),
        ),
        tiles: vec![
            tile("mounts", "Mounts", list.mounts.len(), list.health),
            tile("shares", "Shares", shares.shares.len(), HealthLevel::Ok),
        ],
        attention: found,
        systems,
        usage,
        history: usage_history(roster, history),
        flows: Vec::new(),
        flow_note: txt("Shares are exported by storage servers and mounted on hosts."),
    }
}

async fn storage_inputs(
    ctx: &contract::ToolCtx,
) -> anyhow::Result<(Vec<MountRow>, Roster, Shares)> {
    let mounts: Vec<MountRow> = fetch("storage.mount.list", &Nothing {}, ctx).await?;
    let roster: Roster = fetch("system.list", &Instances { instances: true }, ctx).await?;
    let shares: Shares = fetch("storage.share.list", &PAGE, ctx).await?;
    Ok((mounts, roster, shares))
}

#[orca_tool(id = "019b5810-4055-7bf2-94db-5ee457bb93c5", domain = "backup", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["backup.list"], description = "Every recorded backup across the fleet, with its checksum state and any system that did not answer.")]
async fn backup_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(backups(&fetch("backup.list", &PAGE, ctx).await?, ctx))
}

#[orca_tool(id = "019b57ab-72a5-7d0d-8b71-28135eda9052", domain = "account", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["account.list"], description = "Every account orca manages, its kind, provider and roles.")]
async fn account_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(accounts(&fetch("account.list", &PAGE, ctx).await?))
}

#[orca_tool(id = "019b5804-8c4a-7f50-9d94-83345fa5806f", domain = "library", verb = "overview", role = "read", execute_gated = false, data_mutation = false, tool_calls = ["media.list"], description = "Every media library the registered apps serve.")]
async fn library_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(libraries(&fetch("media.list", &PAGE, ctx).await?))
}

#[orca_tool(id = "019b5805-13d3-7a4c-8df5-32f450c6bace", domain = "notify", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["notify.list"], description = "What orca has raised, with active errors as attention.")]
async fn notify_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(notifications(&fetch("notify.list", &PAGE, ctx).await?))
}

#[orca_tool(id = "019b579b-9535-75b7-a5a8-8a4550798bf0", domain = "secret", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["secrets.list"], description = "Secret references and the backend that keeps each; values never leave the store.")]
async fn secret_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(secrets(&fetch("secrets.list", &PAGE, ctx).await?))
}

#[orca_tool(id = "019b5794-f21a-7daa-8e7d-6fec5c4e99f7", domain = "plugin", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["plugin.list"], description = "Installed and available plugins, with any that failed to load as attention.")]
async fn plugin_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(plugins(&fetch("plugin.list", &PAGE, ctx).await?))
}

#[orca_tool(id = "019b57a5-32e1-7349-b84d-a82d58c99404", domain = "plugin", verb = "view", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["plugin.list"], description = "One plugin: version, state and tool count.")]
async fn plugin_view_verb(args: PluginIdArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    let list: Plugins = fetch("plugin.list", &PAGE, ctx).await?;
    plugin(&list, args.plugin_id)
        .ok_or_else(|| contract::OrcaError::not_found("This plugin is not installed").into())
}

#[orca_tool(id = "019b57a9-c6a2-703f-a2f7-de175bd4a362", domain = "change", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["config.source.status"], description = "The config repo this system follows, what it applied, and any plan held for approval.")]
async fn change_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(changes(
        &fetch("config.source.status", &Nothing {}, ctx).await?,
    ))
}

#[orca_tool(id = "019b57ff-5a26-7f37-bf27-b3fe56b0aac2", domain = "rollout", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["rollout.list"], description = "Every rollout plan and watched release, with halted rollouts as attention.")]
async fn rollout_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    Ok(rollouts(
        &fetch("rollout.list", &RolloutQuery { scope: "all" }, ctx).await?,
    ))
}

#[orca_tool(id = "019b5818-cb2e-7b5f-aad6-11875ba6805a", domain = "storage", verb = "overview", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list", "system.history"], description = "Storage for the fleet or one system: mounts, shares, each system's disk use as a chart, and this system's disk use over time.")]
async fn storage_overview_tool_verb(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageOverview> {
    let (mounts, roster, shares) = storage_inputs(ctx).await?;
    let history: History = fetch("system.history", &HistoryQuery { limit: 720 }, ctx).await?;
    Ok(storage_overview(
        &mounts,
        &roster,
        &shares,
        args.scope_id,
        Some(&history),
    ))
}

#[orca_tool(id = "019b5802-f846-731d-8ca2-32df55008658", domain = "storage.mount", verb = "summary", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list"], description = "Every mount for the fleet or one system, with its sources and health.")]
async fn storage_mount_summary_verb(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MountList> {
    let (mounts, roster, shares) = storage_inputs(ctx).await?;
    Ok(mount_list(&mounts, &roster, &shares, args.scope_id))
}

#[orca_tool(id = "019b57bb-2737-7c75-8dd3-891e5d6a8256", domain = "storage.mount", verb = "view", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.mount.list", "system.list", "storage.share.list"], description = "One mount: its sources in rank order, health and where it is mounted.")]
async fn storage_mount_view_verb(
    args: MountIdArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MountDetail> {
    let (mounts, roster, shares) = storage_inputs(ctx).await?;
    mounts
        .iter()
        .find(|m| id_of(&m.id) == args.mount_id)
        .map(|m| mount_detail(m, &roster, &shares))
        .ok_or_else(|| contract::OrcaError::not_found("This mount is not in this fleet").into())
}

fn endpoint_system(roster: &Roster, value: &str) -> crate::model::Ref {
    roster
        .members
        .iter()
        .find(|m| m.label == value || m.id == value)
        .map_or_else(
            || reference(RefKind::System, &format!("host:{value}"), value),
            |m| reference(RefKind::System, &m.id, &m.label),
        )
}

fn engine_label(provider: &str) -> String {
    match provider {
        "syncthing" => "Syncthing".to_owned(),
        "zfs_send" => "ZFS send".to_owned(),
        "rsync" => "rsync".to_owned(),
        "pbs_sync" => "PBS sync".to_owned(),
        other => other.to_owned(),
    }
}

fn unknown_sync(r: &ReplicationRow, engine: &str) -> crate::model::RemediationView {
    let name = reference(RefKind::Replication, &r.id, &r.name);
    remediation(
        &format!("{}:unknown", r.id),
        Trouble {
            health: HealthLevel::Unknown,
            title: vec![
                word("orca cannot see whether "),
                of_ref(&name),
                word(" is in sync"),
            ],
            cause: txt(&format!(
                "No {engine} adapter reports sync state to orca yet, so conflicts and lag are not shown."
            )),
            remedies: vec![link(
                &format!("{}:plugins", r.id),
                "Open plugins",
                txt(&format!("Open plugins to add the {engine} adapter")),
                target(DestinationKind::Plugins, None),
            )],
        },
    )
}

#[must_use]
pub(crate) fn replication_pair(r: &ReplicationRow, roster: &Roster) -> ReplicationPair {
    let systems: Vec<crate::model::Ref> = r
        .routes
        .iter()
        .map(|x| endpoint_system(roster, &x.value))
        .collect();
    let mut title = vec![word(&format!("{}: ", r.name))];
    for (i, sys) in systems.iter().enumerate() {
        if i > 0 {
            title.push(word(" ↔ "));
        }
        title.push(of_ref(sys));
    }
    let engine = engine_label(&r.provider);
    let (state, health) = if r.enabled {
        (
            status("sync state not reported", Tone::Neutral),
            HealthLevel::Unknown,
        )
    } else {
        (status("paused", Tone::Neutral), HealthLevel::Ok)
    };
    ReplicationPair {
        id: id_of(&r.id),
        name: r.name.clone(),
        title,
        kind_label: engine.clone(),
        endpoints: systems
            .iter()
            .map(|sys| ReplicationEndpoint {
                id: id_of(&format!("{}:{}", r.id, sys.id)),
                system: sys.clone(),
                role_label: "member".to_owned(),
            })
            .collect(),
        folders: vec![ReplicationFolderView {
            id: id_of(&format!("{}:folder", r.id)),
            label: r.folder.clone(),
            locations: r
                .routes
                .iter()
                .zip(systems.iter())
                .map(|(x, sys)| FolderLocationView {
                    system: sys.clone(),
                    path: x.path.clone().unwrap_or_default(),
                })
                .collect(),
        }],
        ignores: Vec::new(),
        headline: txt(&state.label),
        status: state,
        health,
        facts: vec![
            fact("engine", "Engine", txt(&engine)),
            fact("folder", "Folder", vec![addr(&r.folder)]),
            fact("members", "Members", txt(&systems.len().to_string())),
        ],
        remediation: (health == HealthLevel::Unknown).then(|| unknown_sync(r, &engine)),
        conflicts: Vec::new(),
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn replication_list(
    rows: &Replications,
    roster: &Roster,
    scope: Option<uuid::Uuid>,
) -> ReplicationList {
    let pairs: Vec<ReplicationPair> = rows
        .endpoints
        .iter()
        .map(|r| replication_pair(r, roster))
        .filter(|p| scope.is_none_or(|s| p.endpoints.iter().any(|e| e.system.id == s)))
        .collect();
    let unknown = pairs
        .iter()
        .filter(|p| p.health == HealthLevel::Unknown)
        .count();
    ReplicationList {
        title: titled("Replication", roster, scope),
        scopes: scopes(roster, scope),
        health: worst(pairs.iter().map(|p| p.health)),
        headline: txt(&match (pairs.len(), unknown) {
            (n, 0) => format!("{n} replication pairs"),
            (n, u) => format!("{n} replication pairs · sync state not reported for {u}"),
        }),
        attention: Vec::new(),
        pairs,
        actions: Vec::new(),
    }
}

#[orca_tool(id = "019b57a2-41b6-7b1c-b8b3-b3cb5be0b041", domain = "storage.replication", verb = "summary", role = "admin", execute_gated = false, data_mutation = false, tool_calls = ["storage.replication.list", "system.list"], description = "Every replication pair for the fleet or one system: its engine, members and folder. Sync state shows once an engine adapter reports it.")]
async fn storage_replication_summary_verb(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ReplicationList> {
    let rows: Replications = fetch(
        "storage.replication.list",
        &ReplicationPage { limit: 200 },
        ctx,
    )
    .await?;
    let roster: Roster = fetch("system.list", &Instances { instances: true }, ctx).await?;
    Ok(replication_list(&rows, &roster, args.scope_id))
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct ReplicationPage {
    limit: u32,
}

#[cfg(test)]
mod tests {
    use crate::source::{Backups, MountRow, Roster, Shares};

    #[test]
    fn a_backup_without_a_checksum_is_flagged() {
        let b: Backups = serde_json::from_str(r#"{"backups":[{"id":"b1","kind":"vzdump","instance":"jellyfin","createdMs":1798200000000,"sizeBytes":2100000000,"system":"frigg"}],"systemErrors":["thor: unreachable"]}"#).unwrap();
        let page = super::backups(&b, &tool_registry::test_ctx());
        assert_eq!(page.attention.len(), 2);
        assert!(page.attention.iter().all(|a| a.cause.is_some()));
        assert_eq!(page.tiles[1].value, crate::build::txt("1"));
    }

    #[test]
    fn a_stale_mount_needs_attention_and_scopes_to_its_host() {
        let mounts: Vec<MountRow> = serde_json::from_str(r#"[{"id":"m1","name":"media","share":{"id":"s1"},"host":{"id":"0193a6f0-0000-7000-8000-000000000001"},"target":"/mnt/media","health":"stale","routes":[{"kind":"lan_v4","value":"192.0.2.20","path":"/mnt/user/media","enabled":true}],"enabled":true}]"#).unwrap();
        let roster: Roster = serde_json::from_str(
            r#"{"members":[{"id":"0193a6f0-0000-7000-8000-000000000001","label":"frigg"}]}"#,
        )
        .unwrap();
        let shares: Shares =
            serde_json::from_str(r#"{"shares":[{"id":"s1","name":"media"}]}"#).unwrap();
        let list = super::mount_list(&mounts, &roster, &shares, None);
        assert_eq!(list.attention.len(), 1);
        let other = super::mount_list(&mounts, &roster, &shares, Some(crate::build::id_of("x")));
        assert!(other.mounts.is_empty());
        assert_eq!(super::bytes(2_100_000_000), "2.1 GB");
        assert!(!list.attention[0].actions.is_empty());
    }

    #[test]
    fn a_replication_pair_names_its_members_and_says_its_state_is_unknown() {
        let rows: crate::source::Replications = serde_json::from_str(r#"{"endpoints":[{"name":"media-replica","id":"0193a6f0-0000-7000-8000-0000000000f1","provider":"syncthing","folder":"media","routes":[{"kind":"lan_v4","value":"willow","path":"/mnt/media"},{"kind":"lan_v4","value":"maple","path":"/mnt/media"}],"enabled":true}]}"#).unwrap();
        let roster: Roster = serde_json::from_str(
            r#"{"members":[{"id":"0193a6f0-0000-7000-8000-000000000001","label":"willow"}]}"#,
        )
        .unwrap();
        let list = super::replication_list(&rows, &roster, None);
        assert_eq!(list.pairs.len(), 1);
        assert_eq!(list.pairs[0].endpoints.len(), 2);
        assert!(list.pairs[0].remediation.is_some());
        let scoped = super::replication_list(
            &rows,
            &roster,
            Some(crate::build::id_of("0193a6f0-0000-7000-8000-000000000001")),
        );
        assert_eq!(scoped.pairs.len(), 1);
    }

    #[test]
    fn storage_charts_each_systems_disk_and_flags_a_full_one() {
        let roster: Roster = serde_json::from_str(
            r#"{"members":[{"id":"0193a6f0-0000-7000-8000-000000000001","label":"frigg","role":"local","disk":{"path":"/","usedPct":93}}]}"#,
        )
        .unwrap();
        let history: crate::source::History = serde_json::from_str(
            r#"{"points":[{"ts":1798200000,"fs_total_gb":100,"fs_used_gb":92},{"ts":1798190000,"fs_total_gb":100,"fs_used_gb":90}]}"#,
        )
        .unwrap();
        let shares: Shares = serde_json::from_str(r#"{"shares":[]}"#).unwrap();
        let view = super::storage_overview(&[], &roster, &shares, None, Some(&history));
        assert_eq!(view.usage.len(), 1);
        assert_eq!(view.attention.len(), 1);
        assert!((view.history[0].points[0].value - 90.0).abs() < f64::EPSILON);
    }
}
