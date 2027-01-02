use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::RwLock;

use mesh::mesh_firewall::{MAX_ALLOWED_PEERS, MeshFirewallIntent};
use mesh::mesh_listener::FirewallSync;
use utils::sync::RwLockExt;

pub const MESH_FIREWALL_OP_MAX_BYTES: usize = 256 * 1024;
const TABLE: &str = "orca_mesh";

static APPLIED: RwLock<Option<MeshFirewallIntent>> = RwLock::new(None);

#[orca::object(no_schema, default, verbatim)]
pub struct MeshFirewallResult {
    pub success: bool,
    pub error: String,
}

impl MeshFirewallResult {
    pub fn refused(error: impl Into<String>) -> Self {
        Self {
            success: false,
            error: error.into(),
        }
    }
}

fn elements(addrs: impl Iterator<Item = IpAddr>) -> String {
    let list: Vec<String> = addrs.map(|ip| ip.to_string()).collect();
    if list.is_empty() {
        String::new()
    } else {
        format!(" elements = {{ {} }};", list.join(", "))
    }
}

#[must_use]
pub fn render_nft(intent: &MeshFirewallIntent) -> String {
    let v4 = elements(intent.allow.iter().copied().filter(IpAddr::is_ipv4));
    let v6 = elements(intent.allow.iter().copied().filter(IpAddr::is_ipv6));
    let ports: Vec<String> = intent.ports.iter().map(u16::to_string).collect();
    let ports = ports.join(", ");
    let mut out = format!("table inet {TABLE}\ndelete table inet {TABLE}\ntable inet {TABLE} {{\n");
    _ = writeln!(out, "\tset peers4 {{ type ipv4_addr;{v4} }}");
    _ = writeln!(out, "\tset peers6 {{ type ipv6_addr;{v6} }}");
    _ = write!(
        out,
        "\tchain input {{\n\
         \t\ttype filter hook input priority filter - 10; policy accept;\n\
         \t\tiifname \"lo\" accept\n\
         \t\tip saddr @peers4 tcp dport {{ {ports} }} accept\n\
         \t\tip6 saddr @peers6 tcp dport {{ {ports} }} accept\n\
         \t\ttcp dport {{ {ports} }} drop\n\
         \t}}\n}}\n"
    );
    out
}

fn validate(intent: &MeshFirewallIntent) -> Result<(), String> {
    if intent.ports.is_empty() || intent.ports.contains(&0) {
        return Err("the mesh ports must be set".to_owned());
    }
    if intent.allow.len() > MAX_ALLOWED_PEERS {
        return Err(format!("at most {MAX_ALLOWED_PEERS} admitted peers"));
    }
    Ok(())
}

pub async fn execute_privileged_mesh_firewall(intent: MeshFirewallIntent) -> MeshFirewallResult {
    if let Err(e) = validate(&intent) {
        return MeshFirewallResult::refused(e);
    }
    match apply_nft(&render_nft(&intent)).await {
        Ok(()) => MeshFirewallResult {
            success: true,
            error: String::new(),
        },
        Err(e) => MeshFirewallResult::refused(e),
    }
}

async fn apply_nft(script: &str) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut cmd = utils::privileged::host_command("nft").map_err(|e| e.to_string())?;
    cmd.args(["-f", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("spawn nft: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .await
            .map_err(|e| format!("write nft script: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("wait for nft: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

async fn apply_host(intent: &MeshFirewallIntent) -> Option<Result<(), String>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let payload = match serde_json::to_vec(intent) {
        Ok(v) => v,
        Err(e) => return Some(Err(e.to_string())),
    };
    let call = utils::privileged::PrivilegedCall::helper(
        "mesh-firewall-apply",
        payload,
        utils::privileged::MESH_FIREWALL_APPLY_TIMEOUT,
    );
    Some(match utils::privileged::run(call).await {
        Ok(out) if out.success => serde_json::from_slice::<MeshFirewallResult>(&out.stdout)
            .map_err(|e| format!("parse helper output: {e}"))
            .and_then(|r| if r.success { Ok(()) } else { Err(r.error) }),
        Ok(out) => Err(format!("helper exit {}", out.status)),
        Err(e) => Err(e.to_string()),
    })
}

async fn apply_router(intent: &MeshFirewallIntent) -> Option<Result<(), String>> {
    let providers = contract::network::RULES.providers();
    if providers.is_empty() {
        return None;
    }
    let rules = mesh::mesh_firewall::router_rules(intent, system::host_identity::machine_id());
    for provider in providers {
        for rule in &rules {
            if let Err(e) = provider.upsert(rule).await {
                return Some(Err(format!("{}: {e:#}", provider.name())));
            }
        }
    }
    Some(Ok(()))
}

pub(crate) async fn reconcile() {
    let intent = mesh::mesh_firewall::intent();
    if intent.listen.is_empty() || APPLIED.read_now().as_ref() == Some(&intent) {
        return;
    }
    let outcomes = [apply_router(&intent).await, apply_host(&intent).await];
    let mut state = FirewallSync::Unsupported;
    for outcome in outcomes.into_iter().flatten() {
        match outcome {
            Ok(()) if state != FirewallSync::Failed => state = FirewallSync::Synced,
            Ok(()) => {}
            Err(e) => {
                tracing::warn!("[mesh] mesh firewall sync: {e}");
                state = FirewallSync::Failed;
            }
        }
    }
    if state == FirewallSync::Synced {
        *APPLIED.write_now() = Some(intent);
    }
    mesh::mesh_listener::set_firewall_sync(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intent(allow: &[&str]) -> MeshFirewallIntent {
        MeshFirewallIntent {
            ports: vec![12000, 12003],
            listen: vec!["10.0.20.2".parse().unwrap()],
            allow: allow.iter().map(|a| a.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn the_ruleset_admits_only_the_roster() {
        let script = render_nft(&intent(&["10.0.20.5", "fd00::7"]));
        assert!(script.contains("set peers4 { type ipv4_addr; elements = { 10.0.20.5 }; }"));
        assert!(script.contains("set peers6 { type ipv6_addr; elements = { fd00::7 }; }"));
        assert!(script.contains("ip saddr @peers4 tcp dport { 12000, 12003 } accept"));
        assert!(script.contains("tcp dport { 12000, 12003 } drop"));
        assert!(script.starts_with("table inet orca_mesh\ndelete table inet orca_mesh\n"));
    }

    #[test]
    fn an_empty_roster_still_closes_the_port() {
        let script = render_nft(&intent(&[]));
        assert!(script.contains("set peers4 { type ipv4_addr; }"));
        assert!(script.contains("tcp dport { 12000, 12003 } drop"));
    }

    #[test]
    fn a_malformed_intent_is_refused() {
        let mut bad = intent(&[]);
        bad.ports = vec![12000, 0];
        assert!(validate(&bad).is_err());
        assert!(validate(&intent(&["10.0.0.1"])).is_ok());
    }
}
