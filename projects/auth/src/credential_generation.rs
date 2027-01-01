use anyhow::{Context, Result};
use db::table::Table;

#[orca::object(table = "credential_generation")]
#[derive(Debug, Clone, Copy)]
pub struct CredentialGeneration {
    #[orca(key)]
    pub id: i64,
    pub generation: i64,
}

pub fn current() -> Result<i64> {
    Table::<CredentialGeneration>::get(&1_i64)?
        .map(|row| row.generation)
        .context("credential_generation has no row")
}
