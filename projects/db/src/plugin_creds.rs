use anyhow::{Context, Result};
use rusqlite::Connection;
use utils::secret::Secret;

use crate::plugin_manifest;

#[derive(Debug)]
pub struct PushedCredential {
    pub key: String,
    pub value: Secret<String>,
}

pub async fn sync(plugin_id: &str, creds: Vec<PushedCredential>) -> Result<bool> {
    sync_with(net::http::shared(), plugin_id, creds).await
}

async fn sync_with(
    client: &net::http::Client,
    plugin_id: &str,
    creds: Vec<PushedCredential>,
) -> Result<bool> {
    if creds.is_empty() {
        tracing::info!("no credentials to sync for plugin '{plugin_id}'");
        return Ok(true);
    }
    let id = plugin_id.to_owned();
    let plugin = with_conn(crate::db_path_override_snapshot(), move |conn| {
        crate::plugins::get(conn, &id)?
            .with_context(|| format!("plugin '{id}' not registered — run `orca plugin add`"))
    })
    .await?;

    let (manifest, _) = plugin_manifest::parse_path(&plugin.manifest_path)?;

    let base_url = manifest.resolve_url().with_context(|| {
        format!(
            "could not determine HTTP URL for plugin '{plugin_id}'\nSet url in [plugin.mcp] of the plugin manifest."
        )
    })?;

    let bearer = creds
        .iter()
        .find(|r| r.key == "PLUGIN_TOKEN")
        .map(|r| r.value.expose_secret().clone())
        .or_else(|| {
            manifest
                .plugin
                .mcp
                .as_ref()
                .and_then(|m| m.env.get("PLUGIN_TOKEN").cloned())
        })
        .with_context(|| format!("no PLUGIN_TOKEN found for plugin '{plugin_id}'"))?;

    let url = utils::url::join(&base_url, "creds");
    let mut synced = 0usize;
    let mut failed = 0usize;

    for cred in &creds {
        if cred.key == "PLUGIN_TOKEN" {
            continue;
        }
        let body = serde_json::json!({"key": cred.key, "value": cred.value.expose_secret()});
        match client.put(&url).bearer(&bearer).json(&body).send().await {
            Ok(_) => synced += 1,
            Err(e) => {
                tracing::warn!("failed {}: {}", cred.key, push_error_text(&e));
                failed += 1;
            }
        }
    }

    if failed == 0 {
        tracing::info!("synced {synced} credential(s) to plugin '{plugin_id}'");
    } else {
        tracing::warn!("synced {synced}, failed {failed} — credentials NOT marked as synced");
    }
    Ok(failed == 0)
}

async fn with_conn<T: Send + 'static>(
    db_path: Option<std::path::PathBuf>,
    f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        let conn = match db_path {
            Some(path) => crate::open_unencrypted(&path)?,
            None => crate::open_default()?,
        };
        f(&conn)
    })
    .await
    .context("credential DB task panicked")?
}

