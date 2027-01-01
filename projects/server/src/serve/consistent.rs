use std::sync::{Arc, OnceLock};
use std::time::Duration;

use fleet_config::doc::{DocName, parse_doc};
use fleet_config::fleet::FleetFile;
use raft_store::{ConsistentStore, Members, MeshNode, NodeConfig, RaftTls, RaftTransport};

const FLEET_DOCUMENT: &str = "fleet.toml";
const RECONCILE_EVERY: Duration = Duration::from_secs(30);

static ENV: OnceLock<contract::config::OrcaEnv> = OnceLock::new();

fn fleet_voters() -> Vec<String> {
    let Some(env) = ENV.get() else {
        return Vec::new();
    };
    let db = db::pool::Db::process();
    let applied = db.read(config_source::sync::configured).and_then(|repo| {
        let git = config_source::sync::open_git(&repo, env)?;
        db.read(|conn| {
            config_source::fleet_docs::applied_document(
                conn,
                &git,
                repo.require_signed,
                FLEET_DOCUMENT,
            )
        })
    });
    applied
        .ok()
        .and_then(|doc| parse_doc::<FleetFile>(DocName(FLEET_DOCUMENT), &doc.text).ok())
        .and_then(|fleet| fleet.mesh?.store)
        .map(|store| store.voters)
        .unwrap_or_default()
}

fn raft_port() -> u16 {
    db::ports::mesh_port().saturating_add(1)
}

fn host_of(addr: &str) -> &str {
    addr.rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(addr, |(host, _)| host)
}

fn members() -> anyhow::Result<Members> {
    let voters = contract::resource::raft_voters();
    let port = raft_port();
    let own = system::host_identity::machine_id();
    let peers = db::pool::Db::process().read(db::mesh::list_peers)?;
    let mut roster: Vec<(String, MeshNode)> = peers
        .into_iter()
        .filter(|p| p.departed_at.is_none() && p.peer_id != own && !p.peer_addr.is_empty())
        .map(|p| {
            let node = MeshNode::new(format!("{}:{port}", host_of(&p.peer_addr)), p.peer_id);
            (p.peer_hostname, node)
        })
        .collect();
    let hostname = system::host_identity::hostname();
    roster.push((
        hostname.to_owned(),
        MeshNode::new(format!("{hostname}:{port}"), own),
    ));
    let voting: Vec<String> = roster
        .iter()
        .filter(|(name, node)| voters.contains(name) || voters.contains(&node.system))
        .map(|(_, node)| node.system.clone())
        .collect();
    Ok(Members::from_roster(
        roster.into_iter().map(|(_, node)| node),
        |node| voting.contains(&node.system),
    ))
}

pub(super) async fn start(pki_dir: &std::path::Path, env: &contract::config::OrcaEnv) {
    if ENV.set(env.clone()).is_ok() {
        contract::resource::set_raft_voters(fleet_voters);
    }
    let started = async {
        let own = system::host_identity::machine_id();
        let config = NodeConfig::new(
            raft_store::node_id(own),
            format!("0.0.0.0:{}", raft_port()),
            contract::config::state_dir()?.join("raft"),
        )
        .with_db(Arc::new(db::open_default))
        .with_tables(db::consistent::ConsistentTables::registered());
        let transport = RaftTransport::Tls(RaftTls::from_mesh_pki(pki_dir)?);
        anyhow::Ok(Arc::new(ConsistentStore::start(config, transport).await?))
    };
    let store = match started.await {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!("[raft] consistent store not started: {e:#}");
            return;
        }
    };
    let consensus: Arc<dyn db::consistent::Consensus> = Arc::<ConsistentStore>::clone(&store);
    db::consistent::install(consensus);
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "raft.membership.reconcile",
            initial_delay: Duration::from_secs(5),
            interval: RECONCILE_EVERY,
            record: system::periodic::Record::FailuresAndChanges,
        },
        system::periodic::boxed(move || {
            let store = Arc::clone(&store);
            async move { store.reconcile(members()?).await }
        }),
    ));
}
