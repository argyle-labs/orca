use std::collections::BTreeSet;

use tool_registry::require_relayable;
use tool_registry::resource::{RestRoute, SubPostTool};

const ONE_SYSTEM: &str = concat!("/v1/systems/", '{', "id", '}');
const LOCAL_SYSTEM_OPERATIONS: [&str; 3] = [
    "systems.init.create",
    "systems.recover.create",
    "systems.rejoin.create",
];
const ONE_SYSTEMS_COPY: [&str; 9] = [
    "plugins.files.get",
    "plugins.list",
    "plugins.updates.create",
    "workloads.devices.create",
    "workloads.exec.create",
    "workloads.files.create",
    "workloads.harden.create",
    "workloads.logs.list",
    "workloads.packages.create",
];

fn answering_system() -> anyhow::Result<()> {
    system::host_identity::init(tempfile::tempdir()?.path())?;
    dispatch::remote_ok::install(dispatch::local_only_names());
    Ok(())
}

fn taken_from_a_peer(tool: &str) -> bool {
    mesh::peer_gate(tool, &serde_json::json!({ "id": "another-system" })).is_ok()
}

fn routes() -> impl Iterator<Item = &'static RestRoute> {
    inventory::iter::<RestRoute>.into_iter()
}

#[test]
fn a_peer_takes_every_operation_orca_sends_it() -> anyhow::Result<()> {
    answering_system()?;
    let sent = dispatch::remote_ok_names();
    assert!(sent.contains(&"systems.update.create"), "{sent:?}");
    let refused: Vec<_> = sent
        .into_iter()
        .filter(|tool| !taken_from_a_peer(tool))
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
    Ok(())
}

#[test]
fn a_peer_takes_the_operations_of_one_system_and_no_others() -> anyhow::Result<()> {
    answering_system()?;
    let taken: BTreeSet<&str> = routes()
        .map(|route| route.tool)
        .filter(|tool| taken_from_a_peer(tool))
        .collect();
    let of_one_system: BTreeSet<&str> = routes()
        .filter(|route| route.path.starts_with(ONE_SYSTEM))
        .map(|route| route.tool)
        .filter(|tool| !LOCAL_SYSTEM_OPERATIONS.contains(tool))
        .chain(ONE_SYSTEMS_COPY)
        .collect();
    assert_eq!(taken, of_one_system);
    Ok(())
}

#[test]
fn orca_does_not_send_what_a_peer_would_refuse() {
    assert!(require_relayable::<SubPostTool<mesh::systems::Restart>>().is_ok());
    for refused in [
        require_relayable::<SubPostTool<mesh::systems::Rejoin>>(),
        require_relayable::<SubPostTool<mesh::systems::RotateCa>>(),
        require_relayable::<SubPostTool<auth::secrets::SecretReveal>>(),
    ] {
        let err = refused.expect_err("only the system it is called on may run it");
        assert!(err.to_string().contains("was not sent"), "{err:#}");
    }
}
