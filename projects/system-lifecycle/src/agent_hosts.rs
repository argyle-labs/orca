use crate::install::{InstallEnv, InstallReport, force_symlink};
use contract::agent_host::{
    AgentHost, AgentHostChange, AgentHostConfig, AgentHostPlan, AgentHostScope, AgentHostStatus,
    AgentPermissions, McpServer, McpTransport,
};
use contract::config::{APP_MCP_SERVER, APP_MCP_SERVER_LEGACY, APP_STATE_DIR};
use std::path::Path;
use std::sync::Arc;

#[must_use]
pub fn scope_of(home: &Path) -> AgentHostScope {
    AgentHostScope {
        home: home.to_string_lossy().into_owned(),
        memory_dir: home
            .join(APP_STATE_DIR)
            .join("memory")
            .to_string_lossy()
            .into_owned(),
    }
}

fn orca_mcp_server(env: &InstallEnv) -> McpServer {
    McpServer {
        name: APP_MCP_SERVER.to_owned(),
        transport: McpTransport::Http,
        command: None,
        args: Vec::new(),
        url: Some(format!("{}/api/mcp", env.daemon_url.trim_end_matches('/'))),
        env: std::collections::BTreeMap::new(),
        bearer_token: env.token.as_ref().map(|t| t.expose_secret().clone()),
        replaces: vec![APP_MCP_SERVER_LEGACY.to_owned()],
    }
}

#[must_use]
pub fn config_for(env: &InstallEnv, home: &Path) -> AgentHostConfig {
    AgentHostConfig {
        scope: scope_of(home),
        agents: agents::host::roster(),
        hooks: agents::host::hooks(),
        mcp_servers: vec![orca_mcp_server(env)],
        instructions: agents::host::instructions(),
        permissions: AgentPermissions::default(),
        plugins: Vec::new(),
    }
}

pub fn apply(host: &str, plan: AgentHostPlan, report: &mut InstallReport) {
    for change in plan.changes {
        apply_change(host, change, report);
    }
}

fn apply_change(host: &str, change: AgentHostChange, report: &mut InstallReport) {
    match change {
        AgentHostChange::CreateDir { path } => {
            if let Err(e) = std::fs::create_dir_all(&path) {
                report.err(format!("{host}: mkdir {path} failed: {e}"));
            }
        }
        AgentHostChange::WriteFile {
            path,
            contents,
            mode,
        } => match utils::atomic::write_mode(Path::new(&path), contents.as_bytes(), mode) {
            Ok(()) => report.ok(format!("{host}: wrote {path}")),
            Err(e) => report.err(format!("{host}: write {path} failed: {e:#}")),
        },
        AgentHostChange::RemoveFile { path } => match std::fs::remove_file(&path) {
            Ok(()) => report.ok(format!("{host}: removed {path}")),
            Err(e) => report.err(format!("{host}: remove {path} failed: {e}")),
        },
        AgentHostChange::Rename { from, to } => match std::fs::rename(&from, &to) {
            Ok(()) => report.ok(format!("{host}: moved {from} to {to}")),
            Err(e) => report.err(format!("{host}: move {from} failed: {e}")),
        },
        AgentHostChange::Symlink { target, link } => {
            force_symlink(Path::new(&target), Path::new(&link), report, host);
        }
        AgentHostChange::Keep { item, reason } => report.skip(format!("{host}: {item}: {reason}")),
        AgentHostChange::Refuse { item, reason } => report.err(format!("{host}: {item}: {reason}")),
    }
}

fn each_host(
    report: &mut InstallReport,
    mut run: impl FnMut(&Arc<dyn AgentHost>, &mut InstallReport),
) {
    let hosts = contract::agent_host::hosts();
    if hosts.is_empty() {
        report.skip("agents: no agent host registered".to_owned());
    }
    for host in &hosts {
        run(host, report);
    }
}

pub fn materialize_all(env: &InstallEnv, home: &Path, report: &mut InstallReport) {
    each_host(report, |host, report| {
        let planned = utils::reactor::block_on(host.materialize(config_for(env, home)));
        match planned {
            Ok(plan) => apply(host.name(), plan, report),
            Err(e) => report.err(format!("{}: materialize failed: {e:#}", host.name())),
        }
    });
}

pub fn remove_all(env: &InstallEnv, home: &Path, report: &mut InstallReport) {
    each_host(report, |host, report| {
        let planned = utils::reactor::block_on(host.remove(config_for(env, home)));
        match planned {
            Ok(plan) => apply(host.name(), plan, report),
            Err(e) => report.err(format!("{}: remove failed: {e:#}", host.name())),
        }
    });
}

#[must_use]
pub fn statuses(env: &InstallEnv, home: &Path) -> Vec<AgentHostStatus> {
    contract::agent_host::hosts()
        .iter()
        .filter_map(|host| utils::reactor::block_on(host.status(config_for(env, home))).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_applied_in_order_and_reported() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("host");
        let file = dir.join("rules.md");
        let moved = dir.join("rules.bak");
        let link = dir.join("memory");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut report = InstallReport::new();
        apply(
            "h",
            AgentHostPlan {
                changes: vec![
                    AgentHostChange::CreateDir { path: path(&dir) },
                    AgentHostChange::WriteFile {
                        path: path(&file),
                        contents: "x".to_owned(),
                        mode: 0o755,
                    },
                    AgentHostChange::Rename {
                        from: path(&file),
                        to: path(&moved),
                    },
                    AgentHostChange::Symlink {
                        target: path(home.path()),
                        link: path(&link),
                    },
                    AgentHostChange::RemoveFile { path: path(&moved) },
                    AgentHostChange::Keep {
                        item: "settings".to_owned(),
                        reason: "nothing to change".to_owned(),
                    },
                    AgentHostChange::Refuse {
                        item: "config".to_owned(),
                        reason: "not valid JSON".to_owned(),
                    },
                ],
            },
            &mut report,
        );
        assert_eq!(report.errors, vec!["h: config: not valid JSON"]);
        assert!(!moved.exists());
        assert!(crate::install::is_symlink(&link));
        assert_eq!(report.skipped, vec!["h: settings: nothing to change"]);
    }

    #[test]
    fn a_failed_change_is_an_error_not_a_panic() {
        let mut report = InstallReport::new();
        apply(
            "h",
            AgentHostPlan {
                changes: vec![AgentHostChange::RemoveFile {
                    path: "/nonexistent/orca/agent-host".to_owned(),
                }],
            },
            &mut report,
        );
        assert_eq!(report.errors.len(), 1);
    }

    #[test]
    fn the_orca_mcp_server_carries_the_daemon_url_and_legacy_name() {
        let server = orca_mcp_server(&InstallEnv {
            daemon_url: "http://127.0.0.1:12000/".to_owned(),
            ..InstallEnv::default()
        });
        assert_eq!(
            server.url.as_deref(),
            Some("http://127.0.0.1:12000/api/mcp")
        );
        assert_eq!(server.replaces, vec![APP_MCP_SERVER_LEGACY]);
        assert!(server.bearer_token.is_none());
        let scope = scope_of(Path::new("/h"));
        assert_eq!(scope.memory_dir, format!("/h/{APP_STATE_DIR}/memory"));
    }
}
