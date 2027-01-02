use anyhow::Result;
use db::{
    plugin_manifest,
    plugins::{self, PluginRow},
    pool::Db,
};
use files::ops::expand_tilde;
use std::path::Path;

pub fn install_plugin(manifest_path: &str, instance_id: Option<&str>) -> Result<String> {
    Db::process().tx(|_| install_manifest(manifest_path, instance_id))
}

pub fn remove_plugin(id: &str) -> Result<bool> {
    Db::process().tx(|conn| {
        let deps = plugins::list_deps(conn, id)?;
        plugins::remove_deps(conn, id)?;
        for dep_id in &deps {
            if !plugins::has_parent(conn, dep_id)? {
                plugins::remove(conn, dep_id)?;
            }
        }
        plugins::remove(conn, id)
    })
}

fn install_manifest(manifest_path: &str, instance_id_override: Option<&str>) -> Result<String> {
    let (m, abs_path) = plugin_manifest::parse_path(manifest_path)?;
    let instance_id = instance_id_override.unwrap_or(&m.plugin.id).to_owned();
    Db::process().read(|conn| plugins::refuse_undotted_secret_collision(conn, &instance_id))?;
    let specs_dir = m
        .plugin
        .specs
        .as_ref()
        .and_then(|s| s.dir.as_deref())
        .map(expand_tilde);
    let row = PluginRow {
        id: instance_id.clone(),
        manifest_path: abs_path.clone(),
        tier: m.plugin.tier.clone(),
        context_injection: m
            .plugin
            .context_injection
            .clone()
            .unwrap_or_else(|| "minimal".into()),
        enabled: true,
        command_map: m.plugin.commands.clone(),
        nav_links: m.plugin.nav_links.clone(),
        search_tools: m.plugin.search_tools.clone(),
        specs_dir,
    };
    Db::process().write(|conn| plugins::upsert(conn, &row))?;

    let display_id = if instance_id == m.plugin.id {
        instance_id.clone()
    } else {
        format!("{} (as '{instance_id}')", m.plugin.id)
    };
    tracing::info!(
        "registered plugin {} v{} ({}) from {}",
        display_id,
        m.plugin.version,
        m.plugin.tier,
        abs_path
    );

    let manifest_dir = Path::new(&abs_path)
        .parent()
        .unwrap_or_else(|| Path::new("."));
    for dep in &m.plugin.uses {
        let dep_path = if dep.path.starts_with('/') || dep.path.starts_with('~') {
            dep.path.clone()
        } else {
            manifest_dir.join(&dep.path).to_string_lossy().into_owned()
        };
        let dep_base_id = peek_plugin_id(&dep_path).unwrap_or_else(|_| "plugin".to_owned());
        let dep_instance_id = dep
            .id
            .clone()
            .unwrap_or_else(|| format!("{dep_base_id}@{instance_id}"));
        let dep_id = install_manifest(&dep_path, Some(&dep_instance_id))?;
        Db::process().write(|conn| plugins::add_dep(conn, &instance_id, &dep_id))?;
    }

    Ok(instance_id)
}

