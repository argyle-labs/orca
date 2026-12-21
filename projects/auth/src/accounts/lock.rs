use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Result, anyhow, bail};

type LocalLocks = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

static LOCAL: LazyLock<LocalLocks> = LazyLock::new(Default::default);

#[derive(Debug)]
pub struct RotationGuard {
    keys: Vec<String>,
    local: Vec<tokio::sync::OwnedMutexGuard<()>>,
    _files: Vec<std::fs::File>,
}

impl Drop for RotationGuard {
    fn drop(&mut self) {
        self.local.clear();
        let mut locks = LOCAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in &self.keys {
            if locks.get(key).is_some_and(|l| Arc::strong_count(l) == 1) {
                locks.remove(key);
            }
        }
    }
}

fn keys(account_id: &str, secret_ref: &str) -> Vec<String> {
    vec![
        format!("account:{account_id}"),
        format!("secret:{secret_ref}"),
    ]
}

fn local_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    Arc::clone(
        LOCAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key.to_owned())
            .or_default(),
    )
}

fn lock_path(key: &str) -> Option<std::path::PathBuf> {
    utils::home::orca_home().map(|home| {
        home.join("locks").join(format!(
            "account-rotate-{}.lock",
            utils::hash::sha256_hex(key.as_bytes())
        ))
    })
}

fn open_lock_file(path: &std::path::Path) -> Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?)
}

pub async fn lock_rotation(account_id: &str, secret_ref: &str) -> Result<RotationGuard> {
    let keys = keys(account_id, secret_ref);
    let mut local = Vec::with_capacity(keys.len());
    let mut files = Vec::with_capacity(keys.len());
    for key in &keys {
        local.push(local_lock(key).lock_owned().await);
        if let Some(path) = lock_path(key) {
            files.push(
                tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
                    let file = open_lock_file(&path)?;
                    file.lock()?;
                    Ok(file)
                })
                .await
                .map_err(|e| anyhow!("rotation lock task failed: {e}"))??,
            );
        }
    }
    Ok(RotationGuard {
        keys,
        local,
        _files: files,
    })
}

pub fn try_lock_rotation(account_id: &str, secret_ref: &str) -> Result<RotationGuard> {
    let keys = keys(account_id, secret_ref);
    let mut local = Vec::with_capacity(keys.len());
    let mut files = Vec::with_capacity(keys.len());
    for key in &keys {
        let Ok(guard) = local_lock(key).try_lock_owned() else {
            bail!("a rotation of this account is in progress in this process");
        };
        local.push(guard);
        if let Some(path) = lock_path(key) {
            let file = open_lock_file(&path)?;
            if file.try_lock().is_err() {
                bail!("a rotation of this account is in progress in another orca process");
            }
            files.push(file);
        }
    }
    Ok(RotationGuard {
        keys,
        local,
        _files: files,
    })
}
