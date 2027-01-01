use anyhow::Result;

use crate::holders;
use crate::vault_policy::VaultName;

fn token_key(vault: &VaultName) -> String {
    format!("vault-token.{vault}")
}

pub fn store(vault: &VaultName, local_system: &str, token: &str) -> Result<()> {
    holders::ensure_holder(vault, local_system)?;
    settings::secret::set(&token_key(vault), token)
}

pub fn token(vault: &VaultName, local_system: &str) -> Result<Option<String>> {
    holders::ensure_holder(vault, local_system)?;
    settings::secret::get(&token_key(vault))
}

pub fn forget(vault: &VaultName) -> Result<bool> {
    settings::secret::delete(&token_key(vault))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_non_holder_refuses_to_store_a_vault_token() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, || {
            let media: VaultName = "orca-media".parse().unwrap();
            assert!(store(&media, "baldur", "ops_token").is_err());
            holders::attest("baldur", false, "privileged container").unwrap();
            assert!(store(&media, "baldur", "ops_token").is_err());
            assert_eq!(
                settings::secret::get("vault-token.orca-media").unwrap(),
                None
            );
            holders::attest("loki", true, "unprivileged LXC").unwrap();
            holders::declare(&media, "onepassword", "loki").unwrap();
            store(&media, "loki", "ops_token").unwrap();
            assert_eq!(token(&media, "loki").unwrap().as_deref(), Some("ops_token"));
        });
    }
}
