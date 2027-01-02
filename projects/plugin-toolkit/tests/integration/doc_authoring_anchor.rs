use plugin_toolkit::instances::{InstanceConfig, PluginInstance};
use plugin_toolkit::prelude::*;
use plugin_toolkit::secrets::Secret;

#[orca::object(args, copy, verbatim)]
pub struct ServerInfoArgs {}

#[orca::object(verbatim, no_clone)]
pub struct ServerInfoOut {
    pub version: String,
}

#[orca::tool(
    domain = "doc_anchor",
    verb = "server_info",
    id = "019a5c1e-7b3a-7c4d-8e2f-000000000102",
    description = "Server info."
)]
async fn server_info(_args: ServerInfoArgs, _ctx: &ToolCtx) -> Result<ServerInfoOut> {
    std::future::ready(Ok(ServerInfoOut {
        version: "0".into(),
    }))
    .await
}

#[orca::tool(
    domain = "doc_anchor",
    verb = "vm_list",
    reaches = ["doc_anchor.vms_get"],
    id = "019a5c1e-7b3a-7c4d-8e2f-000000000103",
    description = "List VMs.",
)]
async fn vm_list(_args: ServerInfoArgs, _ctx: &ToolCtx) -> Result<ServerInfoOut> {
    std::future::ready(Ok(ServerInfoOut {
        version: "0".into(),
    }))
    .await
}

#[test]
fn reaches_rides_the_tool_manifest() {
    let manifest: Vec<plugin_toolkit::abi::ToolDef> = serde_json::from_str(
        &plugin_toolkit::tool_manifest::manifest_for_prefixes(
            &tool_registry::INVENTORY_DISPATCHER,
            &["doc_anchor."],
        )
        .unwrap(),
    )
    .unwrap();
    let def = |n: &str| manifest.iter().find(|d| d.name == n).unwrap();
    assert_eq!(def("doc_anchor.vm_list").reaches, ["doc_anchor.vms_get"]);
    assert!(def("doc_anchor.server_info").reaches.is_empty());
}

#[orca::object(table(plugin = "doc_anchor", table = "doc_anchor_endpoints"))]
struct DocAnchorEndpoint {
    base_url: String,
    token: String,
    enabled: bool,
}

#[orca::object]
struct DocAnchorConfig {}

impl InstanceConfig for DocAnchorConfig {
    const PLUGIN: &'static str = "doc_anchor";
}

type Connection = PluginInstance<DocAnchorConfig>;
type Password = Secret<String>;

#[test]
fn documented_symbols_exist() {
    let _: fn(&str, &str) -> plugin_toolkit::abi::BackendDef =
        plugin_toolkit::backend_def::secrets_backend_def;
    let _: fn(&[plugin_toolkit::abi::BackendDef]) -> String =
        plugin_toolkit::backend_def::backends_json;
    let _: fn(&dyn contract::unit::UnitProvider, &str) -> plugin_toolkit::abi::BackendDef =
        plugin_toolkit::backend_def::unit_backend_def;

    assert_eq!(
        contract::secrets_backend::SecretsBackendSeam::RESOLVE,
        "resolve"
    );

    let _: fn(&Connection, &str) -> Result<Password> = Connection::secret;
    let _: fn(&Connection, &str) -> Result<Option<Password>> = Connection::optional_secret;

    let _client = plugin_toolkit::client::Client::new();
}
