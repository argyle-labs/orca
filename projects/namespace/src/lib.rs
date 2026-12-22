use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod manager;
mod native;
pub mod profile_creds;
pub mod profiles;

pub use manager::{Access, Credential, Grant, Namespace, NamespaceEdit, NamespaceManager, Role};

// ── Shared rows ─────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceSummary {
    pub id: String,
    pub name: String,
    pub owner_user_id: String,
    pub is_active: bool,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceDetail {
    pub id: String,
    pub name: String,
    pub owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub root: String,
    #[schemars(description = "`owner` | `collaborator` | `viewer`")]
    pub access: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceListReport {
    pub namespaces: Vec<NamespaceSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceMutationResult {
    pub id: String,
    pub name: String,
    pub changed: bool,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceShareEntry {
    pub user_id: String,
    #[schemars(description = "`viewer` | `collaborator`")]
    pub role: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceSharesReport {
    pub namespace_id: String,
    pub shares: Vec<NamespaceShareEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

// ── Args ────────────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NamespaceListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceShowArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Namespace id or name. Omit to show the active namespace.")]
    #[arg(help = "Namespace id or name. Omit to show the active namespace.")]
    pub spec: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceCreateArgs {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceSpecArgs {
    #[schemars(description = "Namespace id or name.")]
    #[arg(help = "Namespace id or name")]
    pub spec: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct NamespaceAccessListArgs {
    #[orca(description = "Namespace id or name.")]
    pub spec: String,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceShareArgs {
    pub spec: String,
    pub user: String,
    #[schemars(description = "`viewer` | `collaborator`")]
    #[arg(help = "`viewer` | `collaborator`")]
    pub role: String,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct NamespaceUnshareArgs {
    pub spec: String,
    pub user: String,
}

// ═══════════════════════════════════════════════════════════════════════════
// Tools — call free fns in `native` directly. No service trait.
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    id = "84f3b634-f3cc-7326-94ad-c7a04accf2f1",
    domain = "namespace",
    verb = "list",
    description = "List all namespaces the current user can access (owned + shared)."
)]
fn namespace_list(
    args: NamespaceListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceListReport> {
    let namespaces = native::list(&ctx.config)?;
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(namespaces, &params);
    Ok(NamespaceListReport {
        namespaces: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    id = "d9d09447-f7a0-753b-ac53-0215cdc20b84",
    domain = "namespace",
    verb = "detail",
    description = "Show details of a namespace (defaults to the active one)."
)]
fn namespace_show(
    args: NamespaceShowArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceDetail> {
    let NamespaceShowArgs { spec } = args;
    native::show(&ctx.config, spec.as_deref())
}

#[orca_tool(
    id = "4301ff86-47ea-797e-957a-f77585f86ead",
    domain = "namespace",
    verb = "create",
    description = "[MUTATES STATE] Create a new namespace owned by the current user."
)]
fn namespace_create(
    args: NamespaceCreateArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceDetail> {
    let NamespaceCreateArgs { name, description } = args;
    native::create(&ctx.config, &name, description.as_deref())
}

#[orca_tool(
    id = "cf4fa389-80b5-7cd5-bc8f-63db84d3501a",
    domain = "namespace",
    verb = "delete",
    description = "[MUTATES STATE] Delete a namespace (owner only)."
)]
fn namespace_delete(
    args: NamespaceSpecArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    let NamespaceSpecArgs { spec } = args;
    native::delete(&ctx.config, &spec)
}

#[orca_tool(
    id = "a7138f6f-3d83-74cd-a19a-0977f165bd04",
    domain = "namespace",
    verb = "use",
    description = "[MUTATES STATE] Set the active namespace for the current user."
)]
fn namespace_use(
    args: NamespaceSpecArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    let NamespaceSpecArgs { spec } = args;
    native::use_namespace(&ctx.config, &spec)
}

#[orca_tool(
    id = "d72c8bea-85d9-7cc2-b1ee-a5da968f9177",
    domain = "namespace.access",
    verb = "create",
    description = "[MUTATES STATE] Grant another user access to a namespace.\n\n`role` is `viewer` (read-only) or `collaborator` (read/write). The word \"share\" is intentionally avoided here because orca reserves `share.*` for filesystem-protocol shares (smb/nfs/s3). Granting another principal access to a namespace is an access-control change, not a share."
)]
fn namespace_access_create(
    args: NamespaceShareArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    let NamespaceShareArgs { spec, user, role } = args;
    native::share(&ctx.config, &spec, &user, &role)
}

#[orca_tool(
    id = "eac732da-fa70-7a01-977e-4c32f2fa4eac",
    domain = "namespace.access",
    verb = "delete",
    description = "[MUTATES STATE] Revoke a user's access to a namespace."
)]
fn namespace_access_delete(
    args: NamespaceUnshareArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    let NamespaceUnshareArgs { spec, user } = args;
    native::unshare(&ctx.config, &spec, &user)
}

#[orca_tool(
    id = "2a7718f4-d09d-7052-9b96-5de587eb35b7",
    domain = "namespace.access",
    verb = "list",
    description = "List the access grants on a namespace (owner only)."
)]
fn namespace_access_list(
    args: NamespaceAccessListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceSharesReport> {
    let (namespace_id, shares) = native::shares(&ctx.config, &args.spec)?;
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(shares, &params);
    Ok(NamespaceSharesReport {
        namespace_id,
        shares: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}
