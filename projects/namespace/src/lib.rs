//! `namespace` — per-user, shareable workspaces. Each namespace owns
//! filesystem content (`~/.orca/profiles/<id>/`) and metadata in `orca.db`.
//! One user has many namespaces; namespaces can be shared with other users
//! in `viewer` or `collaborator` roles.
//!
//! v1 is single-machine. The data model is federation-ready (UUID ids,
//! set-shaped ACLs, file-granular content) so the mesh sync layer can
//! replicate without re-shaping.
//!
//! No service trait — tools call the free functions in `native` directly
//! per [[feedback_no_indirection]].
//!
//! Moved from `platform::profile` + `platform::profile_native` + `platform::profile_manager`
//! in slice 3 of crate-topology-v2 (2026-05-27).

use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod manager;
mod native;
pub mod profile_creds;
pub mod profiles;

pub use manager::{Access, Namespace, NamespaceManager, Role};

// ── Shared rows ─────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceSummary {
    pub id: String,
    pub name: String,
    pub owner_user_id: String,
    pub is_active: bool,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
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
#[derive(Serialize, Deserialize, JsonSchema)]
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

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct NamespaceMutationResult {
    pub id: String,
    pub name: String,
    pub changed: bool,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NamespaceShareEntry {
    pub user_id: String,
    #[schemars(description = "`viewer` | `collaborator`")]
    pub role: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema)]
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

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceShowArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Namespace id or name. Omit to show the active namespace.")]
    #[arg(help = "Namespace id or name. Omit to show the active namespace.")]
    pub spec: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceCreateArgs {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceSpecArgs {
    #[schemars(description = "Namespace id or name.")]
    #[arg(help = "Namespace id or name")]
    pub spec: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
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

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceShareArgs {
    pub spec: String,
    pub user: String,
    #[schemars(description = "`viewer` | `collaborator`")]
    #[arg(help = "`viewer` | `collaborator`")]
    pub role: String,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceUnshareArgs {
    pub spec: String,
    pub user: String,
}

// ═══════════════════════════════════════════════════════════════════════════
// Tools — call free fns in `native` directly. No service trait.
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    domain = "namespace",
    verb = "list",
    description = "List all namespaces the current user can access (owned + shared)."
)]
async fn namespace_list(
    args: NamespaceListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceListReport> {
    let namespaces = native::list(&ctx.config).await?;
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
    domain = "namespace",
    verb = "detail",
    description = "Show details of a namespace (defaults to the active one)."
)]
async fn namespace_show(
    args: NamespaceShowArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceDetail> {
    native::show(&ctx.config, args.spec.as_deref()).await
}

#[orca_tool(
    domain = "namespace",
    verb = "create",
    description = "[MUTATES STATE] Create a new namespace owned by the current user."
)]
async fn namespace_create(
    args: NamespaceCreateArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceDetail> {
    native::create(&ctx.config, &args.name, args.description.as_deref()).await
}

#[orca_tool(
    domain = "namespace",
    verb = "delete",
    description = "[MUTATES STATE] Delete a namespace (owner only)."
)]
async fn namespace_delete(
    args: NamespaceSpecArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    native::delete(&ctx.config, &args.spec).await
}

#[orca_tool(
    domain = "namespace",
    verb = "use",
    description = "[MUTATES STATE] Set the active namespace for the current user."
)]
async fn namespace_use(
    args: NamespaceSpecArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    native::use_namespace(&ctx.config, &args.spec).await
}

#[orca_tool(
    domain = "namespace.access",
    verb = "create",
    description = "[MUTATES STATE] Grant another user access to a namespace.\n\n`role` is `viewer` (read-only) or `collaborator` (read/write). The word \"share\" is intentionally avoided here because orca reserves `share.*` for filesystem-protocol shares (smb/nfs/s3). Granting another principal access to a namespace is an access-control change, not a share."
)]
async fn namespace_access_create(
    args: NamespaceShareArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    native::share(&ctx.config, &args.spec, &args.user, &args.role).await
}

#[orca_tool(
    domain = "namespace.access",
    verb = "delete",
    description = "[MUTATES STATE] Revoke a user's access to a namespace."
)]
async fn namespace_access_delete(
    args: NamespaceUnshareArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceMutationResult> {
    native::unshare(&ctx.config, &args.spec, &args.user).await
}

#[orca_tool(
    domain = "namespace.access",
    verb = "list",
    description = "List the access grants on a namespace (owner only)."
)]
async fn namespace_access_list(
    args: NamespaceAccessListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<NamespaceSharesReport> {
    let (namespace_id, shares) = native::shares(&ctx.config, &args.spec).await?;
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
