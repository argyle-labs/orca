use anyhow::Result;
use contract::agent_host::AgentHostStatus;
use contract::config::{APP_PKI_DIR, APP_STATE_DIR};
use std::path::PathBuf;

use crate::install::{InstallEnv, install_bin_path};

#[derive::orca_struct(eq, verbatim)]
pub struct BinaryStatus {
    pub installed: bool,
    pub path: PathBuf,
}

#[derive::orca_struct(eq, verbatim)]
pub struct VaultStatus {
    pub exists: bool,
    pub path: PathBuf,
}

#[derive::orca_struct(eq, verbatim)]
pub struct PkiStatus {
    pub initialized: bool,
    pub path: PathBuf,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "Machine-readable install status — fully typed install state.\n\nReused directly by `system.detail` (consolidation pass dedups the parallel `PathInstalled`/`PathLinked`/... structs that previously lived in `system::system`)."
)]
pub struct InstallStatusReport {
    pub binary: BinaryStatus,
    pub vault: VaultStatus,
    pub pki: PkiStatus,
    #[orca(description = "How each registered agent host is set up here.")]
    pub agent_hosts: Vec<AgentHostStatus>,
}

pub fn install_status_report(env: &contract::config::OrcaEnv) -> Result<InstallStatusReport> {
    let install = InstallEnv::from_env(env);
    let home = install.home_dir()?;

    let binary_path = install_bin_path(&home);
    let vault_dir = home.join(APP_STATE_DIR);
    let pki_dir = vault_dir.join(APP_PKI_DIR);
    let pki_ca = pki::ca_cert_path(&pki_dir);
    let pki_server = pki::server_cert_path(&pki_dir);

    Ok(InstallStatusReport {
        binary: BinaryStatus {
            installed: binary_path.exists(),
            path: binary_path,
        },
        vault: VaultStatus {
            exists: vault_dir.exists(),
            path: vault_dir,
        },
        pki: PkiStatus {
            initialized: pki_ca.exists() && pki_server.exists(),
            path: pki_dir,
        },
        agent_hosts: crate::agent_hosts::statuses(&install, &home),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips_through_json() {
        let report = InstallStatusReport {
            binary: BinaryStatus {
                installed: true,
                path: PathBuf::from("/home/x/.local/bin/orca"),
            },
            vault: VaultStatus {
                exists: true,
                path: PathBuf::from("/home/x/.orca"),
            },
            pki: PkiStatus {
                initialized: false,
                path: PathBuf::from("/home/x/.orca/pki"),
            },
            agent_hosts: vec![AgentHostStatus {
                host: "h".to_owned(),
                installed: true,
                instructions_path: None,
                agents_dir: None,
                mcp_registered: true,
            }],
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
