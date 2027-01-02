use anyhow::Result;
use db::Conn;
use db::table::{Tx, Where};
use utils::time::now_secs_since_epoch as now_secs;

#[orca::object(
    table = "claim_identity",
    key = ["provider", "provider_instance", "kind", "native_id"],
    index(name = "idx_claim_identity_uuid", columns = ["uuid"])
)]
#[derive(Debug, Clone)]
pub struct ClaimIdentity {
    pub provider: String,
    pub provider_instance: String,
    pub kind: String,
    pub native_id: String,
    pub uuid: String,
    pub minted_at: i64,
}

pub fn resolve_or_mint(
    conn: &Conn,
    provider: &str,
    provider_instance: &str,
    kind: &str,
    native_id: &str,
) -> Result<String> {
    let tx = Tx::on(conn);
    let claim = Where::<ClaimIdentity>::new()
        .is(ClaimIdentityColumn::Provider, provider)?
        .is(ClaimIdentityColumn::ProviderInstance, provider_instance)?
        .is(ClaimIdentityColumn::Kind, kind)?
        .is(ClaimIdentityColumn::NativeId, native_id)?;
    if let Some(found) = tx.matching::<ClaimIdentity>(&claim)?.pop() {
        return Ok(found.uuid);
    }
    tx.insert_new(&ClaimIdentity {
        provider: provider.to_owned(),
        provider_instance: provider_instance.to_owned(),
        kind: kind.to_owned(),
        native_id: native_id.to_owned(),
        uuid: utils::id::new(),
        minted_at: now_secs(),
    })?;
    tx.matching::<ClaimIdentity>(&claim)?
        .pop()
        .map(|stored| stored.uuid)
        .ok_or_else(|| anyhow::anyhow!("claim identity for {provider}/{native_id} was not stored"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    #[test]
    fn mints_once_and_is_stable() {
        let conn = test_conn().unwrap();
        let a = resolve_or_mint(&conn, "docker", "local", "container", "abc123").unwrap();
        let b = resolve_or_mint(&conn, "docker", "local", "container", "abc123").unwrap();
        assert_eq!(a, b, "same natural key resolves to the same id");
        assert!(utils::id::is_valid(&a), "id is a valid UUID");

        let c = resolve_or_mint(&conn, "docker", "local", "container", "def456").unwrap();
        assert_ne!(a, c);
    }
}
