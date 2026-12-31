use plugin_toolkit::storage::{
    GuestMountApplier, StorageBackend, deregister_backend, deregister_guest_applier,
    register_backend, register_guest_applier,
};
use std::sync::Arc;

pub(crate) struct Registered(String);

impl Registered {
    pub(crate) fn new(backend: Arc<dyn StorageBackend>) -> Self {
        let name = backend.name().to_owned();
        register_backend(backend);
        Self(name)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        deregister_backend(&self.0);
    }
}

pub(crate) struct RegisteredGuestApplier(String);

impl RegisteredGuestApplier {
    pub(crate) fn new(applier: Arc<dyn GuestMountApplier>) -> Self {
        let name = applier.name().to_owned();
        register_guest_applier(applier);
        Self(name)
    }
}

impl Drop for RegisteredGuestApplier {
    fn drop(&mut self) {
        deregister_guest_applier(&self.0);
    }
}

pub(crate) fn nfs_share_row(
    id: &str,
    name: &str,
    routes: Vec<plugin_toolkit::route::Route>,
) -> crate::shares::EndpointRow {
    crate::shares::EndpointRow {
        id: id.to_owned(),
        name: name.to_owned(),
        backend: "nfs".into(),
        fstype: "nfs4".into(),
        options: "vers=4.2".into(),
        credential: None,
        replication: None,
        sync_targets: "[]".to_owned(),
        fleet_export: false,
        repaired: None,
        routes: plugin_toolkit::route::Routes::from(routes),
        enabled: true,
    }
}
