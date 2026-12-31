use std::collections::HashMap;

use db::schema_databases::DbTls;

#[orca::object(omit_empty, no_clone)]
pub struct SchemaDbEntry {
    pub name: String,
    pub driver: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: String,
    pub database: String,
    pub container: Option<String>,
    pub domains_file: Option<String>,
    pub enabled: bool,
    pub tls: DbTls,
}

#[orca::object(verbatim, no_clone)]
pub struct SchemaMutationResult {
    pub name: String,
    pub changed: bool,
}

#[orca::object(verbatim, no_clone, description = "One row in `tabs[*].tables`.")]
pub struct SchemaTableInfo {
    pub name: String,
    pub comment: String,
}

#[orca::object(
    aliases = snake,
    no_clone,
    description = "One column entry within `tabs[*].columns[tableName]`. Field names match the HTTP `/api/schema` payload, camelCase like the rest of the surface (`fkTarget`).",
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

#[orca::object(no_clone)]
pub struct SchemaForeignKey {
    pub table: String,
    pub column: String,
    pub ref_table: String,
    pub ref_column: String,
}

#[orca::object(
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

#[orca::object(no_clone)]
pub struct SchemaTab {
    pub title: String,
    pub tables: Vec<SchemaTableInfo>,
    pub columns: HashMap<String, Vec<SchemaColumn>>,
    pub foreign_keys: Vec<SchemaForeignKey>,
    pub domains: Vec<SchemaDomain>,
}

#[orca::object(no_clone)]
pub struct GetSchemaOutput {
    pub tabs: Vec<SchemaTab>,
    pub show_tabs: bool,
    #[orca(optional)]
    pub errors: Option<Vec<String>>,
}
