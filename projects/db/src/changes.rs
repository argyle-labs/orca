use std::cell::RefCell;
use std::collections::BTreeSet;

use tokio::sync::broadcast;

pub use contract::resource::writes::{MERGED, of as changes};

thread_local! {
    static UNCOMMITTED: RefCell<BTreeSet<&'static str>> = const { RefCell::new(BTreeSet::new()) };
}

pub fn notify_write(entity: &'static str) {
    announce(entity);
}

pub(crate) fn announce(entity: &'static str) {
    crate::held::written(entity, entity == MERGED);
    contract::resource::writes::announce(entity);
}

pub(crate) fn written(table: &'static str) {
    if crate::pool::transaction_is_open() {
        UNCOMMITTED.with(|tables| tables.borrow_mut().insert(table));
    } else {
        announce(table);
    }
}

pub(crate) fn settle(committed: bool) {
    let tables = UNCOMMITTED.with(RefCell::take);
    if committed {
        tables.into_iter().for_each(announce);
    }
}

#[must_use]
pub fn subscribe() -> broadcast::Receiver<&'static str> {
    contract::resource::writes::subscribe()
}
