use std::collections::HashMap;

use db::schema_databases::DbTls;

#[derive::orca_struct(no_clone)]
pub struct SchemaDbEntry {
    pub name: String,
    pub driver: String,
    #[orca(skip_if_none)]
    pub host: Option<String>,
    #[orca(skip_if_none)]
    pub port: Option<u16>,
    pub user: String,
    pub database: String,
    #[orca(skip_if_none)]
    pub container: Option<String>,
    #[orca(skip_if_none)]
    pub domains_file: Option<String>,
    pub enabled: bool,
    pub tls: DbTls,
}

#[derive::orca_struct(args, no_clone, crate = ::macro_runtime)]
#[orca(default)]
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
#[derive::orca_struct(no_clone)]
pub struct ListSchemasOutput {
    pub schemas: Vec<SchemaDbEntry>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct AddSchemaArgs {
    pub name: String,
    pub database: String,
    pub user: String,
    #[schemars(extend("x-orca-secret" = true))]
    pub password: String,
    #[orca(optional)]
    pub container: Option<String>,
    #[orca(optional)]
    pub host: Option<String>,
    #[orca(optional)]
    pub port: Option<u16>,
    #[orca(optional)]
    pub domains_file: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "TLS for the connection: `verify` (default) checks the server against the public root CAs; `ca_pem` trusts only the CA in the given `file`; `disabled` connects in plaintext. CLI: verify | disabled | file:<path>."
    )]
    pub tls: Option<DbTls>,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct SchemaMutationResult {
    pub name: String,
    pub changed: bool,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct RemoveSchemaArgs {
    pub name: String,
}

#[derive::orca_struct(args, copy, verbatim, no_default)]
pub struct GetSchemaArgs {}

#[derive::orca_struct(verbatim, no_clone, description = "One row in `tabs[*].tables`.")]
pub struct SchemaTableInfo {
    pub name: String,
    pub comment: String,
}

#[derive::snake_aliases]
#[derive::orca_struct(
    no_clone,
    description = "One column entry within `tabs[*].columns[tableName]`. Field names match the HTTP `/api/schema` payload, camelCase like the rest of the surface (`fkTarget`)."
)]
pub struct SchemaColumn {
    pub name: String,
    #[orca(rename = "type")]
    pub type_name: String,
    pub nullable: bool,
    pub key: String,
    pub extra: String,
    pub fk_target: Option<String>,
}

#[derive::orca_struct(no_clone)]
pub struct SchemaForeignKey {
    pub table: String,
    pub column: String,
    pub ref_table: String,
    pub ref_column: String,
}

#[derive::orca_struct(
    verbatim,
    no_clone,
    description = "Domain grouping (loaded from each schema DB's `domainsFile` JSON)."
)]
pub struct SchemaDomain {
    pub key: String,
    pub label: String,
    pub color: String,
    pub tables: Vec<String>,
    #[orca(optional)]
    pub group: Option<String>,
    #[orca(optional)]
    pub subgroup: Option<String>,
}

#[derive::orca_struct(no_clone)]
pub struct SchemaTab {
    pub title: String,
    pub tables: Vec<SchemaTableInfo>,
    pub columns: HashMap<String, Vec<SchemaColumn>>,
    pub foreign_keys: Vec<SchemaForeignKey>,
    pub domains: Vec<SchemaDomain>,
}

#[derive::orca_struct(no_clone)]
pub struct GetSchemaOutput {
    pub tabs: Vec<SchemaTab>,
    pub show_tabs: bool,
    #[orca(optional)]
    pub errors: Option<Vec<String>>,
}

#[derive::orca_struct(args, copy, verbatim, no_default)]
pub struct GetSchemaDomainsArgs {}

#[derive::orca_struct(verbatim, no_clone)]
pub struct GetSchemaDomainsOutput {
    pub domains: Vec<SchemaDomain>,
}
