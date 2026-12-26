use anyhow::Result;
use contract::config::{APP_MCP_SERVER, APP_PKI_DIR, APP_STATE_DIR};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::install::{InstallEnv, install_bin_path, is_symlink};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BinaryStatus {
    pub installed: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ClaudeMdStatus {
    pub linked: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct VaultStatus {
    pub exists: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct PkiStatus {
    pub initialized: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Copy)]
pub struct McpStatus {
    pub registered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[schemars(
    description = "Machine-readable install status — fully typed install state.\n\nReused directly by `system.detail` (consolidation pass dedups the parallel `PathInstalled`/`PathLinked`/... structs that previously lived in `system::system`)."
)]
pub struct InstallStatusReport {
    pub binary: BinaryStatus,
    pub claude_md: ClaudeMdStatus,
    pub vault: VaultStatus,
    pub agents: ClaudeMdStatus,
    pub pki: PkiStatus,
    pub mcp: McpStatus,
}

pub fn install_status_report(env: &contract::config::OrcaEnv) -> Result<InstallStatusReport> {
    let home = InstallEnv::from_env(env).home_dir()?;

    let binary_path = install_bin_path(&home);
    let claude_md_path = home.join(".claude/CLAUDE.md");
    let agents_path = home.join(".claude/agents");
    let vault_dir = home.join(APP_STATE_DIR);
    let pki_dir = vault_dir.join(APP_PKI_DIR);
    let pki_ca = pki::ca_cert_path(&pki_dir);
    let pki_server = pki::server_cert_path(&pki_dir);
    let mcp_registered = check_mcp_registered();

    Ok(InstallStatusReport {
        binary: BinaryStatus {
            installed: binary_path.exists(),
            path: binary_path,
        },
        claude_md: ClaudeMdStatus {
            linked: is_symlink(&claude_md_path),
            path: claude_md_path,
        },
        vault: VaultStatus {
            exists: vault_dir.exists(),
            path: vault_dir,
        },
        agents: ClaudeMdStatus {
            linked: is_symlink(&agents_path),
            path: agents_path,
        },
        pki: PkiStatus {
            initialized: pki_ca.exists() && pki_server.exists(),
            path: pki_dir,
        },
        mcp: McpStatus {
            registered: mcp_registered,
        },
    })
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn mcp_list_has_entry(stdout: &str, name: &str) -> bool {
    stdout.lines().any(|line| {
        let line = strip_ansi(line);
        matches!(line.split_once(':'), Some((entry, _)) if entry.trim() == name)
    })
}

fn check_mcp_registered() -> bool {
    let out = utils::command::new("claude").args(["mcp", "list"]).output();
    match out {
        Ok(o) if o.status.success() => {
            mcp_list_has_entry(&String::from_utf8_lossy(&o.stdout), APP_MCP_SERVER)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::APP_MCP_SERVER_LEGACY;

    const SAMPLE: &str = "Checking MCP server health…\n\n\
claude.ai Google Drive: https://drivemcp.googleapis.com/mcp/v1 - ✔ Connected\n\
orca: http://127.0.0.1:12000/api/mcp (HTTP) - ✔ Connected\n";

    #[test]
    fn mcp_entry_match_is_exact_not_substring() {
        let legacy_only = "orca-local: http://127.0.0.1:12000/api/mcp (HTTP) - ✔ Connected\n";
        assert!(!mcp_list_has_entry(legacy_only, APP_MCP_SERVER));
        assert!(mcp_list_has_entry(legacy_only, APP_MCP_SERVER_LEGACY));

        assert!(mcp_list_has_entry(SAMPLE, APP_MCP_SERVER));
        assert!(!mcp_list_has_entry(SAMPLE, APP_MCP_SERVER_LEGACY));
    }

    #[test]
    fn mcp_entry_match_handles_real_output_shapes() {
        assert!(mcp_list_has_entry(SAMPLE, "claude.ai Google Drive"));
        assert!(!mcp_list_has_entry(SAMPLE, "Checking MCP server health…"));
        assert!(!mcp_list_has_entry("", APP_MCP_SERVER));
        let both = format!("orca-local: x - ✔\n{SAMPLE}");
        assert!(mcp_list_has_entry(&both, APP_MCP_SERVER));
    }

    #[test]
    fn mcp_entry_match_survives_ansi_color() {
        let colored = "\u{1b}[1morca\u{1b}[0m: http://127.0.0.1:12000/api/mcp - ✔\n";
        assert!(mcp_list_has_entry(colored, APP_MCP_SERVER));
        let colored_legacy = "\u{1b}[1morca-local\u{1b}[0m: http://x - ✔\n";
        assert!(!mcp_list_has_entry(colored_legacy, APP_MCP_SERVER));
    }

    #[test]
    fn report_round_trips_through_json() {
        let report = InstallStatusReport {
            binary: BinaryStatus {
                installed: true,
                path: PathBuf::from("/home/x/.local/bin/orca"),
            },
            claude_md: ClaudeMdStatus {
                linked: false,
                path: PathBuf::from("/home/x/.claude/CLAUDE.md"),
            },
            vault: VaultStatus {
                exists: true,
                path: PathBuf::from("/home/x/.orca"),
            },
            agents: ClaudeMdStatus {
                linked: false,
                path: PathBuf::from("/home/x/.claude/agents"),
            },
            pki: PkiStatus {
                initialized: false,
                path: PathBuf::from("/home/x/.orca/pki"),
            },
            mcp: McpStatus { registered: true },
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let back: InstallStatusReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
    }

    #[test]
    fn install_status_report_runs() {
        if let Ok(r) = install_status_report(&contract::config::OrcaEnv::default()) {
            assert!(!r.binary.path.as_os_str().is_empty());
        }
    }
}
