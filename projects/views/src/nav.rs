use derive_tool::orca_tool;
use tool_registry::NoArgs;

use crate::args::NavSearchArgs;
use crate::build::{target, txt};
use crate::model::{DestinationKind, ItemKey, NavItem, NavResult, NavResults, NavSection, NavView};
use crate::source::is_admin;

fn item(
    key: &str,
    label: &str,
    icon: &str,
    kind: DestinationKind,
    children: Vec<NavItem>,
) -> NavItem {
    NavItem {
        key: ItemKey::of(&[key]),
        label: label.to_owned(),
        icon: icon.to_owned(),
        target: target(kind, None),
        children,
    }
}

fn leaf(key: &str, label: &str, icon: &str, kind: DestinationKind) -> NavItem {
    item(key, label, icon, kind, Vec::new())
}

fn tab(key: &str, label: &str, kind: DestinationKind) -> NavItem {
    leaf(key, label, "", kind)
}

fn section(key: &str, label: &str, items: Vec<NavItem>) -> NavSection {
    NavSection {
        key: ItemKey::of(&[key]),
        label: label.to_owned(),
        items,
    }
}

fn media() -> NavSection {
    section(
        "media",
        "Media",
        vec![
            leaf("apps", "Your apps", "🔐", DestinationKind::Apps),
            leaf("media", "Media apps", "📚", DestinationKind::Media),
            leaf("downloads", "Downloads", "⬇", DestinationKind::Downloads),
        ],
    )
}

fn fleet() -> NavSection {
    section(
        "fleet",
        "Fleet",
        vec![
            leaf("systems", "Systems", "🖧", DestinationKind::Systems),
            leaf("topology", "Topology", "🌳", DestinationKind::Topology),
            leaf("services", "Services", "🧩", DestinationKind::Services),
            leaf("workloads", "Workloads", "📦", DestinationKind::Workloads),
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
            ),
            leaf("routes", "Routes", "🌐", DestinationKind::Routes),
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
            leaf("actions", "Actions", "✋", DestinationKind::Actions),
        ],
    )
}

fn delivery() -> NavSection {
    section(
        "delivery",
        "Delivery",
        vec![
            leaf("releases", "Releases", "🚀", DestinationKind::Releases),
            leaf("rollouts", "Rollouts", "🛫", DestinationKind::Rollouts),
            leaf("changes", "Config changes", "🦦", DestinationKind::Changes),
        ],
    )
}

#[must_use]
pub(crate) fn sections(admin: bool) -> Vec<NavSection> {
    let mut out = vec![media()];
    if admin {
        out.extend([fleet(), access(), delivery()]);
    }
    out
}

fn rank(term: &str, label: &str) -> Option<u8> {
    let name = label.to_lowercase();
    if term.is_empty() {
        Some(2)
    } else if name.starts_with(term) {
        Some(0)
    } else if name.contains(term) {
        Some(1)
    } else {
        None
    }
}

#[must_use]
pub(crate) fn search(admin: bool, query: &str) -> NavResults {
    let term = query.trim().to_lowercase();
    let mut results: Vec<(u8, NavResult)> = Vec::new();
    for s in sections(admin) {
        for i in s.items {
            let children = i.children.clone();
            let parent = i.label.clone();
            if let Some(r) = rank(&term, &i.label) {
                results.push((
                    r,
                    NavResult {
                        item: i,
                        section: s.label.clone(),
                    },
                ));
            }
            for child in children {
                let label = format!("{parent} {}", child.label);
                if let Some(r) = rank(&term, &child.label).or_else(|| rank(&term, &label)) {
                    results.push((
                        r,
                        NavResult {
                            item: NavItem { label, ..child },
                            section: s.label.clone(),
                        },
                    ));
                }
            }
        }
    }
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
    description = "The app navigation for the caller: sections, items and area tabs. A member sees their media; admins also see the fleet, access and delivery."
)]
fn nav_view_verb(_args: NoArgs, ctx: &contract::ToolCtx) -> NavView {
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
    description = "Pages and tabs the caller may open, ranked for what they typed: label prefix first, then substring."
)]
fn nav_search_verb(args: NavSearchArgs, ctx: &contract::ToolCtx) -> NavResults {
    let NavSearchArgs { query } = args;
    search(is_admin(ctx), &query)
}

#[cfg(test)]
mod tests {
    use crate::model::ItemKey;

    #[test]
    fn a_member_sees_only_their_media() {
        let keys: Vec<ItemKey> = super::sections(false).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, [ItemKey::of(&["media"])]);
        let admin = super::sections(true);
        assert_eq!(admin.len(), 4);
        assert!(
            admin
                .iter()
                .all(|s| s.key == ItemKey::of(&[&s.label.to_lowercase()]))
        );
    }

    #[test]
    fn search_ranks_a_prefix_first_and_finds_tabs() {
        let found = super::search(true, "st");
        let labels: Vec<&str> = found
            .results
            .iter()
            .map(|r| r.item.label.as_str())
            .collect();
        assert!(
            labels
                .first()
                .is_some_and(|l| l.to_lowercase().starts_with("st"))
        );
        assert!(labels.contains(&"Storage"));
        assert!(labels.contains(&"Systems"));
        assert!(
            super::search(true, "disks")
                .results
                .iter()
                .any(|r| r.item.label == "Storage Disks")
        );
        assert!(super::search(false, "storage").results.is_empty());
    }
}
