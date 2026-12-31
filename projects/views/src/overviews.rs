use auth::accounts::store::Account;
use chrono::DateTime;
use contract::ToolCtx;
use contract::account::AccountKind;
use contract::backup::BackupRecord;
use notifications::dismissable::Notification as NotificationView;
use notifications::dismissable::{Severity, State};
use rollout::plan::PlanState;
use rollout::release::Artifact;
use rollout::tools::{PlanSummary, ReleaseWatch, RolloutListOutput};
use system_plugins::plugin_manager::{PluginListRow, PluginLoadStatus};
use tool_registry::NoArgs;

use crate::args::PluginNameArgs;
use crate::build::{
    Concern, RowParts, attention, automatic, breakdown, count, fact, facts, grouped, manual, page,
    row, rows, slice, status, target, txt,
};
use crate::model::{
    Attention, DestinationKind, HealthLevel, ItemKey, LinkTarget, Progress, SeamPage, Status, Tone,
};
use crate::source::{NoFilter, fetch, fetch_all, fetch_pages, not_built};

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

#[orca::object(serialize_only, no_schema, verbatim)]
struct BackupRun<'a> {
    kind: &'a str,
    instance: &'a str,
}

fn back_up_again(r: &BackupRecord, cause: &str) -> contract::remediation::Remedy {
    automatic(
        "Back up again",
        cause,
        "backup.run",
        &BackupRun {
            kind: &r.kind,
            instance: &r.instance,
        },
    )
}

const UNVERIFIED: &str =
    "Without a recorded checksum a backup cannot be verified before it is restored.";

fn backup_findings(list: &[BackupRecord], system_errors: &[String]) -> Vec<Concern> {
    let mut found: Vec<Concern> = system_errors
        .iter()
        .map(|e| Concern {
            key: ItemKey::of(&["backup", "unanswered", e]),
            health: HealthLevel::Warn,
            title: txt("A system did not answer for its backups"),
            remedy: manual(
                "How to get its answer",
                e,
                &[(
                    "Check the system",
                    "Make sure the system is on and orca runs there, then reload this page.",
                )],
            ),
        })
        .collect();
    found.extend(
        list.iter()
            .filter(|r| r.checksum.is_none())
            .map(|r| Concern {
                key: ItemKey::of(&["backup", &r.id]),
                health: HealthLevel::Warn,
                title: txt(&format!(
                    "The backup of {} {} has no checksum",
                    r.kind, r.instance
                )),
                remedy: back_up_again(r, UNVERIFIED),
            }),
    );
    found
}

#[must_use]
pub(crate) fn backups(list: &[BackupRecord], system_errors: &[String], ctx: &ToolCtx) -> SeamPage {
    let unverified = list.iter().filter(|r| r.checksum.is_none()).count();
    let found = backup_findings(list, system_errors);
    let mut out = page(
        "Backups",
        "What is backed up, where, when, and whether its checksum is recorded",
        found
            .iter()
            .map(|f| attention(f, target(DestinationKind::Backups, None), ctx))
            .collect(),
        "Every backup can be verified",
    );
    out.blocks = vec![
        breakdown(
            "checksums",
            "Checksums",
            vec![
                slice(
                    "recorded",
                    "Checksum recorded",
                    list.len() - unverified,
                    Tone::Success,
                ),
                slice("missing", "No checksum", unverified, Tone::Warning),
            ],
        ),
        grouped("by-kind", "By kind", list.iter().map(|r| r.kind.as_str())),
        rows(
            "backups",
            "Backups",
            list.iter()
                .map(|r| {
                    let fix = crate::build::remediation(
                        &Concern {
                            key: ItemKey::of(&["backup", &r.id]),
                            health: HealthLevel::Ok,
                            title: txt(""),
                            remedy: back_up_again(r, UNVERIFIED),
                        },
                        ctx,
                    );
                    row(
                        ItemKey::of(&[&r.id]),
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
                            actions: fix.actions,
                            ..RowParts::default()
                        },
                    )
                })
                .collect(),
            "Nothing is backed up yet",
        ),
    ];
    out
}

const fn kind_label(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::OsUser => "system login",
        AccountKind::AppUser => "app login",
        AccountKind::ApiKey => "API key",
        AccountKind::ServiceToken => "service token",
        AccountKind::SshKey => "SSH key",
        AccountKind::Unknown => "other",
    }
}

