extern crate macro_runtime as plugin_toolkit;

use derive_resource::Replicated;
use serde::{Deserialize, Serialize};

#[derive::orca_struct(no_schema, verbatim, no_clone)]
#[derive(Replicated)]
#[replicate(table = "replicated_derive_probe", lww = "updated_at")]
pub struct ReplicatedDeriveProbe {
    pub id: String,
    pub updated_at: String,
}

#[test]
fn a_consumer_crate_registers_a_replicated_row_type() {
    let names: Vec<&str> = db::replicate::registrations()
        .iter()
        .map(|r| r.name)
        .collect();
    assert!(names.contains(&"replicated_derive_probe"), "{names:?}");
}
