use std::collections::HashMap;

use db::schema_databases::DbTls;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDbEntry {
    pub name: String,
    pub driver: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub user: String,
    pub database: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domains_file: Option<String>,
    pub enabled: bool,
    pub tls: DbTls,
}

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[derive(Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ListSchemasArgs {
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
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListSchemasOutput {
    pub schemas: Vec<SchemaDbEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddSchemaArgs {
    pub name: String,
    pub database: String,
    pub user: String,
    #[schemars(extend("x-orca-secret" = true))]
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domains_file: Option<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "TLS for the connection: `verify` (default) checks the server against the public root CAs; `ca_pem` trusts only the CA in the given `file`; `disabled` connects in plaintext. CLI: verify | disabled | file:<path>."
    )]
    pub tls: Option<DbTls>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SchemaMutationResult {
    pub name: String,
    pub changed: bool,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct RemoveSchemaArgs {
    pub name: String,
}

#[derive(Debug, Clone, Copy, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct GetSchemaArgs {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "One row in `tabs[*].tables`.")]
pub struct SchemaTableInfo {
    pub name: String,
    pub comment: String,
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One column entry within `tabs[*].columns[tableName]`. Field names match the HTTP `/api/schema` payload, camelCase like the rest of the surface (`fkTarget`)."
)]
pub struct SchemaColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub nullable: bool,
    pub key: String,
    pub extra: String,
    pub fk_target: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchemaForeignKey {
    pub table: String,
    pub column: String,
    pub ref_table: String,
    pub ref_column: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Domain grouping (loaded from each schema DB's `domainsFile` JSON).")]
pub struct SchemaDomain {
    pub key: String,
    pub label: String,
    pub color: String,
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgroup: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SchemaTab {
    pub title: String,
    pub tables: Vec<SchemaTableInfo>,
    pub columns: HashMap<String, Vec<SchemaColumn>>,
    pub foreign_keys: Vec<SchemaForeignKey>,
    pub domains: Vec<SchemaDomain>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetSchemaOutput {
    pub tabs: Vec<SchemaTab>,
    pub show_tabs: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct GetSchemaDomainsArgs {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct GetSchemaDomainsOutput {
    pub domains: Vec<SchemaDomain>,
}
