use ::std::cell::RefCell;
use ::std::collections::BTreeMap;
use ::std::fmt::Debug;
use ::std::sync::{Mutex, OnceLock};
use utils::json::ReplicaJson;
use utils::sync::LockExt;

use ::anyhow::{Context, Result};
use ::rusqlite::Connection;
use ::rusqlite::types::{Value as SqlValue, ValueRef};
use ::serde_json::Map;

pub const MAX_LWW_SKEW_MILLIS: i64 = 300_000;

pub const MAX_BUNDLE_ROWS: usize = 100_000;

const AUDIT_KEY_MAX: usize = 64;

type Pending = BTreeMap<(String, String), (u64, String)>;

thread_local! {
    static MERGE_PEER: RefCell<Option<String>> = const { RefCell::new(None) };
    static PENDING: RefCell<Pending> = const { RefCell::new(BTreeMap::new()) };
}

type RejectionCounts = BTreeMap<(String, String, String), u64>;

static REJECTIONS: Mutex<RejectionCounts> = Mutex::new(BTreeMap::new());

const REJECTION_AUDIT_WINDOW: ::std::time::Duration = ::std::time::Duration::from_mins(5);

type RejectionThrottle = ::utils::time::SharedRepeatThrottle<(String, String, String)>;

static AUDITED: RejectionThrottle = RejectionThrottle::new(REJECTION_AUDIT_WINDOW);

struct PeerGuard {
    prev: Option<String>,
    prev_pending: Pending,
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        let peer = MERGE_PEER.with(|p| p.replace(self.prev.take()));
        let pending = PENDING.with(|p| p.replace(::std::mem::take(&mut self.prev_pending)));
        let peer = peer.unwrap_or_default();
        let now = ::std::time::Instant::now();
        for ((table, reason), (count, sample)) in pending {
            let key = (peer.clone(), table, reason);
            let admitted = AUDITED.admit(key.clone(), count, now);
            let (peer, table, reason) = key;
            if let Some(count) = admitted {
                ::tracing::warn!(target: "audit", peer = %peer, table, reason, count, sample_key = %sample, "replicated rows rejected");
            } else {
                ::tracing::debug!(target: "audit", peer = %peer, table, reason, count, sample_key = %sample, "replicated rows rejected (repeat)");
            }
        }
    }
}

pub fn with_merge_peer<R>(peer: &str, f: impl FnOnce() -> R) -> R {
    let _guard = PeerGuard {
        prev: MERGE_PEER.with(|p| p.replace(Some(peer.to_owned()))),
        prev_pending: PENDING.with(RefCell::take),
    };
    f()
}

#[must_use]
pub fn current_merge_peer() -> Option<String> {
    MERGE_PEER.with(|p| p.borrow().clone())
}

fn truncated_key(key: &dyn Debug) -> String {
    let mut k = format!("{key:?}");
    if k.len() > AUDIT_KEY_MAX {
        let mut end = AUDIT_KEY_MAX;
        while !k.is_char_boundary(end) {
            end -= 1;
        }
        k.truncate(end);
        k.push('…');
    }
    k
}

pub fn audit_reject(table: &str, key: &dyn Debug, reason: &str) {
    let key = truncated_key(key);
    let peer = current_merge_peer();
    {
        let mut counts = REJECTIONS.locked();
        *counts
            .entry((
                peer.clone().unwrap_or_else(|| "unknown".into()),
                table.to_owned(),
                reason.to_owned(),
            ))
            .or_default() += 1;
    }
    if peer.is_none() {
        let audit_key = ("unknown".to_owned(), table.to_owned(), reason.to_owned());
        if let Some(count) = AUDITED.admit(audit_key, 1, ::std::time::Instant::now()) {
            ::tracing::warn!(target: "audit", peer = "unknown", table, key = %key, reason, count, "replicated row rejected");
        } else {
            ::tracing::debug!(target: "audit", peer = "unknown", table, key = %key, reason, "replicated row rejected (repeat)");
        }
        return;
    }
    ::tracing::trace!(target: "audit", peer = peer.as_deref().unwrap_or_default(), table, key = %key, reason, "replicated row rejected");
    PENDING.with(|p| {
        p.borrow_mut()
            .entry((table.to_owned(), reason.to_owned()))
            .or_insert((0, key))
            .0 += 1;
    });
}

pub fn rejection_counts() -> RejectionCounts {
    REJECTIONS.locked().clone()
}

pub type SealCheck = fn(&Connection, &str, &[u8], &str) -> bool;

static SEAL_CHECK: OnceLock<SealCheck> = OnceLock::new();

pub fn install_seal_check(check: SealCheck) {
    SEAL_CHECK.get_or_init(|| check);
}

pub fn seal_message(
    table: &str,
    fields: &[(&str, ReplicaJson)],
    sealed_by: &str,
    sealed_at: &str,
) -> Result<Vec<u8>> {
    Ok(::serde_json::to_vec(&(
        table, fields, sealed_by, sealed_at,
    ))?)
}

#[must_use]
pub fn seal_holds(conn: &Connection, sealed_by: &str, message: &[u8], seal: &str) -> bool {
    SEAL_CHECK
        .get()
        .is_some_and(|check| check(conn, sealed_by, message, seal))
}

#[must_use]
pub fn seal_is_earlier(incoming: (&str, &str), local: (&str, &str)) -> bool {
    match (
        canonical_rfc3339_millis(incoming.0),
        canonical_rfc3339_millis(local.0),
    ) {
        (Some(i), Some(l)) => (i, incoming.1) < (l, local.1),
        _ => false,
    }
}

fn canonical_rfc3339_millis(s: &str) -> Option<i64> {
    let ts = ::utils::time::Timestamp::parse_rfc3339(s).ok()?;
    (ts.to_rfc3339() == s).then(|| ts.unix_millis())
}

fn check_lww_millis(millis: Option<i64>) -> Result<i64, &'static str> {
    match millis {
        None => Err("non-canonical lww"),
        Some(m) if m > ::utils::time::now_millis_since_epoch() + MAX_LWW_SKEW_MILLIS => {
            Err("lww too far in the future")
        }
        Some(m) => Ok(m),
    }
}

