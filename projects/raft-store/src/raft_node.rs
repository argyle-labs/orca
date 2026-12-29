use anyhow::Context;
use raft_store::{MeshNode, NodeConfig, RaftNode, RaftTls, RaftTransport};
use std::collections::BTreeMap;
use std::path::PathBuf;

const USAGE: &str = "usage: raft-node <id> <addr> <data-dir> <pki-dir> <expected-systems> <snapshot-every> <keep-logs> [<id>=<system>@<addr>,...]";

fn voters(spec: &str) -> anyhow::Result<BTreeMap<u64, MeshNode>> {
    spec.split(',')
        .map(|voter| {
            let (id, node) = voter.split_once('=').context(USAGE)?;
            let (system, addr) = node.split_once('@').context(USAGE)?;
            Ok((id.parse()?, MeshNode::new(addr, system)))
        })
        .collect()
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut next = || args.next().context(USAGE);
    let id = next()?.parse()?;
    let addr = next()?;
    let dir = PathBuf::from(next()?);
    let pki_dir = PathBuf::from(next()?);
    let expected = next()?
        .split(',')
        .filter(|system| !system.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let (every, keep) = (next()?.parse()?, next()?.parse()?);
    let initial = args.next().as_deref().map(voters).transpose()?;
    let config = NodeConfig::new(id, addr, dir)
        .with_compaction(every, keep)
        .with_expected_members(expected);
    let transport = RaftTransport::Tls(RaftTls::from_mesh_pki(&pki_dir)?);
    let node = RaftNode::start(config, transport).await?;
    if let Some(members) = initial {
        node.client().initialize(members).await?;
    }
    tokio::signal::ctrl_c().await?;
    node.shutdown().await
}
