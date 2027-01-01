use std::path::PathBuf;

use anyhow::Result;
use rand::Rng;
use db::table::{Table, in_transaction};
use utils::hash;

const TOKEN_PREFIX: &str = "orca_boot_";
const TOKEN_FILE: &str = "bootstrap-token";
const ONLY: i64 = 1;

#[orca::object(table = "bootstrap_token")]
#[derive(Debug, Clone)]
pub struct BootstrapToken {
    #[orca(key)]
    pub id: i64,
    pub token_hash: String,
    pub created_at: i64,
    pub used_at: Option<i64>,
}

fn token_hash(token: &str) -> String {
    hash::sha256_hex(token.as_bytes())
}

pub fn issue(now_ms: i64) -> Result<Option<String>> {
    if db::pool::Db::process().read(identities::users::count)? > 0 {
        return Ok(None);
    }
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token = format!("{TOKEN_PREFIX}{}", hash::hex_encode(&raw));
    Table::<BootstrapToken>::upsert(&BootstrapToken {
        id: ONLY,
        token_hash: token_hash(&token),
        created_at: now_ms,
        used_at: None,
    })?;
    Ok(Some(token))
}

pub fn issue_at_startup() -> Result<Option<PathBuf>> {
    let Some(token) =
        in_transaction(|_| issue(utils::time::now_millis_since_epoch()))?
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

pub(crate) fn claim(token: &str, now_ms: i64) -> Result<bool> {
    in_transaction(|tx| {
        let open = tx
            .get::<BootstrapToken, _>(&ONLY)?
            .is_some_and(|row| row.used_at.is_none() && row.token_hash == token_hash(token));
        if open {
            tx.update::<BootstrapToken, _>(
                &ONLY,
                &BootstrapTokenChanges {
                    used_at: Some(now_ms),
                    ..BootstrapTokenChanges::default()
                },
            )?;
        }
        Ok(open)
    })
}
