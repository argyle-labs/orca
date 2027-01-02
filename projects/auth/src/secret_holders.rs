use contract::api::Mutation;
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use secrets::holders::{self, HolderResolveRequest, HolderResolved, SecretHolder};
use secrets::vault_policy::{ToolDomain, VaultName, vault_name_of};
use utils::BoxFuture;

#[orca::object(
    description = "A system declared to hold one vault's read-only token. Only a system whose hardening audit attests it isolated may hold one; every other system forwards its reads of that vault to a holder.",
    filter(name = SecretHolderFilter, description = "Which secret holders a list returns."),
    sort(name = SecretHolderSortKey, description = "What a list of secret holders is ordered by."),
    resource = "secret-holders",
    view(group = Access, order = 5),
    verbs(list, get, create(step_up), delete(step_up)),
)]
pub struct SecretHolderView {
    #[orca(sort(default), search, description = "`<vault>@<system>`.")]
    pub id: String,
    #[orca(filter, sort, search)]
    pub vault: String,
    #[orca(description = "The secrets source serving the vault, e.g. `onepassword`.")]
    pub backend: String,
    #[orca(filter, sort, search)]
    pub system_id: String,
    #[schemars(with = "utils::time::Timestamp")]
    pub declared_at: String,
    #[orca(
        description = "Whether the system's latest hardening audit still attests it isolated; a holder that is not serves no reads."
    )]
    pub isolated: bool,
}

#[orca::object(
    args,
    no_default,
    description = "Address a secret holder by `<vault>@<system>`."
)]
pub struct SecretHolderKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(
    args,
    no_default,
    description = "Declare a system a holder of one vault."
)]
pub struct SecretHolderDraft {
    #[arg(long)]
    pub vault: String,
    #[arg(long)]
    #[orca(description = "The secrets source serving the vault, e.g. `onepassword`.")]
    pub backend: String,
    #[arg(long)]
    pub system_id: String,
}

fn view(holder: SecretHolder) -> SecretHolderView {
    let isolated = holders::ensure_eligible(&holder.system_id).is_ok();
    SecretHolderView {
        id: holder.id,
        vault: holder.vault,
        backend: holder.backend,
        system_id: holder.system_id,
        declared_at: holder.declared_at,
        isolated,
    }
}

fn vault(raw: &str) -> anyhow::Result<VaultName> {
    raw.parse()
        .map_err(|e| OrcaError::invalid_field("vault", format!("{e}")))
}

fn find(id: &str) -> anyhow::Result<SecretHolderView> {
    holders::get(id)?.map(view).ok_or_else(|| {
        OrcaError::not_found(format!("no secret holder `{id}`"))
            .with_code("secret-holders.not_found")
            .into()
    })
}

impl ResourceStore<Self> for SecretHolderView {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((holders::all()?.into_iter().map(view).collect(), Vec::new())) })
    }
}

impl Resource for SecretHolderView {
    type Item = Self;
    type Filter = SecretHolderFilter;
    type SortKey = SecretHolderSortKey;
    type Store = Self;
    type Key = SecretHolderKey;
    type Draft = SecretHolderDraft;
    type Changes = contract::api::Singleton;
    const READ_ROLE: &'static str = "super-admin";
    const WRITE_ROLE: &'static str = "super-admin";

    fn get(key: SecretHolderKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { find(&key.id) })
    }

    fn create(
        draft: SecretHolderDraft,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let vault = vault(&draft.vault)?;
            secrets::allowed_refs::validate_backend_name(&draft.backend)
                .map_err(|e| OrcaError::invalid_field("backend", format!("{e:#}")))?;
            holders::ensure_eligible(&draft.system_id)?;
            let id = holders::holder_id(&vault, &draft.system_id);
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &id,
                    format!("`{}` would hold vault `{vault}`", draft.system_id),
                    "create",
                ));
            }
            let holder = holders::declare(&vault, &draft.backend, &draft.system_id)?;
            tracing::info!(target: "audit", caller = %ctx.audit_actor(), holder = %holder.id, "secret holder declared");
            Ok(Mutation::Applied {
                value: view(holder),
            })
        })
    }

    fn delete(
        key: SecretHolderKey,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = find(&key.id)?;
            let vault = vault(&current.vault)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    &key.id,
                    format!("`{}` would stop holding vault `{vault}`", current.system_id),
                    "delete",
                ));
            }
            holders::retract(&vault, &current.system_id)?;
            tracing::info!(target: "audit", caller = %ctx.audit_actor(), holder = %key.id, "secret holder retracted");
            Ok(Mutation::Applied { value: current })
        })
    }
}

