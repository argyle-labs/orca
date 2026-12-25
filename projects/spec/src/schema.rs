//! `schema.*` + `schema.view.*` tools. Schema databases (MySQL/Postgres/SQLite)
//! are first-class objects registered in orca.db that assign to a namespace.

use derive_tool::orca_tool;

use db_remote::types::{
    AddSchemaArgs, GetSchemaArgs, GetSchemaOutput, ListSchemasArgs, ListSchemasOutput,
    RemoveSchemaArgs, SchemaDbEntry, SchemaMutationResult,
};
use db_remote::view;

#[orca_tool(
    id = "be47e1d7-6f46-7df0-a239-6910f2e8d445",
    domain = "schema",
    verb = "list",
    description = "List the registered schema databases."
)]
async fn list_schemas(
    args: ListSchemasArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ListSchemasOutput> {
    let mut schemas: Vec<SchemaDbEntry> = db::pool::Db::process()
        .read_async(db::schema_databases::list)
        .await?
        .into_iter()
        .map(|d| SchemaDbEntry {
            name: d.name,
            driver: d.driver,
            host: d.host,
            port: d.port,
            user: d.user,
            database: d.database,
            container: d.container,
            domains_file: d.domains_file,
            enabled: d.enabled,
            tls: d.tls,
        })
        .collect();
    schemas.sort_by(|a, b| a.name.cmp(&b.name));
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(schemas, &params);
    Ok(ListSchemasOutput {
        schemas: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    id = "8cf22e48-cb03-7cec-a107-6ceff591da69",
    domain = "schema",
    verb = "create",
    role = "admin",
    description = "[MUTATES STATE] Add or update a schema database in orca.db. Use container OR host/port, not both. `tls` defaults to `verify`; `disabled` sends credentials in plaintext."
)]
async fn add_schema(
    args: AddSchemaArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SchemaMutationResult> {
    let tls = args.tls.unwrap_or_default();
    if tls.is_disabled() {
        tracing::warn!(name = %args.name, "schema database registered with TLS disabled");
    }
    let row = db::schema_databases::SchemaDbRow {
        name: args.name.clone(),
        driver: "mysql".to_owned(),
        host: args.host,
        port: args.port,
        user: args.user,
        password: args.password,
        database: args.database,
        container: args.container,
        domains_file: args.domains_file,
        enabled: true,
        tls,
    };
    db::pool::Db::process()
        .write_async(move |conn| db::schema_databases::upsert(conn, &row))
        .await?;
    Ok(SchemaMutationResult {
        name: args.name,
        changed: true,
    })
}

#[orca_tool(
    id = "053e1670-e91b-7633-a8b9-9efc706682be",
    domain = "schema",
    verb = "delete",
    description = "[MUTATES STATE] Remove a schema database from orca.db by name."
)]
async fn remove_schema(
    args: RemoveSchemaArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SchemaMutationResult> {
    let name = args.name.clone();
    let changed = db::pool::Db::process()
        .write_async(move |conn| db::schema_databases::remove(conn, &name))
        .await?;
    Ok(SchemaMutationResult {
        name: args.name,
        changed,
    })
}

#[orca_tool(
    id = "7d3256ab-5bbf-7949-8bd7-c642e4ff1028",
    domain = "schema",
    verb = "detail",
    description = "Multi-tab introspection across every configured database. Result is `{ tabs, showTabs, errors?, domains }` — full schema view including the flattened domain list that the old `schema.view.list` returned separately."
)]
async fn schema_detail(
    _args: GetSchemaArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<GetSchemaOutput> {
    view::build_schema_response()
        .await
        .map_err(|e| anyhow::anyhow!(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::OrcaToolDef;

    #[test]
    fn schema_writes_require_admin() {
        assert_eq!(<AddSchema as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<RemoveSchema as OrcaToolDef>::REQUIRED_ROLE, "admin");
    }
}
