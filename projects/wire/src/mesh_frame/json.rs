use anyhow::{Context, Result, ensure};

use super::MAX_DEPTH;
use crate::jsonrpc::Message;

pub(super) fn encode(message: &Message) -> Result<Vec<u8>> {
    serde_json::to_vec(message).context("encode JSON mesh frame")
}

pub(super) fn decode(body: &[u8]) -> Result<Message> {
    ensure_depth(body)?;
    serde_json::from_slice(body).context("decode JSON mesh frame")
}

fn ensure_depth(body: &[u8]) -> Result<()> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in body {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                (false, _) => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth = depth.saturating_add(1);
                ensure!(
                    depth <= MAX_DEPTH,
                    "mesh frame nests deeper than {MAX_DEPTH} levels"
                );
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}
