use contract::JsonAny;
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Reconciled {
    pub entry_written: bool,
    pub pruned_global: usize,
    pub pruned_project: usize,
}

impl Reconciled {
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.entry_written || self.pruned_global > 0 || self.pruned_project > 0
    }
}

#[derive::orca_struct(no_schema, eq, verbatim, no_debug)]
pub struct McpEntry {
    #[serde(rename = "type")]
    pub transport: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<McpHeaders>,
}

#[derive::orca_struct(no_schema, eq, verbatim, no_debug)]
pub struct McpHeaders {
    #[serde(rename = "Authorization")]
    pub authorization: String,
}

impl std::fmt::Debug for McpEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpEntry")
            .field("transport", &self.transport)
            .field("url", &self.url)
            .field("headers", &self.headers)
            .finish()
    }
}

impl std::fmt::Debug for McpHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpHeaders")
            .field("authorization", &"<redacted>")
            .finish()
    }
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct EntryAuth {
    headers: Option<EntryAuthHeaders>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct EntryAuthHeaders {
    #[serde(rename = "Authorization")]
    authorization: Option<String>,
}

#[must_use]
pub fn desired_entry(daemon_url: &str, token: Option<&str>) -> McpEntry {
    McpEntry {
        transport: "http".to_owned(),
        url: format!("{}/api/mcp", daemon_url.trim_end_matches('/')),
        headers: token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| McpHeaders {
                authorization: format!("Bearer {t}"),
            }),
    }
}

