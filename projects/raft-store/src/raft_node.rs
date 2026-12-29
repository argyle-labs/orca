use anyhow::Context;
use raft_store::{NodeConfig, RaftNode, RaftTls, RaftTransport};
use std::path::PathBuf;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: raft-node <id> <addr> <data-dir> <pki-dir> [snapshot-every keep-logs]";
    let id = args.next().context(usage)?.parse()?;
    let addr = args.next().context(usage)?;
    let dir = PathBuf::from(args.next().context(usage)?);
    let pki_dir = PathBuf::from(args.next().context(usage)?);
    let mut config = NodeConfig::new(id, addr, dir);
    if let (Some(every), Some(keep)) = (args.next(), args.next()) {
        config = config.with_compaction(every.parse()?, keep.parse()?);
    }
    let transport = RaftTransport::Tls(RaftTls::from_mesh_pki(&pki_dir)?);
    let node = RaftNode::start(config, transport).await?;
    tokio::signal::ctrl_c().await?;
    node.shutdown().await
}
