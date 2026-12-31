use contract::{ErrorKind, OrcaError, ToolCtx};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::model::{Ref, RefKind};

const ISSUES: &str = "https://gitea.scottkey.me/argyle-labs/orca/issues/";

pub(crate) async fn fetch<A: Serialize + Sync, O: DeserializeOwned>(
    verb: &str,
    args: &A,
    ctx: &ToolCtx,
) -> anyhow::Result<O> {
    let answer = dispatch::dispatch(verb, serde_json::to_value(args)?, ctx).await?;
    serde_json::from_value(answer).map_err(|e| {
        OrcaError::internal(format!(
            "{verb} answered a shape the view does not read: {e}"
        ))
        .into()
    })
}

#[derive::orca_struct(serialize_only, no_schema, rename_all = "camelCase")]
struct WaitingKinds {
    kind: system_ops::activities::ActivityKind,
    state: contract::ActionState,
}

#[derive::orca_struct(serialize_only, no_schema, rename_all = "camelCase")]
struct WaitingFilter {
    filter: WaitingKinds,
}

pub(crate) async fn waiting(
    ctx: &ToolCtx,
) -> anyhow::Result<Vec<system_ops::activities::ActivityItem>> {
    fetch_all::<_, contract::paging::Page<system_ops::activities::ActivityItem>>(
        "activities.list",
        &WaitingFilter {
            filter: WaitingKinds {
                kind: system_ops::activities::ActivityKind::Action,
                state: contract::ActionState::Pending,
            },
        },
        ctx,
    )
    .await
}

pub(crate) trait Paged: DeserializeOwned {
    type Item;
    fn take_page(&mut self) -> (Vec<Self::Item>, Option<String>);
}

#[derive::orca_struct(serialize_only, no_schema, rename_all = "camelCase")]
struct PageRequest<'a, F> {
    #[serde(flatten)]
    filter: &'a F,
    #[serde(flatten)]
    page: contract::paging::PageParams,
}

pub(crate) async fn fetch_pages<F: Serialize + Sync, O: Paged>(
    verb: &str,
    filter: &F,
    ctx: &ToolCtx,
) -> anyhow::Result<(Vec<O::Item>, O)> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let request = PageRequest {
            filter,
            page: contract::paging::PageParams {
                limit: Some(contract::paging::MAX_LIMIT),
                cursor,
            },
        };
        let mut last = fetch::<_, O>(verb, &request, ctx).await?;
        let (mut page, next) = last.take_page();
        items.append(&mut page);
        match next {
            Some(n) => cursor = Some(n),
            None => return Ok((items, last)),
        }
    }
}

pub(crate) async fn fetch_all<F: Serialize + Sync, O: Paged>(
    verb: &str,
    filter: &F,
    ctx: &ToolCtx,
) -> anyhow::Result<Vec<O::Item>> {
    Ok(fetch_pages::<F, O>(verb, filter, ctx).await?.0)
}

impl<T: DeserializeOwned> Paged for contract::paging::Page<T> {
    type Item = T;
    fn take_page(&mut self) -> (Vec<T>, Option<String>) {
        (std::mem::take(&mut self.items), self.next_cursor.take())
    }
}

macro_rules! paged {
    ($output:ty, $field:ident, $item:ty) => {
        impl Paged for $output {
            type Item = $item;
            fn take_page(&mut self) -> (Vec<$item>, Option<String>) {
                (std::mem::take(&mut self.$field), self.next_cursor.take())
            }
        }
    };
}

paged!(
    system_services::service_instance::ServiceInstanceListOutput,
    endpoints,
    system_services::service_instance::ServiceInstanceView
);
paged!(
    backup::backup::tools::BackupListOutput,
    backups,
    contract::backup::BackupRecord
);
paged!(
    auth::accounts::AccountListOutput,
    accounts,
    auth::accounts::store::Account
);
paged!(
    system_ops::media_tools::MediaListOutput,
    providers,
    media::MediaProvider
);
paged!(
    system_ops::notify_tools::NotifyListOutput,
    notifications,
    system_ops::notify_tools::NotificationView
);
paged!(
    system_plugins::plugin_manager::PluginListOutput,
    plugins,
    system_plugins::plugin_manager::PluginListRow
);
paged!(
    system_storage::replication::StorageReplicationListOutput,
    endpoints,
    system_storage::replication::EndpointEntry
);

pub(crate) use contract::api::NoFilter;

#[must_use]
pub(crate) fn is_admin(ctx: &ToolCtx) -> bool {
    ctx.caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, "admin"))
}

pub(crate) fn not_built<T>(operation: &str, issue: u32, why: &str) -> anyhow::Result<T> {
    Err(OrcaError::new(
        ErrorKind::Unavailable,
        format!("{operation} is not built yet: {why} Tracked in {ISSUES}{issue}"),
    )
    .with_code(contract::ErrorCode::ViewNotImplemented)
    .into())
}

#[must_use]
pub(crate) fn v7(raw: &str) -> Option<Uuid> {
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| id.get_version_num() == 7)
}

#[must_use]
pub(crate) fn subject(kind: RefKind, raw_id: &str, name: &str) -> Option<Ref> {
    v7(raw_id).map(|id| Ref {
        id,
        kind,
        name: name.to_owned(),
    })
}

pub(crate) type Member = mesh::MeshInstance;

#[derive::orca_struct(serialize_only, no_schema, copy, verbatim)]
struct Instances {
    instances: bool,
}

pub(crate) async fn roster(ctx: &ToolCtx) -> anyhow::Result<Vec<Member>> {
    let out: mesh::MeshInstancesOutput =
        fetch("system.list", &Instances { instances: true }, ctx).await?;
    Ok(out.members)
}

#[must_use]
pub(crate) fn system_ref(roster: &[Member], id_or_name: &str) -> Option<Ref> {
    roster
        .iter()
        .find(|m| m.id == id_or_name || m.label == id_or_name)
        .and_then(|m| subject(RefKind::System, &m.id, &m.label))
}

#[must_use]
pub(crate) fn is_local(m: &Member) -> bool {
    m.role == "local"
}

pub(crate) fn claim_key(claim: &orca_inventory::ClaimNode) -> &str {
    claim
        .identity
        .id()
        .map_or(claim.label.as_str(), |id| id.as_str())
}
