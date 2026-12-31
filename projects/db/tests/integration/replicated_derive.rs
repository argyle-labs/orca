use derive_resource::Replicated;

#[derive::orca_struct(no_schema, verbatim, no_clone)]
#[derive(Replicated)]
#[replicate(table = "replicated_derive_probe", lww = "updated_at")]
pub(crate) struct ReplicatedDeriveProbe {
    pub(crate) id: String,
    pub(crate) updated_at: String,
}

#[test]
fn a_consumer_crate_registers_a_replicated_row_type() {
    let names: Vec<&str> = db::replicate::registrations()
        .iter()
        .map(|r| r.name)
        .collect();
    assert!(names.contains(&"replicated_derive_probe"), "{names:?}");
}
