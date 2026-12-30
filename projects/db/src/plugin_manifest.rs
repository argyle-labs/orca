use anyhow::{Context, Result};
use fleet_config::doc::{DocName, parse_doc};
use std::collections::HashMap;

use crate::PluginSearchTool;

const MANIFEST_DOC: DocName = DocName("orca-plugin.toml");

#[derive::orca_struct(no_schema, eq, verbatim)]
pub struct NavLink {
    pub href: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct Manifest {
    pub plugin: PluginSection,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct PluginSection {
    pub id: String,
    pub version: String,
    pub tier: String,
    #[serde(default)]
    pub context_injection: Option<String>,
    #[serde(default)]
    pub mcp: Option<McpSection>,
    #[serde(default)]
    pub commands: HashMap<String, String>,
    #[serde(default)]
    pub nav_links: Vec<NavLink>,
    #[serde(default)]
    pub search_tools: Vec<PluginSearchTool>,
    #[serde(default)]
    pub specs: Option<SpecsSection>,
    #[serde(default, rename = "uses")]
    pub uses: Vec<UsesSection>,
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim)]
pub struct McpSection {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub token_env: Option<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub urls: Vec<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim)]
pub struct SpecsSection {
    pub dir: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim)]
pub struct UsesSection {
    pub path: String,
    pub id: Option<String>,
}

impl McpSection {
    #[must_use]
    pub fn urls(&self) -> Vec<String> {
        if !self.urls.is_empty() {
            self.urls.clone()
        } else if let Some(u) = &self.url {
            vec![u.clone()]
        } else {
            vec![]
        }
    }

    #[must_use]
    pub fn command_nonempty(&self) -> Option<&str> {
        if self.command.is_empty() {
            None
        } else {
            Some(&self.command)
        }
    }
}

impl Manifest {
    #[must_use]
    pub fn resolve_url(&self) -> Option<String> {
        let mcp = self.plugin.mcp.as_ref()?;
        if let Some(u) = mcp.urls().into_iter().next() {
            return Some(u.trim_end_matches('/').to_owned());
        }
        if (mcp.command.starts_with("http://") || mcp.command.starts_with("https://"))
            && !mcp.command.is_empty()
        {
            return Some(mcp.command.trim_end_matches('/').to_owned());
        }
        for arg in &mcp.args {
            if arg.starts_with("http://") || arg.starts_with("https://") {
                return Some(arg.trim_end_matches('/').to_owned());
            }
        }
        None
    }
}

pub fn parse_path(path: &str) -> Result<(Manifest, String)> {
    let resolved = utils::path::expand_tilde(path);
    let abs = std::fs::canonicalize(&resolved)
        .with_context(|| format!("manifest not found: {resolved}"))?;
    let text = std::fs::read_to_string(&abs)
        .with_context(|| format!("failed to read {}", abs.display()))?;
    let manifest: Manifest = parse_doc(MANIFEST_DOC, &text)
        .with_context(|| format!("invalid orca-plugin.toml at {}", abs.display()))?;
    Ok((manifest, abs.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_manifest(dir: &std::path::Path, content: &str) -> String {
        let path = dir.join("orca-plugin.toml");
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn parse_minimal() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(
            dir.path(),
            r#"
[plugin]
id = "x"
version = "1.0.0"
tier = "personal"
"#,
        );
        let (m, abs) = parse_path(&path).unwrap();
        assert_eq!(m.plugin.id, "x");
        assert!(abs.ends_with("orca-plugin.toml"));
        assert!(m.resolve_url().is_none());
    }

    #[test]
    fn resolve_url_prefers_urls_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(
            dir.path(),
            r#"
[plugin]
id = "x"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
command = "node"
args = ["server.js"]
url = "http://public"
urls = ["http://lan/", "http://ts"]
"#,
        );
        let (m, _) = parse_path(&path).unwrap();
        assert_eq!(m.resolve_url().as_deref(), Some("http://lan"));
    }

    #[test]
    fn resolve_url_from_http_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(
            dir.path(),
            r#"
[plugin]
id = "x"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
command = "https://api.example.com/"
"#,
        );
        let (m, _) = parse_path(&path).unwrap();
        assert_eq!(m.resolve_url().as_deref(), Some("https://api.example.com"));
    }

    #[test]
    fn resolve_url_from_http_arg() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(
            dir.path(),
            r#"
[plugin]
id = "x"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
command = "node"
args = ["server.js", "http://localhost:9000"]
"#,
        );
        let (m, _) = parse_path(&path).unwrap();
        assert_eq!(m.resolve_url().as_deref(), Some("http://localhost:9000"));
    }

    #[test]
    fn missing_file_errors() {
        match parse_path("/tmp/__nope__.toml") {
            Ok(_) => panic!("expected error"),
            Err(e) => assert!(e.to_string().contains("manifest not found")),
        }
    }
}
