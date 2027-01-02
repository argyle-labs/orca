use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::Connection;
use rusqlite::types::Value;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::quota::{self, QuotaSlot, Space, Victim};
use super::{StoreResult, Stored};

#[derive(Debug)]
struct ReadCache {
    rows: HashMap<QuotaSlot, Vec<Value>>,
    epochs: HashMap<&'static str, u64>,
    feed: Receiver<&'static str>,
}

impl ReadCache {
    fn drop_table(&mut self, table: Option<&str>) {
        let gone: Vec<QuotaSlot> = self
            .rows
            .keys()
            .filter(|slot| table.is_none_or(|t| slot.table == t))
            .cloned()
            .collect();
        for slot in &gone {
            self.rows.remove(slot);
        }
        quota::release_all(&gone);
        if table.is_none() {
            self.epochs.values_mut().for_each(|e| *e += 1);
        }
    }

    fn drain(&mut self) {
        loop {
            match self.feed.try_recv() {
                Ok(crate::changes::MERGED) | Err(TryRecvError::Lagged(_)) => self.drop_table(None),
                Ok(table) => {
                    self.drop_table(Some(table));
                    *self.epochs.entry(table).or_default() += 1;
                }
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        for victim in quota::expired_cache() {
            self.rows.remove(&victim.slot);
        }
    }

    fn epoch(&self, table: &'static str) -> u64 {
        self.epochs.get(table).copied().unwrap_or(0)
    }
}

fn cache() -> &'static Mutex<ReadCache> {
    static CACHE: OnceLock<Mutex<ReadCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ReadCache {
            rows: HashMap::new(),
            epochs: HashMap::new(),
            feed: crate::changes::subscribe(),
        })
    })
}

pub(crate) fn rehydrate<T: Stored>(values: &[Value]) -> StoreResult<T> {
    thread_local! {
        static CONN: RefCell<Option<Connection>> = const { RefCell::new(None) };
    }
    CONN.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            *cell = Some(Connection::open_in_memory()?);
        }
        let conn = cell.as_ref().ok_or(super::StoreError::NotFound)?;
        Ok(crate::consistent::row_of::<T>(conn, values)?)
    })
}

pub(crate) fn read_through<T: Stored>(
    key: &[Value],
    fetch: impl FnOnce() -> StoreResult<Option<T>>,
) -> StoreResult<Option<T>> {
    let slot = QuotaSlot::of(Space::Cache, T::TABLE, key);
    let (hit, epoch) = {
        let mut cache = cache().lock();
        cache.drain();
        (cache.rows.get(&slot).cloned(), cache.epoch(T::TABLE))
    };
    if let Some(values) = hit {
        quota::touch_slot(&slot);
        return rehydrate::<T>(&values).map(Some);
    }
    let row = fetch()?;
    if let Some(row) = &row {
        let values = row.written()?;
        let victims = quota::charge_cache(
            &slot,
            quota::Keep {
                key: key.to_vec(),
                key_cols: T::KEY,
                bytes: quota::weight(&values),
                quota: T::QUOTA,
            },
        );
        let mut cache = cache().lock();
        for victim in victims {
            cache.rows.remove(&victim.slot);
        }
        cache.drain();
        if cache.epoch(T::TABLE) == epoch {
            cache.rows.insert(slot, values);
        } else {
            quota::release_all(std::slice::from_ref(&slot));
        }
        drop(cache);
    }
    Ok(row)
}

pub(crate) fn forget(victims: &[Victim]) {
    if victims.is_empty() {
        return;
    }
    let mut cache = cache().lock();
    for victim in victims {
        cache.rows.remove(&victim.slot);
    }
}

#[cfg(test)]
pub(crate) fn cached(table: &'static str, key: &[Value]) -> bool {
    cache()
        .lock()
        .rows
        .contains_key(&QuotaSlot::of(Space::Cache, table, key))
}
