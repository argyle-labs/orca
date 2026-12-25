use derive_tool::orca_tool;

use crate::args::{NavSearchArgs, NoViewArgs};
use crate::build::{target, txt};
use crate::model::{DestinationKind, NavItem, NavResult, NavResults, NavSection, NavView};
use crate::source::is_admin;

fn item(
    id: &str,
    label: &str,
    icon: &str,
    kind: DestinationKind,
    children: Vec<NavItem>,
) -> NavItem {
    NavItem {
        id: id.to_owned(),
        label: label.to_owned(),
        icon: icon.to_owned(),
        target: target(kind, None),
        children,
    }
}

fn tab(id: &str, label: &str, kind: DestinationKind) -> NavItem {
    item(id, label, "", kind, Vec::new())
}

fn section(id: &str, label: &str, items: Vec<NavItem>) -> NavSection {
    NavSection {
        id: id.to_owned(),
        label: label.to_owned(),
        items,
    }
}

fn storage() -> NavItem {
    item(
        "storage",
        "Storage",
        "🗄",
        DestinationKind::Storage,
        vec![
            tab("storage-overview", "Overview", DestinationKind::Storage),
            tab("storage-disks", "Disks", DestinationKind::Disks),
            tab("storage-mounts", "Mounts", DestinationKind::Mounts),
            tab(
                "storage-replication",
                "Replication",
                DestinationKind::Replication,
            ),
        ],
    )
}

fn network() -> NavItem {
    item(
        "network",
        "Network",
        "🌐",
        DestinationKind::Routes,
        vec![
            tab("network-routes", "Routes", DestinationKind::Routes),
            tab(
                "network-interfaces",
                "Interfaces",
                DestinationKind::Interfaces,
            ),
            tab("network-router", "Router", DestinationKind::Router),
            tab("network-dns", "DNS", DestinationKind::Dns),
            tab("network-migrate", "Migrate", DestinationKind::Migrate),
        ],
    )
}

fn everyone() -> Vec<NavSection> {
    vec![
        section(
            "everyone",
            "Fleet",
            vec![
                item(
                    "systems",
                    "Systems",
                    "🖧",
                    DestinationKind::Systems,
                    Vec::new(),
                ),
                item(
                    "actions",
                    "Actions",
                    "✋",
                    DestinationKind::Actions,
                    Vec::new(),
                ),
                item(
                    "releases",
                    "Releases",
                    "🚀",
                    DestinationKind::Releases,
                    Vec::new(),
                ),
            ],
        ),
        section(
            "media",
            "Media",
            vec![
                item("apps", "Your apps", "🔐", DestinationKind::Apps, Vec::new()),
                item(
                    "libraries",
                    "Libraries",
                    "📚",
                    DestinationKind::Libraries,
                    Vec::new(),
                ),
                item(
                    "downloads",
                    "Downloads",
                    "⬇",
                    DestinationKind::Downloads,
                    Vec::new(),
                ),
            ],
        ),
    ]
}

fn leaf(id: &str, label: &str, icon: &str, kind: DestinationKind) -> NavItem {
    item(id, label, icon, kind, Vec::new())
}

fn operate() -> NavSection {
    section(
        "fleet",
        "Operate",
        vec![
            leaf("topology", "Topology", "🌳", DestinationKind::Topology),
            leaf("services", "Services", "🧩", DestinationKind::Service),
            leaf("workloads", "Workloads", "📦", DestinationKind::Workloads),
            storage(),
            network(),
            leaf("backups", "Backups", "💾", DestinationKind::Backups),
        ],
    )
}

fn access() -> NavSection {
    section(
        "access",
        "Access",
        vec![
            leaf("users", "Users", "👥", DestinationKind::Users),
            leaf("secrets", "Secrets", "🔑", DestinationKind::Secrets),
            leaf("plugins", "Plugins", "🧰", DestinationKind::Plugins),
            leaf(
                "notifications",
                "Notifications",
                "🔔",
                DestinationKind::Notifications,
            ),
        ],
    )
}

fn delivery() -> NavSection {
    section(
        "delivery",
        "Delivery",
        vec![
            leaf("rollouts", "Rollouts", "🛫", DestinationKind::Rollouts),
            leaf("changes", "Config changes", "🦦", DestinationKind::Changes),
        ],
    )
}

#[must_use]
pub(crate) fn sections(admin: bool) -> Vec<NavSection> {
    let mut out = everyone();
    if admin {
        out.extend([operate(), access(), delivery()]);
    }
    out
}

#[must_use]
pub(crate) fn search(admin: bool, query: &str) -> NavResults {
    let term = query.trim().to_lowercase();
    let mut results: Vec<(u8, NavResult)> = sections(admin)
        .into_iter()
        .flat_map(|s| {
            let label = s.label;
            s.items.into_iter().map(move |i| (label.clone(), i))
        })
        .filter_map(|(section, i)| {
            let name = i.label.to_lowercase();
            let rank = if term.is_empty() {
                2
            } else if name.starts_with(&term) {
                0
            } else if name.contains(&term) {
                1
            } else {
                return None;
            };
            Some((
                rank,
                NavResult {
                    id: i.id,
                    label: i.label,
                    icon: i.icon,
                    target: i.target,
                    children: i.children,
                    section,
                },
            ))
        })
        .collect();
    results.sort_by_key(|(rank, _)| *rank);
    NavResults {
        results: results.into_iter().map(|(_, r)| r).collect(),
        empty: txt("No matching pages"),
    }
}

#[orca_tool(
    id = "019b578c-8ed2-741c-a31e-848c556a871a",
    domain = "nav",
    verb = "view",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "The app navigation for the caller: sections, items and area tabs, filtered by role."
)]
fn nav_view_verb(_args: NoViewArgs, ctx: &contract::ToolCtx) -> NavView {
    NavView {
        sections: sections(is_admin(ctx)),
    }
}

#[orca_tool(
    id = "019b57c2-0146-73cc-ad35-1aad56a38a97",
    domain = "nav",
    verb = "search",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "Pages the caller may open, ranked for what they typed: label prefix first, then substring."
)]
fn nav_search_verb(args: NavSearchArgs, ctx: &contract::ToolCtx) -> NavResults {
    let NavSearchArgs { query } = args;
    search(is_admin(ctx), &query)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_member_sees_no_admin_sections() {
        let ids: Vec<String> = super::sections(false).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["everyone", "media"]);
        assert_eq!(super::sections(true).len(), 5);
    }

    #[test]
    fn search_ranks_a_prefix_before_a_substring() {
        let found = super::search(true, "st");
        let labels: Vec<&str> = found.results.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels.first().copied(), Some("Storage"));
        assert!(labels.contains(&"Systems"));
        assert!(super::search(false, "storage").results.is_empty());
    }
}
