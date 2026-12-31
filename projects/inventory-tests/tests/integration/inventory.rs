use dispatch::ToolRegistration;

#[test]
fn host_tools_present_in_inventory_slice() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(names.contains(&"system.detail"), "{names:?}");
    assert!(names.contains(&"system.update"), "{names:?}");
    assert!(names.contains(&"system.info.detail"), "{names:?}");
    assert!(names.contains(&"system.info.claims.list"), "{names:?}");
}

#[test]
fn dispatch_names_includes_host_tools() {
    let names = dispatch::names();
    assert!(names.contains(&"system.detail"));
    assert!(names.contains(&"system.update"));
}

#[test]
fn system_surface_is_collapsed() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    for present in [
        "system.detail",
        "system.health",
        "system.join",
        "system.update",
        "system.install",
        "system.uninstall",
        "system.build",
        "system.serve_release",
        "system.history",
    ] {
        assert!(names.contains(&present), "missing `{present}`: {names:?}");
    }
    for gone in [
        "system.capability_list",
        "system.capability_enable",
        "system.capability_disable",
        "system.capability_recheck",
        "system.retention_get",
        "system.retention_set",
        "system.retention_list",
        "system.create",
        "system.delete",
        "system.kill",
        "system.logs",
        "setting.plan",
    ] {
        assert!(!names.contains(&gone), "`{gone}` should be gone: {names:?}");
    }
}

#[test]
fn service_surface_is_collapsed() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    for present in [
        "service.list",
        "service.detail",
        "service.create",
        "service.update",
        "deploy.list",
    ] {
        assert!(names.contains(&present), "missing `{present}`: {names:?}");
    }
    for gone in [
        "service.status",
        "service.deploy",
        "service.backup",
        "service.configure",
        "service.restore",
    ] {
        assert!(!names.contains(&gone), "`{gone}` should be gone: {names:?}");
    }
}

#[test]
fn alerts_list_is_registered_so_roster_alerts_have_a_gate() {
    assert!(dispatch::required_role("alerts.list").is_some());
}

#[test]
fn deploy_list_requires_read_role() {
    assert_eq!(dispatch::required_role("deploy.list"), Some("read"));
}

#[test]
fn mesh_tools_present_in_inventory_slice() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(names.contains(&"system.list"), "{names:?}");
    assert!(
        !names.contains(&"mesh.detail"),
        "mesh.detail should be gone (views rehomed onto system.*): {names:?}"
    );
    assert!(names.contains(&"system.certs.list"), "{names:?}");
    assert!(names.contains(&"system.telemetry.list"), "{names:?}");
    assert!(names.contains(&"system.join"), "{names:?}");
    assert!(
        !names.contains(&"mesh.create"),
        "mesh.create should be gone (folded into system.join): {names:?}"
    );
    assert!(names.contains(&"system.mesh.update"), "{names:?}");
    assert!(names.contains(&"system.mesh.delete"), "{names:?}");
    assert!(
        !names.contains(&"mesh.update"),
        "mesh.update should be gone (folded into system.mesh.update): {names:?}"
    );
    assert!(
        !names.contains(&"mesh.delete"),
        "mesh.delete should be gone (folded into system.mesh.delete): {names:?}"
    );
    assert!(
        !names.contains(&"mesh.ping"),
        "mesh.ping should be removed: {names:?}"
    );
}

#[test]
fn storage_surface_is_collapsed() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(names.contains(&"storage.list"), "{names:?}");
    assert!(names.contains(&"storage.detail"), "{names:?}");
    assert!(names.contains(&"storage.mount.create"), "{names:?}");
    assert!(names.contains(&"storage.mount.update"), "{names:?}");
    assert!(names.contains(&"shares.list"), "{names:?}");
    assert!(names.contains(&"shares.patch"), "{names:?}");
    for gone in [
        "storage.shares",
        "storage.usage",
        "storage.mount",
        "storage.unmount",
        "storage.recover",
        "storage_mount.list",
        "storage_mount.create",
        "storage_share.list",
        "storage.share.list",
        "storage.share.update",
        "mount.list",
        "mount.create",
    ] {
        assert!(!names.contains(&gone), "`{gone}` should be gone: {names:?}");
    }
}

#[test]
fn phase5_service_ish_domains_are_collapsed() {
    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();
    for present in [
        "alerts.list",
        "notify.create",
        "notify.update",
        "db.detail",
        "db.update",
        "schedule.detail",
        "schedule.create",
        "plugin.create",
        "plugin.delete",
        "plugin.serve_asset",
        "plugin.data.list",
        "backup.detail",
        "secrets.create",
        "secrets.reveals.create",
        "agent.detail",
    ] {
        assert!(names.contains(&present), "missing `{present}`: {names:?}");
    }
    for gone in [
        "notify.raise",
        "notify.ingest",
        "notify.send",
        "notify.dismiss",
        "notify.suppress",
        "notify.sync_diagnostics",
        "notify.list",
        "db.stats",
        "db.compact",
        "db.sweep",
        "schedule.status",
        "schedule.run",
        "plugin.install",
        "plugin.invoke",
        "plugin.uninstall",
        "backup.providers",
        "backup.targets",
        "secrets.upsert",
        "secrets.update",
        "secrets.detail",
        "secrets.put",
        "secrets.restore",
        "secrets.inject",
        "secrets.item",
        "secrets.grant.create",
        "secrets.backends.list",
        "secrets.allowed_refs.detail",
        "agent.get",
    ] {
        assert!(!names.contains(&gone), "`{gone}` should be gone: {names:?}");
    }
}

#[test]
fn inventory_slice_has_full_migrated_set() {
    let count = inventory::iter::<ToolRegistration>.into_iter().count();
    assert!(count >= 70, "expected >=70 tools, got {count}");
}

#[test]
fn mangled_surface_names_are_unique() {
    use std::collections::HashMap;

    let names: Vec<&'static str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .map(|e| e.name)
        .collect();

    let mut mcp_seen: HashMap<String, &'static str> = HashMap::new();
    let mut op_seen: HashMap<String, &'static str> = HashMap::new();
    for &name in &names {
        let mcp = dispatch::openapi::mcp_name(name);
        if let Some(prev) = mcp_seen.insert(mcp.clone(), name)
            && prev != name
        {
            panic!("MCP-name collision: {prev:?} and {name:?} both mangle to {mcp:?}");
        }
        let op = dispatch::openapi::operation_id_for(name);
        if let Some(prev) = op_seen.insert(op.clone(), name)
            && prev != name
        {
            panic!("operationId collision: {prev:?} and {name:?} both mangle to {op:?}");
        }
    }
}
