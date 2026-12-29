use anyhow::Context;
use raft_store::{MeshNode, NodeConfig, RaftNode, RaftTls, RaftTransport};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const USAGE: &str = "usage: raft-node <id> <addr> <data-dir> <pki-dir> <id>=<system>,... <snapshot-every> <keep-logs>; prints the bound addr, then reads [<id>=<system>@<addr>,...] from stdin";

fn voters(spec: &str) -> anyhow::Result<BTreeMap<u64, MeshNode>> {
    spec.split(',')
        .map(|voter| {
            let (id, node) = voter.split_once('=').context(USAGE)?;
            let (system, addr) = node.split_once('@').context(USAGE)?;
            Ok((id.parse()?, MeshNode::new(addr, system)))
        })
        .collect()
}

fn expected_members(spec: &str) -> anyhow::Result<BTreeMap<u64, String>> {
    spec.split(',')
        .filter(|member| !member.is_empty())
        .map(|member| {
            let (id, system) = member.split_once('=').context(USAGE)?;
            Ok((id.parse()?, system.to_owned()))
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
    let expected = expected_members(&next()?)?;
    let (every, keep) = (next()?.parse()?, next()?.parse()?);
    let config = NodeConfig::new(id, addr, dir)
        .with_compaction(every, keep)
        .with_expected_members(expected);
    let transport = RaftTransport::Tls(RaftTls::from_mesh_pki(&pki_dir)?);
    let node = RaftNode::start(config, transport).await?;
    let mut stdout = tokio::io::stdout();
    stdout
        .write_all(format!("{}\n", node.addr()).as_bytes())
        .await?;
    stdout.flush().await?;
    let mut initial = String::new();
    BufReader::new(tokio::io::stdin())
        .read_line(&mut initial)
        .await?;
    if !initial.trim().is_empty() {
        node.client().initialize(voters(initial.trim())?).await?;
    }
    tokio::signal::ctrl_c().await?;
    node.shutdown().await
}
