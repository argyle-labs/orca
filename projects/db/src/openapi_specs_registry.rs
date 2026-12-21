use anyhow::{Context, Result, anyhow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::openapi_specs;

// ── Shared row shapes ──────────────────────────────────────────────────────

#[derive(Debug, Copy, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpecFilesPresence {
    pub full: bool,
    pub public: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpecMetaRow {
    pub repo: String,
    pub project: String,
    #[schemars(description = "\"manual\" | \"url\" | \"mcp\" | \"plugin\"")]
    pub source: String,
    pub namespace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mcp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_count: Option<u32>,
    pub has_graphql: bool,
    pub files: SpecFilesPresence,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DbSpecRow {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mcp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_at: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RegisterSpecResult {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_mcp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_at: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
pub struct SyncMcpSpecsResult {
    pub server: String,
    pub synced: u32,
    pub errors: Vec<String>,
}

// ── Spec directory + on-disk registry ─────────────────────────────────────

#[must_use]
pub fn specs_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = tests::SPECS_DIR_OVERRIDE.with(|d| d.borrow().clone()) {
        return dir;
    }
    specs_dir_from(utils::env::var("ORCA_SPECS_DIR"), utils::env::var("HOME"))
}

fn specs_dir_from(custom: Option<String>, home: Option<String>) -> PathBuf {
    custom.map_or_else(
        || PathBuf::from(home.unwrap_or_default()).join(".orca/specs"),
        PathBuf::from,
    )
}

/// Registry entry for a tracked external API spec.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecEntry {
    pub repo: String,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// "manual" or "snapshot" (snapshot not yet implemented)
    pub source: String,
    #[serde(rename = "baseUrl", skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(rename = "capturedAt", skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
}

#[derive(Debug)]
pub struct SpecRegistry {
    pub entries: Vec<SpecEntry>,
}

impl SpecRegistry {
    pub fn load() -> Result<Self> {
        let path = specs_dir().join("registry.json");
        let entries = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(Self { entries })
    }

    pub fn save(&self) -> Result<()> {
        let dir = specs_dir();
        std::fs::create_dir_all(&dir)?;
        let raw = serde_json::to_string_pretty(&self.entries)?;
        std::fs::write(dir.join("registry.json"), raw)?;
        Ok(())
    }

    /// Register an entry and scaffold both spec files if they don't exist yet.
    /// Returns the path to the full spec file.
    pub fn add(&mut self, entry: SpecEntry) -> Result<PathBuf> {
        let scaffold_full = scaffold::full_spec(&entry);
        let scaffold_public = scaffold::public_spec(&entry);
        let repo = entry.repo.clone();
        if let Some(existing) = self.entries.iter_mut().find(|e| e.repo == entry.repo) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
        self.save()?;

        let dir = specs_dir();
        let full_path = dir.join(format!("{repo}.json"));
        let public_path = dir.join(format!("{repo}.public.json"));

        if !full_path.exists() {
            std::fs::write(&full_path, serde_json::to_string_pretty(&scaffold_full)?)?;
        }
        if !public_path.exists() {
            std::fs::write(
                &public_path,
                serde_json::to_string_pretty(&scaffold_public)?,
            )?;
        }
        Ok(full_path)
    }
}

pub mod scaffold {
    use super::SpecEntry;
    use serde::Serialize;

    #[derive(Debug, Clone, Serialize)]
    pub struct OpenApiScaffold {
        pub openapi: &'static str,
        pub info: ScaffoldInfo,
        #[serde(rename = "x-orca")]
        pub x_orca: ScaffoldOrigin,
        pub servers: Vec<ScaffoldServer>,
        pub paths: EmptyObject,
        pub components: ScaffoldComponents,
        pub tags: Vec<ScaffoldTag>,
    }

    #[derive(Debug, Clone, Serialize)]
    pub struct ScaffoldInfo {
        pub title: String,
        pub version: &'static str,
        pub description: String,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ScaffoldOrigin {
        pub repo: String,
        pub project: String,
        pub source: String,
        pub base_url: Option<String>,
        pub captured_at: String,
    }

    #[derive(Debug, Clone, Serialize)]
    pub struct ScaffoldServer {
        pub url: String,
        pub description: &'static str,
    }

    #[derive(Debug, Clone, Copy, Default, Serialize)]
    pub struct EmptyObject {}

    #[derive(Debug, Clone, Copy, Default, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ScaffoldComponents {
        pub schemas: EmptyObject,
        pub security_schemes: EmptyObject,
    }

    #[derive(Debug, Clone, Copy, Serialize)]
    pub struct ScaffoldTag {
        pub name: &'static str,
        pub description: &'static str,
    }

    const PUBLIC_TAG: ScaffoldTag = ScaffoldTag {
        name: "public",
        description: "Publicly accessible endpoints",
    };

    const INTERNAL_TAG: ScaffoldTag = ScaffoldTag {
        name: "internal",
        description: "Internal endpoints — not for external consumers",
    };

    fn base_spec(entry: &SpecEntry, title_suffix: &str, tags: Vec<ScaffoldTag>) -> OpenApiScaffold {
        OpenApiScaffold {
            openapi: "3.1.0",
            info: ScaffoldInfo {
                title: format!("{}{}", entry.repo, title_suffix),
                version: "0.0.0",
                description: entry.description.clone().unwrap_or_default(),
            },
            x_orca: ScaffoldOrigin {
                repo: entry.repo.clone(),
                project: entry.project.clone(),
                source: entry.source.clone(),
                base_url: entry.base_url.clone(),
                captured_at: entry
                    .captured_at
                    .clone()
                    .unwrap_or_else(utils::time::now_rfc3339),
            },
            servers: entry
                .base_url
                .iter()
                .map(|url| ScaffoldServer {
                    url: url.clone(),
                    description: "Production",
                })
                .collect(),
            paths: EmptyObject {},
            components: ScaffoldComponents::default(),
            tags,
        }
    }

    #[must_use]
    pub fn full_spec(entry: &SpecEntry) -> OpenApiScaffold {
        base_spec(entry, "", vec![PUBLIC_TAG, INTERNAL_TAG])
    }

    #[must_use]
    pub fn public_spec(entry: &SpecEntry) -> OpenApiScaffold {
        base_spec(entry, " (Public API)", vec![PUBLIC_TAG])
    }
}

mod ops {
    use super::{
        Context, DbSpecRow, PathBuf, RegisterSpecResult, Result, SpecFilesPresence, SpecMetaRow,
        anyhow, openapi_specs, specs_dir,
    };
    use serde::Deserialize;
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::Path;

    #[derive(Deserialize)]
    struct RegistryMeta {
        #[serde(default)]
        repo: Option<String>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default, rename = "baseUrl")]
        base_url: Option<String>,
        #[serde(default)]
        source: Option<String>,
    }

    #[derive(Deserialize)]
    struct PathsOnly {
        paths: BTreeMap<String, Option<serde::de::IgnoredAny>>,
    }

    pub(super) fn path_count(spec_json: &str) -> Option<u32> {
        let doc: PathsOnly = serde_json::from_str(spec_json).ok()?;
        u32::try_from(doc.paths.len()).ok()
    }

    fn validate_repo(repo: &str) -> bool {
        !repo.is_empty()
            && repo
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
    }

    fn spec_stems(dir: &Path, include_registry: bool) -> Vec<String> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut stems: Vec<String> = read
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !include_registry && name == "registry.json" {
                    return None;
                }
                if let Some(stem) = name.strip_suffix(".json") {
                    return (!stem.ends_with(".public")).then(|| stem.to_owned());
                }
                name.strip_suffix(".graphql").map(str::to_owned)
            })
            .collect();
        stems.sort();
        stems.dedup();
        stems
    }

    fn files_row(dir: &Path, repo: &str) -> (bool, SpecFilesPresence) {
        let files = SpecFilesPresence {
            full: dir.join(format!("{repo}.json")).exists(),
            public: dir.join(format!("{repo}.public.json")).exists(),
        };
        (dir.join(format!("{repo}.graphql")).exists(), files)
    }

    fn registry_by_repo(dir: &Path) -> HashMap<String, RegistryMeta> {
        let registry: Vec<RegistryMeta> = std::fs::read_to_string(dir.join("registry.json"))
            .map_or_else(
                |_| Vec::new(),
                |raw| serde_json::from_str(&raw).unwrap_or_default(),
            );
        registry
            .into_iter()
            .filter_map(|e| Some((e.repo.clone()?, e)))
            .collect()
    }

    fn disk_spec_rows(dir: &Path) -> Vec<SpecMetaRow> {
        if std::fs::read_dir(dir).is_err() {
            return Vec::new();
        }
        let mut by_repo = registry_by_repo(dir);
        spec_stems(dir, false)
            .into_iter()
            .map(|repo| {
                let entry = by_repo.remove(&repo);
                let (has_graphql, files) = files_row(dir, &repo);
                SpecMetaRow {
                    project: entry
                        .as_ref()
                        .and_then(|e| e.project.clone())
                        .unwrap_or_else(|| repo.clone()),
                    base_url: entry.as_ref().and_then(|e| e.base_url.clone()),
                    source: entry
                        .and_then(|e| e.source)
                        .unwrap_or_else(|| "manual".to_owned()),
                    repo,
                    namespace: "orca".to_owned(),
                    source_mcp: None,
                    captured_at: None,
                    path_count: None,
                    has_graphql,
                    files,
                }
            })
            .collect()
    }

    fn db_spec_rows(conn: &crate::Conn, disk: &[SpecMetaRow]) -> Vec<SpecMetaRow> {
        let Ok(db_specs) = openapi_specs::list(conn) else {
            return Vec::new();
        };
        let disk_names: HashSet<&str> = disk.iter().map(|r| r.repo.as_str()).collect();
        db_specs
            .into_iter()
            .filter(|s| !disk_names.contains(s.name.as_str()))
            .map(|s| {
                let path_count = s.spec_json.as_deref().and_then(path_count);
                let namespace = s.source_mcp.clone().unwrap_or_else(|| "orca".to_owned());
                let source = if s.source_mcp.is_some() { "mcp" } else { "url" };
                SpecMetaRow {
                    repo: s.name.clone(),
                    project: s.name,
                    source: source.to_owned(),
                    namespace,
                    source_mcp: s.source_mcp,
                    base_url: s.url,
                    captured_at: s.cached_at,
                    path_count,
                    has_graphql: false,
                    files: SpecFilesPresence {
                        full: true,
                        public: false,
                    },
                }
            })
            .collect()
    }

    fn plugin_spec_rows(conn: &crate::Conn) -> Vec<SpecMetaRow> {
        let Ok(plugins) = crate::plugins::list(conn) else {
            return Vec::new();
        };
        plugins
            .iter()
            .filter(|p| p.enabled)
            .filter_map(|p| Some((p, PathBuf::from(p.specs_dir.as_deref()?))))
            .filter(|(_, dir)| std::fs::read_dir(dir).is_ok())
            .flat_map(|(plugin, dir)| {
                spec_stems(&dir, true)
                    .into_iter()
                    .map(|repo| {
                        let (has_graphql, files) = files_row(&dir, &repo);
                        SpecMetaRow {
                            repo: repo.clone(),
                            project: repo,
                            source: "plugin".to_owned(),
                            namespace: plugin.id.clone(),
                            source_mcp: None,
                            base_url: None,
                            captured_at: None,
                            path_count: None,
                            has_graphql,
                            files,
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub async fn list_specs() -> Result<Vec<SpecMetaRow>> {
        list_specs_in(&specs_dir()).await
    }

    pub async fn list_specs_in(dir: &Path) -> Result<Vec<SpecMetaRow>> {
        let mut out = disk_spec_rows(dir);
        if let Ok(conn) = crate::open_default() {
            let from_db = db_spec_rows(&conn, &out);
            out.extend(from_db);
            out.extend(plugin_spec_rows(&conn));
        }
        Ok(out)
    }

    pub async fn list_db_specs() -> Result<Vec<DbSpecRow>> {
        let conn = crate::open_default()?;
        let rows = openapi_specs::list(&conn)?;
        Ok(rows
            .into_iter()
            .map(|r| DbSpecRow {
                path_count: r.spec_json.as_deref().and_then(path_count),
                name: r.name,
                url: r.url,
                source_mcp: r.source_mcp,
                cached_at: r.cached_at,
                enabled: r.enabled,
            })
            .collect())
    }

    async fn fetch_spec(url: &str) -> Result<String> {
        let resp = reqwest::get(url)
            .await
            .with_context(|| format!("fetch {url}"))?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {} fetching {url}", resp.status()));
        }
        let text = resp.text().await.with_context(|| format!("fetch {url}"))?;
        serde_json::from_str::<serde::de::IgnoredAny>(&text)
            .context("invalid JSON from spec URL")?;
        Ok(text)
    }

    pub async fn register_spec(name: &str, url: &str) -> Result<RegisterSpecResult> {
        if name.is_empty() || url.is_empty() {
            return Err(anyhow!("name and url are required"));
        }
        let spec_text = fetch_spec(url).await?;
        let path_count = path_count(&spec_text);
        let cached_at = utils::time::now_rfc3339();
        let conn = crate::open_default()?;
        let row = openapi_specs::OpenApiSpecRow {
            name: name.to_owned(),
            url: Some(url.to_owned()),
            source_mcp: None,
            spec_json: Some(spec_text),
            cached_at: Some(cached_at.clone()),
            enabled: true,
        };
        openapi_specs::upsert(&conn, &row)?;
        Ok(RegisterSpecResult {
            name: name.to_owned(),
            url: Some(url.to_owned()),
            source_mcp: None,
            path_count,
            cached_at: Some(cached_at),
            enabled: true,
        })
    }

    pub async fn refresh_spec(name: &str) -> Result<RegisterSpecResult> {
        if !validate_repo(name) {
            return Err(anyhow!("invalid spec name"));
        }
        let conn = crate::open_default()?;
        let row =
            openapi_specs::get(&conn, name)?.ok_or_else(|| anyhow!("no spec named '{name}'"))?;
        let url = row
            .url
            .clone()
            .ok_or_else(|| anyhow!("spec '{name}' has no URL — cannot refresh"))?;
        let spec_text = fetch_spec(&url).await?;
        let path_count = path_count(&spec_text);
        let cached_at = utils::time::now_rfc3339();
        let updated = openapi_specs::OpenApiSpecRow {
            name: row.name.clone(),
            url: row.url.clone(),
            source_mcp: row.source_mcp.clone(),
            spec_json: Some(spec_text),
            cached_at: Some(cached_at.clone()),
            enabled: row.enabled,
        };
        openapi_specs::upsert(&conn, &updated)?;
        Ok(RegisterSpecResult {
            name: row.name,
            url: row.url,
            source_mcp: row.source_mcp,
            path_count,
            cached_at: Some(cached_at),
            enabled: row.enabled,
        })
    }

    pub async fn unregister_spec(name: &str) -> Result<bool> {
        if !validate_repo(name) {
            return Err(anyhow!("invalid spec name"));
        }
        let conn = crate::open_default()?;
        openapi_specs::remove(&conn, name)
    }
}

pub use ops::{
    list_db_specs, list_specs, list_specs_in, refresh_spec, register_spec, unregister_spec,
};

#[cfg(test)]
#[allow(clippy::disallowed_types)] // tests construct opaque OpenAPI Value docs
mod tests {
    use super::*;
    use serde_json::Value;

    thread_local! {
        pub(super) static SPECS_DIR_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    fn with_isolated_env<F, Fut, T>(f: F) -> T
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = T>,
    {
        let specs = tempfile::tempdir().unwrap();
        let db = tempfile::tempdir().unwrap();
        SPECS_DIR_OVERRIDE.with(|d| *d.borrow_mut() = Some(specs.path().to_path_buf()));
        let db_path = db.path().join("orca.db");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = rt.block_on(crate::with_db_path(db_path, f(specs.path().to_path_buf())));
        SPECS_DIR_OVERRIDE.with(|d| *d.borrow_mut() = None);
        out
    }

    fn sample_entry() -> SpecEntry {
        SpecEntry {
            repo: "myrepo".into(),
            project: "myproject".into(),
            description: Some("A test repo".into()),
            source: "manual".into(),
            base_url: Some("https://api.example.com".into()),
            captured_at: Some("2026-01-01T00:00:00Z".into()),
        }
    }

    // ── specs_dir ──────────────────────────────────────────────────────────

    #[test]
    fn specs_dir_honors_env_override() {
        assert_eq!(
            specs_dir_from(
                Some("/custom/specs/path".into()),
                Some("/home/tester".into())
            ),
            PathBuf::from("/custom/specs/path")
        );
    }

    #[test]
    fn specs_dir_falls_back_to_home() {
        assert_eq!(
            specs_dir_from(None, Some("/home/tester".into())),
            PathBuf::from("/home/tester/.orca/specs")
        );
    }

    // ── serde row shapes ───────────────────────────────────────────────────

    #[test]
    fn spec_meta_row_serializes_camel_case_and_skips_none() {
        let row = SpecMetaRow {
            repo: "r".into(),
            project: "p".into(),
            source: "manual".into(),
            namespace: "orca".into(),
            source_mcp: None,
            base_url: Some("https://x".into()),
            captured_at: None,
            path_count: Some(7),
            has_graphql: true,
            files: SpecFilesPresence {
                full: true,
                public: false,
            },
        };
        let v: Value = serde_json::to_value(&row).unwrap();
        assert_eq!(v["baseUrl"], "https://x");
        assert_eq!(v["pathCount"], 7);
        assert_eq!(v["hasGraphql"], true);
        assert_eq!(v["files"]["full"], true);
        assert!(v.get("sourceMcp").is_none());
        assert!(v.get("capturedAt").is_none());

        // round-trips
        let back: SpecMetaRow = serde_json::from_value(v).unwrap();
        assert_eq!(back.repo, "r");
        assert_eq!(back.path_count, Some(7));
    }

    #[test]
    fn db_spec_row_and_register_result_skip_none() {
        let row = DbSpecRow {
            name: "n".into(),
            url: None,
            source_mcp: None,
            path_count: None,
            cached_at: None,
            enabled: true,
        };
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["name"], "n");
        assert_eq!(v["enabled"], true);
        assert!(v.get("url").is_none());
        assert!(v.get("sourceMcp").is_none());

        let res = RegisterSpecResult {
            name: "n".into(),
            url: Some("u".into()),
            source_mcp: Some("mcp1".into()),
            path_count: Some(3),
            cached_at: Some("t".into()),
            enabled: false,
        };
        let rv = serde_json::to_value(&res).unwrap();
        assert_eq!(rv["sourceMcp"], "mcp1");
        assert_eq!(rv["pathCount"], 3);
        assert_eq!(rv["enabled"], false);
    }

    #[test]
    fn sync_mcp_specs_result_serializes() {
        let r = SyncMcpSpecsResult {
            server: "s".into(),
            synced: 2,
            errors: vec!["boom".into()],
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["server"], "s");
        assert_eq!(v["synced"], 2);
        assert_eq!(v["errors"][0], "boom");
    }

    #[test]
    fn spec_entry_serializes_renamed_and_skips() {
        let mut e = sample_entry();
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["baseUrl"], "https://api.example.com");
        assert_eq!(v["capturedAt"], "2026-01-01T00:00:00Z");
        assert_eq!(v["repo"], "myrepo");

        e.base_url = None;
        e.captured_at = None;
        e.description = None;
        let v2 = serde_json::to_value(&e).unwrap();
        assert!(v2.get("baseUrl").is_none());
        assert!(v2.get("capturedAt").is_none());
        assert!(v2.get("description").is_none());
    }

    // ── scaffold builders ──────────────────────────────────────────────────

    #[test]
    fn full_spec_has_expected_shape() {
        let spec = serde_json::to_value(scaffold::full_spec(&sample_entry())).unwrap();
        assert_eq!(spec["openapi"], "3.1.0");
        assert_eq!(spec["info"]["title"], "myrepo");
        assert_eq!(spec["info"]["version"], "0.0.0");
        assert_eq!(spec["info"]["description"], "A test repo");
        assert_eq!(spec["x-orca"]["repo"], "myrepo");
        assert_eq!(spec["x-orca"]["project"], "myproject");
        assert_eq!(spec["x-orca"]["source"], "manual");
        assert_eq!(spec["x-orca"]["capturedAt"], "2026-01-01T00:00:00Z");
        // base_url present -> one server entry
        assert_eq!(spec["servers"][0]["url"], "https://api.example.com");
        assert_eq!(spec["servers"][0]["description"], "Production");
        // full spec carries both public + internal tags
        let tags = spec["tags"].as_array().unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0]["name"], "public");
        assert_eq!(tags[1]["name"], "internal");
        assert!(spec["paths"].as_object().unwrap().is_empty());
    }

    #[test]
    fn full_spec_without_base_url_or_description_uses_defaults() {
        let entry = SpecEntry {
            repo: "bare".into(),
            project: "bare".into(),
            description: None,
            source: "manual".into(),
            base_url: None,
            captured_at: None,
        };
        let spec = serde_json::to_value(scaffold::full_spec(&entry)).unwrap();
        assert_eq!(spec["info"]["description"], "");
        assert!(spec["servers"].as_array().unwrap().is_empty());
        // captured_at defaults to a generated timestamp (non-empty)
        assert!(!spec["x-orca"]["capturedAt"].as_str().unwrap().is_empty());
        assert_eq!(spec["x-orca"]["baseUrl"], Value::Null);
    }

    #[test]
    fn public_spec_has_suffix_and_single_tag() {
        let spec = serde_json::to_value(scaffold::public_spec(&sample_entry())).unwrap();
        assert_eq!(spec["info"]["title"], "myrepo (Public API)");
        let tags = spec["tags"].as_array().unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0]["name"], "public");
    }

    // ── SpecRegistry ───────────────────────────────────────────────────────

    #[test]
    fn registry_load_missing_is_empty() {
        with_isolated_env(|_dir| async {
            let reg = SpecRegistry::load().unwrap();
            assert!(reg.entries.is_empty());
        });
    }

    #[test]
    fn registry_add_scaffolds_files_and_persists() {
        with_isolated_env(|dir| async move {
            let mut reg = SpecRegistry::load().unwrap();
            let full_path = reg.add(sample_entry()).unwrap();

            // full + public scaffolds written
            assert!(full_path.exists());
            assert_eq!(full_path, dir.join("myrepo.json"));
            assert!(dir.join("myrepo.public.json").exists());
            assert!(dir.join("registry.json").exists());
            assert_eq!(reg.entries.len(), 1);

            // reload sees the persisted entry
            let reloaded = SpecRegistry::load().unwrap();
            assert_eq!(reloaded.entries.len(), 1);
            assert_eq!(reloaded.entries[0].repo, "myrepo");

            // adding same repo updates in place (no duplicate)
            let mut updated = sample_entry();
            updated.project = "renamed".into();
            reg.add(updated).unwrap();
            assert_eq!(reg.entries.len(), 1);
            assert_eq!(reg.entries[0].project, "renamed");

            // adding a different repo appends
            let mut other = sample_entry();
            other.repo = "other".into();
            reg.add(other).unwrap();
            assert_eq!(reg.entries.len(), 2);
        });
    }

    #[test]
    fn registry_save_and_load_roundtrip() {
        with_isolated_env(|_dir| async {
            let reg = SpecRegistry {
                entries: vec![sample_entry()],
            };
            reg.save().unwrap();
            let loaded = SpecRegistry::load().unwrap();
            assert_eq!(loaded.entries.len(), 1);
            assert_eq!(
                loaded.entries[0].base_url.as_deref(),
                Some("https://api.example.com")
            );
        });
    }

    // ── ops: db-backed + validation ────────────────────────────────────────

    #[test]
    fn register_spec_requires_name_and_url() {
        with_isolated_env(|_dir| async {
            assert!(register_spec("", "http://x").await.is_err());
            assert!(register_spec("n", "").await.is_err());
        });
    }

    #[test]
    fn refresh_spec_validates_name_and_existence() {
        with_isolated_env(|_dir| async {
            // invalid characters rejected before any IO
            assert!(refresh_spec("bad name!").await.is_err());
            // valid name but no such spec
            let err = refresh_spec("ghost").await.err().unwrap().to_string();
            assert!(err.contains("no spec named"));
        });
    }

    #[test]
    fn refresh_spec_errors_when_spec_has_no_url() {
        with_isolated_env(|_dir| async {
            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "nourl".into(),
                url: None,
                source_mcp: None,
                spec_json: Some(r#"{"paths":{}}"#.into()),
                cached_at: None,
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();
            let err = refresh_spec("nourl").await.err().unwrap().to_string();
            assert!(err.contains("no URL"));
        });
    }

    #[test]
    fn unregister_spec_validates_and_removes() {
        with_isolated_env(|_dir| async {
            assert!(unregister_spec("bad/name").await.is_err());
            // removing a missing spec returns false (no error)
            assert!(!unregister_spec("missing").await.unwrap());

            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "removable".into(),
                url: Some("http://x".into()),
                source_mcp: None,
                spec_json: None,
                cached_at: None,
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();
            assert!(unregister_spec("removable").await.unwrap());
            assert!(!unregister_spec("removable").await.unwrap());
        });
    }

    #[test]
    fn list_db_specs_computes_path_count() {
        with_isolated_env(|_dir| async {
            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "counted".into(),
                url: Some("http://x".into()),
                source_mcp: None,
                spec_json: Some(r#"{"paths":{"/a":{},"/b":{}}}"#.into()),
                cached_at: Some("t".into()),
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();

            let rows = list_db_specs().await.unwrap();
            let found = rows.iter().find(|r| r.name == "counted").unwrap();
            assert_eq!(found.path_count, Some(2));
            assert_eq!(found.url.as_deref(), Some("http://x"));
            assert!(found.enabled);
        });
    }

    #[test]
    fn list_specs_mcp_source_sets_namespace_and_source() {
        with_isolated_env(|_dir| async {
            // A db spec carrying source_mcp is surfaced as source="mcp" with the
            // mcp server name as its namespace, and path_count derived from JSON.
            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "mcpspec".into(),
                url: None,
                source_mcp: Some("server-x".into()),
                spec_json: Some(r#"{"paths":{"/a":{},"/b":{},"/c":{}}}"#.into()),
                cached_at: Some("2026-01-01".into()),
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();

            let rows = list_specs().await.unwrap();
            let m = rows.iter().find(|r| r.repo == "mcpspec").unwrap();
            assert_eq!(m.source, "mcp");
            assert_eq!(m.namespace, "server-x");
            assert_eq!(m.source_mcp.as_deref(), Some("server-x"));
            assert_eq!(m.path_count, Some(3));
            assert_eq!(m.captured_at.as_deref(), Some("2026-01-01"));
            assert!(m.files.full);
            assert!(!m.files.public);
        });
    }

    #[test]
    fn list_specs_skips_db_spec_already_present_on_disk() {
        with_isolated_env(|dir| async move {
            // Same name on disk and in db → the disk entry wins, db one skipped.
            std::fs::write(dir.join("dup.json"), r#"{"paths":{}}"#).unwrap();
            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "dup".into(),
                url: Some("http://db".into()),
                source_mcp: None,
                spec_json: Some(r#"{"paths":{"/z":{}}}"#.into()),
                cached_at: Some("t".into()),
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();

            let rows = list_specs().await.unwrap();
            let dups: Vec<_> = rows.iter().filter(|r| r.repo == "dup").collect();
            assert_eq!(dups.len(), 1, "db spec deduped against disk");
            // The surviving row is the disk one (source "manual", not "url").
            assert_eq!(dups[0].source, "manual");
            assert_eq!(dups[0].base_url, None);
        });
    }

    #[test]
    fn list_specs_includes_enabled_plugin_specs_dir() {
        with_isolated_env(|_dir| async {
            // A plugin with a populated specs_dir contributes its spec files
            // under the plugin id as namespace with source "plugin".
            let plugin_specs = tempfile::tempdir().unwrap();
            std::fs::write(
                plugin_specs.path().join("pluginapi.json"),
                r#"{"paths":{}}"#,
            )
            .unwrap();
            std::fs::write(plugin_specs.path().join("pluginapi.public.json"), "{}").unwrap();
            std::fs::write(
                plugin_specs.path().join("gqlplug.graphql"),
                "type Query { y: Int }",
            )
            .unwrap();

            let conn = crate::open_default().unwrap();
            // enabled plugin → its specs_dir is scanned.
            let enabled = crate::plugins::PluginRow {
                id: "myplugin".into(),
                manifest_path: "/m.json".into(),
                tier: "official".into(),
                context_injection: "none".into(),
                enabled: true,
                command_map: std::collections::HashMap::default(),
                nav_links: vec![],
                search_tools: vec![],
                specs_dir: Some(plugin_specs.path().to_string_lossy().into_owned()),
            };
            crate::plugins::upsert(&conn, &enabled).unwrap();
            // disabled plugin → filtered out even though it has a specs_dir.
            let disabled = crate::plugins::PluginRow {
                id: "offplugin".into(),
                manifest_path: "/m2.json".into(),
                tier: "official".into(),
                context_injection: "none".into(),
                enabled: false,
                command_map: std::collections::HashMap::default(),
                nav_links: vec![],
                search_tools: vec![],
                specs_dir: Some(plugin_specs.path().to_string_lossy().into_owned()),
            };
            crate::plugins::upsert(&conn, &disabled).unwrap();

            let rows = list_specs().await.unwrap();

            let p = rows
                .iter()
                .find(|r| r.repo == "pluginapi")
                .expect("plugin spec surfaced");
            assert_eq!(p.source, "plugin");
            assert_eq!(p.namespace, "myplugin");
            assert!(p.files.full);
            assert!(p.files.public);
            assert!(!p.has_graphql);

            let g = rows.iter().find(|r| r.repo == "gqlplug").unwrap();
            assert_eq!(g.namespace, "myplugin");
            assert!(g.has_graphql);
            assert!(!g.files.full);

            // Nothing carries the disabled plugin's namespace.
            assert!(!rows.iter().any(|r| r.namespace == "offplugin"));
        });
    }

    #[test]
    fn list_specs_scans_disk_and_merges_db() {
        with_isolated_env(|dir| async move {
            // disk specs: a full+public pair, and a graphql-only spec
            std::fs::write(dir.join("diskapi.json"), r#"{"paths":{}}"#).unwrap();
            std::fs::write(dir.join("diskapi.public.json"), "{}").unwrap();
            std::fs::write(dir.join("gqlapi.graphql"), "type Query { x: Int }").unwrap();
            // registry.json provides project/baseUrl metadata for diskapi
            std::fs::write(
                dir.join("registry.json"),
                r#"[{"repo":"diskapi","project":"Disk Project","baseUrl":"https://d","source":"manual"}]"#,
            )
            .unwrap();

            // a db-only spec (not present on disk) should be merged in
            let conn = crate::open_default().unwrap();
            let row = openapi_specs::OpenApiSpecRow {
                name: "dbonly".into(),
                url: Some("http://db".into()),
                source_mcp: None,
                spec_json: Some(r#"{"paths":{"/z":{}}}"#.into()),
                cached_at: Some("t".into()),
                enabled: true,
            };
            openapi_specs::upsert(&conn, &row).unwrap();

            let rows = list_specs().await.unwrap();

            let disk = rows.iter().find(|r| r.repo == "diskapi").unwrap();
            assert_eq!(disk.project, "Disk Project");
            assert_eq!(disk.base_url.as_deref(), Some("https://d"));
            assert_eq!(disk.source, "manual");
            assert!(disk.files.full);
            assert!(disk.files.public);
            assert!(!disk.has_graphql);
            assert_eq!(disk.namespace, "orca");

            let gql = rows.iter().find(|r| r.repo == "gqlapi").unwrap();
            assert!(gql.has_graphql);
            assert!(!gql.files.full);
            // project falls back to repo when no registry metadata
            assert_eq!(gql.project, "gqlapi");
            assert_eq!(gql.source, "manual");

            let dbonly = rows.iter().find(|r| r.repo == "dbonly").unwrap();
            assert_eq!(dbonly.source, "url");
            assert_eq!(dbonly.path_count, Some(1));
            assert_eq!(dbonly.base_url.as_deref(), Some("http://db"));
            assert!(dbonly.files.full);
        });
    }
}