fn peek_plugin_id(path: &str) -> Result<String> {
    let (m, _) = plugin_manifest::parse_path(path)?;
    Ok(m.plugin.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_manifest(dir: &Path, content: &str) -> String {
        let path = dir.join("orca-plugin.toml");
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }

    const MINIMAL_MANIFEST: &str = r#"
[plugin]
id = "test-plugin"
version = "1.0.0"
tier = "personal"
"#;

    const FULL_MANIFEST: &str = r#"
[plugin]
id = "my-plugin"
version = "2.3.1"
tier = "team"
context_injection = "full"

[plugin.mcp]
command = "node"
args = ["server.js", "--port", "3000"]

[plugin.mcp.env]
LOG_LEVEL = "info"

[[plugin.nav_links]]
href = "/dashboard"
label = "Dashboard"
"#;

    fn in_test_db<R>(dir: &Path, f: impl FnOnce() -> R) -> R {
        db::with_thread_db_path(&dir.join("test.db"), f)
    }

    fn install(dir: &Path, path: &str, id: Option<&str>) -> Result<String> {
        in_test_db(dir, || install_manifest(path, id))
    }

    fn row(dir: &Path, id: &str) -> Option<PluginRow> {
        in_test_db(dir, || Db::process().read(|conn| plugins::get(conn, id))).unwrap()
    }

    #[test]
    fn install_manifest_refuses_id_matching_undotted_secret() {
        let dir = tempfile::tempdir().unwrap();
        in_test_db(dir.path(), || {
            Db::process()
                .write(|conn| {
                    conn.execute(
                        "INSERT INTO secrets (name, backend) VALUES ('test-plugin', 'inline')",
                        [],
                    )?;
                    Ok(())
                })
                .unwrap();
        });
        let path = write_manifest(dir.path(), MINIMAL_MANIFEST);
        let err = install(dir.path(), &path, None).unwrap_err().to_string();
        assert!(err.contains("test-plugin"), "{err}");
        assert!(row(dir.path(), "test-plugin").is_none());
    }

    #[test]
    fn install_manifest_writes_row_with_minimal_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(dir.path(), MINIMAL_MANIFEST);
        let id = install(dir.path(), &path, None).unwrap();
        assert_eq!(id, "test-plugin");
        let row = row(dir.path(), "test-plugin").unwrap();
        assert_eq!(row.tier, "personal");
        assert_eq!(row.context_injection, "minimal");
        assert!(row.enabled);
    }

    #[test]
    fn install_manifest_persists_metadata_and_id_override() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(dir.path(), FULL_MANIFEST);
        let id = install(dir.path(), &path, Some("my-plugin@workspace-a")).unwrap();
        assert_eq!(id, "my-plugin@workspace-a");
        let row = row(dir.path(), "my-plugin@workspace-a").unwrap();
        assert_eq!(row.tier, "team");
        assert_eq!(row.context_injection, "full");
        assert_eq!(row.nav_links.len(), 1);

        let (m, _) = plugin_manifest::parse_path(&row.manifest_path).unwrap();
        let mcp = m.plugin.mcp.unwrap();
        assert_eq!(mcp.command, "node");
        assert_eq!(mcp.args, vec!["server.js", "--port", "3000"]);
        assert_eq!(mcp.env.get("LOG_LEVEL").map(String::as_str), Some("info"));
    }

    #[test]
    fn install_manifest_recursively_installs_uses_with_scoped_ids() {
        let dir = tempfile::tempdir().unwrap();

        let dep_dir = dir.path().join("dep");
        std::fs::create_dir_all(&dep_dir).unwrap();
        let _dep_path = write_manifest(
            &dep_dir,
            r#"
[plugin]
id = "child"
version = "0.1.0"
tier = "personal"
"#,
        );

        let parent_content = r#"
[plugin]
id = "parent"
version = "1.0.0"
tier = "personal"

[[plugin.uses]]
path = "dep/orca-plugin.toml"

[[plugin.uses]]
path = "dep/orca-plugin.toml"
id = "explicit-id"
"#;
        let parent_path = write_manifest(dir.path(), parent_content);
        install(dir.path(), &parent_path, None).unwrap();

        assert!(row(dir.path(), "parent").is_some());
        assert!(row(dir.path(), "child@parent").is_some());
        let deps = in_test_db(dir.path(), || {
            Db::process().read(|conn| plugins::list_deps(conn, "parent"))
        })
        .unwrap();
        assert!(deps.contains(&"child@parent".to_owned()));
        assert!(deps.contains(&"explicit-id".to_owned()));
    }

    #[test]
    fn install_manifest_specs_dir_is_expanded_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let content = r#"
[plugin]
id = "withspecs"
version = "1.0.0"
tier = "personal"

[plugin.specs]
dir = "/tmp/orca-test-specs"
"#;
        let path = write_manifest(dir.path(), content);
        install(dir.path(), &path, None).unwrap();
        let row = row(dir.path(), "withspecs").unwrap();
        assert_eq!(row.specs_dir.as_deref(), Some("/tmp/orca-test-specs"));
    }

    #[test]
    fn manifest_commands_map_parsed() {
        let content = r#"
[plugin]
id = "cmd-plugin"
version = "1.0.0"
tier = "personal"

[plugin.commands]
search = "mcp_search"
deploy = "mcp_deploy"
"#;
        let dir = tempfile::tempdir().unwrap();
        let path = write_manifest(dir.path(), content);
        let (m, _) = plugin_manifest::parse_path(&path).unwrap();
        assert_eq!(
            m.plugin.commands.get("search").map(String::as_str),
            Some("mcp_search")
        );
        assert_eq!(
            m.plugin.commands.get("deploy").map(String::as_str),
            Some("mcp_deploy")
        );
    }
}
