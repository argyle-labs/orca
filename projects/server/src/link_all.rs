use ::acquisition as _;
use ::agents as _;
use ::api_docs as _;
use ::auth as _;
use ::backup as _;
use ::config_source as _;
use ::container_runtime as _;
use ::containers as _;
use ::contract as _;
use ::conversation as _;
use ::db as _;
use ::deploy_target as _;
use ::dev as _;
use ::dispatch as _;
use ::files as _;
use ::fleet_config as _;
use ::graphql as _;
use ::hosts as _;
use ::identities as _;
use ::mcp as _;
use ::media as _;
use ::mesh as _;
use ::model as _;
use ::namespace as _;
use ::net as _;
use ::notifications as _;
use ::openapi as _;
use ::orca as _;
use ::orca_inventory as _;
use ::pki as _;
use ::plugin_abi as _;
use ::plugin_proto as _;
use ::plugin_toolkit as _;
use ::raft_store as _;
use ::rollout as _;
use ::secrets as _;
use ::service as _;
use ::settings as _;
use ::spec as _;
use ::storage as _;
use ::system as _;
use ::system_lifecycle as _;
use ::system_ops as _;
use ::system_plugins as _;
use ::system_services as _;
use ::system_storage as _;
use ::tool_registry as _;
use ::topology as _;
use ::utils as _;
use ::views as _;
use ::wire as _;

#[must_use]
pub fn link_all() -> Vec<&'static str> {
    let links: &[&[&'static str]] = &[
        ::agents::registry::link(),
        ::backup::backup::provider::BackupProviderSeam::link(),
        ::backup::backup::target::BackupTargetProviderSeam::link(),
        ::containers::ffi::link(),
        ::contract::cluster_roster::ClusterRosterSeam::link(),
        ::contract::topology::TopologyCollectorSeam::link(),
        ::contract::host_facts::HostFactsProviderSeam::link(),
        ::contract::secrets_backend::SecretsBackendSeam::link(),
        ::contract::service_identity::ServiceIdentityProviderSeam::link(),
        ::contract::diagnostics::DiagnosticsProviderSeam::link(),
        ::contract::guest_exec::GuestExecSeam::link(),
        ::contract::notification_source::NotificationSourceSeam::link(),
        ::contract::permissions::PermissionsProviderSeam::link(),
        ::contract::account::AccountProviderSeam::link(),
        ::contract::template_kind::TemplateKindProviderSeam::link(),
        ::contract::agent_host::AgentHostSeam::link(),
        ::contract::change_host::ChangeHostSeam::link(),
        ::contract::download::DownloadHostSeam::link(),
        ::contract::forge::ForgeHostSeam::link(),
        ::contract::host_reclaim::HostReclaimProviderSeam::link(),
        ::contract::model_backend::ModelBackendProviderSeam::link(),
        ::contract::release_host::ReleaseHostSeam::link(),
        ::contract::runner_host::RunnerHostSeam::link(),
        ::contract::security::SecurityScannerSeam::link(),
        ::contract::tunnel::TunnelProviderSeam::link(),
        ::contract::vpn::VpnProviderSeam::link(),
        ::contract::cert::CertProviderSeam::link(),
        ::contract::dns::DnsProviderSeam::link(),
        ::contract::network::ItemProviderSeam::link(),
        ::contract::proxy::ProxyBackendSeam::link(),
        ::contract::route::RouteRealizerSeam::link(),
        ::contract::app_logs::AppLogProviderSeam::link(),
        ::contract::registry::RegistryHostSeam::link(),
        ::contract::schedule::ScheduleHostSeam::link(),
        ::contract::task::TaskHostSeam::link(),
        ::contract::ups::UpsProviderSeam::link(),
        ::contract::web::WebProviderSeam::link(),
        ::contract::subprocess_env::EnvProviderSeam::link(),
        ::contract::unit::UnitProviderSeam::link(),
        ::plugin_toolkit::seam_domains::link(),
    ];
    links.concat()
}