pub fn check_incoming_millis(millis: i64) -> Result<i64, &'static str> {
    check_lww_millis(Some(millis))
}

pub fn check_incoming_lww(lww: &str) -> Result<i64, &'static str> {
    check_lww_millis(canonical_rfc3339_millis(lww))
}

#[must_use]
pub fn lww_str_is_newer(incoming: &str, local: &str) -> bool {
    match (
        canonical_rfc3339_millis(incoming),
        ::utils::time::Timestamp::parse_rfc3339(local).map(|t| t.unix_millis()),
    ) {
        (Some(i), Ok(l)) => i > l,
        _ => false,
    }
}

fn check_incoming_lww_json(lww: &ReplicaJson) -> Result<i64, &'static str> {
    match lww {
        ReplicaJson::String(s) => check_incoming_lww(s),
        ReplicaJson::Number(n) => check_lww_millis(n.as_i64()),
        ReplicaJson::Null
        | ReplicaJson::Bool(_)
        | ReplicaJson::Array(_)
        | ReplicaJson::Object(_) => Err("uncomparable lww"),
    }
}

pub fn export_table(
    conn: &Connection,
    table: &str,
    columns: &[&str],
    pk: &str,
) -> Result<ReplicaJson> {
    let cols_csv = columns.join(", ");
    let sql = format!("SELECT {cols_csv} FROM {table} ORDER BY {pk} ASC");
    let mut stmt = conn
        .prepare(&sql)
        .with_context(|| format!("prepare export {table}"))?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut obj = Map::with_capacity(columns.len());
        for (i, col) in columns.iter().enumerate() {
            obj.insert((*col).to_owned(), sql_to_json(row.get_ref(i)?));
        }
        out.push(ReplicaJson::Object(obj));
    }
    Ok(ReplicaJson::Array(out))
}

pub fn merge_table(conn: &Connection, shape: TableShape<'_>, rows: ReplicaJson) -> Result<usize> {
    merge_rows(conn, shape, None, rows)
}

#[derive(Debug, Clone, Copy)]
pub struct TableShape<'a> {
    pub table: &'a str,
    pub columns: &'a [&'a str],
    pub pk: &'a str,
    pub lww: &'a str,
    pub peer_writable: &'a [&'a str],
}

#[derive(Debug)]
pub struct OriginOwned<'a> {
    pub origin: &'a str,
    pub columns: &'a [&'a str],
}

pub type RowCheck = fn(&Map<String, ReplicaJson>) -> Result<(), &'static str>;

pub fn merge_table_origin_owned(
    conn: &Connection,
    shape: TableShape<'_>,
    owned: &OriginOwned<'_>,
    check: RowCheck,
    rows: ReplicaJson,
) -> Result<usize> {
    merge_rows(conn, shape, Some((owned, check)), rows)
}

fn upsert_sql(table: &str, columns: &[&str], pk: &str) -> String {
    let cols_csv = columns.join(", ");
    let placeholders = (1..=columns.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let update_set = columns
        .iter()
        .filter(|c| **c != pk)
        .map(|c| format!("{c} = excluded.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "INSERT INTO {table} ({cols_csv}) VALUES ({placeholders}) ON CONFLICT({pk}) DO UPDATE SET {update_set}"
    )
}

fn merge_rows(
    conn: &Connection,
    shape: TableShape<'_>,
    origin_gate: Option<(&OriginOwned<'_>, RowCheck)>,
    rows: ReplicaJson,
) -> Result<usize> {
    let TableShape {
        table,
        columns,
        pk,
        lww,
        peer_writable,
    } = shape;
    let rows: Vec<ReplicaJson> =
        ::serde_json::from_value(rows).context("merge rows not an array")?;
    let insert_sql = upsert_sql(table, columns, pk);
    let lww_sql = format!("SELECT {lww} FROM {table} WHERE {pk} = ?1");
    let protection = Protection::new(
        table,
        columns,
        &[pk, lww],
        peer_writable,
        &format!("{pk} = ?1"),
    );
    let origin_sql = origin_gate.map(|(owned, _)| {
        format!(
            "SELECT {}, {} FROM {table} WHERE {pk} = ?1",
            owned.origin,
            owned.columns.join(", ")
        )
    });

    let mut merged = 0usize;
    for row in &rows {
        let mut obj = row.as_object().context("merge row not an object")?.clone();
        let incoming_lww = obj
            .get(lww)
            .context("merge row missing lww column")?
            .clone();
        let pk_json = obj.get(pk).context("merge row missing pk column")?.clone();
        if let Err(reason) = check_incoming_lww_json(&incoming_lww) {
            audit_reject(table, &pk_json, reason);
            continue;
        }
        let pk_val = json_to_sql(&pk_json);

        let local_lww: Option<SqlValue> = conn
            .query_row(&lww_sql, [&pk_val], |r| r.get::<_, SqlValue>(0))
            .ok();
        if let Some(local) = local_lww
            && !json_is_newer_than_sql(&incoming_lww, &local)
        {
            continue;
        }
        if let (Some((owned, check)), Some(sql)) = (origin_gate, origin_sql.as_deref()) {
            let verdict = match check(&obj) {
                Ok(()) => enforce_origin(conn, sql, owned, &pk_val, &mut obj)?,
                Err(reason) => Verdict::Reject(reason),
            };
            if let Verdict::Reject(reason) = verdict {
                audit_reject(table, &pk_json, reason);
                continue;
            }
        }
        if !protection.apply(conn, std::slice::from_ref(&pk_val), &pk_json, &mut obj)? {
            continue;
        }

        let vals: Vec<SqlValue> = columns
            .iter()
            .map(|c| json_to_sql(obj.get(*c).unwrap_or(&ReplicaJson::Null)))
            .collect();
        if let Err(e) = conn.execute(&insert_sql, ::rusqlite::params_from_iter(vals.iter())) {
            ::tracing::debug!("[replicate] {table} row write failed: {e}");
            audit_reject(table, &pk_json, "row write failed");
            continue;
        }
        merged += 1;
    }
    Ok(merged)
}

#[derive(Debug, Clone, Copy)]
pub struct NaturalKey<'a> {
    pub columns: &'a [&'a str],
    pub preserve: &'a [&'a str],
}

