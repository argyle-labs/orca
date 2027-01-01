# orca seam reference

Generated from the `#[orca::seam]` registrations by `orca docs generate`. Do not edit by hand.

## Seams

A seam is a trait core calls to reach a provider. A plugin registers a backend
under the seam's domain and answers its ops over the plugin protocol; core
wraps it in a proxy that implements the trait.

Declare one with `#[orca::seam]` from `orca::prelude`:

```rust
use orca::prelude::*;

#[seam(domain = "gadget", register = register_gadget, deregister = deregister_gadget, description = "Turns gadgets on.")]
pub trait Gadget: Send + Sync {
    fn name(&self) -> &str;

    #[orca(named)]
    fn power<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<bool>>;
}
```

Each proxied method is one op. Its args are a JSON object keyed by the
camel-cased parameter names; a single unnamed argument is sent as the value
itself. The reply is the method's success type.

## Versioning

Each seam carries a `version`, 1 by default. A change that breaks an op's args
or reply bumps it; adding an op does not.

## Reference

| Seam | Domain | Version | Feeds | Description |
|---|---|---|---|---|
| [`AccountProvider`](AccountProvider.md) | `account` | 1 | — |  |
| [`AgentHost`](AgentHost.md) | `agent_host` | 1 | — |  |
| [`AppLogProvider`](AppLogProvider.md) | `app_logs` | 1 | — |  |
| [`BackupProvider`](BackupProvider.md) | `backup_kind` | 1 | `backups` |  |
| [`BackupTargetProvider`](BackupTargetProvider.md) | `backup_target` | 1 | `backups` |  |
| [`ChangeHost`](ChangeHost.md) | `change_host` | 1 | — |  |
| [`ClusterRoster`](ClusterRoster.md) | `cluster_roster` | 1 | — |  |
| [`DiagnosticsProvider`](DiagnosticsProvider.md) | `diagnostics` | 1 | — |  |
| [`EnvProvider`](EnvProvider.md) | `subprocess_env` | 1 | — |  |
| [`GuestExec`](GuestExec.md) | `guest_exec` | 1 | — |  |
| [`HostFactsProvider`](HostFactsProvider.md) | `host_facts` | 1 | — |  |
| [`HostReclaimProvider`](HostReclaimProvider.md) | `host_reclaim` | 1 | — |  |
| [`ItemProvider.area`](ItemProvider.area.md) | `area` | 1 | — |  |
| [`ItemProvider.automation`](ItemProvider.automation.md) | `automation` | 1 | — |  |
| [`ItemProvider.device`](ItemProvider.device.md) | `device` | 1 | — |  |
| [`ItemProvider.network`](ItemProvider.network.md) | `network` | 1 | — |  |
| [`ItemProvider.rule`](ItemProvider.rule.md) | `rule` | 1 | — |  |
| [`ModelBackendProvider`](ModelBackendProvider.md) | `model_backend` | 1 | `models` |  |
| [`NotificationSource`](NotificationSource.md) | `notification_source` | 1 | — |  |
| [`PermissionsProvider`](PermissionsProvider.md) | `permissions` | 1 | — |  |
| [`ReleaseHost`](ReleaseHost.md) | `release_host` | 1 | — |  |
| [`RouteRealizer`](RouteRealizer.md) | `route` | 1 | — |  |
| [`RunnerHost`](RunnerHost.md) | `runner_host` | 1 | — |  |
| [`RuntimeAdapter`](RuntimeAdapter.md) | `container_runtime` | 1 | `workloads` |  |
| [`SecretsBackend`](SecretsBackend.md) | `secrets_backend` | 1 | `secrets` |  |
| [`SecurityScanner`](SecurityScanner.md) | `security` | 1 | — |  |
| [`ServiceIdentityProvider`](ServiceIdentityProvider.md) | `service_identity` | 1 | — |  |
| [`TemplateKindProvider`](TemplateKindProvider.md) | `template_kind` | 1 | — |  |
| [`TopologyCollector`](TopologyCollector.md) | `topology` | 1 | — |  |
| [`TunnelProvider`](TunnelProvider.md) | `tunnel` | 1 | — |  |
| [`UnitProvider`](UnitProvider.md) | `unit` | 1 | — |  |
| [`UpsProvider`](UpsProvider.md) | `ups` | 1 | — |  |
| [`VpnProvider`](VpnProvider.md) | `vpn` | 1 | — |  |
| [`WebProvider`](WebProvider.md) | `web` | 1 | — |  |
| [`WedgeRecoverer`](WedgeRecoverer.md) | `container_runtime` | 1 | `workloads` |  |
