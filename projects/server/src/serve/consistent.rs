use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use db::consistent::{Consensus as _, ConsistentTables, RowOp, TableOp};
use fleet_config::doc::{DocName, parse_doc};
use fleet_config::fleet::{FleetFile, MeshStore, StoreReads};
use raft_store::{
    ConsistentStore, MemberRole, Members, MeshNode, NodeConfig, RaftClient, RaftTls, RaftTransport,
    ReadPolicy, RemoteStore,
};
use utils::sync::LockExt as _;

const FLEET_DOCUMENT: &str = "fleet.toml";
const RECONCILE_EVERY: Duration = Duration::from_secs(30);
const LED_WITHIN: Duration = Duration::from_secs(15);
const NOT_RUNNING: &str = "orca is not running on this system; start it with `orca daemon`";

static ENV: OnceLock<contract::config::OrcaEnv> = OnceLock::new();

fn mesh_store() -> MeshStore {
    let Some(env) = ENV.get() else {
        return MeshStore::default();
    };
    let db = db::pool::Db::process();
    let applied = config_source::sync::configured().and_then(|repo| {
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
        .unwrap_or_default()
}

fn fleet_voters() -> Vec<String> {
    mesh_store().voters
}

pub(crate) fn parse_lag(text: &str) -> Option<Duration> {
    let split = text.find(|c: char| !c.is_ascii_digit())?;
    let (amount, unit) = text.split_at(split);
    let amount: u64 = amount.parse().ok()?;
    match unit {
        "ms" => Some(Duration::from_millis(amount)),
        "s" => Some(Duration::from_secs(amount)),
        "m" => Some(Duration::from_mins(amount)),
        "h" => Some(Duration::from_hours(amount)),
        _ => None,
    }
}

fn read_policy(store: &MeshStore) -> ReadPolicy {
    ReadPolicy {
        linearizable: store.reads == Some(StoreReads::Linearizable),
        max_lag: store.max_lag.as_deref().and_then(parse_lag),
    }
}

fn raft_port() -> u16 {
    db::ports::MeshSidePort::Raft.beside(db::ports::mesh_port())
}

fn host_of(addr: &str) -> &str {
    addr.rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(addr, |(host, _)| host)
}

fn named(list: &[String], name: &str, node: &MeshNode) -> bool {
    list.iter().any(|n| n == name || *n == node.system)
}

pub(crate) fn role_of(store: &MeshStore, name: &str, node: &MeshNode) -> MemberRole {
    if named(&store.voters, name, node) {
        MemberRole::Voter
    } else if named(&store.excluded, name, node) {
        MemberRole::Excluded
    } else {
        MemberRole::Learner
    }
}

fn roster() -> anyhow::Result<Vec<(String, MeshNode)>> {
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
    Ok(roster)
}

pub(crate) fn members_of(store: &MeshStore, roster: Vec<(String, MeshNode)>) -> Members {
    let roles: Vec<(String, MemberRole)> = roster
        .iter()
        .map(|(name, node)| (node.system.clone(), role_of(store, name, node)))
        .collect();
    Members::from_roster(roster.into_iter().map(|(_, node)| node), |node| {
        roles
            .iter()
            .find(|(system, _)| *system == node.system)
            .map_or(MemberRole::Learner, |(_, role)| *role)
    })
}

fn install(consensus: Arc<dyn db::consistent::Consensus>) {
    db::consistent::install(consensus);
}

fn raft_dir() -> anyhow::Result<std::path::PathBuf> {
    Ok(contract::config::state_dir()?.join("raft"))
}

fn operator_socket() -> anyhow::Result<std::path::PathBuf> {
    Ok(raft_dir()?.join("operator.sock"))
}

pub fn install_daemon_client() {
    let client = operator_socket()
        .and_then(|socket| RemoteStore::new(RaftClient::operator(socket), NOT_RUNNING));
    match client {
        Ok(store) => install(Arc::new(store)),
        Err(e) => tracing::debug!("[raft] no daemon client: {e:#}"),
    }
}

fn excluded_here(store: &MeshStore, roster: &[(String, MeshNode)]) -> Option<MeshNode> {
    let own = system::host_identity::machine_id();
    let (name, node) = roster.iter().find(|(_, node)| node.system == own)?;
    (role_of(store, name, node) == MemberRole::Excluded)
        .then(|| {
            roster
                .iter()
                .find(|(name, node)| role_of(store, name, node) == MemberRole::Voter)
                .map(|(_, node)| node.clone())
        })
        .flatten()
}

fn pre_raft_rows() -> Vec<TableOp> {
    let tables = ConsistentTables::registered();
    let imported = db::pool::Db::process().write(|conn| {
        conn.execute_batch(db::consistent::IMPORTED)?;
        tables.import(conn)
    });
    match imported {
        Ok(ops) => ops.into_iter().flat_map(one_row_each).collect(),
        Err(e) => {
            tracing::warn!("[raft] pre-raft rows not read: {e:#}");
            Vec::new()
        }
    }
}

fn one_row_each(op: TableOp) -> Vec<TableOp> {
    let RowOp::Import { rows } = op.op else {
        return Vec::new();
    };
    rows.into_iter()
        .map(|row| TableOp {
            table: op.table.clone(),
            op: RowOp::InsertUnique { row },
        })
        .collect()
}

fn propose_pre_raft(store: &ConsistentStore, pending: &Mutex<Vec<TableOp>>) {
    let mut unsent = std::mem::take(&mut *pending.locked());
    while let Some(op) = unsent.last().cloned() {
        if store.write(vec![op]).is_err() {
            break;
        }
        unsent.pop();
    }
    pending.locked().splice(0..0, unsent);
}

async fn start_node(
    pki_dir: &std::path::Path,
    listen: String,
) -> anyhow::Result<Arc<ConsistentStore>> {
    let own = system::host_identity::machine_id();
    let config = NodeConfig::new(raft_store::node_id(own), listen, raft_dir()?)
        .with_system(own)
        .with_operator_socket(operator_socket()?)
        .with_db(Arc::new(db::open_default))
        .with_tables(ConsistentTables::registered());
    let transport = RaftTransport::Tls(RaftTls::from_mesh_pki(pki_dir)?);
    Ok(Arc::new(ConsistentStore::start(config, transport).await?))
}

enum Running {
    Node(Arc<ConsistentStore>),
    OnAnotherSystem,
}

static RUNNING: tokio::sync::Mutex<Option<Running>> = tokio::sync::Mutex::const_new(None);

pub(super) async fn start(
    pki_dir: &std::path::Path,
    env: &contract::config::OrcaEnv,
) -> anyhow::Result<()> {
    if ENV.set(env.clone()).is_ok() {
        contract::resource::set_raft_voters(fleet_voters);
    }
    if !pki::mesh_ca_cert_path(pki_dir).exists() {
        tracing::info!(
            "[raft] no mesh yet: the consistent store starts when the first user is created or this system joins a mesh"
        );
        return Ok(());
    }
    let mut running = RUNNING.lock().await;
    if running.is_some() {
        return Ok(());
    }
    let policy = mesh_store();
    if let Some(voter) = roster()
        .ok()
        .and_then(|roster| excluded_here(&policy, &roster))
    {
        let tls = RaftTls::from_mesh_pki(pki_dir)?;
        let client = RaftClient::remote(&RaftTransport::Tls(tls), &voter.addr);
        install(Arc::new(RemoteStore::new(client, NOT_RUNNING)?));
        *running = Some(Running::OnAnotherSystem);
        return Ok(());
    }
    let pending = Arc::new(Mutex::new(pre_raft_rows()));
    let store = start_node(pki_dir, format!("0.0.0.0:{}", raft_port())).await?;
    store.set_reads(read_policy(&policy));
    install(Arc::<ConsistentStore>::clone(&store));
    *running = Some(Running::Node(Arc::clone(&store)));
    drop(running);
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "raft.membership.reconcile",
            initial_delay: Duration::from_secs(5),
            interval: RECONCILE_EVERY,
            record: system::periodic::Record::FailuresAndChanges,
        },
        system::periodic::boxed(move || {
            let store = Arc::clone(&store);
            let pending = Arc::clone(&pending);
            async move {
                let policy = mesh_store();
                store.set_reads(read_policy(&policy));
                store.reconcile(members_of(&policy, roster()?)).await?;
                tokio::task::spawn_blocking(move || propose_pre_raft(&store, &pending)).await?;
                Ok(())
            }
        }),
    ));
    Ok(())
}

