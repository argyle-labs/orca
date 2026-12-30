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

fn take(id: String, resource: &'static str) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
    let now_ms = utils::time::now_millis_since_epoch();
    Box::pin(
        db::pool::Db::process()
            .write_async(move |conn| db::bulk_plans::take(conn, &id, resource, now_ms)),
    )
}

inventory::submit! {
    BulkPlanStore { save, take }
}