#[must_use]
pub(crate) fn accounts(list: &[Account]) -> SeamPage {
    let mut out = page(
        "Users",
        "Accounts orca manages in every app",
        Vec::new(),
        "",
    );
    out.headline = txt(&count(list.len(), "account", "accounts"));
    out.blocks = vec![
        grouped(
            "by-kind",
            "By kind",
            list.iter().map(|a| kind_label(a.kind)),
        ),
        grouped(
            "by-provider",
            "By app",
            list.iter().map(|a| a.provider.as_str()),
        ),
        rows(
            "accounts",
            "Accounts",
            list.iter()
                .map(|acc| {
                    row(
                        ItemKey::of(&[acc.id.as_str()]),
                        txt(&acc.name),
                        txt(&format!("{} · {}", kind_label(acc.kind), acc.provider)),
                        RowParts {
                            status: Some(if acc.enabled {
                                status("on", Tone::Success)
                            } else {
                                status("turned off", Tone::Neutral)
                            }),
                            badges: acc.roles.iter().map(|r| status(r, Tone::Info)).collect(),
                            ..RowParts::default()
                        },
                    )
                })
                .collect(),
            "No accounts are recorded yet",
        ),
    ];
    out
}

#[must_use]
pub(crate) fn media_apps(list: &[media::MediaProvider]) -> SeamPage {
    let mut out = page(
        "Media apps",
        "Which app serves or fetches each kind of media",
        Vec::new(),
        "",
    );
    out.headline = txt(&count(list.len(), "registration", "registrations"));
    out.blocks = vec![
        grouped(
            "by-type",
            "By media type",
            list.iter().map(|p| p.media_type.as_str()),
        ),
        rows(
            "registrations",
            "App registrations",
            list.iter()
                .map(|p| {
                    row(
                        ItemKey::of(&[&p.name, p.media_type.as_str()]),
                        txt(&format!(
                            "{} · {}",
                            p.name,
                            p.media_type.as_str().replace('_', " ")
                        )),
                        txt(&p
                            .roles
                            .iter()
                            .copied()
                            .map(media::MediaRole::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")),
                        RowParts::default(),
                    )
                })
                .collect(),
            "No media apps are registered yet",
        ),
    ];
    out
}

const fn severity_tone(s: Severity) -> Tone {
    match s {
        Severity::Info => Tone::Info,
        Severity::Warn => Tone::Warning,
        Severity::Error | Severity::Critical => Tone::Error,
    }
}

const fn severity_health(s: Severity) -> HealthLevel {
    match s {
        Severity::Info => HealthLevel::Ok,
        Severity::Warn | Severity::Error => HealthLevel::Warn,
        Severity::Critical => HealthLevel::Critical,
    }
}

const fn state_label(s: State) -> &'static str {
    match s {
        State::Active => "active",
        State::Dismissed => "dismissed",
        State::Suppressed => "ignored",
    }
}

#[must_use]
pub(crate) fn notifications(list: &[NotificationView], ctx: &ToolCtx) -> SeamPage {
    let found: Vec<Attention> = list
        .iter()
        .filter(|x| x.state == State::Active && severity_health(x.severity) != HealthLevel::Ok)
        .map(|x| {
            let finding = Concern {
                key: ItemKey::of(&["notify", &x.key]),
                health: severity_health(x.severity),
                title: txt(&x.title),
                remedy: manual(
                    "What to do",
                    x.body.as_deref().unwrap_or(&x.title),
                    &[(
                        "Look at the source",
                        &format!(
                            "{} raised this; resolve it there, then dismiss it.",
                            x.source
                        ),
                    )],
                ),
            };
            attention(&finding, target(DestinationKind::Notifications, None), ctx)
        })
        .collect();
    let mut out = page(
        "Notifications",
        "What orca has raised, newest first",
        found,
        "Nothing needs attention",
    );
    out.blocks = vec![
        grouped(
            "by-severity",
            "By severity",
            list.iter().map(|x| x.severity.as_str()),
        ),
        rows(
            "notifications",
            "Notifications",
            list.iter()
                .map(|x| {
                    let tone = severity_tone(x.severity);
                    row(
                        ItemKey::of(&[&x.key]),
                        txt(&x.title),
                        txt(&format!("{} · {}", x.source, x.created_at.to_rfc3339())),
                        RowParts {
                            status: Some(status(
                                state_label(x.state),
                                if x.state == State::Active {
                                    tone
                                } else {
                                    Tone::Neutral
                                },
                            )),
                            badges: vec![status(x.severity.as_str(), tone)],
                            ..RowParts::default()
                        },
                    )
                })
                .collect(),
            "No notifications",
        ),
    ];
    out
}

#[must_use]
pub(crate) fn secrets(list: &[auth::secrets::OrcaSecret]) -> SeamPage {
    let mut out = page(
        "Secrets",
        "Secret references and where they are kept; values stay in the store",
        Vec::new(),
        "",
    );
    out.headline = txt(&count(list.len(), "secret", "secrets"));
    out.blocks = vec![
        grouped(
            "by-backend",
            "By store",
            list.iter().map(|x| x.source.as_str()),
        ),
        rows(
            "secrets",
            "Secrets",
            list.iter()
                .map(|x| {
                    row(
                        ItemKey::of(&["secret", x.id.as_str()]),
                        txt(&x.name),
                        txt(&x.source),
                        RowParts {
                            status: Some(status(
                                &format!("updated {}", x.updated_at.date()),
                                Tone::Neutral,
                            )),
                            ..RowParts::default()
                        },
                    )
                })
                .collect(),
            "No secrets are recorded yet",
        ),
    ];
    out
}

const fn plugin_status(s: PluginLoadStatus) -> (&'static str, Tone, HealthLevel) {
    match s {
        PluginLoadStatus::Loaded => ("loaded", Tone::Success, HealthLevel::Ok),
        PluginLoadStatus::InstalledNotLoaded => ("did not load", Tone::Error, HealthLevel::Warn),
        PluginLoadStatus::NotInstalled => ("available", Tone::Neutral, HealthLevel::Ok),
    }
}

fn plugin_target(name: &str) -> LinkTarget {
    LinkTarget {
        kind: DestinationKind::Plugin,
        id: None,
        name: Some(name.to_owned()),
    }
}

fn plugin_finding(x: &PluginListRow) -> Option<Concern> {
    (x.status == PluginLoadStatus::InstalledNotLoaded).then(|| Concern {
        key: ItemKey::of(&["plugin", &x.name]),
        health: HealthLevel::Warn,
        title: txt(&format!("{} did not load", x.name)),
        remedy: manual(
            "How to load it again",
            "A plugin that fails to load serves none of its tools until it loads again.",
            &[
                (
                    "Read why",
                    "Open this system's log and find the plugin's load error.",
                ),
                (
                    "Reinstall it",
                    &format!(
                        "Run `orca plugin update --name {}` to reinstall the newest release.",
                        x.name
                    ),
                ),
            ],
        ),
    })
}

fn plugin_summary(x: &PluginListRow) -> String {
    format!(
        "{} · {}{}",
        x.installed_version.as_deref().unwrap_or("not installed"),
        count(x.tool_count, "tool", "tools"),
        if x.sideloaded { " · sideloaded" } else { "" }
    )
}

#[must_use]
pub(crate) fn plugins(list: &[PluginListRow], ctx: &ToolCtx) -> SeamPage {
    let mut out = page(
        "Plugins",
        "Installed and available plugins",
        list.iter()
            .filter_map(plugin_finding)
            .map(|f| attention(&f, target(DestinationKind::Plugins, None), ctx))
            .collect(),
        "Every installed plugin loaded",
    );
    out.blocks = vec![
        grouped(
            "by-status",
            "By state",
            list.iter().map(|x| plugin_status(x.status).0),
        ),
        rows(
            "plugins",
            "Plugins",
            list.iter()
                .map(|x| {
                    let (label, tone, _) = plugin_status(x.status);
                    row(
                        ItemKey::of(&["plugin", &x.name]),
                        txt(&x.name),
                        txt(&plugin_summary(x)),
                        RowParts {
                            status: Some(status(label, tone)),
                            link: Some(plugin_target(&x.name)),
                            ..RowParts::default()
                        },
                    )
                })
                .collect(),
            "No plugins",
        ),
    ];
    out
}

#[must_use]
pub(crate) fn plugin(list: &[PluginListRow], name: &str, ctx: &ToolCtx) -> Option<SeamPage> {
    let x = list.iter().find(|x| x.name == name)?;
    let (label, _, health) = plugin_status(x.status);
    let mut out = page(
        &x.name,
        "Plugin",
        plugin_finding(x)
            .iter()
            .map(|f| attention(f, plugin_target(&x.name), ctx))
            .collect(),
        label,
    );
    out.health = out.health.max(health);
    out.blocks = vec![facts(
        "facts",
        "Plugin",
        vec![
            fact(
                "version",
                "Version",
                txt(x.installed_version.as_deref().unwrap_or("not installed")),
            ),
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

fn change_findings(s: &config_source::tools::StatusOutput) -> Vec<Concern> {
    let mut found = Vec::new();
    if let Some(held) = &s.held {
        found.push(Concern {
            key: ItemKey::of(&["config", "held"]),
            health: HealthLevel::Warn,
            title: txt(&format!(
                "Commit {} is held for approval",
                held.plan.commit.get(..7).unwrap_or(&held.plan.commit)
            )),
            remedy: manual(
                "How to release it",
                &format!(
                    "{} wait for an approver with the authority the commit needs.",
                    count(held.plan.changes.len(), "change", "changes")
                ),
                &[("Approve it", "An approver with that authority runs `orca config source approve` for this commit.")],
            ),
        });
    }
    if !s.daemon_live {
        found.push(Concern {
            key: ItemKey::of(&["config", "liveness"]),
            health: HealthLevel::Warn,
            title: txt("This system does not follow the config repo yet"),
            remedy: manual(
                "How to start following it",
                &s.liveness,
                &[(
                    "Restart orca",
                    "Restart the orca service on this system so its config schemas register.",
                )],
            ),
        });
    }
    found
}

#[must_use]
pub(crate) fn changes(s: &config_source::tools::StatusOutput, ctx: &ToolCtx) -> SeamPage {
    let mut out = page(
        "Config changes",
        "Declared state from the config repo, and what this system applied",
        change_findings(s)
            .iter()
            .map(|f| attention(f, target(DestinationKind::Changes, None), ctx))
            .collect(),
        "In step with the config repo",
    );
    let mut items = vec![
        fact(
            "repo",
            "Repo",
            s.repo
                .as_ref()
                .map_or_else(|| txt("not set"), |r| vec![crate::build::addr(&r.url)]),
        ),
        fact(
            "branch",
            "Branch",
            txt(s.repo.as_ref().map_or("none", |r| r.branch.as_str())),
        ),
        fact(
            "head",
            "Head",
            txt(s.head.as_deref().unwrap_or("not read yet")),
        ),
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
        items.push(fact(
            "pending",
            "Pending",
            txt("The head is not applied yet"),
        ));
    }
    out.blocks = vec![
        breakdown(
            "state",
            "Commits",
            vec![
                slice(
                    "applied",
                    "Applied",
                    usize::from(s.applied_commit.is_some()),
                    Tone::Success,
                ),
                slice(
                    "held",
                    "Held for approval",
                    usize::from(s.held.is_some()),
                    Tone::Warning,
                ),
            ],
        ),
        facts("repo", "Config repo", items),
    ];
    out
}

fn artifact_name(a: &Artifact) -> &str {
    match a {
        Artifact::Orca => "orca",
        Artifact::Plugin { name } => name,
    }
}

fn plan_status(s: PlanState) -> Status {
    let tone = match s {
        PlanState::Rolling => Tone::Info,
        PlanState::Paused => Tone::Warning,
        PlanState::Halted => Tone::Error,
        PlanState::Completed => Tone::Success,
        PlanState::Scheduled | PlanState::Skipped | PlanState::Superseded => Tone::Neutral,
    };
    status(plan_label(s), tone)
}

const fn plan_label(s: PlanState) -> &'static str {
    match s {
        PlanState::Scheduled => "scheduled",
        PlanState::Rolling => "rolling",
        PlanState::Paused => "paused",
        PlanState::Halted => "halted",
        PlanState::Completed => "completed",
        PlanState::Skipped => "skipped",
        PlanState::Superseded => "superseded",
    }
}

fn rollout_row(p: &PlanSummary) -> crate::model::Row {
    let ring = p
        .current_ring
        .as_deref()
        .map_or_else(String::new, |r| format!(" · ring {r}"));
    row(
        ItemKey::of(&[&p.id]),
        txt(&format!(
            "{} {} · {}",
            artifact_name(&p.artifact),
            p.version,
            p.channel.as_str()
        )),
        txt(&format!(
            "{} healthy · {} failed · {} held{ring}",
            p.healthy, p.failed, p.held
        )),
        RowParts {
            status: Some(plan_status(p.state)),
            progress: (p.targets > 0).then(|| Progress {
                percent: f64::from(u32::try_from(p.healthy * 100 / p.targets).unwrap_or(100)),
                label: txt(&format!("{} of {}", p.healthy, p.targets)),
            }),
            ..RowParts::default()
        },
    )
}

fn release_row(w: &ReleaseWatch) -> crate::model::Row {
    row(
        ItemKey::of(&[artifact_name(&w.artifact), w.channel.as_str()]),
        txt(&format!(
            "{} · {}",
            artifact_name(&w.artifact),
            w.channel.as_str()
        )),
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
pub(crate) fn rollouts(r: &RolloutListOutput, ctx: &ToolCtx) -> SeamPage {
    let found: Vec<Attention> = r
        .plans
        .iter()
        .filter(|p| p.state == PlanState::Halted)
        .map(|p| {
            let finding = Concern {
                key: ItemKey::of(&["rollout", &p.id]),
                health: HealthLevel::Critical,
                title: txt(&format!("{} {} is halted", artifact_name(&p.artifact), p.version)),
                remedy: manual(
                    "How to continue it",
                    &format!(
                        "{} of {} systems failed, so the release stopped before the next ring.",
                        p.failed, p.targets
                    ),
                    &[(
                        "Resume or skip",
                        &format!("Fix the failed systems, then run `orca rollout control --id {} --action resume`.", p.id),
                    )],
                ),
            };
            attention(&finding, target(DestinationKind::Rollouts, None), ctx)
        })
        .collect();
    let mut out = page(
        "Rollouts",
        "How releases reach the fleet",
        found,
        "No rollout needs attention",
    );
    let mut plans = rows(
        "plans",
        "Rollouts",
        r.plans.iter().map(rollout_row).collect(),
        "No rollouts yet",
    );
    if let crate::model::Block::Rows { total, .. } = &mut plans {
        *total = r.total;
    }
    out.blocks = vec![
        grouped(
            "by-state",
            "By state",
            r.plans.iter().map(|p| plan_label(p.state)),
        ),
        plans,
        rows(
            "releases",
            "Watched releases",
            r.releases.iter().map(release_row).collect(),
            "No release channels are watched",
        ),
    ];
    out
}

#[orca::object(serialize_only, no_schema, copy, verbatim)]
struct AllRollouts {
    scope: &'static str,
}

#[orca::tool(
    id = "019b5810-4055-7bf2-94db-5ee457bb93c5",
    domain = "backup",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["backup.list"],
    description = "Every recorded backup across the fleet, counted by checksum and kind, with any system that did not answer and any backup that cannot be verified as attention.",
)]
async fn backup_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    let (records, last_page) =
        fetch_pages::<_, backup::backup::tools::BackupListOutput>("backup.list", &NoFilter {}, ctx)
            .await?;
    Ok(backups(&records, &last_page.system_errors, ctx))
}

#[orca::tool(
    id = "019b57ab-72a5-7d0d-8b71-28135eda9052",
    domain = "account",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["account.list"],
    description = "Every account orca manages, counted by kind and app, with its roles.",
)]
async fn account_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(accounts(
        &fetch_all::<_, auth::accounts::AccountListOutput>("account.list", &NoFilter {}, ctx)
            .await?,
    ))
}