#[must_use]
pub fn existing_token(root: &JsonAny, name: &str) -> Option<String> {
    let entry = root.0.get("mcpServers")?.get(name)?;
    let auth = EntryAuth::deserialize(entry).ok()?.headers?.authorization?;
    let token = auth.strip_prefix("Bearer ")?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

pub fn reconcile(root: &mut JsonAny, name: &str, legacy: &str, desired: &McpEntry) -> Reconciled {
    let mut out = Reconciled::default();
    let Ok(desired) = serde_json::to_value(desired) else {
        return out;
    };

    if !root.0.is_object() {
        root.0 = json!({});
    }

    if let Some(top) = root.0.as_object_mut() {
        let servers = top.entry("mcpServers").or_insert_with(|| json!({}));
        if !servers.is_object() {
            *servers = json!({});
        }
        if let Some(map) = servers.as_object_mut() {
            if map.remove(legacy).is_some() {
                out.pruned_global += 1;
            }
            if map.get(name) != Some(&desired) {
                map.insert(name.to_owned(), desired);
                out.entry_written = true;
            }
        }
    }

    out.pruned_project += purge_projects(root, &[name, legacy]);
    out
}

pub fn purge(root: &mut JsonAny, names: &[&str]) -> Reconciled {
    let mut out = Reconciled::default();

    if let Some(servers) = root.0.get_mut("mcpServers")
        && let Some(map) = servers.as_object_mut()
    {
        for name in names {
            if map.remove(*name).is_some() {
                out.pruned_global += 1;
            }
        }
    }

    out.pruned_project += purge_projects(root, names);
    out
}

fn purge_projects(root: &mut JsonAny, names: &[&str]) -> usize {
    let mut pruned = 0;
    let Some(projects) = root.0.get_mut("projects") else {
        return pruned;
    };
    let Some(projects) = projects.as_object_mut() else {
        return pruned;
    };
    for project in projects.values_mut() {
        let Some(servers) = project.get_mut("mcpServers") else {
            continue;
        };
        let Some(map) = servers.as_object_mut() else {
            continue;
        };
        for name in names {
            if map.remove(*name).is_some() {
                pruned += 1;
            }
        }
    }
    pruned
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    fn root(v: impl Serialize) -> JsonAny {
        JsonAny(serde_json::to_value(v).unwrap())
    }

    #[test]
    fn desired_entry_is_http_with_bearer_header() {
        let e = desired_entry("http://127.0.0.1:12000", Some("tok123"));
        assert_eq!(e.transport, "http");
        assert_eq!(e.url, "http://127.0.0.1:12000/api/mcp");
        assert_eq!(
            e.headers.map(|h| h.authorization).as_deref(),
            Some("Bearer tok123")
        );
    }

    #[test]
    fn desired_entry_serializes_type_url_then_headers() {
        let e = desired_entry("http://u", Some("t"));
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"http","url":"http://u/api/mcp","headers":{"Authorization":"Bearer t"}}"#
        );
    }

    #[test]
    fn desired_entry_omits_header_without_token() {
        for tok in [None, Some(""), Some("   ")] {
            let e = desired_entry("http://127.0.0.1:12000", tok);
            assert!(e.headers.is_none(), "unexpected header for {tok:?}");
            assert!(!serde_json::to_string(&e).unwrap().contains("headers"));
        }
    }

    #[test]
    fn desired_entry_does_not_double_slash_a_trailing_slash_url() {
        let e = desired_entry("http://127.0.0.1:12000/", None);
        assert_eq!(e.url, "http://127.0.0.1:12000/api/mcp");
    }

    #[test]
    fn existing_token_round_trips_and_rejects_junk() {
        let e = desired_entry("http://x", Some("abc"));
        let with = |entry: JsonAny| root(json!({ "mcpServers": { "orca": entry } }));
        assert_eq!(
            existing_token(&with(root(&e)), "orca").as_deref(),
            Some("abc")
        );
        assert_eq!(existing_token(&with(root(json!({}))), "orca"), None);
        assert_eq!(
            existing_token(&with(root(json!({"headers": {}}))), "orca"),
            None
        );
        assert_eq!(
            existing_token(
                &with(root(json!({"headers": {"Authorization": "Bearer "}}))),
                "orca"
            ),
            None
        );
        assert_eq!(existing_token(&root(json!({})), "orca"), None);
    }

    #[test]
    fn reconcile_writes_entry_into_empty_config() {
        let mut root = root(json!({}));
        let d = desired_entry("http://127.0.0.1:12000", Some("t"));
        let out = reconcile(&mut root, "orca", "orca-local", &d);

        assert!(out.entry_written);
        assert_eq!(root.0["mcpServers"]["orca"], json!(d));
    }

    #[test]
    fn reconcile_is_idempotent() {
        let mut root = root(json!({}));
        let d = desired_entry("http://127.0.0.1:12000", Some("t"));
        reconcile(&mut root, "orca", "orca-local", &d);
        let second = reconcile(&mut root, "orca", "orca-local", &d);

        assert!(
            !second.changed(),
            "second pass should be a no-op: {second:?}"
        );
    }

    #[test]
    fn reconcile_collapses_the_538_three_definition_state() {
        let mut root = root(json!({
            "mcpServers": {
                "orca-local": { "type": "stdio", "command": "orca", "args": ["mcp-serve"] }
            },
            "projects": {
                "/Users/x/code/orca":  { "mcpServers": { "orca-local": { "type": "stdio" } } },
                "/Users/x/code/rebuy": { "mcpServers": { "orca-local": { "type": "stdio" } } }
            }
        }));

        let d = desired_entry("http://127.0.0.1:12000", Some("t"));
        let out = reconcile(&mut root, "orca", "orca-local", &d);

        assert_eq!(out.pruned_global, 1);
        assert_eq!(out.pruned_project, 2);
        assert!(out.entry_written);

        assert_eq!(root.0["mcpServers"]["orca"], json!(d));
        assert!(root.0["mcpServers"].get("orca-local").is_none());
        for p in ["/Users/x/code/orca", "/Users/x/code/rebuy"] {
            let map = &root.0["projects"][p]["mcpServers"];
            assert!(map.get("orca-local").is_none(), "{p} kept legacy entry");
            assert!(map.get("orca").is_none(), "{p} kept a shadowing entry");
        }
    }

    #[test]
    fn reconcile_rewrites_a_stale_port_or_token() {
        let mut root = root(json!({
            "mcpServers": { "orca": desired_entry("http://127.0.0.1:9999", Some("old")) }
        }));
        let d = desired_entry("http://127.0.0.1:12000", Some("new"));
        let out = reconcile(&mut root, "orca", "orca-local", &d);

        assert!(out.entry_written, "drifted entry must be rewritten");
        assert_eq!(root.0["mcpServers"]["orca"], json!(d));
    }

    #[test]
    fn reconcile_preserves_unrelated_servers_and_project_keys() {
        let mut root = root(json!({
            "mcpServers": { "other": { "type": "stdio", "command": "x" } },
            "projects": {
                "/p": { "mcpServers": { "other": { "type": "stdio" } }, "allowedTools": ["a"] }
            },
            "someTopLevelKey": 42
        }));

        reconcile(
            &mut root,
            "orca",
            "orca-local",
            &desired_entry("http://u", None),
        );

        assert_eq!(root.0["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            root.0["projects"]["/p"]["mcpServers"]["other"]["type"],
            "stdio"
        );
        assert_eq!(root.0["projects"]["/p"]["allowedTools"][0], "a");
        assert_eq!(root.0["someTopLevelKey"], 42);
    }

    #[test]
    fn reconcile_repairs_a_non_object_config_instead_of_panicking() {
        let mut root = root(json!("not an object"));
        let d = desired_entry("http://u", None);
        let out = reconcile(&mut root, "orca", "orca-local", &d);

        assert!(out.entry_written);
        assert_eq!(root.0["mcpServers"]["orca"], json!(d));
    }

    #[test]
    fn purge_removes_both_names_everywhere() {
        let mut root = root(json!({
            "mcpServers": {
                "orca":       { "type": "http" },
                "orca-local": { "type": "stdio" },
                "other":      { "type": "stdio" }
            },
            "projects": {
                "/a": { "mcpServers": { "orca-local": {}, "other": {} } },
                "/b": { "mcpServers": { "orca": {} } }
            }
        }));

        let out = purge(&mut root, &["orca", "orca-local"]);

        assert_eq!(out.pruned_global, 2);
        assert_eq!(out.pruned_project, 2);
        assert!(root.0["mcpServers"].get("orca").is_none());
        assert!(root.0["mcpServers"].get("orca-local").is_none());
        assert_eq!(root.0["mcpServers"]["other"]["type"], "stdio");
        assert!(
            root.0["projects"]["/a"]["mcpServers"]
                .get("other")
                .is_some()
        );
    }

    #[test]
    fn purge_on_a_clean_config_is_a_no_op() {
        let mut root = root(json!({ "mcpServers": { "other": {} } }));
        let out = purge(&mut root, &["orca", "orca-local"]);

        assert!(!out.changed(), "nothing of ours present: {out:?}");
    }

    #[test]
    fn purge_tolerates_a_config_with_no_mcpservers_at_all() {
        let mut root = root(json!({ "projects": {} }));
        assert!(!purge(&mut root, &["orca"]).changed());
    }

    #[test]
    fn reconcile_replaces_a_non_object_mcpservers_value() {
        let mut root = root(json!({ "mcpServers": "garbage" }));
        let d = desired_entry("http://u", None);
        reconcile(&mut root, "orca", "orca-local", &d);

        assert_eq!(root.0["mcpServers"]["orca"], json!(d));
    }
}
