use std::collections::{BTreeMap, BTreeSet};

const LEADING_VERBS: [&str; 2] = ["list", "detail"];
const TRAILING_VERBS: [&str; 3] = ["create", "update", "delete"];
const MAX_VERBS_PER_DOMAIN: usize = 12;

enum PluginTools {
    Loaded(Vec<db::plugin_tools::PluginToolRow>),
    Unavailable,
}

enum PluginState {
    Known { unloaded: Vec<String> },
    Unavailable,
}

#[must_use]
pub fn session_context() -> String {
    let plugin_tools = db::open_default()
        .and_then(|conn| db::plugin_tools::list_all(&conn))
        .map_or(PluginTools::Unavailable, PluginTools::Loaded);
    let builtin = dispatch::names().into_iter().map(str::to_owned);
    match plugin_tools {
        PluginTools::Loaded(rows) => {
            let loaded_plugins: BTreeSet<String> =
                rows.iter().map(|t| t.plugin_id.clone()).collect();
            let installed = contract::config::orca_home().map_or_else(Vec::new, |home| {
                system_plugins::plugin_manager::installed_software_on_disk(&home)
            });
            let unloaded = installed
                .into_iter()
                .filter(|name| !loaded_plugins.contains(name))
                .collect();
            render(
                builtin.chain(rows.into_iter().map(|t| t.fq_name)),
                PluginState::Known { unloaded },
            )
        }
        PluginTools::Unavailable => render(builtin, PluginState::Unavailable),
    }
}

fn render(tool_names: impl IntoIterator<Item = String>, plugins: PluginState) -> String {
    let mut lines = vec![
        "orca capabilities (domain: main verbs). Load a domain's tools with ToolSearch \"+orca <domain>\" before any SSH or direct API call."
            .to_owned(),
    ];
    lines.extend(
        verbs_by_domain(tool_names)
            .into_iter()
            .map(|(domain, verbs)| format!("{domain}: {}", ranked_verbs(verbs))),
    );
    match plugins {
        PluginState::Known { mut unloaded } if !unloaded.is_empty() => {
            unloaded.sort();
            lines.push(format!("installed, not loaded: {}", unloaded.join(" ")));
        }
        PluginState::Known { .. } => {}
        PluginState::Unavailable => lines.push(
            "plugin state unavailable (orca database could not be read); plugin domains omitted"
                .to_owned(),
        ),
    }
    lines.join("\n")
}

fn verbs_by_domain(
    tool_names: impl IntoIterator<Item = String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut domains: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for name in tool_names {
        let mut segments = name.split('.');
        if let (Some(domain), Some(verb)) = (segments.next(), segments.next()) {
            domains
                .entry(domain.to_owned())
                .or_default()
                .insert(verb.to_owned());
        }
    }
    domains
}

fn ranked_verbs(verbs: BTreeSet<String>) -> String {
    let rank = |verb: &str| {
        LEADING_VERBS
            .iter()
            .position(|v| *v == verb)
            .or_else(|| {
                TRAILING_VERBS
                    .iter()
                    .position(|v| *v == verb)
                    .map(|p| usize::MAX - TRAILING_VERBS.len() + p)
            })
            .unwrap_or(LEADING_VERBS.len())
    };
    let mut ordered: Vec<String> = verbs.into_iter().collect();
    ordered.sort_by_key(|verb| rank(verb));
    let hidden = ordered.len().saturating_sub(MAX_VERBS_PER_DOMAIN);
    ordered.truncate(MAX_VERBS_PER_DOMAIN);
    let shown = ordered.join(" ");
    if hidden == 0 {
        shown
    } else {
        format!("{shown} …+{hidden}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn groups_tools_by_top_level_domain_with_list_and_detail_first() {
        let out = render(
            names(&[
                "homeassistant.delete",
                "homeassistant.entities",
                "homeassistant.detail",
                "homeassistant.list",
                "homeassistant.mount.repair",
                "homeassistant.create",
                "bare_tool",
            ]),
            PluginState::Known {
                unloaded: Vec::new(),
            },
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[1],
            "homeassistant: list detail entities mount create delete"
        );
    }

    #[test]
    fn caps_verbs_and_counts_the_rest() {
        let tools: Vec<String> = (0..20).map(|i| format!("proxmox.verb{i:02}")).collect();
        let out = render(
            tools,
            PluginState::Known {
                unloaded: Vec::new(),
            },
        );
        assert!(out.ends_with("proxmox: verb00 verb01 verb02 verb03 verb04 verb05 verb06 verb07 verb08 verb09 verb10 verb11 …+8"));
    }

    #[test]
    fn lists_installed_plugins_that_are_not_loaded() {
        let out = render(
            names(&["plex.list"]),
            PluginState::Known {
                unloaded: names(&["sonarr", "bazarr"]),
            },
        );
        assert_eq!(
            out.lines().last(),
            Some("installed, not loaded: bazarr sonarr")
        );
    }

    #[test]
    fn omits_unloaded_line_when_everything_is_loaded() {
        let out = render(
            names(&["plex.list"]),
            PluginState::Known {
                unloaded: Vec::new(),
            },
        );
        assert!(!out.contains("not loaded"));
    }

    #[test]
    fn reports_unavailable_plugin_state_instead_of_unloaded() {
        let out = render(names(&["plex.list"]), PluginState::Unavailable);
        assert!(!out.contains("not loaded"));
        assert_eq!(
            out.lines().last(),
            Some(
                "plugin state unavailable (orca database could not be read); plugin domains omitted"
            )
        );
    }
}
