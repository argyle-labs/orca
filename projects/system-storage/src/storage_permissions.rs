use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use contract::BoxFuture;
use contract::diagnostics::{
    DiagnoseArgs, DiagnosticsProvider, Finding, Severity, register_provider,
};
use plugin_toolkit::route::Route;
use plugin_toolkit::storage::MountHealth;

use crate::mount_converge::source_of_route;
use crate::{mounts, shares};
use system::host_identity;

const PROVIDER: &str = "storage-permissions";

pub fn register() {
    register_provider(Arc::new(StoragePermissions));
}

struct StoragePermissions;

impl DiagnosticsProvider for StoragePermissions {
    fn name(&self) -> &str {
        PROVIDER
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        Box::pin(async move { Ok(scan()) })
    }
}

fn scan() -> Vec<Finding> {
    let me = host_identity::machine_id();
    let Ok(placements) = mounts::endpoint_db::list() else {
        return Vec::new();
    };
    let shares: HashMap<String, shares::ShareRow> = shares::endpoint_db::list()
        .unwrap_or_default()
        .into_iter()
        .map(|s| (s.id.clone(), s))
        .collect();

    placements
        .into_iter()
        .filter(|ep| ep.host == me && ep.health == MountHealth::WriteDenied)
        .map(|ep| {
            let share = shares.get(&ep.share_id);
            let (server, server_path) = resolve_server_path(&ep, share);
            build_finding(
                &ep.share_id,
                &ep.target,
                ep.active_route.as_deref(),
                &server,
                server_path.as_deref(),
            )
        })
        .collect()
}

fn resolve_server_path(
    ep: &mounts::EndpointRow,
    share: Option<&shares::ShareRow>,
) -> (String, Option<String>) {
    let Some(share) = share else {
        return ("unknown".to_owned(), None);
    };
    let route = pick_route(&share.fstype, ep.active_route.as_deref(), &share.routes);
    route.map_or_else(
        || ("unknown".to_owned(), None),
        |r| (r.value.clone(), r.path.clone()),
    )
}

fn pick_route<'a>(
    fstype: &str,
    active_route: Option<&str>,
    routes: &'a [Route],
) -> Option<&'a Route> {
    if let Some(active) = active_route
        && let Some(r) = routes
            .iter()
            .find(|r| r.path.is_some() && source_of_route(fstype, r) == active)
    {
        return Some(r);
    }
    routes.iter().find(|r| r.enabled && r.path.is_some())
}

fn build_finding(
    share_id: &str,
    target: &str,
    source: Option<&str>,
    server: &str,
    server_path: Option<&str>,
) -> Finding {
    let path = server_path.unwrap_or("<share path>");
    let src = source.unwrap_or("<source>");
    let repair_cmd = format!("orca shares patch --id {share_id} --repair <uuid>");
    let detail = format!(
        "Mount {target} (from {src}) is live and readable but writes are denied \
         (EACCES). This is server-side permission drift: the share's mode/owner on \
         {server} changed so the orca mount identity lost write access — reads still \
         pass, so plain liveness looks healthy. A remount cannot fix it.\n\n\
         On {server}, repair {path} to the mode and owner its sibling shares carry:\n  {repair_cmd}"
    );
    let remediation = contract::ManualSteps::new(format!(
        "Write access is restored on {server}, not on this system"
    ))
    .step(
        format!("Restore write access on {server}:{path}"),
        format!("`{repair_cmd}`"),
    );
    Finding {
        source: PROVIDER.to_owned(),
        kind: "write-denied".to_owned(),
        subject: target.to_owned(),
        severity: Severity::Warn,
        cause: format!("Share write-denied (permission drift): {target}"),
        detail,
        remediation: Some(remediation.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(value: &str, path: Option<&str>, enabled: bool) -> Route {
        Route {
            kind: "lan_v4".to_owned(),
            scheme: None,
            value: value.to_owned(),
            port: None,
            path: path.map(str::to_owned),
            enabled,
            register: false,
            source: None,
            kind_label: None,
            last_seen_at: None,
        }
    }

    #[test]
    fn pick_route_prefers_active_source_match() {
        let routes = vec![
            route("10.0.0.10", Some("/mnt/user/data"), true),
            route("10.0.0.11", Some("/mnt/user/data"), true),
        ];
        let active = source_of_route("nfs4", &routes[1]);
        let got = pick_route("nfs4", Some(&active), &routes).unwrap();
        assert_eq!(got.value, "10.0.0.11");
    }

    #[test]
    fn pick_route_falls_back_to_first_enabled_with_path() {
        let routes = vec![
            route("10.0.0.10", None, true),
            route("10.0.0.11", Some("/mnt/user/data"), false),
            route("10.0.0.12", Some("/mnt/user/data"), true),
        ];
        let got = pick_route("nfs4", None, &routes).unwrap();
        assert_eq!(got.value, "10.0.0.12");
    }

    #[test]
    fn pick_route_none_when_no_path_route() {
        let routes = vec![route("10.0.0.10", None, true)];
        assert!(pick_route("nfs4", None, &routes).is_none());
    }

    #[test]
    fn build_finding_is_warn_with_manual_server_side_remediation() {
        let f = build_finding(
            "share-1",
            "/mnt/data/photos",
            Some("//10.0.0.10/data"),
            "10.0.0.10",
            Some("/mnt/user/data"),
        );
        assert_eq!(f.source, PROVIDER);
        assert_eq!(f.severity, Severity::Warn);
        assert_eq!(
            (f.kind.as_str(), f.subject.as_str()),
            ("write-denied", "/mnt/data/photos")
        );
        assert!(
            matches!(f.remediation, Some(contract::Remediation::Manual(_))),
            "server-side fix is carried out by hand on the server"
        );
        assert!(f.detail.contains("10.0.0.10"));
        assert!(f.detail.contains("/mnt/user/data"));
    }
}
