use anyhow::{Result, anyhow};
use contract::seam::{NameScope, SeamBinding, SeamDomain, inventory, string_payload};

use crate::abi::BackendDef;
use crate::{deploy_target, media, notify, service, storage};

#[must_use]
#[inline(never)]
pub const fn link() -> &'static [&'static str] {
    &[
        "storage",
        "media",
        "guest_mount",
        "replication",
        "mount_table",
        "service",
        "notifications",
        "deploy_target",
    ]
}

pub fn deploy_target_key(def: &BackendDef) -> Result<String> {
    deploy_target::parse_target_id(&def.name, &def.runtime, &def.kind)
        .map(|id| id.canonical_key())
        .map_err(|e| anyhow!("{e}"))
}

fn register_storage(binding: SeamBinding<'_>) -> Result<()> {
    let def = binding.def;
    storage::register_from_def_styled(
        storage::StyledBackendDef {
            name: def.name.clone(),
            kind: &def.kind,
            endpoint: def.endpoint.clone(),
            capabilities: &def.capabilities,
            mount_style: &def.mount_style,
            net_fstypes: &def.net_fstypes,
            default_source_port: def.default_source_port,
        },
        string_payload(binding.invoke, storage::StorageError::Transport),
    )
    .map_err(|e| anyhow!("{e}"))
}

fn register_media(binding: SeamBinding<'_>) -> Result<()> {
    let def = binding.def;
    media::register_from_def(
        def.name.clone(),
        &def.kind,
        def.endpoint.clone(),
        &def.capabilities,
        string_payload(binding.invoke, media::MediaError::Transport),
    )
    .map_err(|e| anyhow!("{e}"))
}

fn register_service(binding: SeamBinding<'_>) -> Result<()> {
    let def = binding.def;
    let backup_spec = (!def.backup_include.is_empty()).then(|| contract::backup::BackupSpec {
        include: def.backup_include.clone(),
        exclude: def.backup_exclude.clone(),
        strategies: vec![contract::backup::BackupStrategy::Paths],
    });
    service::register_from_def(
        service::ServiceSpec {
            name: def.name.clone(),
            default_port: &def.kind,
            runtimes_csv: &def.runtime,
            endpoint: def.endpoint.clone(),
            capabilities: &def.capabilities,
            backup_spec,
        },
        string_payload(binding.invoke, service::ServiceError::Transport),
    )
    .map_err(|e| anyhow!("{e}"))
}

fn changes_workloads(op: &str) -> bool {
    op != deploy_target::OP_STATUS
}

fn register_deploy_target(binding: SeamBinding<'_>) -> Result<()> {
    let def = binding.def;
    let invoke = binding.invoke;
    let canonical_key = deploy_target_key(def)?;
    let uuid = binding
        .resolved_ids
        .get(&canonical_key)
        .cloned()
        .ok_or_else(|| anyhow!("no id was resolved for `{canonical_key}`"))?;
    let watched: contract::seam::InvokeThunk = std::sync::Arc::new(move |op, args, call| {
        let answered = invoke(op, args, call);
        if changes_workloads(op) {
            contract::swr::forget_container_listings();
        }
        answered
    });
    let spec = deploy_target::BackendSpec {
        host: def.name.clone(),
        runtime: &def.runtime,
        kind: &def.kind,
        endpoint: def.endpoint.clone(),
        capabilities: &def.capabilities,
        provisioning: def.provisioning.clone(),
        data_roots: def.data_roots.clone(),
    };
    deploy_target::register_from_def(
        uuid,
        spec,
        string_payload(watched, deploy_target::DeployError::Transport),
    )
    .map_err(|e| anyhow!("{e}"))
}

inventory::submit! {
    SeamDomain::bound("storage", register_storage, storage::deregister_backend)
}

inventory::submit! {
    SeamDomain::bound("media", register_media, |name: &str| {
        media::deregister_backend(name) > 0
    })
}

inventory::submit! {
    SeamDomain::bound(
        "guest_mount",
        |binding: SeamBinding<'_>| {
            storage::register_guest_applier_from_def(
                binding.def.name.clone(),
                string_payload(binding.invoke, storage::StorageError::Transport),
            );
            Ok(())
        },
        storage::deregister_guest_applier,
    )
}

inventory::submit! {
    SeamDomain::bound(
        "replication",
        |binding: SeamBinding<'_>| {
            storage::replication_status::register_from_def(
                binding.def.name.clone(),
                string_payload(binding.invoke, storage::StorageError::Transport),
            )
            .map_err(|e| anyhow!("{e}"))
        },
        storage::deregister_status_provider,
    )
}

inventory::submit! {
    SeamDomain::bound(
        "mount_table",
        |binding: SeamBinding<'_>| {
            storage::mount_table::register_from_def(
                binding.def.name.clone(),
                string_payload(binding.invoke, storage::StorageError::Transport),
            );
            Ok(())
        },
        storage::deregister_mount_table_provider,
    )
}

inventory::submit! {
    SeamDomain::bound("service", register_service, service::deregister_backend)
}

inventory::submit! {
    SeamDomain::bound(
        "notifications",
        |binding: SeamBinding<'_>| {
            notify::register_from_def(
                binding.def.name.clone(),
                string_payload(binding.invoke, notify::BackendError::Transport),
            )
            .map_err(|e| anyhow!("{e}"))
        },
        notify::deregister_backend,
    )
    .scoped(NameScope::Claimed)
    .labelled("notification")
}

inventory::submit! {
    SeamDomain::bound("deploy_target", register_deploy_target, |name: &str| {
        deploy_target::deregister_host(name) > 0
    })
    .scoped(NameScope::Claimed)
    .labelled("deploy-target")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_read_does_not_change_workloads() {
        assert!(!changes_workloads(deploy_target::OP_STATUS));
        assert!(changes_workloads("stop"));
    }
}