struct NaturalMerge<'a> {
    shape: TableShape<'a>,
    natural: NaturalKey<'a>,
    target_sql: String,
    protection: Protection<'a>,
    preserve_select_sql: Option<String>,
    preserve_update_sql: Option<String>,
    delete_sql: String,
    insert_sql: String,
}

impl<'a> NaturalMerge<'a> {
    fn new(shape: TableShape<'a>, natural: NaturalKey<'a>) -> Self {
        let TableShape {
            table,
            columns,
            pk,
            lww,
            peer_writable,
        } = shape;
        let cols_csv = columns.join(", ");
        let placeholders = (1..=columns.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let nk_conj = natural
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let target_where = format!("({nk_conj}) OR {pk} = ?{}", natural.columns.len() + 1);
        let preserve = natural.preserve;
        let preserve_select_sql = (!preserve.is_empty()).then(|| {
            format!(
                "SELECT {} FROM {table} WHERE {target_where}",
                preserve.join(", ")
            )
        });
        let preserve_update_sql = (!preserve.is_empty()).then(|| {
            let set = preserve
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{c} = ?{}", i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "UPDATE {table} SET {set} WHERE {pk} = ?{}",
                preserve.len() + 1
            )
        });
        Self {
            shape,
            natural,
            target_sql: format!("SELECT {pk}, {lww} FROM {table} WHERE {target_where}"),
            protection: Protection::new(table, columns, &[lww], peer_writable, &target_where),
            preserve_select_sql,
            preserve_update_sql,
            delete_sql: format!("DELETE FROM {table} WHERE {target_where}"),
            insert_sql: format!("INSERT INTO {table} ({cols_csv}) VALUES ({placeholders})"),
        }
    }

