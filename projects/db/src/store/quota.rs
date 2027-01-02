use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rusqlite::Connection;
use rusqlite::types::Value;

use super::{StoreResult, Stored};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub cap: usize,
    pub ttl: Option<Duration>,
    pub max_bytes: usize,
}

impl Quota {
    #[must_use]
    pub const fn rows(cap: usize) -> Self {
        Self {
            cap,
            ttl: None,
            max_bytes: 0,
        }
    }

    #[must_use]
    pub const fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = Some(ttl);
        self
    }

    #[must_use]
    pub const fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Space {
    Memory,
    Cache,
}

pub const DEFAULT_BUDGET: usize = 64 * 1024 * 1024;

const ROW_OVERHEAD: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct QuotaSlot {
    pub space: Space,
    pub table: &'static str,
    pub id: String,
}

impl QuotaSlot {
    pub(crate) fn of(space: Space, table: &'static str, key: &[Value]) -> Self {
        Self {
            space,
            table,
            id: id(key),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Victim {
    pub slot: QuotaSlot,
    pub key: Vec<Value>,
    pub key_cols: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaUsage {
    pub table: &'static str,
    pub space: Space,
    pub rows: usize,
    pub bytes: usize,
    pub quota_evictions: u64,
    pub budget_evictions: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pressure {
    pub table: &'static str,
    pub space: Space,
    pub evictions: u64,
}

#[derive(Debug)]
struct HeldBytes {
    used: u64,
    born: u64,
    at: Instant,
    bytes: usize,
    key: Vec<Value>,
}

#[derive(Debug)]
struct Table {
    quota: Quota,
    key_cols: &'static [&'static str],
    by_use: BTreeMap<u64, String>,
    by_birth: BTreeMap<u64, String>,
    usage: QuotaUsage,
}

#[derive(Debug)]
pub(crate) struct Keep {
    pub key: Vec<Value>,
    pub key_cols: &'static [&'static str],
    pub bytes: usize,
    pub quota: Quota,
}

#[derive(Debug)]
pub(crate) enum Charge {
    Kept {
        table: &'static str,
        keep: Keep,
    },
    Dropped {
        table: &'static str,
        key: Vec<Value>,
    },
}

impl Charge {
    pub(crate) fn kept<U: Stored>(row: &U) -> StoreResult<Self> {
        Ok(Self::Kept {
            table: U::TABLE,
            keep: Keep {
                key_cols: U::KEY,
                key: row.key()?,
                bytes: weight(&row.written()?),
                quota: U::QUOTA,
            },
        })
    }

    pub(crate) const fn dropped<U: Stored>(key: Vec<Value>) -> Self {
        Self::Dropped {
            table: U::TABLE,
            key,
        }
    }
}

pub(crate) fn id(key: &[Value]) -> String {
    key.iter()
        .map(|v| format!("{v:?}"))
        .collect::<Vec<_>>()
        .join("\u{1f}")
}

pub(crate) fn weight(values: &[Value]) -> usize {
    values
        .iter()
        .map(|v| match v {
            Value::Null => 1,
            Value::Integer(_) | Value::Real(_) => 8,
            Value::Text(t) => t.len(),
            Value::Blob(b) => b.len(),
        })
        .sum::<usize>()
        + ROW_OVERHEAD
}

#[derive(Debug)]
pub(crate) struct QuotaLedger {
    budget: usize,
    used: usize,
    tick: u64,
    held: HashMap<QuotaSlot, HeldBytes>,
    order: BTreeMap<u64, QuotaSlot>,
    tables: HashMap<(Space, &'static str), Table>,
    deferred: Vec<Victim>,
}

impl QuotaLedger {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            tick: 0,
            held: HashMap::new(),
            order: BTreeMap::new(),
            tables: HashMap::new(),
            deferred: Vec::new(),
        }
    }

    const fn next(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    fn remove(&mut self, slot: &QuotaSlot) -> Option<Victim> {
        let held = self.held.remove(slot)?;
        self.order.remove(&held.used);
        self.used = self.used.saturating_sub(held.bytes);
        let table = self.tables.get_mut(&(slot.space, slot.table))?;
        table.by_use.remove(&held.used);
        table.by_birth.remove(&held.born);
        table.usage.rows = table.usage.rows.saturating_sub(1);
        table.usage.bytes = table.usage.bytes.saturating_sub(held.bytes);
        Some(Victim {
            slot: slot.clone(),
            key: held.key,
            key_cols: table.key_cols,
        })
    }

    pub(crate) fn charge(&mut self, slot: &QuotaSlot, keep: Keep, now: Instant) -> Vec<Victim> {
        let Keep {
            key,
            key_cols,
            bytes,
            quota,
        } = keep;
        self.remove(slot);
        let tick = self.next();
        let table = self
            .tables
            .entry((slot.space, slot.table))
            .or_insert_with(|| Table {
                quota,
                key_cols,
                by_use: BTreeMap::new(),
                by_birth: BTreeMap::new(),
                usage: QuotaUsage {
                    table: slot.table,
                    space: slot.space,
                    rows: 0,
                    bytes: 0,
                    quota_evictions: 0,
                    budget_evictions: 0,
                },
            });
        table.quota = quota;
        table.by_use.insert(tick, slot.id.clone());
        table.by_birth.insert(tick, slot.id.clone());
        table.usage.rows += 1;
        table.usage.bytes += bytes;
        self.order.insert(tick, slot.clone());
        self.used += bytes;
        self.held.insert(
            slot.clone(),
            HeldBytes {
                used: tick,
                born: tick,
                at: now,
                bytes,
                key,
            },
        );
        let mut victims = self.over_quota(slot);
        victims.extend(self.over_budget(slot));
        victims
    }

    fn over_quota(&mut self, keep: &QuotaSlot) -> Vec<Victim> {
        let mut victims = Vec::new();
        while let Some(table) = self.tables.get(&(keep.space, keep.table)) {
            let Quota { cap, max_bytes, .. } = table.quota;
            let usage = &table.usage;
            let over = (cap > 0 && usage.rows > cap)
                || (max_bytes > 0 && usage.bytes > max_bytes && usage.rows > 1);
            let oldest = table.by_use.values().find(|id| **id != keep.id).cloned();
            let (true, Some(id)) = (over, oldest) else {
                break;
            };
            let slot = QuotaSlot {
                space: keep.space,
                table: keep.table,
                id,
            };
            if let Some(victim) = self.remove(&slot) {
                self.counted(&slot, false);
                victims.push(victim);
            }
        }
        victims
    }

    fn over_budget(&mut self, keep: &QuotaSlot) -> Vec<Victim> {
        let mut victims = Vec::new();
        while self.used > self.budget {
            let Some(slot) = self.order.values().find(|slot| *slot != keep).cloned() else {
                break;
            };
            if let Some(victim) = self.remove(&slot) {
                self.counted(&slot, true);
                victims.push(victim);
            }
        }
        victims
    }

    fn counted(&mut self, slot: &QuotaSlot, budget: bool) {
        if let Some(table) = self.tables.get_mut(&(slot.space, slot.table)) {
            if budget {
                table.usage.budget_evictions += 1;
            } else {
                table.usage.quota_evictions += 1;
            }
        }
    }

    pub(crate) fn release(&mut self, slot: &QuotaSlot) {
        self.remove(slot);
    }

    pub(crate) fn touch(&mut self, slot: &QuotaSlot) {
        let tick = self.next();
        let Some(held) = self.held.get_mut(slot) else {
            return;
        };
        let was = std::mem::replace(&mut held.used, tick);
        self.order.remove(&was);
        self.order.insert(tick, slot.clone());
        if let Some(table) = self.tables.get_mut(&(slot.space, slot.table)) {
            table.by_use.remove(&was);
            table.by_use.insert(tick, slot.id.clone());
        }
    }

    pub(crate) fn expired(&mut self, space: Space, now: Instant) -> Vec<Victim> {
        let mut doomed = Vec::new();
        for ((at_space, name), table) in &self.tables {
            let (true, Some(ttl)) = (*at_space == space, table.quota.ttl) else {
                continue;
            };
            for id in table.by_birth.values() {
                let slot = QuotaSlot {
                    space,
                    table: name,
                    id: id.clone(),
                };
                match self.held.get(&slot) {
                    Some(held) if now.saturating_duration_since(held.at) >= ttl => {
                        doomed.push(slot);
                    }
                    _ => break,
                }
            }
        }
        doomed.iter().filter_map(|slot| self.remove(slot)).collect()
    }

    pub(crate) fn usage(&self) -> Vec<QuotaUsage> {
        let mut all: Vec<QuotaUsage> = self.tables.values().map(|t| t.usage).collect();
        all.sort_by(|a, b| (a.space, a.table).cmp(&(b.space, b.table)));
        all
    }

    pub(crate) fn pressure(&self, at_least: u64) -> Vec<Pressure> {
        self.usage()
            .into_iter()
            .filter(|u| u.budget_evictions >= at_least)
            .map(|u| Pressure {
                table: u.table,
                space: u.space,
                evictions: u.budget_evictions,
            })
            .collect()
    }
}

fn ledger() -> &'static Mutex<QuotaLedger> {
    static LEDGER: OnceLock<Mutex<QuotaLedger>> = OnceLock::new();
    LEDGER.get_or_init(|| Mutex::new(QuotaLedger::new(DEFAULT_BUDGET)))
}

pub fn set_budget(bytes: usize) {
    ledger().lock().budget = bytes;
}

#[must_use]
pub fn usage() -> Vec<QuotaUsage> {
    ledger().lock().usage()
}

#[must_use]
pub fn pressure(at_least: u64) -> Vec<Pressure> {
    ledger().lock().pressure(at_least)
}

pub(crate) fn touch(space: Space, table: &'static str, key: &[Value]) {
    ledger().lock().touch(&QuotaSlot::of(space, table, key));
}

pub(crate) fn touch_slot(slot: &QuotaSlot) {
    ledger().lock().touch(slot);
}

pub(crate) fn release_all(slots: &[QuotaSlot]) {
    let mut ledger = ledger().lock();
    for slot in slots {
        ledger.release(slot);
    }
}

pub(crate) fn due() -> Vec<Victim> {
    let mut ledger = ledger().lock();
    let mut victims = std::mem::take(&mut ledger.deferred);
    victims.extend(ledger.expired(Space::Memory, Instant::now()));
    victims
}

pub(crate) fn expired_cache() -> Vec<Victim> {
    ledger().lock().expired(Space::Cache, Instant::now())
}

pub(crate) fn charge_cache(slot: &QuotaSlot, keep: Keep) -> Vec<Victim> {
    let mut ledger = ledger().lock();
    let (memory, cache): (Vec<Victim>, Vec<Victim>) = ledger
        .charge(slot, keep, Instant::now())
        .into_iter()
        .partition(|v| v.slot.space == Space::Memory);
    ledger.deferred.extend(memory);
    cache
}

pub(crate) fn settle(conn: &Connection, charges: Vec<Charge>) {
    let now = Instant::now();
    let victims: Vec<Victim> = {
        let mut ledger = ledger().lock();
        let mut victims = Vec::new();
        for charge in charges {
            match charge {
                Charge::Kept { table, keep } => {
                    let slot = QuotaSlot::of(Space::Memory, table, &keep.key);
                    victims.extend(ledger.charge(&slot, keep, now));
                }
                Charge::Dropped { table, key } => {
                    ledger.release(&QuotaSlot::of(Space::Memory, table, &key));
                }
            }
        }
        victims
    };
    evict_in_memory(conn, victims);
}

pub(crate) fn evict_in_memory(conn: &Connection, victims: Vec<Victim>) {
    let (memory, cache): (Vec<Victim>, Vec<Victim>) = victims
        .into_iter()
        .partition(|v| v.slot.space == Space::Memory);
    for victim in memory {
        let clause = victim
            .key_cols
            .iter()
            .enumerate()
            .map(|(i, column)| format!("{column} IS ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!("DELETE FROM {} WHERE {clause}", victim.slot.table);
        if let Err(e) = conn.execute(&sql, rusqlite::params_from_iter(&victim.key)) {
            tracing::warn!(table = victim.slot.table, error = %e, "evicting an in-memory row failed");
        }
        crate::changes::announce(victim.slot.table);
    }
    super::cache::forget(&cache);
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use rusqlite::types::Value;

    use super::{Keep, Quota, QuotaLedger, QuotaSlot, Space};

    fn slot(table: &'static str, n: i64) -> (QuotaSlot, Vec<Value>) {
        let key = vec![Value::Integer(n)];
        (QuotaSlot::of(Space::Memory, table, &key), key)
    }

    fn put(
        ledger: &mut QuotaLedger,
        (table, n): (&'static str, i64),
        bytes: usize,
        quota: Quota,
        now: Instant,
    ) -> Vec<i64> {
        let (slot, key) = slot(table, n);
        let keep = Keep {
            key,
            key_cols: &["id"],
            bytes,
            quota,
        };
        ledger
            .charge(&slot, keep, now)
            .into_iter()
            .filter_map(|v| match v.key.first() {
                Some(Value::Integer(i)) => Some(*i),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_type_cap_evicts_its_least_recently_used_row() {
        let now = Instant::now();
        let mut ledger = QuotaLedger::new(usize::MAX);
        let cap = Quota::rows(2);
        assert!(put(&mut ledger, ("a", 1), 10, cap, now).is_empty());
        assert!(put(&mut ledger, ("a", 2), 10, cap, now).is_empty());
        ledger.touch(&slot("a", 1).0);
        assert_eq!(put(&mut ledger, ("a", 3), 10, cap, now), [2]);
        assert_eq!(ledger.usage()[0].quota_evictions, 1);
    }

    #[test]
    fn max_bytes_bounds_a_type() {
        let now = Instant::now();
        let mut ledger = QuotaLedger::new(usize::MAX);
        let quota = Quota::rows(0).max_bytes(25);
        put(&mut ledger, ("a", 1), 10, quota, now);
        put(&mut ledger, ("a", 2), 10, quota, now);
        assert_eq!(put(&mut ledger, ("a", 3), 10, quota, now), [1]);
    }

    #[test]
    fn the_budget_evicts_lru_across_types_and_reports_pressure() {
        let now = Instant::now();
        let mut ledger = QuotaLedger::new(30);
        let open = Quota::rows(0);
        put(&mut ledger, ("a", 1), 10, open, now);
        put(&mut ledger, ("b", 1), 10, open, now);
        put(&mut ledger, ("a", 2), 10, open, now);
        assert_eq!(put(&mut ledger, ("b", 2), 10, open, now), [1]);
        assert_eq!(put(&mut ledger, ("b", 3), 10, open, now), [1]);
        let pressure = ledger.pressure(1);
        assert_eq!(pressure.len(), 2);
        assert!(ledger.pressure(2).is_empty());
    }

    #[test]
    fn rows_past_their_ttl_expire() {
        let now = Instant::now();
        let mut ledger = QuotaLedger::new(usize::MAX);
        let quota = Quota::rows(0).ttl(Duration::from_secs(5));
        put(&mut ledger, ("a", 1), 10, quota, now);
        put(
            &mut ledger,
            ("a", 2),
            10,
            quota,
            now + Duration::from_secs(3),
        );
        assert!(
            ledger
                .expired(Space::Memory, now + Duration::from_secs(4))
                .is_empty()
        );
        let gone = ledger.expired(Space::Memory, now + Duration::from_secs(6));
        assert_eq!(gone.len(), 1);
        assert_eq!(ledger.usage()[0].rows, 1);
    }
}