#[orca::tool(
    id = "019b5804-8c4a-7f50-9d94-83345fa5806f",
    domain = "media",
    verb = "overview",
    role = "read",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["media.list"],
    description = "Which app serves or fetches each kind of media, counted by media type.",
)]
async fn media_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(media_apps(
        &fetch_all::<_, system_ops::media_tools::MediaListOutput>("media.list", &NoFilter {}, ctx)
            .await?,
    ))
}

#[orca::tool(
    id = "019b5805-13d3-7a4c-8df5-32f450c6bace",
    domain = "notify",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["alerts.list"],
    description = "What orca has raised, counted by severity, with active warnings and errors as attention.",
)]
async fn notify_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(notifications(
        &fetch_all::<_, contract::paging::Page<NotificationView>>("alerts.list", &NoFilter {}, ctx)
            .await?,
        ctx,
    ))
}

#[orca::tool(
    id = "019b579b-9535-75b7-a5a8-8a4550798bf0",
    domain = "secret",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["secrets.list"],
    description = "Secret references counted by the store that keeps each; values never leave the store.",
)]
async fn secret_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(secrets(
        &fetch_all::<_, contract::paging::Page<auth::secrets::OrcaSecret>>(
            "secrets.list",
            &NoFilter {},
            ctx,
        )
        .await?,
    ))
}

