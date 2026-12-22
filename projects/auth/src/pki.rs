//! orca PKI — flat surface (`pki.{create, list}`). `create` handles both CA
//! initialization and plugin cert issuance via `kind`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use derive_tool::orca_tool;
use std::path::PathBuf;
use utils::pki::{self as sdk_pki, Capability};

fn pki_dir() -> PathBuf {
    // Canonical resolver (honors $ORCA_HOME); was dirs::home_dir() which ignored it.
    contract::config::pki_dir().unwrap_or_default()
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PkiKind {
    #[default]
    Ca,
    Cert,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PkiCertEntry {
    pub plugin_id: String,
    pub cert_path: String,
}

#[derive::snake_aliases]
#[derive::orca_struct(args)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
#[derive(Debug)]
pub struct PkiCreateArgs {
    #[arg(long, default_value = "ca")]
    #[orca(
        description = "`ca` (default) initializes the orca CA + server cert; `cert` issues a plugin cert."
    )]
    pub kind: PkiKind,
    #[arg(long)]
    #[orca(description = "(cert) Plugin id to issue for.")]
    pub plugin_id: Option<String>,
    #[arg(long, default_value = "general")]
    #[orca(description = "(cert) `general` (default) or `sensitive`.")]
    pub capability: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct PkiCreateOutput {
    // CA fields
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ca_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub server_cert_path: String,
    #[schemars(
        description = "Did this call create new material (false when the CA already existed)."
    )]
    pub created: bool,

    // Cert fields
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plugin_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub capability: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cert_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_path: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct PkiListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PkiListOutput {
    pub certs: Vec<PkiCertEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "5c65615a-7240-7e13-9019-4c3bd4369578",
    domain = "pki",
    verb = "create",
    data_mutation = false,
    description = "[MUTATES STATE] Initialize orca PKI (CA + server cert) or issue a plugin cert. `kind=ca` is safe to re-run; `kind=cert` requires `plugin_id`."
)]
fn pki_create(
    PkiCreateArgs {
        kind,
        plugin_id,
        capability,
    }: PkiCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<PkiCreateOutput> {
    let dir = pki_dir();
    let mut out = PkiCreateOutput::default();
    match kind {
        PkiKind::Ca => {
            let ca_path = sdk_pki::ca_cert_path(&dir);
            let server_cert_path = sdk_pki::server_cert_path(&dir);
            let existed = ca_path.exists();
            sdk_pki::init(&dir)?;
            out.ca_path = ca_path.display().to_string();
            out.server_cert_path = server_cert_path.display().to_string();
            out.created = !existed;
        }
        PkiKind::Cert => {
            let plugin_id = plugin_id
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("plugin_id required for kind=cert"))?;
            let cap_str = capability.as_deref().unwrap_or("general");
            let cap: Capability = cap_str.parse()?;
            let _bundle = sdk_pki::issue(&dir, plugin_id, cap)?;
            plugin_id.clone_into(&mut out.plugin_id);
            out.capability = cap.as_str().into();
            out.cert_path = sdk_pki::plugin_cert_path(&dir, plugin_id)
                .display()
                .to_string();
            out.key_path = sdk_pki::plugin_key_path(&dir, plugin_id)
                .display()
                .to_string();
            out.created = true;
        }
    }
    Ok(out)
}

#[orca_tool(
    id = "b82a1ad4-9ba2-776b-ab54-98c059ccae54",
    domain = "pki",
    verb = "list",
    description = "List all issued plugin certs."
)]
fn pki_list(args: PkiListArgs, _ctx: &contract::ToolCtx) -> PkiListOutput {
    let dir = pki_dir();
    let mut ids = sdk_pki::list_plugins(&dir);
    ids.sort();
    let certs: Vec<PkiCertEntry> = ids
        .into_iter()
        .map(|id| PkiCertEntry {
            cert_path: sdk_pki::plugin_cert_path(&dir, &id).display().to_string(),
            plugin_id: id,
        })
        .collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(certs, &params);
    PkiListOutput {
        certs: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    }
}
