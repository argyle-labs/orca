use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::Result;
use utils::sync::LockExt;

const MAX_HELD: usize = 256;

type HeldScope = (Option<PathBuf>, &'static str);
type Rows = Arc<dyn Any + Send + Sync>;
type HeldTables = HashMap<HeldScope, (Version, Rows)>;

static EPOCH: AtomicU64 = AtomicU64::new(0);
static GENERATIONS: LazyLock<Mutex<HashMap<&'static str, u64>>> = LazyLock::new(Mutex::default);
static HELD: LazyLock<Mutex<HeldTables>> = LazyLock::new(Mutex::default);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Version {
    epoch: u64,
    table: u64,
}

fn version(table: &'static str) -> Version {
    Version {
        epoch: EPOCH.load(Ordering::Acquire),
        table: GENERATIONS.locked().get(table).copied().unwrap_or_default(),
    }
}

pub(crate) fn written(entity: &'static str, merged: bool) {
    if merged {
        EPOCH.fetch_add(1, Ordering::AcqRel);
    } else {
        *GENERATIONS.locked().entry(entity).or_default() += 1;
    }
}

pub(crate) fn rows<R: Clone + Send + Sync + 'static>(
    table: &'static str,
    load: impl FnOnce() -> Result<Vec<R>>,
) -> Result<Arc<[R]>> {
    let scope = (crate::db_path_override_snapshot(), table);
    let current = version(table);
    let held = HELD
        .locked()
        .get(&scope)
        .filter(|(at, _)| *at == current)
        .map(|(_, rows)| Arc::clone(rows));
    if let Some(rows) = held.and_then(|rows| rows.downcast::<Arc<[R]>>().ok()) {
        return Ok(Arc::clone(&rows));
    }
    let rows: Arc<[R]> = load()?.into();
    if version(table) == current {
        let mut held = HELD.locked();
        if held.len() >= MAX_HELD {
            held.clear();
        }
        let stored: Rows = Arc::new(Arc::clone(&rows));
        held.insert(scope, (current, stored));
    }
    Ok(rows)
}