pub async fn serve_forwarded(
    peer: &str,
    request: HolderResolveRequest,
) -> anyhow::Result<HolderResolved> {
    let vault = vault_name_of(&request.ref_path).ok_or_else(|| {
        OrcaError::invalid_field("refPath", "a forwarded read names a vault-scoped reference")
    })?;
    let local = holders::local_system_id()?;
    if request.id != holders::holder_id(&vault, &local) {
        return Err(
            OrcaError::forbidden(format!("this system is not holder `{}`", request.id)).into(),
        );
    }
    holders::ensure_holder(&vault, &local)?;
    let caller = request
        .tool_domain
        .as_deref()
        .map(str::parse::<ToolDomain>)
        .transpose()
        .map_err(|e| OrcaError::forbidden(format!("the forwarded tool domain is invalid: {e}")))?;
    crate::secrets::authorize_vault(&request.backend, &request.ref_path, caller.as_ref())?;
    let value = contract::secrets_backend::resolve(&request.backend, &request.ref_path).await?;
    tracing::info!(target: "audit", peer = %peer, vault = %vault, backend = %request.backend, "forwarded vault read served");
    Ok(HolderResolved { value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::OrcaToolDef;
    use tool_registry::resource::{CreateTool, DeleteTool, GetTool, ListTool};

    fn in_db(test: impl FnOnce()) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).expect("open"));
        db::with_thread_db_path(&path, test);
    }

    #[test]
    fn holders_are_a_super_admin_resource_with_step_up_writes() {
        assert_eq!(SecretHolderView::NAME, "secret-holders");
        for role in [
            <ListTool<SecretHolderView> as OrcaToolDef>::REQUIRED_ROLE,
            <GetTool<SecretHolderView> as OrcaToolDef>::REQUIRED_ROLE,
            <CreateTool<SecretHolderView> as OrcaToolDef>::REQUIRED_ROLE,
            <DeleteTool<SecretHolderView> as OrcaToolDef>::REQUIRED_ROLE,
        ] {
            assert_eq!(role, "super-admin");
        }
        const { assert!(<CreateTool<SecretHolderView> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<DeleteTool<SecretHolderView> as OrcaToolDef>::REQUIRES_STEP_UP) };
    }

    #[test]
    fn the_forwarded_request_round_trips_its_wire_shape() {
        let request = HolderResolveRequest {
            id: "orca-media@loki".to_owned(),
            backend: "onepassword".to_owned(),
            ref_path: "op://orca-media/sonarr/api_key".to_owned(),
            tool_domain: Some("sonarr".to_owned()),
        };
        let wire = serde_json::to_string(&request).expect("encode");
        assert!(
            wire.contains("\"refPath\"") && wire.contains("\"toolDomain\""),
            "{wire}"
        );
        let back: HolderResolveRequest = serde_json::from_str(&wire).expect("decode");
        assert_eq!(back.ref_path, request.ref_path);
    }

    #[test]
    fn an_unattested_system_cannot_be_declared_and_the_listing_reports_isolation() {
        in_db(|| {
            let media = vault("orca-media").expect("vault");
            assert!(holders::declare(&media, "onepassword", "baldur").is_err());
            holders::attest("loki", true, "rootless Podman").expect("attest");
            holders::declare(&media, "onepassword", "loki").expect("declare");
            let listed = find("orca-media@loki").expect("listed");
            assert!(listed.isolated);
            holders::attest("loki", false, "docker.sock mounted").expect("attest");
            assert!(!find("orca-media@loki").expect("listed").isolated);
        });
    }

    #[tokio::test]
    async fn a_forwarded_read_is_refused_by_a_system_that_is_not_the_named_holder() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let refused = serve_forwarded(
                "peer-a",
                HolderResolveRequest {
                    id: "orca-media@elsewhere".to_owned(),
                    backend: "onepassword".to_owned(),
                    ref_path: "op://orca-media/sonarr/api_key".to_owned(),
                    tool_domain: None,
                },
            )
            .await
            .expect_err("not the holder");
            assert!(!format!("{refused:#}").is_empty());
            let unscoped = serve_forwarded(
                "peer-a",
                HolderResolveRequest {
                    id: "x@y".to_owned(),
                    backend: "onepassword".to_owned(),
                    ref_path: "no-vault".to_owned(),
                    tool_domain: None,
                },
            )
            .await
            .expect_err("no vault");
            assert!(format!("{unscoped:#}").contains("vault"), "{unscoped:#}");
        })
        .await;
    }
}