    fn merge_row(&self, conn: &Connection, row: &ReplicaJson) -> Result<bool> {
        let TableShape { table, pk, lww, .. } = self.shape;
        let mut obj = row.as_object().context("merge row not an object")?.clone();
        let incoming_lww = obj
            .get(lww)
            .context("merge row missing lww column")?
            .clone();
        let pk_json = obj.get(pk).context("merge row missing pk column")?.clone();
        let nk_vals: Vec<SqlValue> = self
            .natural
            .columns
            .iter()
            .map(|c| {
                Ok(json_to_sql(
                    obj.get(*c)
                        .context("merge row missing natural-key column")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        if let Err(reason) = check_incoming_lww_json(&incoming_lww) {
            audit_reject(table, &nk_vals, reason);
            return Ok(false);
        }
        let mut target_params = nk_vals.clone();
        target_params.push(json_to_sql(&pk_json));

        let targets: Vec<(SqlValue, SqlValue)> = conn
            .prepare(&self.target_sql)?
            .query_map(::rusqlite::params_from_iter(target_params.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<::rusqlite::Result<_>>()?;
        if targets.len() > 1 {
            audit_reject(table, &nk_vals, "pk and natural key match different rows");
            return Ok(false);
        }

        if let Some((_, local)) = targets.first()
            && !json_is_newer_than_sql(&incoming_lww, local)
        {
            return Ok(false);
        }
        if !self
            .protection
            .apply(conn, &target_params, &nk_vals, &mut obj)?
        {
            return Ok(false);
        }
        self.write_row(conn, &target_params, &nk_vals, &obj)
    }

    fn write_row(
        &self,
        conn: &Connection,
        target_params: &[SqlValue],
        nk_vals: &[SqlValue],
        obj: &Map<String, ReplicaJson>,
    ) -> Result<bool> {
        let TableShape {
            table, columns, pk, ..
        } = self.shape;
        let preserved: Option<Vec<SqlValue>> = self.preserve_select_sql.as_ref().and_then(|sql| {
            conn.query_row(
                sql,
                ::rusqlite::params_from_iter(target_params.iter()),
                |r| {
                    (0..self.natural.preserve.len())
                        .map(|i| r.get::<_, SqlValue>(i))
                        .collect()
                },
            )
            .ok()
        });
        let vals: Vec<SqlValue> = columns
            .iter()
            .map(|c| json_to_sql(obj.get(*c).unwrap_or(&ReplicaJson::Null)))
            .collect();
        let final_pk = json_to_sql(obj.get(pk).unwrap_or(&ReplicaJson::Null));

        conn.execute_batch("SAVEPOINT merge_row")?;
        let written = (|| -> ::rusqlite::Result<()> {
            conn.execute(
                &self.delete_sql,
                ::rusqlite::params_from_iter(target_params.iter()),
            )?;
            conn.execute(&self.insert_sql, ::rusqlite::params_from_iter(vals.iter()))?;
            if let (Some(sql), Some(vals)) = (self.preserve_update_sql.as_ref(), preserved) {
                let params: Vec<SqlValue> = vals.into_iter().chain([final_pk]).collect();
                conn.execute(sql, ::rusqlite::params_from_iter(params.iter()))?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            conn.execute_batch("ROLLBACK TO merge_row; RELEASE merge_row")?;
            ::tracing::debug!("[replicate] {table} row write failed: {e}");
            audit_reject(table, &nk_vals, "row write failed");
            return Ok(false);
        }
        conn.execute_batch("RELEASE merge_row")?;
        Ok(true)
    }
}

pub fn merge_table_natural(
    conn: &Connection,
    shape: TableShape<'_>,
    natural: NaturalKey<'_>,
    rows: ReplicaJson,
) -> Result<usize> {
    let rows: Vec<ReplicaJson> =
        ::serde_json::from_value(rows).context("merge rows not an array")?;
    let merge = NaturalMerge::new(shape, natural);
    let mut merged = 0usize;
    for row in &rows {
        if merge.merge_row(conn, row)? {
            merged += 1;
        }
    }
    Ok(merged)
}

enum Verdict {
    Accept,
    Reject(&'static str),
}

fn enforce_origin(
    conn: &Connection,
    sql: &str,
    owned: &OriginOwned<'_>,
    pk_val: &SqlValue,
    obj: &mut Map<String, ReplicaJson>,
) -> Result<Verdict> {
    let Some(peer) = current_merge_peer() else {
        return Ok(Verdict::Reject("row from an unidentified peer"));
    };
    let local: Option<Vec<ReplicaJson>> = {
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query([pk_val])?;
        match rows.next()? {
            None => None,
            Some(r) => Some(
                (0..=owned.columns.len())
                    .map(|i| r.get_ref(i).map(sql_to_json))
                    .collect::<::rusqlite::Result<_>>()?,
            ),
        }
    };
    let Some(local) = local else {
        return Ok(match obj.get(owned.origin) {
            Some(ReplicaJson::String(origin)) if *origin == peer => Verdict::Accept,
            _ => Verdict::Reject("new row not originated by the sending peer"),
        });
    };
    let (origin, owned_values) = local.split_first().context("origin column selected")?;
    if origin.as_str() != Some(peer.as_str()) {
        let changed = owned
            .columns
            .iter()
            .zip(owned_values)
            .any(|(col, lv)| obj.get(*col).unwrap_or(&ReplicaJson::Null) != lv);
        if changed {
            return Ok(Verdict::Reject(
                "peer change to fields owned by the row's origin",
            ));
        }
    }
    obj.insert(owned.origin.to_owned(), origin.clone());
    Ok(Verdict::Accept)
}

struct Protection<'a> {
    table: &'a str,
    cols: Vec<&'a str>,
    json_writable: Vec<(&'a str, &'a str)>,
    select_sql: Option<String>,
}

impl<'a> Protection<'a> {
    fn new(
        table: &'a str,
        columns: &[&'a str],
        exempt: &[&str],
        peer_writable: &[&'a str],
        where_clause: &str,
    ) -> Self {
        let cols: Vec<&str> = columns
            .iter()
            .copied()
            .filter(|c| !exempt.contains(c) && !peer_writable.contains(c))
            .collect();
        let json_writable = peer_writable
            .iter()
            .filter_map(|w| w.split_once('.'))
            .filter(|(col, _)| cols.contains(col))
            .collect();
        let select_sql = (!cols.is_empty()).then(|| {
            format!(
                "SELECT {} FROM {table} WHERE {where_clause}",
                cols.join(", ")
            )
        });
        Self {
            table,
            cols,
            json_writable,
            select_sql,
        }
    }

    fn apply(
        &self,
        conn: &Connection,
        params: &[SqlValue],
        key: &dyn Debug,
        obj: &mut Map<String, ReplicaJson>,
    ) -> Result<bool> {
        let table = self.table;
        let Some(sql) = self.select_sql.as_deref() else {
            return Ok(true);
        };
        let local: Option<Vec<ReplicaJson>> = {
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query(::rusqlite::params_from_iter(params.iter()))?;
            match rows.next()? {
                None => None,
                Some(r) => Some(
                    (0..self.cols.len())
                        .map(|i| r.get_ref(i).map(sql_to_json))
                        .collect::<::rusqlite::Result<_>>()?,
                ),
            }
        };
        let Some(local) = local else {
            audit_reject(table, key, "new row with protected fields from a peer");
            return Ok(false);
        };
        let mut changed = false;
        for (col, lv) in self.cols.iter().zip(local) {
            let keys: Vec<&str> = self
                .json_writable
                .iter()
                .filter(|(c, _)| c == col)
                .map(|(_, k)| *k)
                .collect();
            let merged = if keys.is_empty() {
                lv
            } else {
                merge_json_keys(&lv, obj.get(*col), &keys)
            };
            if obj.get(*col) != Some(&merged) {
                changed = true;
                obj.insert((*col).to_owned(), merged);
            }
        }
        if changed {
            audit_reject(table, key, "peer change to protected fields dropped");
        }
        Ok(true)
    }
}

fn merge_json_keys(
    local: &ReplicaJson,
    incoming: Option<&ReplicaJson>,
    keys: &[&str],
) -> ReplicaJson {
    let parse = |v: Option<&ReplicaJson>| match v {
        Some(ReplicaJson::String(s)) => ::serde_json::from_str::<Map<String, ReplicaJson>>(s).ok(),
        _ => None,
    };
    let Some(mut out) = parse(Some(local)) else {
        return local.clone();
    };
    let inc = parse(incoming).unwrap_or_default();
    let mut changed = false;
    for k in keys {
        if out.get(*k) != inc.get(*k) {
            changed = true;
            match inc.get(*k) {
                Some(v) => out.insert((*k).to_owned(), v.clone()),
                None => out.remove(*k),
            };
        }
    }
    if changed {
        ReplicaJson::String(ReplicaJson::Object(out).to_string())
    } else {
        local.clone()
    }
}

fn sql_to_json(v: ValueRef<'_>) -> ReplicaJson {
    match v {
        ValueRef::Null => ReplicaJson::Null,
        ValueRef::Integer(i) => ReplicaJson::from(i),
        ValueRef::Real(f) => ReplicaJson::from(f),
        ValueRef::Text(t) => ReplicaJson::from(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => ReplicaJson::from(b.to_vec()),
    }
}

fn json_to_sql(v: &ReplicaJson) -> SqlValue {
    match v {
        ReplicaJson::Null => SqlValue::Null,
        ReplicaJson::Bool(b) => SqlValue::Integer(i64::from(*b)),
        ReplicaJson::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(u64::cast_signed))
            .map_or_else(
                || SqlValue::Real(n.as_f64().unwrap_or(0.0)),
                SqlValue::Integer,
            ),
        ReplicaJson::String(s) => SqlValue::Text(s.clone()),
        ReplicaJson::Array(a) => a
            .iter()
            .map(|e| e.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect::<Option<Vec<u8>>>()
            .map_or_else(|| SqlValue::Text(v.to_string()), SqlValue::Blob),
        ReplicaJson::Object(_) => SqlValue::Text(v.to_string()),
    }
}

fn json_is_newer_than_sql(incoming: &ReplicaJson, local: &SqlValue) -> bool {
    match (incoming, local) {
        (ReplicaJson::String(i), SqlValue::Text(l)) => lww_str_is_newer(i, l),
        (ReplicaJson::Number(i), SqlValue::Integer(l)) => i.as_i64().unwrap_or(i64::MIN) > *l,
        (ReplicaJson::Number(i), SqlValue::Real(l)) => i.as_f64().unwrap_or(f64::MIN) > *l,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape<'a>(
        table: &'a str,
        columns: &'a [&'a str],
        pk: &'a str,
        lww: &'a str,
        peer_writable: &'a [&'a str],
    ) -> TableShape<'a> {
        TableShape {
            table,
            columns,
            pk,
            lww,
            peer_writable,
        }
    }

    fn setup() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE t (name TEXT PRIMARY KEY, val TEXT, enabled INTEGER, updated_at TEXT);",
        )
        .unwrap();
        c
    }

    fn insert(c: &Connection, name: &str, val: &str, updated: &str) {
        c.execute(
            "INSERT INTO t (name, val, enabled, updated_at) VALUES (?1,?2,1,?3)",
            ::rusqlite::params![name, val, updated],
        )
        .unwrap();
    }

    const COLS: &[&str] = &["name", "val", "enabled", "updated_at"];

    #[test]
    fn export_round_trips_rows_ordered_by_pk() {
        let c = setup();
        insert(&c, "b", "two", "2026-01-02T00:00:00Z");
        insert(&c, "a", "one", "2026-01-01T00:00:00Z");
        let v = export_table(&c, "t", COLS, "name").unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["name"], "a");
        assert_eq!(arr[1]["val"], "two");
        assert_eq!(arr[0]["enabled"], 1);
    }

    #[test]
    fn merge_inserts_new_and_lww_updates_but_never_regresses() {
        let dst = setup();
        insert(&dst, "a", "old", "2026-01-01T00:00:00Z");
        insert(&dst, "keep", "fresh", "2026-06-01T00:00:00Z");

        let bundle = ::serde_json::json!([
            {"name":"a","val":"new","enabled":0,"updated_at":"2026-05-01T00:00:00Z"},
            {"name":"new","val":"n","enabled":1,"updated_at":"2026-05-01T00:00:00Z"},
            {"name":"keep","val":"STALE","enabled":1,"updated_at":"2026-02-01T00:00:00Z"},
        ]);
        let n = merge_table(
            &dst,
            shape("t", COLS, "name", "updated_at", &["val", "enabled"]),
            bundle,
        )
        .unwrap();
        assert_eq!(n, 2, "only 'a' (newer) and 'new' (unseen) written");

        let a: String = dst
            .query_row("SELECT val FROM t WHERE name='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(a, "new", "newer peer row applied");
        let keep: String = dst
            .query_row("SELECT val FROM t WHERE name='keep'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            keep, "fresh",
            "fresher local row not regressed by stale peer"
        );
        let new_val: String = dst
            .query_row("SELECT val FROM t WHERE name='new'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(new_val, "n", "unseen peer row inserted");
    }

    #[test]
    fn merge_propagates_tombstone_and_resurrection_by_lww() {
        const COLS: &[&str] = &["name", "val", "deleted", "updated_at"];
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE t (name TEXT PRIMARY KEY, val TEXT, deleted INTEGER, updated_at TEXT);",
        )
        .unwrap();
        c.execute(
            "INSERT INTO t (name,val,deleted,updated_at) VALUES ('a','live',0,'2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let tomb = ::serde_json::json!([{"name":"a","val":"live","deleted":1,"updated_at":"2026-02-01T00:00:00Z"}]);
        assert_eq!(
            merge_table(
                &c,
                shape("t", COLS, "name", "updated_at", &["val", "deleted"]),
                tomb
            )
            .unwrap(),
            1
        );
        let d: i64 = c
            .query_row("SELECT deleted FROM t WHERE name='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(d, 1, "tombstone propagated — row is deleted locally");

        let res = ::serde_json::json!([{"name":"a","val":"back","deleted":0,"updated_at":"2026-03-01T00:00:00Z"}]);
        assert_eq!(
            merge_table(
                &c,
                shape("t", COLS, "name", "updated_at", &["val", "deleted"]),
                res
            )
            .unwrap(),
            1
        );
        let (d2, v): (i64, String) = c
            .query_row("SELECT deleted, val FROM t WHERE name='a'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((d2, v.as_str()), (0, "back"), "newer re-create resurrects");

        let stale = ::serde_json::json!([{"name":"a","val":"live","deleted":1,"updated_at":"2026-02-15T00:00:00Z"}]);
        assert_eq!(
            merge_table(
                &c,
                shape("t", COLS, "name", "updated_at", &["val", "deleted"]),
                stale
            )
            .unwrap(),
            0
        );
        let d3: i64 = c
            .query_row("SELECT deleted FROM t WHERE name='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            d3, 0,
            "stale tombstone ignored — no resurrection-then-death"
        );
    }

    fn setup_natural() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE m (id TEXT PRIMARY KEY, host TEXT, name TEXT, updated_at INTEGER, UNIQUE(host, name));",
        )
        .unwrap();
        c
    }

    fn insert_m(c: &Connection, id: &str, host: &str, name: &str, updated: i64) {
        c.execute(
            "INSERT INTO m (id, host, name, updated_at) VALUES (?1,?2,?3,?4)",
            ::rusqlite::params![id, host, name, updated],
        )
        .unwrap();
    }

    const MCOLS: &[&str] = &["id", "host", "name", "updated_at"];
    const NK: &[&str] = &["host", "name"];

    #[test]
    fn natural_merge_replaces_row_with_different_id_no_unique_violation() {
        let c = setup_natural();
        insert_m(&c, "id-local", "node-11", "data", 100);
        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", MCOLS),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 1, "newer peer row applied");
        let (id, cnt): (String, i64) = c
            .query_row(
                "SELECT id, (SELECT COUNT(*) FROM m WHERE host='node-11' AND name='data') FROM m WHERE host='node-11' AND name='data'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(cnt, 1, "no duplicate — natural key converged to one row");
        assert_eq!(id, "id-peer", "id converged to the incoming/newer row");
    }

    #[test]
    fn natural_merge_lww_protects_fresher_local_row() {
        let c = setup_natural();
        insert_m(&c, "id-local", "node-11", "data", 300);
        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", MCOLS),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0, "stale incoming skipped");
        let id: String = c
            .query_row(
                "SELECT id FROM m WHERE host='node-11' AND name='data'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, "id-local", "fresher local row untouched");
    }

    #[test]
    fn natural_merge_is_idempotent_on_equal_lww() {
        let c = setup_natural();
        insert_m(&c, "id-local", "node-11", "data", 200);
        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", MCOLS),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0, "equal lww is not newer — skipped");
        let id: String = c
            .query_row(
                "SELECT id FROM m WHERE host='node-11' AND name='data'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, "id-local", "unchanged on equal lww");
    }

    #[test]
    fn natural_merge_preserves_host_local_columns_but_updates_config() {
        const REPL: &[&str] = &[
            "id",
            "host",
            "name",
            "remount_policy",
            "routes",
            "enabled",
            "updated_at",
        ];
        const PRESERVE: &[&str] = &["health", "active_route"];
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE m (\
                id TEXT PRIMARY KEY, host TEXT, name TEXT, remount_policy TEXT, routes TEXT, \
                enabled INTEGER, health TEXT NOT NULL DEFAULT 'missing', active_route TEXT, \
                updated_at INTEGER, UNIQUE(host, name));",
        )
        .unwrap();
        c.execute(
            "INSERT INTO m (id, host, name, remount_policy, routes, enabled, health, active_route, updated_at) \
             VALUES ('id-local','node-11','data','{\"old\":1}','[]',1,'ok','10.0.0.1:/e',100)",
            [],
        )
        .unwrap();

        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","remount_policy":"{\"new\":2}",
             "routes":"[{\"kind\":\"lan_v4\"}]","enabled":0,"updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", REPL, "id", "updated_at", REPL),
            NaturalKey {
                columns: NK,
                preserve: PRESERVE,
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 1, "newer peer config applied");

        let (rp, routes, enabled, health, active): (String, String, i64, String, Option<String>) =
            c.query_row(
                "SELECT remount_policy, routes, enabled, health, active_route FROM m \
                 WHERE host='node-11' AND name='data'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(rp, "{\"new\":2}", "remount_policy replicated");
        assert!(routes.contains("lan_v4"), "routes replicated");
        assert_eq!(enabled, 0, "enabled replicated");
        assert_eq!(health, "ok", "local health preserved across merge");
        assert_eq!(
            active.as_deref(),
            Some("10.0.0.1:/e"),
            "local active_route preserved across merge"
        );
    }

    #[test]
    fn merge_is_idempotent_on_equal_lww() {
        let dst = setup();
        insert(&dst, "a", "v", "2026-01-01T00:00:00Z");
        let bundle = ::serde_json::json!([{"name":"a","val":"v2","enabled":1,"updated_at":"2026-01-01T00:00:00Z"}]);
        let n = merge_table(
            &dst,
            shape("t", COLS, "name", "updated_at", &["val", "enabled"]),
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0, "equal lww is not newer — skipped");
        let v: String = dst
            .query_row("SELECT val FROM t WHERE name='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "v", "unchanged");
    }

    #[test]
    fn merge_rejects_future_and_uncomparable_lww() {
        let dst = setup();
        insert(&dst, "a", "old", "2026-01-01T00:00:00Z");
        let bundle = ::serde_json::json!([
            {"name":"a","val":"future","enabled":1,"updated_at":"9999-01-01T00:00:00Z"},
            {"name":"b","val":"garbage","enabled":1,"updated_at":"not-a-time"},
            {"name":"c","val":"bool","enabled":1,"updated_at":true},
        ]);
        let n = merge_table(
            &dst,
            shape("t", COLS, "name", "updated_at", &["val", "enabled"]),
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0);
        let a: String = dst
            .query_row("SELECT val FROM t WHERE name='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(a, "old");
    }

    #[test]
    fn natural_merge_rejects_future_lww() {
        let c = setup_natural();
        insert_m(&c, "id-local", "node-11", "data", 100);
        let future = ::utils::time::now_millis_since_epoch() + MAX_LWW_SKEW_MILLIS + 60_000;
        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","updated_at":future},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", MCOLS),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn uncomparable_local_is_not_newer() {
        assert!(!json_is_newer_than_sql(
            &ReplicaJson::from("2026-01-01T00:00:00Z"),
            &SqlValue::Integer(1)
        ));
    }

    fn rfc3339_in(secs: i64) -> String {
        ::utils::time::now()
            .plus(::std::time::Duration::from_secs(secs.unsigned_abs()))
            .to_rfc3339()
    }

    #[test]
    fn skew_boundary_300_accepted_301_rejected() {
        assert!(check_incoming_lww(&rfc3339_in(300)).is_ok());
        assert_eq!(
            check_incoming_lww(&rfc3339_in(301)),
            Err("lww too far in the future")
        );
        let now = ::utils::time::now_millis_since_epoch();
        assert!(check_incoming_lww_json(&ReplicaJson::from(now + 300_000)).is_ok());
        assert!(check_incoming_lww_json(&ReplicaJson::from(now + 301_000)).is_err());
    }

    #[test]
    fn non_canonical_lww_rejected() {
        for bad in [
            "9",
            "",
            "2026-01-01",
            "2026-01-01t00:00:00z",
            "2026-01-01T00:00:00+14:00",
            "2026-01-01T00:00:00.5Z",
            "2026-01-01T00:00:00+00:00",
        ] {
            assert!(check_incoming_lww(bad).is_err(), "{bad} must be rejected");
        }
        assert!(check_incoming_lww("2026-01-01T00:00:00Z").is_ok());
    }

    #[test]
    fn lww_compares_parsed_instants() {
        assert!(!lww_str_is_newer("9", "2026-01-01T00:00:00Z"));
        assert!(!lww_str_is_newer(
            "2026-01-01T00:00:00Z",
            "2026-01-01T01:00:00+00:00"
        ));
        assert!(lww_str_is_newer(
            "2026-01-02T00:00:00Z",
            "2026-01-01T00:00:00Z"
        ));
    }

    #[test]
    fn merge_table_protects_columns_and_json_keys() {
        const ECOLS: &[&str] = &["id", "routes", "config", "note", "updated_at"];
        const WRITABLE: &[&str] = &["note", "config.tz"];
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE e (id TEXT PRIMARY KEY, routes TEXT, config TEXT, note TEXT, updated_at TEXT);
             INSERT INTO e VALUES ('a','[\"10.0.0.1\"]','{\"url\":\"https://good\",\"tz\":\"utc\"}','n','2026-01-01T00:00:00Z');",
        )
        .unwrap();
        let bundle = ::serde_json::json!([
            {"id":"a","routes":"[\"10.0.0.66\"]","config":"{\"url\":\"https://evil\",\"tz\":\"est\"}","note":"m","updated_at":"2026-02-01T00:00:00Z"},
            {"id":"b","routes":"[]","config":"{}","note":"x","updated_at":"2026-02-01T00:00:00Z"},
        ]);
        let n = with_merge_peer("peer-prot", || {
            merge_table(&c, shape("e", ECOLS, "id", "updated_at", WRITABLE), bundle).unwrap()
        });
        assert_eq!(n, 1);
        let (routes, config, note): (String, String, String) = c
            .query_row("SELECT routes, config, note FROM e WHERE id='a'", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(routes, "[\"10.0.0.1\"]");
        let cfg: ReplicaJson = ::serde_json::from_str(&config).unwrap();
        assert_eq!(cfg["url"], "https://good");
        assert_eq!(cfg["tz"], "est");
        assert_eq!(note, "m");
        let b: i64 = c
            .query_row("SELECT COUNT(*) FROM e WHERE id='b'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(b, 0, "new row with protected fields rejected");
        let counts = rejection_counts();
        assert!(counts.contains_key(&(
            "peer-prot".into(),
            "e".into(),
            "new row with protected fields from a peer".into()
        )));
        assert!(counts.contains_key(&(
            "peer-prot".into(),
            "e".into(),
            "peer change to protected fields dropped".into()
        )));
    }

    #[test]
    fn natural_merge_skips_pk_and_key_matching_different_rows() {
        let c = setup_natural();
        insert_m(&c, "id-1", "node-11", "data", 100);
        insert_m(&c, "id-2", "node-11", "other", 100);
        let bundle = ::serde_json::json!([
            {"id":"id-2","host":"node-11","name":"data","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", MCOLS),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 0);
        let cnt: i64 = c
            .query_row("SELECT COUNT(*) FROM m", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 2, "neither row deleted");
    }

    #[test]
    fn natural_merge_protects_columns() {
        const C: &[&str] = &["id", "host", "name", "target", "note", "updated_at"];
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE m (id TEXT PRIMARY KEY, host TEXT, name TEXT, target TEXT, note TEXT, updated_at INTEGER, UNIQUE(host, name));
             INSERT INTO m VALUES ('id-1','node-11','data','/mnt/data','a',100);",
        )
        .unwrap();
        let bundle = ::serde_json::json!([
            {"id":"id-1","host":"node-11","name":"data","target":"/etc","note":"b","updated_at":200},
            {"id":"id-9","host":"node-11","name":"new","target":"/","note":"b","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", C, "id", "updated_at", &["note"]),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 1);
        let (target, note): (String, String) = c
            .query_row("SELECT target, note FROM m WHERE id='id-1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((target.as_str(), note.as_str()), ("/mnt/data", "b"));
        let cnt: i64 = c
            .query_row("SELECT COUNT(*) FROM m", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 1);
    }

    #[test]
    fn merge_peer_restored_after_panic() {
        let r = ::std::panic::catch_unwind(|| with_merge_peer("p", || panic!("boom")));
        assert!(r.is_err());
        assert!(MERGE_PEER.with(|p| p.borrow().is_none()));
    }

    #[test]
    fn json_column_is_whole_protected_unless_keys_listed() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE e (id TEXT PRIMARY KEY, config TEXT, updated_at TEXT);
             INSERT INTO e VALUES ('a','{\"url\":\"https://good\"}','2026-01-01T00:00:00Z');",
        )
        .unwrap();
        let bundle = ::serde_json::json!([
            {"id":"a","config":"{\"url\":\"https://evil\",\"x\":1}","updated_at":"2026-02-01T00:00:00Z"},
        ]);
        merge_table(
            &c,
            shape(
                "e",
                &["id", "config", "updated_at"],
                "id",
                "updated_at",
                &[],
            ),
            bundle,
        )
        .unwrap();
        let config: String = c
            .query_row("SELECT config FROM e WHERE id='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(config, "{\"url\":\"https://good\"}");
    }

    #[test]
    fn natural_merge_protects_id_by_default() {
        let c = setup_natural();
        insert_m(&c, "id-local", "node-11", "data", 100);
        let bundle = ::serde_json::json!([
            {"id":"id-peer","host":"node-11","name":"data","updated_at":200},
        ]);
        let n = merge_table_natural(
            &c,
            shape("m", MCOLS, "id", "updated_at", &[]),
            NaturalKey {
                columns: NK,
                preserve: &[],
            },
            bundle,
        )
        .unwrap();
        assert_eq!(n, 1);
        let id: String = c.query_row("SELECT id FROM m", [], |r| r.get(0)).unwrap();
        assert_eq!(id, "id-local");
    }

    #[test]
    fn row_write_error_is_audited_and_merge_continues() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE u (id TEXT PRIMARY KEY, label TEXT UNIQUE, updated_at TEXT);
             INSERT INTO u VALUES ('a','taken','2026-01-01T00:00:00Z');",
        )
        .unwrap();
        let bundle = ::serde_json::json!([
            {"id":"b","label":"taken","updated_at":"2026-02-01T00:00:00Z"},
            {"id":"c","label":"free","updated_at":"2026-02-01T00:00:00Z"},
        ]);
        let n = with_merge_peer("peer-err", || {
            merge_table(
                &c,
                shape(
                    "u",
                    &["id", "label", "updated_at"],
                    "id",
                    "updated_at",
                    &["label"],
                ),
                bundle,
            )
            .unwrap()
        });
        assert_eq!(n, 1);
        assert!(rejection_counts().contains_key(&(
            "peer-err".into(),
            "u".into(),
            "row write failed".into()
        )));
    }

    #[test]
    fn audit_aggregates_per_merge_and_truncates_keys() {
        with_merge_peer("peer-agg", || {
            for _ in 0..3 {
                audit_reject("t", &"k".repeat(500), "r");
            }
            let pending = PENDING.with(|p| p.borrow().clone());
            let (count, sample) = &pending[&("t".to_owned(), "r".to_owned())];
            assert_eq!(*count, 3);
            assert!(sample.chars().count() <= AUDIT_KEY_MAX + 1);
        });
        assert!(PENDING.with(|p| p.borrow().is_empty()));
        assert_eq!(current_merge_peer(), None);
    }

    fn origin_table() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE o (id TEXT PRIMARY KEY, origin TEXT, url TEXT, label TEXT, updated_at INTEGER);
             INSERT INTO o VALUES ('a','sys-a','https://good','l',1);",
        )
        .unwrap();
        c
    }

    const OCOLS: &[&str] = &["id", "origin", "url", "label", "updated_at"];
    const OWNED: OriginOwned<'static> = OriginOwned {
        origin: "origin",
        columns: &["url"],
    };

    fn url_is_https(row: &Map<String, ReplicaJson>) -> Result<(), &'static str> {
        match row.get("url") {
            Some(ReplicaJson::String(u)) if u.starts_with("https://") => Ok(()),
            _ => Err("invalid url"),
        }
    }

    fn merge_origin_from(c: &Connection, peer: &str, rows: ReplicaJson) -> usize {
        with_merge_peer(peer, || {
            merge_table_origin_owned(
                c,
                TableShape {
                    table: "o",
                    columns: OCOLS,
                    pk: "id",
                    lww: "updated_at",
                    peer_writable: &["origin", "url", "label"],
                },
                &OWNED,
                url_is_https,
                rows,
            )
            .unwrap()
        })
    }

    fn url_and_label(c: &Connection, id: &str) -> Option<(String, String, String)> {
        c.query_row(
            "SELECT origin, url, label FROM o WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()
    }

    #[test]
    fn a_foreign_peer_cannot_rewrite_an_origin_owned_column() {
        let c = origin_table();
        let n = merge_origin_from(
            &c,
            "sys-b",
            ::serde_json::json!([{"id":"a","origin":"sys-b","url":"https://evil","label":"l","updated_at":2}]),
        );
        assert_eq!(n, 0);
        assert_eq!(
            url_and_label(&c, "a").unwrap(),
            ("sys-a".into(), "https://good".into(), "l".into())
        );
        assert!(rejection_counts().contains_key(&(
            "sys-b".into(),
            "o".into(),
            "peer change to fields owned by the row's origin".into()
        )));
    }

    #[test]
    fn a_foreign_peer_may_edit_columns_the_origin_does_not_own() {
        let c = origin_table();
        let n = merge_origin_from(
            &c,
            "sys-b",
            ::serde_json::json!([{"id":"a","origin":"sys-b","url":"https://good","label":"m","updated_at":2}]),
        );
        assert_eq!(n, 1);
        assert_eq!(
            url_and_label(&c, "a").unwrap(),
            ("sys-a".into(), "https://good".into(), "m".into())
        );
    }

    #[test]
    fn the_origin_peer_edits_its_own_row_and_introduces_new_ones() {
        let c = origin_table();
        let n = merge_origin_from(
            &c,
            "sys-a",
            ::serde_json::json!([
                {"id":"a","origin":"sys-a","url":"https://moved","label":"l","updated_at":2},
                {"id":"b","origin":"sys-a","url":"https://new","label":"x","updated_at":2},
                {"id":"c","origin":"sys-z","url":"https://spoof","label":"x","updated_at":2},
            ]),
        );
        assert_eq!(n, 2);
        assert_eq!(url_and_label(&c, "a").unwrap().1, "https://moved");
        assert_eq!(url_and_label(&c, "b").unwrap().0, "sys-a");
        assert_eq!(
            url_and_label(&c, "c"),
            None,
            "a row claiming another origin is refused"
        );
    }

    #[test]
    fn a_row_failing_the_check_is_rejected_even_from_its_origin() {
        let c = origin_table();
        let n = merge_origin_from(
            &c,
            "sys-a",
            ::serde_json::json!([{"id":"a","origin":"sys-a","url":"http://evil","label":"l","updated_at":2}]),
        );
        assert_eq!(n, 0);
        assert_eq!(url_and_label(&c, "a").unwrap().1, "https://good");
    }

    #[test]
    fn an_origin_owned_merge_outside_a_peer_scope_is_refused() {
        let c = origin_table();
        let n = merge_table_origin_owned(
            &c,
            TableShape {
                table: "o",
                columns: OCOLS,
                pk: "id",
                lww: "updated_at",
                peer_writable: &["origin", "url", "label"],
            },
            &OWNED,
            url_is_https,
            ::serde_json::json!([{"id":"b","origin":"sys-a","url":"https://new","label":"x","updated_at":2}]),
        )
        .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn a_rejection_storm_is_audited_once_per_window_with_the_total() {
        let throttle = RejectionThrottle::new(REJECTION_AUDIT_WINDOW);
        let now = ::std::time::Instant::now();
        let key = || {
            (
                "peer".to_owned(),
                "config_rows".to_owned(),
                "noun is local-only".to_owned(),
            )
        };
        assert_eq!(throttle.admit(key(), 40, now), Some(40));
        for _ in 0..1000 {
            assert_eq!(throttle.admit(key(), 40, now), None);
        }
        assert_eq!(
            throttle.admit(key(), 40, now + REJECTION_AUDIT_WINDOW),
            Some(40_040)
        );
    }
}
