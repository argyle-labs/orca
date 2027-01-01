use std::path::PathBuf;

use anyhow::Result;
use rand::Rng;
use rusqlite::{Connection, params};
use utils::hash;

const TOKEN_PREFIX: &str = "orca_boot_";
const TOKEN_FILE: &str = "bootstrap-token";

pub fn issue(conn: &Connection, now_ms: i64) -> Result<Option<String>> {
    if identities::users::count(conn)? > 0 {
        return Ok(None);
    }
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token = format!("{TOKEN_PREFIX}{}", hash::hex_encode(&raw));
    let stored = conn.execute(
        "INSERT INTO bootstrap_token (id, token_hash, created_at) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET
             token_hash = excluded.token_hash,
             created_at = excluded.created_at,
             used_at    = NULL",
        params![hash::sha256_hex(token.as_bytes()), now_ms],
    )?;
    Ok((stored == 1).then_some(token))
}

pub fn issue_at_startup() -> Result<Option<PathBuf>> {
    let Some(token) =
        db::pool::Db::process().tx(|tx| issue(tx, utils::time::now_millis_since_epoch()))?
    else {
        return Ok(None);
    };
    let path = token_file()?;
    utils::atomic::write_mkdir(&path, token.as_bytes())?;
    Ok(Some(path))
}

fn token_file() -> Result<PathBuf> {
    Ok(contract::config::paths::state_dir()?.join(TOKEN_FILE))
}

pub(crate) fn forget_token_file() {
    if let Ok(path) = token_file() {
        std::fs::remove_file(path).ok();
    }
}

pub(crate) fn claim(conn: &Connection, token: &str, now_ms: i64) -> Result<bool> {
    let claimed = conn.execute(
        "UPDATE bootstrap_token SET used_at = ?1
         WHERE id = 1 AND used_at IS NULL AND token_hash = ?2",
        params![now_ms, hash::sha256_hex(token.as_bytes())],
    )?;
    Ok(claimed == 1)
}
