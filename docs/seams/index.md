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
| [`AccountProvider`](AccountProvider.md) | `account` | 1 | `accounts` | Creates, rotates and removes a login on a unit that an orca account holds. |
| [`AgentHost`](AgentHost.md) | `agent_host` | 1 | — | An agent host on this system, such as Claude Code: where it keeps its config and memory, and whether orca's agents are installed in it. |
| [`AppLogProvider`](AppLogProvider.md) | `app_logs` | 1 | — | Reads an app's own log lines at a level. |
| [`BackupProvider`](BackupProvider.md) | `backup_kind` | 1 | `backups` | Captures one kind of service's data as a backup payload and restores it. |
| [`BackupTargetProvider`](BackupTargetProvider.md) | `backup_target` | 1 | `backups` | Stores backup payloads in one place and prunes them by retention. |
| [`CertProvider`](CertProvider.md) | `cert` | 1 | — | Lists, issues, and renews TLS certificates. |
| [`ChangeHost`](ChangeHost.md) | `change_host` | 1 | — | Opens a change, such as a pull request, from a pushed branch on a forge. |
| [`ClusterRoster`](ClusterRoster.md) | `cluster_roster` | 1 | — | Lists the clusters a provider knows and their members. |
| [`DiagnosticsProvider`](DiagnosticsProvider.md) | `diagnostics` | 1 | `alerts` | Audits a domain for problems; open findings become alerts carrying their remediation. |
| [`DnsProvider`](DnsProvider.md) | `dns` | 1 | — | Manages DNS records, rewrites, and upstream resolvers. |
| [`DownloadHost`](DownloadHost.md) | `download` | 1 | — | Reads and edits a download client's queue, categories and paths. |
| [`EnvProvider`](EnvProvider.md) | `subprocess_env` | 1 | — | Adds environment variables to the subprocesses orca runs. |
| [`ForgeHost`](ForgeHost.md) | `forge` | 1 | — | Reads and edits a forge's repositories, settings, change requests, issues, releases, CI runs, job logs and runners. |
| [`GuestExec`](GuestExec.md) | `guest_exec` | 1 | `workloads` | Runs a command inside a guest and writes files into it. |
| [`HostFactsProvider`](HostFactsProvider.md) | `host_facts` | 1 | `systems` | Reports facts about this host, such as the cluster it belongs to. |
| [`HostReclaimProvider`](HostReclaimProvider.md) | `host_reclaim` | 1 | — | Inventories the disk a provider can reclaim on this host and frees it down to a budget. |
| [`ItemProvider.area`](ItemProvider.area.md) | `area` | 1 | `areas` | Lists the items of one kind a provider holds and applies writes to them where the provider decides. |
| [`ItemProvider.automation`](ItemProvider.automation.md) | `automation` | 1 | `automations` | Lists the items of one kind a provider holds and applies writes to them where the provider decides. |
| [`ItemProvider.device`](ItemProvider.device.md) | `device` | 1 | `devices` | Lists the items of one kind a provider holds and applies writes to them where the provider decides. |
| [`ItemProvider.network`](ItemProvider.network.md) | `network` | 1 | `networks` | Lists the items of one kind a provider holds and applies writes to them where the provider decides. |
| [`ItemProvider.rule`](ItemProvider.rule.md) | `rule` | 1 | `rules` | Lists the items of one kind a provider holds and applies writes to them where the provider decides. |
| [`ModelBackendProvider`](ModelBackendProvider.md) | `model_backend` | 1 | `models` | Runs prompts against a model server. |
| [`NotificationSource`](NotificationSource.md) | `notification_source` | 1 | `alerts` | Dismisses a notification at the service that raised it. |
| [`PermissionsProvider`](PermissionsProvider.md) | `permissions` | 1 | — | Reads and sets a path's owner, group and mode. |
| [`ProxyBackend`](ProxyBackend.md) | `proxy` | 1 | — | Reads, validates, and writes a reverse proxy's whole config; core makes every write safe. |
| [`RegistryHost`](RegistryHost.md) | `registry` | 1 | — | Lists a container or artifact registry's repositories and tags, deletes tags and collects garbage. |
| [`ReleaseHost`](ReleaseHost.md) | `release_host` | 1 | — | Reads a repository's releases, lists those awaiting promotion, and promotes one from draft to prerelease to stable. |
| [`RouteRealizer`](RouteRealizer.md) | `route` | 1 | `routes` | Registers and withdraws a route's names with the service that serves its kind. |
| [`RunnerHost`](RunnerHost.md) | `runner_host` | 1 | — | Reports what a forge says a CI runner is doing, and installs, upgrades, drains, removes and health-checks runner workloads. |
| [`RuntimeAdapter`](RuntimeAdapter.md) | `container_runtime` | 1 | `workloads` | Runs and inspects containers on one container engine. |
| [`ScheduleHost`](ScheduleHost.md) | `schedule` | 1 | — | Lists, edits and runs a provider's own recurring jobs. |
| [`SecretsBackend`](SecretsBackend.md) | `secrets_backend` | 1 | `secrets` | Stores, resolves and restores secret values for the schemes it serves. |
| [`SecurityScanner`](SecurityScanner.md) | `security` | 1 | `alerts` | Scans a unit for security findings; open findings become alerts. |
| [`ServiceIdentityProvider`](ServiceIdentityProvider.md) | `service_identity` | 1 | — | Lists the services a provider has registered and the identities they run as. |
| [`TaskHost`](TaskHost.md) | `task` | 1 | — | Lists, follows and cancels a provider's long-running tasks. |
| [`TemplateKindProvider`](TemplateKindProvider.md) | `template_kind` | 1 | — | Renders one kind of config template for an instance and applies it. |
| [`TopologyCollector`](TopologyCollector.md) | `topology` | 1 | — | Reports the claims this system makes about what it runs and how it connects. |
| [`TunnelProvider`](TunnelProvider.md) | `tunnel` | 1 | — | Brings a tunnel to a peer up and down. |
| [`UnitProvider`](UnitProvider.md) | `unit` | 1 | — | Serves the canonical verbs for the unit kinds it declares. |
| [`UpsProvider`](UpsProvider.md) | `ups` | 1 | — | Reads UPS state and sets when the host shuts down on battery. |
| [`VpnProvider`](VpnProvider.md) | `vpn` | 1 | — | Opens VPN sessions and port forwards. |
| [`WebProvider`](WebProvider.md) | `web` | 1 | — | Answers HTTP requests for the paths it serves. |
| [`WedgeRecoverer`](WedgeRecoverer.md) | `container_runtime` | 1 | `workloads` | Recovers a container engine that has stopped answering. |