pub(super) async fn start_for_first_user(
    pki_dir: &std::path::Path,
    env: &contract::config::OrcaEnv,
) -> anyhow::Result<()> {
    if !pki::mesh_ca_cert_path(pki_dir).exists() {
        let founding = mesh::systems::found()?;
        tracing::info!(mesh_id = %founding.mesh_id, "the first user's sign-up founded a mesh");
    }
    start(pki_dir, env).await?;
    let store = match &*RUNNING.lock().await {
        Some(Running::Node(store)) => Arc::clone(store),
        Some(Running::OnAnotherSystem) | None => return Ok(()),
    };
    store
        .wait_until_led(members_of(&mesh_store(), roster()?), LED_WITHIN)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(voters: &[&str], excluded: &[&str]) -> MeshStore {
        MeshStore {
            voters: voters.iter().map(|v| (*v).to_owned()).collect(),
            excluded: excluded.iter().map(|v| (*v).to_owned()).collect(),
            ..MeshStore::default()
        }
    }

    fn entry(name: &str) -> (String, MeshNode) {
        (
            name.to_owned(),
            MeshNode::new(format!("{name}:1"), format!("id-{name}")),
        )
    }

    #[test]
    fn named_voters_vote_excluded_stay_out_and_the_rest_learn() {
        let members = members_of(
            &store(&["thor"], &["bragi"]),
            ["thor", "bragi", "hemlock"].map(entry).to_vec(),
        );
        assert_eq!(members.voters.len(), 1);
        assert_eq!(
            members
                .learners
                .values()
                .map(|n| n.system.as_str())
                .collect::<Vec<_>>(),
            ["id-hemlock"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_daemon_node_starts_on_the_encrypted_database_and_commits() -> anyhow::Result<()> {
        let home = system::test_env::fresh_home();
        system::host_identity::init(&home)?;
        let own = system::host_identity::machine_id();
        let pki_dir = contract::config::paths::pki_dir()?;
        pki::init_mesh_ca(&pki_dir, own)?;
        db::pool::Db::init_process()?;
        db::pool::Db::process().write(|conn| {
            identities::users::insert(
                conn,
                &identities::users::NewUser {
                    id: "user-e2e",
                    username: "e2e",
                    password_hash: "$h$",
                    role: "admin",
                    now: "t0",
                },
            )
        })?;
        let store = start_node(&pki_dir, "127.0.0.1:0".to_owned()).await?;
        let roster = vec![(own.to_owned(), MeshNode::new(store.addr(), own))];
        let members = members_of(&MeshStore::default(), roster);
        store.wait_until_led(members, LED_WITHIN).await?;
        install(Arc::<ConsistentStore>::clone(&store));
        let session = auth::sessions::insert("sess-e2e", "user-e2e", "t0", "t30")?;
        assert_eq!(
            db::consistent::Consistent::<auth::sessions::Session>::get(&session.id)?,
            Some(session)
        );
        let plain = db::Conn::open(db::default_db_path()?)?;
        assert!(
            plain
                .query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))
                .is_err()
        );
        let raft_dir = contract::config::state_dir()?.join("raft");
        assert!(raft_dir.join("log.db").exists());
        Ok(())
    }

    #[test]
    fn max_lag_parses_units() {
        assert_eq!(parse_lag("2s"), Some(Duration::from_secs(2)));
        assert_eq!(parse_lag("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_lag("soon"), None);
        let policy = read_policy(&MeshStore {
            reads: Some(StoreReads::Linearizable),
            max_lag: Some("1m".to_owned()),
            ..MeshStore::default()
        });
        assert!(policy.linearizable);
        assert_eq!(policy.max_lag, Some(Duration::from_mins(1)));
    }
}
