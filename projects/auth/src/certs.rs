use ::pki::{self as sdk_pki, Capability};
use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;

const CA_ID: &str = "ca";

fn pki_dir() -> std::path::PathBuf {
    contract::config::pki_dir().unwrap_or_default()
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "`ca` is the orca CA with its server certificate; `plugin` is a certificate issued to one plugin."
)]
pub enum CertKind {
    #[default]
    Ca,
    Plugin,
}

#[orca::object(
    description = "A certificate in this host's PKI directory. Keys are never returned, only their path.",
    filter(name = CertFilter, description = "Which certificates a list returns."),
    sort(name = CertSortKey, description = "What a certificate list is ordered by."),
    resource = "certs",
    view(group = Network, order = 4, columns = ["id", "kind", "capability"]),
    verbs(list, get, create),
)]
pub struct OrcaCert {
    #[orca(sort(default), search, description = "`ca`, or the plugin id.")]
    pub id: String,
    #[orca(filter)]
    pub kind: CertKind,
    pub cert_path: String,
    #[orca(optional, description = "The server certificate beside the CA.")]
    pub server_cert_path: Option<String>,
    #[orca(optional)]
    pub key_path: Option<String>,
    #[orca(
        optional,
        description = "`general` or `sensitive`; set on the create that issues it."
    )]
    pub capability: Option<String>,
}

#[orca::object(
    args,
    no_default,
    description = "Address a certificate: `ca` or a plugin id."
)]
pub struct CertKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(
    args,
    default,
    description = "`ca` initializes the CA and server certificate and is safe to repeat; `plugin` issues a plugin certificate."
)]
pub struct CertDraft {
    #[arg(long, value_enum, default_value = "ca")]
    #[orca(default)]
    pub kind: CertKind,
    #[arg(long)]
    #[orca(optional, description = "The plugin to issue for; `plugin` needs it.")]
    pub plugin_id: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "`general` (the default) or `sensitive`.")]
    pub capability: Option<String>,
}

fn ca(dir: &std::path::Path) -> Option<OrcaCert> {
    let cert = sdk_pki::ca_cert_path(dir);
    cert.exists().then(|| OrcaCert {
        id: CA_ID.to_owned(),
        kind: CertKind::Ca,
        cert_path: cert.display().to_string(),
        server_cert_path: Some(sdk_pki::server_cert_path(dir).display().to_string()),
        key_path: None,
        capability: None,
    })
}

fn plugin(dir: &std::path::Path, id: &str) -> OrcaCert {
    OrcaCert {
        id: id.to_owned(),
        kind: CertKind::Plugin,
        cert_path: sdk_pki::plugin_cert_path(dir, id).display().to_string(),
        server_cert_path: None,
        key_path: Some(sdk_pki::plugin_key_path(dir, id).display().to_string()),
        capability: None,
    }
}

fn all() -> Vec<OrcaCert> {
    let dir = pki_dir();
    ca(&dir)
        .into_iter()
        .chain(
            sdk_pki::list_plugins(&dir)
                .iter()
                .map(|id| plugin(&dir, id)),
        )
        .collect()
}

fn issue(draft: &CertDraft) -> anyhow::Result<OrcaCert> {
    let dir = pki_dir();
    match draft.kind {
        CertKind::Ca => {
            sdk_pki::init(&dir)?;
            ca(&dir).ok_or_else(|| OrcaError::internal("the CA was not written").into())
        }
        CertKind::Plugin => {
            let id = draft
                .plugin_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| {
                    OrcaError::invalid_field("pluginId", "a `plugin` certificate names its plugin")
                })?;
            let capability: Capability =
                draft
                    .capability
                    .as_deref()
                    .unwrap_or("general")
                    .parse()
                    .map_err(|e| OrcaError::invalid_field("capability", format!("{e}")))?;
            sdk_pki::issue(&dir, id, capability)?;
            let mut cert = plugin(&dir, id);
            cert.capability = Some(capability.as_str().to_owned());
            Ok(cert)
        }
    }
}

impl ResourceStore<Self> for OrcaCert {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((all(), Vec::new())) })
    }
}

impl Resource for OrcaCert {
    type Item = Self;
    type Filter = CertFilter;
    type SortKey = CertSortKey;
    type Store = Self;
    type Key = CertKey;
    type Draft = CertDraft;
    type Changes = contract::api::Singleton;
    const READ_ROLE: &'static str = "admin";
    const WRITE_ROLE: &'static str = "super-admin";

    fn get(key: CertKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move {
            all()
                .into_iter()
                .find(|c| c.id == key.id)
                .ok_or_else(|| OrcaError::not_found(format!("no certificate `{}`", key.id)).into())
        })
    }

    fn create(draft: CertDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                let plan =
                    ExecutionPlan::generic(Self::TOOLS.create.name, serde_json::json!({}).into())
                        .detailed(
                            "a certificate would be issued",
                            vec![PlannedChange::new("certs", "create")],
                        );
                return Ok(Mutation::Plan {
                    plan: Box::new(plan),
                });
            }
            let value = issue(&draft)?;
            tracing::info!(target: "audit", caller = %ctx.audit_actor(), cert = %value.id, "certificate issued");
            Ok(Mutation::Applied { value })
        })
    }
}