pub(crate) async fn plugin_rows(ctx: &ToolCtx) -> anyhow::Result<Vec<PluginListRow>> {
    fetch_all::<_, system_plugins::plugin_manager::PluginListOutput>(
        "plugin.list",
        &NoFilter {},
        ctx,
    )
    .await
}

#[orca::tool(
    id = "019b5794-f21a-7daa-8e7d-6fec5c4e99f7",
    domain = "plugin",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["plugin.list"],
    description = "Installed and available plugins, counted by state, with any that did not load as attention.",
)]
async fn plugin_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(plugins(&plugin_rows(ctx).await?, ctx))
}

#[orca::tool(
    id = "019b57a5-32e1-7349-b84d-a82d58c99404",
    domain = "plugin",
    verb = "view",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["plugin.list"],
    description = "One plugin: version, state and tool count, with what to do when it did not load.",
)]
async fn plugin_view_verb(args: PluginNameArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    plugin(&plugin_rows(ctx).await?, &args.name, ctx).ok_or_else(|| {
        contract::OrcaError::not_found("This plugin is not installed or available").into()
    })
}

#[orca::tool(
    id = "019b57a9-c6a2-703f-a2f7-de175bd4a362",
    domain = "change",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["config.source.status"],
    description = "The config repo this system follows, what it applied, and any commit held for approval.",
)]
async fn change_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(changes(
        &fetch("config.source.status", &NoFilter {}, ctx).await?,
        ctx,
    ))
}

