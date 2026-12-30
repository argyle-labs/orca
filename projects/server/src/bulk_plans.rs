use anyhow::Result;
use contract::resource::BulkPlanRecord;
use tool_registry::resource::BulkPlanStore;
use utils::BoxFuture;

fn save(plan: BulkPlanRecord) -> BoxFuture<'static, Result<()>> {
    let now_ms = utils::time::now_millis_since_epoch();
    Box::pin(
        db::pool::Db::process().write_async(move |conn| db::bulk_plans::save(conn, &plan, now_ms)),
    )
}

type Lookup = fn(&db::Conn, &str, &str, &str, i64) -> Result<Option<BulkPlanRecord>>;

fn lookup(
    find: Lookup,
    id: String,
    resource: &'static str,
    owner: String,
) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
    let now_ms = utils::time::now_millis_since_epoch();
    Box::pin(
        db::pool::Db::process().write_async(move |conn| find(conn, &id, resource, &owner, now_ms)),
    )
}

fn take(
    id: String,
    resource: &'static str,
    owner: String,
) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
    lookup(db::bulk_plans::take, id, resource, owner)
}

fn peek(
    id: String,
    resource: &'static str,
    owner: String,
) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
    lookup(db::bulk_plans::peek, id, resource, owner)
}

inventory::submit! {
    BulkPlanStore { save, take, peek }
}