fn push_error_text(e: &net::http::HttpError) -> String {
    match e {
        net::http::HttpError::Status { status, .. } => format!("HTTP {status}"),
        net::http::HttpError::Redirect(_) => "redirect refused".to_owned(),
        other @ (net::http::HttpError::InvalidUrl(_)
        | net::http::HttpError::Timeout { .. }
        | net::http::HttpError::PinMismatch(_)
        | net::http::HttpError::Connect(_)
        | net::http::HttpError::Request(_)
        | net::http::HttpError::Decode(_)
        | net::http::HttpError::Build(_)
        | net::http::HttpError::ResponseTooLarge { .. }) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PluginRow;

    fn creds(pairs: &[(&str, &str)]) -> Vec<PushedCredential> {
        pairs
            .iter()
            .map(|(key, value)| PushedCredential {
                key: (*key).to_owned(),
                value: Secret::new((*value).to_owned()),
            })
            .collect()
    }

    fn write_manifest(dir: &std::path::Path, content: &str) -> String {
        let path = dir.join("orca-plugin.toml");
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn http_manifest(id: &str, base_url: &str) -> String {
        format!(
            r#"
[plugin]
id = "{id}"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
url = "{base_url}"
"#
        )
    }

    fn install_http_plugin(conn: &Connection, dir: &std::path::Path, id: &str, base_url: &str) {
        let manifest_path = write_manifest(dir, &http_manifest(id, base_url));
        let row = PluginRow {
            id: id.into(),
            manifest_path,
            tier: "personal".into(),
            context_injection: "minimal".into(),
            enabled: true,
            command_map: std::collections::HashMap::default(),
            nav_links: vec![],
            search_tools: vec![],
            specs_dir: None,
        };
        crate::plugins::upsert(conn, &row).unwrap();
    }

    fn block_sync(plugin_id: &str, pushed: &[(&str, &str)]) -> Result<bool> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(sync_with(
                &net::http::Client::new(),
                plugin_id,
                creds(pushed),
            ))
    }

    #[test]
    fn push_error_text_omits_redirect_target() {
        let e = net::http::HttpError::Redirect(
            "refusing redirect to http://h/creds?token=secret".into(),
        );
        let text = push_error_text(&e);
        assert!(
            !text.contains("secret") && !text.contains("http://"),
            "got: {text}"
        );
    }

    fn open_test_path(dir: &std::path::Path) -> (std::path::PathBuf, Connection) {
        let path = dir.join("test.db");
        let conn = crate::open_unencrypted(&path).unwrap();
        (path, conn)
    }

    #[test]
    fn sync_no_creds_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        install_http_plugin(&conn, dir.path(), "p-nocreds", "http://127.0.0.1:1");
        drop(conn);
        assert!(crate::with_thread_db_path(&path, || block_sync(
            "p-nocreds",
            &[]
        )
        .unwrap()));
    }

    #[test]
    fn sync_errors_when_plugin_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        drop(conn);
        let err = crate::with_thread_db_path(&path, || {
            block_sync("ghost", &[("API_KEY", "v")]).err().unwrap()
        });
        assert!(
            format!("{err:#}").contains("not registered"),
            "got: {err:#}"
        );
    }

    #[test]
    fn sync_errors_without_resolvable_url() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        let manifest_path = write_manifest(
            dir.path(),
            r#"
[plugin]
id = "stdio-plugin"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
command = "node"
args = ["server.js"]
"#,
        );
        let row = PluginRow {
            id: "stdio-plugin".into(),
            manifest_path,
            tier: "personal".into(),
            context_injection: "minimal".into(),
            enabled: true,
            command_map: std::collections::HashMap::default(),
            nav_links: vec![],
            search_tools: vec![],
            specs_dir: None,
        };
        crate::plugins::upsert(&conn, &row).unwrap();
        drop(conn);
        let err = crate::with_thread_db_path(&path, || {
            block_sync("stdio-plugin", &[("PLUGIN_TOKEN", "tok"), ("API_KEY", "v")])
                .err()
                .unwrap()
        });
        assert!(format!("{err:#}").contains("HTTP URL"), "got: {err:#}");
    }

    #[test]
    fn sync_errors_without_plugin_token() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        install_http_plugin(&conn, dir.path(), "p-notok", "http://127.0.0.1:1");
        drop(conn);
        let err = crate::with_thread_db_path(&path, || {
            block_sync("p-notok", &[("API_KEY", "v")]).err().unwrap()
        });
        assert!(format!("{err:#}").contains("PLUGIN_TOKEN"), "got: {err:#}");
    }

    #[test]
    fn sync_pushes_each_and_marks_synced() {
        tls::ensure_crypto_provider();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (base_url, _server) = rt.block_on(async {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("PUT"))
                .and(wiremock::matchers::path("/creds"))
                .respond_with(wiremock::ResponseTemplate::new(204))
                .mount(&server)
                .await;
            (server.uri(), server)
        });

        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        install_http_plugin(&conn, dir.path(), "p-sync", &base_url);
        drop(conn);

        let pushed = [
            ("PLUGIN_TOKEN", "secret"),
            ("API_KEY", "v1"),
            ("OTHER", "v2"),
        ];
        assert!(crate::with_thread_db_path(&path, || block_sync(
            "p-sync", &pushed
        )
        .unwrap()));
    }

    #[test]
    fn sync_token_from_mcp_env_when_not_stored() {
        tls::ensure_crypto_provider();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (base_url, _server) = rt.block_on(async {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("PUT"))
                .respond_with(wiremock::ResponseTemplate::new(200))
                .mount(&server)
                .await;
            (server.uri(), server)
        });

        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        let manifest_path = write_manifest(
            dir.path(),
            &format!(
                r#"
[plugin]
id = "p-envtok"
version = "1.0.0"
tier = "personal"

[plugin.mcp]
url = "{base_url}"

[plugin.mcp.env]
PLUGIN_TOKEN = "env-secret"
"#
            ),
        );
        let row = PluginRow {
            id: "p-envtok".into(),
            manifest_path,
            tier: "personal".into(),
            context_injection: "minimal".into(),
            enabled: true,
            command_map: std::collections::HashMap::default(),
            nav_links: vec![],
            search_tools: vec![],
            specs_dir: None,
        };
        crate::plugins::upsert(&conn, &row).unwrap();
        drop(conn);

        assert!(crate::with_thread_db_path(&path, || {
            block_sync("p-envtok", &[("API_KEY", "v")]).unwrap()
        }));
    }

    #[test]
    fn sync_reports_failure_without_mark() {
        tls::ensure_crypto_provider();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (base_url, _server) = rt.block_on(async {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("PUT"))
                .respond_with(wiremock::ResponseTemplate::new(500))
                .mount(&server)
                .await;
            (server.uri(), server)
        });

        let dir = tempfile::tempdir().unwrap();
        let (path, conn) = open_test_path(dir.path());
        install_http_plugin(&conn, dir.path(), "p-fail", &base_url);
        drop(conn);

        let pushed = [("PLUGIN_TOKEN", "tok"), ("API_KEY", "v")];
        assert!(
            !crate::with_thread_db_path(&path, || block_sync("p-fail", &pushed).unwrap()),
            "a 500 response must report the sync incomplete"
        );
    }
}