#[orca::tool(
    id = "019b57ff-5a26-7f37-bf27-b3fe56b0aac2",
    domain = "rollout",
    verb = "overview",
    role = "admin",
    core_planned = false,
    data_mutation = false,
    tool_calls = ["rollout.list"],
    description = "Every rollout plan and watched release, counted by state, with halted rollouts as attention.",
)]
async fn rollout_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(rollouts(
        &fetch("rollout.list", &AllRollouts { scope: "all" }, ctx).await?,
        ctx,
    ))
}

#[orca::tool(
    id = "019b580a-4f47-7144-a91b-3f6d5e2aaf2d",
    domain = "acquire",
    verb = "overview",
    role = "read",
    core_planned = false,
    data_mutation = false,
    description = "The download queue, wanted items and download clients. Not built yet: the acquire and download seams do not exist."
)]
fn acquire_overview_verb(_args: NoArgs, _ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    not_built(
        "acquire.overview",
        1623,
        "the acquire and download seams do not exist.",
    )
}

#[cfg(test)]
mod tests {
    use contract::backup::BackupRecord;

    #[test]
    fn a_backup_without_a_checksum_is_flagged_with_a_fix() {
        let list: Vec<BackupRecord> = serde_json::from_str(r#"[{"id":"20261201-frigg","kind":"vzdump","instance":"jellyfin","createdMs":1798200000000,"sizeBytes":2100000000,"system":"frigg"}]"#).unwrap();
        let page = super::backups(
            &list,
            &["thor: unreachable".to_owned()],
            &tool_registry::test_ctx(),
        );
        assert_eq!(page.attention.len(), 2);
        assert!(page.attention.iter().all(|a| !a.remedy.actions.is_empty()));
        assert_eq!(super::bytes(2_100_000_000), "2.1 GB");
    }
}
