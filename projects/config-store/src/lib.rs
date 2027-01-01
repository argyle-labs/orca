use anyhow::{Context, Result, bail};
use contract::config_format::{AUTHORITY_KEY, RequiredAuthority, SECRET_REF_KEY};
use db::table::{Replicated, SqlValue, Table, TableRow, Tx};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use utils::json::{ConfigJson, ReplicaJson};
use utils::sync::LockExt;

pub const PEER_WRITABLE_NOUNS: &[&str] = &["display", "graphics", "host_status"];

#[orca::object(
    table = "config_rows",
    conflict(columns = ["noun", "name", "host_owner"]),
    index(name = "config_rows_natural_key", columns = ["noun", "name", "host_owner"], unique),
    index(name = "idx_config_rows_noun", columns = ["noun"]),
    index(name = "idx_config_rows_owner", columns = ["host_owner"]),
    index(name = "idx_config_rows_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "config_rows_uuidv7_autofill",
        sql = "CREATE TRIGGER config_rows_uuidv7_autofill AFTER INSERT ON config_rows WHEN NEW.uuidv7 IS NULL BEGIN UPDATE config_rows SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigRow {
    #[orca(key)]
    pub id: String,
    pub host_owner: String,
    pub noun: String,
    pub name: String,
    pub json: String,
    #[orca(default = false)]
    pub is_replica: bool,
    #[orca(default = now)]
    pub updated_at: String,
    #[orca(default = "local")]
    pub updated_by: String,
    pub uuidv7: Option<String>,
    #[orca(default = 0)]
    pub version: i64,
    #[orca(default = "")]
    pub origin: String,
}

#[orca::object(
    table = "config_schemas",
    index(name = "idx_config_schemas_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "config_schemas_uuidv7_autofill",
        sql = "CREATE TRIGGER config_schemas_uuidv7_autofill AFTER INSERT ON config_schemas WHEN NEW.uuidv7 IS NULL BEGIN UPDATE config_schemas SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSchema {
    #[orca(key)]
    pub noun: String,
    pub schema_json: String,
    #[orca(default = "[]")]
    pub sensitive_fields: String,
    #[orca(default = now)]
    pub registered_at: String,
    pub uuidv7: Option<String>,
}

#[orca::object(
    table = "config_history",
    index(name = "idx_config_history_row", columns = ["row_id"]),
    index(name = "idx_config_history_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "config_history_uuidv7_autofill",
        sql = "CREATE TRIGGER config_history_uuidv7_autofill AFTER INSERT ON config_history WHEN NEW.uuidv7 IS NULL BEGIN UPDATE config_history SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigHistoryEntry {
    #[orca(auto)]
    pub id: i64,
    pub row_id: String,
    pub prior_json: String,
    #[orca(default = now)]
    pub changed_at: String,
    #[orca(default = "local")]
    pub changed_by: String,
    pub uuidv7: Option<String>,
}

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

pub fn register_schema(
    noun: &str,
    schema_json: &str,
    sensitive_fields: &[&str],
    authority: RequiredAuthority,
) -> Result<()> {
    let mut schema: ConfigJson = serde_json::from_str(schema_json)
        .with_context(|| format!("schema_json for noun {noun} is not valid JSON"))?;
    let Some(object) = schema.as_object_mut() else {
        bail!("schema_json for noun {noun} must be a JSON object");
    };
    object.insert(AUTHORITY_KEY.to_owned(), authority.as_str().into());
    let sensitive = serde_json::to_string(sensitive_fields)?;
    let changes = ConfigSchemaChanges {
        schema_json: Some(schema.to_string()),
        sensitive_fields: Some(sensitive.clone()),
        registered_at: Some(utils::time::now_rfc3339()),
        ..ConfigSchemaChanges::default()
    };
    Table::<ConfigSchema>::writing(|tx| {
        if !tx.update::<ConfigSchema, _>(&noun, &changes)? {
            tx.insert(&ConfigSchema {
                noun: noun.to_owned(),
                schema_json: schema.to_string(),
                sensitive_fields: sensitive,
                registered_at: utils::time::now_rfc3339(),
                uuidv7: None,
            })?;
        }
        Ok(())
    })
}

impl ConfigSchema {
    pub fn schema(&self) -> Result<ConfigJson> {
        serde_json::from_str(&self.schema_json)
            .with_context(|| format!("registered schema for `{}` is not JSON", self.noun))
    }

    #[must_use]
    pub fn required_authority(&self) -> RequiredAuthority {
        let schema = self.schema().ok();
        RequiredAuthority::declared(
            schema
                .as_ref()
                .and_then(|s| s.get(AUTHORITY_KEY))
                .and_then(ConfigJson::as_str),
        )
    }

    #[must_use]
    pub fn secret_ref_fields(&self) -> Vec<String> {
        let mut fields: Vec<String> =
            serde_json::from_str(&self.sensitive_fields).unwrap_or_default();
        if let Ok(schema) = self.schema()
            && let Some(properties) = schema.get("properties").and_then(ConfigJson::as_object)
        {
            fields.extend(
                properties
                    .iter()
                    .filter(|(_, p)| {
                        p.get(SECRET_REF_KEY).and_then(ConfigJson::as_bool) == Some(true)
                    })
                    .map(|(name, _)| name.clone()),
            );
        }
        fields.sort();
        fields.dedup();
        fields
    }
}

pub fn get_schema(noun: &str) -> Result<Option<ConfigSchema>> {
    Table::<ConfigSchema>::get(&noun)
}

pub fn list_schemas() -> Result<Vec<ConfigSchema>> {
    db::table::reading(list_schemas_in)
}

pub fn list_schemas_in(tx: Tx<'_>) -> Result<Vec<ConfigSchema>> {
    let mut schemas = tx.matching::<ConfigSchema>(&[])?;
    schemas.sort_by(|a, b| a.noun.cmp(&b.noun));
    Ok(schemas)
}

pub fn list(noun: Option<&str>, host_owner: Option<&str>) -> Result<Vec<ConfigRow>> {
    db::table::reading(|tx| list_in(tx, noun, host_owner))
}

pub fn list_in(tx: Tx<'_>, noun: Option<&str>, host_owner: Option<&str>) -> Result<Vec<ConfigRow>> {
    let filter: Vec<(&str, SqlValue)> = [("noun", noun), ("host_owner", host_owner)]
        .into_iter()
        .filter_map(|(column, value)| value.map(|v| (column, text(v))))
        .collect();
    let mut rows = tx.matching::<ConfigRow>(&filter)?;
    rows.sort_by(|a, b| (&a.noun, &a.name, &a.host_owner).cmp(&(&b.noun, &b.name, &b.host_owner)));
    Ok(rows)
}

pub fn count() -> Result<usize> {
    Table::<ConfigRow>::count(&[])
}

pub fn reconcile_ownership(local_id: &str) -> Result<usize> {
    let changed = db::table::in_transaction(|tx| {
        let mut changed = 0usize;
        let owned = tx.matching::<ConfigRow>(&[("is_replica", SqlValue::Integer(0))])?;
        for row in owned.into_iter().filter(|r| r.host_owner != local_id) {
            if get_owned_in(tx, local_id, &row.noun, &row.name)?.is_some() {
                tx.delete::<ConfigRow, _>(&row.id)?;
            } else {
                tx.update::<ConfigRow, _>(
                    &row.id,
                    &ConfigRowChanges {
                        host_owner: Some(local_id.to_owned()),
                        ..ConfigRowChanges::default()
                    },
                )?;
            }
            changed += 1;
        }
        let peers = db::mesh::peer_ids_in(tx)?;
        for row in tx
            .matching::<ConfigRow>(&[("is_replica", SqlValue::Integer(1))])?
            .into_iter()
            .filter(|r| r.host_owner != local_id && !peers.contains(&r.host_owner))
        {
            tx.delete::<ConfigRow, _>(&row.id)?;
            changed += 1;
        }
        Ok(changed)
    })?;
    if changed > 0 {
        announce_rows_changed();
    }
    Ok(changed)
}

pub fn get_owned(host_owner: &str, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    db::table::reading(|tx| get_owned_in(tx, host_owner, noun, name))
}

pub fn get_owned_in(
    tx: Tx<'_>,
    host_owner: &str,
    noun: &str,
    name: &str,
) -> Result<Option<ConfigRow>> {
    Ok(tx
        .matching::<ConfigRow>(&[
            ("noun", text(noun)),
            ("name", text(name)),
            ("host_owner", text(host_owner)),
        ])?
        .into_iter()
        .next())
}

fn named_in(tx: Tx<'_>, noun: &str, name: &str) -> Result<Vec<ConfigRow>> {
    tx.matching::<ConfigRow>(&[("noun", text(noun)), ("name", text(name))])
}

pub fn get(noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    db::table::reading(|tx| get_in(tx, noun, name))
}

pub fn get_in(tx: Tx<'_>, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    Ok(named_in(tx, noun, name)?.into_iter().min_by(|a, b| {
        (a.is_replica, &b.updated_at, &a.id).cmp(&(b.is_replica, &a.updated_at, &b.id))
    }))
}

pub fn get_local(noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    db::table::reading(|tx| get_local_in(tx, noun, name))
}

pub fn get_local_in(tx: Tx<'_>, noun: &str, name: &str) -> Result<Option<ConfigRow>> {
    Ok(named_in(tx, noun, name)?
        .into_iter()
        .filter(|r| !r.is_replica)
        .min_by(|a, b| (&b.updated_at, &a.id).cmp(&(&a.updated_at, &b.id))))
}

pub fn get_by_id(row_id: &str) -> Result<Option<ConfigRow>> {
    Table::<ConfigRow>::get(&row_id)
}

#[derive(Debug, Clone, Copy)]
pub struct RowKey<'a> {
    pub host_owner: &'a str,
    pub noun: &'a str,
    pub name: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct LocalRowWrite<'a> {
    pub payload_json: &'a str,
    pub updated_by: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct MeshRowUpdate<'a> {
    pub payload_json: &'a str,
    pub updated_at: &'a str,
    pub updated_by: &'a str,
    pub is_replica: bool,
    pub uuidv7: &'a str,
    pub version: RowVersion<'a>,
}

impl<'a> MeshRowUpdate<'a> {
    #[must_use]
    pub fn replica(
        payload_json: &'a str,
        updated_at: &'a str,
        updated_by: &'a str,
        origin: &'a str,
    ) -> Self {
        Self {
            payload_json,
            updated_at,
            updated_by,
            is_replica: true,
            uuidv7: "",
            version: RowVersion::from_updated_at(updated_at, origin),
        }
    }
}

const HLC_COUNTER_BITS: u32 = 16;

pub const MAX_HLC_DRIFT: Duration = Duration::from_secs(2);

const DRIFT_WARN_WINDOW: Duration = Duration::from_mins(5);

static DRIFT_WARNED: utils::time::SharedRepeatThrottle<String> =
    utils::time::SharedRepeatThrottle::new(DRIFT_WARN_WINDOW);

static STORE: ConfigStore = ConfigStore::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RowVersion<'a> {
    pub stamp: i64,
    pub origin: &'a str,
}

impl<'a> RowVersion<'a> {
    #[must_use]
    pub fn from_updated_at(updated_at: &str, origin: &'a str) -> Self {
        let millis =
            utils::time::Timestamp::parse_rfc3339(updated_at).map_or(0, |t| t.unix_millis());
        Self {
            stamp: millis << HLC_COUNTER_BITS,
            origin,
        }
    }

    const fn wall_millis(self) -> i64 {
        self.stamp >> HLC_COUNTER_BITS
    }
}

#[derive(Debug)]
pub struct ConfigStore {
    last_stamp: Mutex<i64>,
    wall_millis: fn() -> i64,
}

impl Default for ConfigStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigStore {
    #[must_use]
    pub const fn new() -> Self {
        Self::with_clock(utils::time::now_millis_since_epoch)
    }

    #[must_use]
    pub const fn with_clock(wall_millis: fn() -> i64) -> Self {
        Self {
            last_stamp: Mutex::new(0),
            wall_millis,
        }
    }

    fn drift_ceiling(now_millis: i64) -> i64 {
        let drift = i64::try_from(MAX_HLC_DRIFT.as_millis()).unwrap_or(i64::MAX);
        now_millis.saturating_add(drift) << HLC_COUNTER_BITS
    }

    fn last_stamp(&self) -> MutexGuard<'_, i64> {
        self.last_stamp.locked()
    }

    fn next_stamp(&self, floor: i64) -> i64 {
        let now = (self.wall_millis)();
        let ceiling = Self::drift_ceiling(now);
        let mut last = self.last_stamp();
        let stamp = (now << HLC_COUNTER_BITS).max(*last + 1).max(floor + 1);
        *last = (*last).max(stamp.min(ceiling));
        stamp
    }

    fn observe(&self, version: RowVersion<'_>) {
        let ceiling = Self::drift_ceiling((self.wall_millis)());
        if version.stamp > ceiling {
            let peer = ::replicate::replicate_table::current_merge_peer()
                .unwrap_or_else(|| version.origin.to_owned());
            if let Some(count) = DRIFT_WARNED.admit(peer.clone(), 1, std::time::Instant::now()) {
                tracing::warn!(
                    peer = %peer,
                    stamp_millis = version.wall_millis(),
                    count,
                    "peer clock is ahead of the drift bound; clamping before it feeds the local clock"
                );
            }
        }
        let mut last = self.last_stamp();
        *last = (*last).max(version.stamp.min(ceiling));
    }

    #[cfg(test)]
    fn clock_millis(&self) -> i64 {
        *self.last_stamp() >> HLC_COUNTER_BITS
    }

    pub fn set_unannounced(
        &self,
        tx: Tx<'_>,
        local_host: &str,
        key: RowKey<'_>,
        write: LocalRowWrite<'_>,
    ) -> Result<bool> {
        let LocalRowWrite {
            payload_json,
            updated_by,
        } = write;
        let RowKey {
            host_owner,
            noun,
            name,
        } = key;
        if host_owner != local_host {
            bail!(
                "refusing to write config row owned by '{host_owner}' from host '{local_host}' \
                 — route via mesh once peer dispatch lands (§3.3)"
            );
        }
        serde_json::from_str::<serde::de::IgnoredAny>(payload_json)
            .with_context(|| format!("payload for {noun}/{name} is not valid JSON"))?;

        let prior = get_owned_in(tx, host_owner, noun, name)?;
        if let Some(p) = &prior {
            record_history(tx, &p.id, &p.json, updated_by)?;
        }
        let stamp = self.next_stamp(prior.as_ref().map_or(0, |p| p.version));
        let row_id = prior.as_ref().map_or_else(utils::id::new, |p| p.id.clone());
        let row = ConfigRow {
            id: row_id.clone(),
            host_owner: host_owner.to_owned(),
            noun: noun.to_owned(),
            name: name.to_owned(),
            json: payload_json.to_owned(),
            is_replica: false,
            updated_at: utils::time::now_rfc3339(),
            updated_by: updated_by.to_owned(),
            uuidv7: prior
                .as_ref()
                .map_or_else(|| Some(row_id.clone()), |p| p.uuidv7.clone()),
            version: stamp,
            origin: local_host.to_owned(),
        };
        if prior.is_some() {
            tx.overwrite(&row)?;
        } else {
            tx.insert(&row)?;
        }
        db::replication_ops::note_write_in(
            tx,
            ConfigRow::TABLE,
            "id",
            &row_id,
            utils::time::now_millis_since_epoch(),
        )?;
        Ok(prior.is_none())
    }

    pub fn upsert_mesh_row(
        &self,
        tx: Tx<'_>,
        key: RowKey<'_>,
        update: MeshRowUpdate<'_>,
    ) -> Result<bool> {
        let RowKey {
            host_owner,
            noun,
            name,
        } = key;
        let MeshRowUpdate {
            payload_json,
            updated_at,
            updated_by,
            is_replica,
            uuidv7,
            version,
        } = update;
        serde_json::from_str::<serde::de::IgnoredAny>(payload_json)
            .with_context(|| format!("mesh payload for {noun}/{name} is not valid JSON"))?;
        self.observe(version);
        if let Err(reason) =
            ::replicate::replicate_table::check_incoming_lww(updated_at).and_then(|_| {
                ::replicate::replicate_table::check_incoming_millis(version.wall_millis())
            })
        {
            ::replicate::replicate_table::audit_reject(
                ConfigRow::TABLE,
                &(host_owner, noun, name),
                reason,
            );
            return Ok(false);
        }
        let prior = get_owned_in(tx, host_owner, noun, name)?;
        let newer = prior.as_ref().is_none_or(|stored| {
            (version.stamp, version.origin, payload_json)
                > (stored.version, stored.origin.as_str(), stored.json.as_str())
        });
        let written = if newer {
            let (id, uuid) = match &prior {
                Some(p) => (p.id.clone(), p.uuidv7.clone()),
                None if uuidv7.is_empty() => {
                    let id = utils::id::new();
                    (id.clone(), Some(id))
                }
                None => (uuidv7.to_owned(), Some(uuidv7.to_owned())),
            };
            let row = ConfigRow {
                id,
                host_owner: host_owner.to_owned(),
                noun: noun.to_owned(),
                name: name.to_owned(),
                json: payload_json.to_owned(),
                is_replica,
                updated_at: updated_at.to_owned(),
                updated_by: updated_by.to_owned(),
                uuidv7: uuid,
                version: version.stamp,
                origin: version.origin.to_owned(),
            };
            if prior.is_some() {
                tx.overwrite(&row)?
            } else {
                tx.insert(&row)?;
                true
            }
        } else {
            false
        };
        let converged = converge_row_id(tx, key, uuidv7)?;
        Ok(written || converged)
    }

    pub fn merge(&self, tx: Tx<'_>, rows: ReplicaJson) -> Result<usize> {
        let local = db::local_system_id_in(tx);
        let arr: Vec<ReplicaJson> = serde_json::from_value(rows).unwrap_or_default();
        let mut merged = 0usize;
        for row in arr {
            let field = |k: &str| {
                row.get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned()
            };
            let host_owner = field("host_owner");
            let noun = field("noun");
            let name = field("name");
            if host_owner.is_empty() || noun.is_empty() || name.is_empty() {
                continue;
            }
            if !PEER_WRITABLE_NOUNS.contains(&noun.as_str()) {
                ::replicate::replicate_table::audit_reject(
                    ConfigRow::TABLE,
                    &(&host_owner, &noun, &name),
                    "noun is local-only",
                );
                continue;
            }
            if ::replicate::replicate_table::current_merge_peer().as_deref()
                != Some(host_owner.as_str())
            {
                ::replicate::replicate_table::audit_reject(
                    ConfigRow::TABLE,
                    &(&host_owner, &noun, &name),
                    "host_owner is not the sending peer",
                );
                continue;
            }
            let json = field("json");
            let updated_at = field("updated_at");
            let updated_by = {
                let u = field("updated_by");
                if u.is_empty() { "mesh".to_owned() } else { u }
            };
            let uuidv7 = field("uuidv7");
            let origin = incoming_origin(field("origin"), &host_owner);
            let version = row
                .get("version")
                .and_then(ReplicaJson::as_i64)
                .map_or_else(
                    || RowVersion::from_updated_at(&updated_at, &origin),
                    |stamp| RowVersion {
                        stamp,
                        origin: &origin,
                    },
                );
            let is_replica = local.is_empty() || host_owner != local;
            if self.upsert_mesh_row(
                tx,
                RowKey {
                    host_owner: &host_owner,
                    noun: &noun,
                    name: &name,
                },
                MeshRowUpdate {
                    payload_json: &json,
                    updated_at: &updated_at,
                    updated_by: &updated_by,
                    is_replica,
                    uuidv7: &uuidv7,
                    version,
                },
            )? {
                merged += 1;
            }
        }
        Ok(merged)
    }
}

fn converge_row_id(tx: Tx<'_>, key: RowKey<'_>, uuidv7: &str) -> Result<bool> {
    if uuidv7.is_empty() {
        return Ok(false);
    }
    let Some(local) = get_owned_in(tx, key.host_owner, key.noun, key.name)? else {
        return Ok(false);
    };
    if uuidv7 >= local.id.as_str() {
        return Ok(false);
    }
    tx.update_matching::<ConfigHistoryEntry>(
        &[("row_id", text(&local.id))],
        &ConfigHistoryEntryChanges {
            row_id: Some(uuidv7.to_owned()),
            ..ConfigHistoryEntryChanges::default()
        },
    )?;
    tx.delete::<ConfigRow, _>(&local.id)?;
    tx.insert(&ConfigRow {
        id: uuidv7.to_owned(),
        uuidv7: Some(uuidv7.to_owned()),
        ..local
    })?;
    Ok(true)
}

fn incoming_origin(origin: String, host_owner: &str) -> String {
    if origin.is_empty() {
        ::replicate::replicate_table::current_merge_peer().unwrap_or_else(|| host_owner.to_owned())
    } else {
        origin
    }
}

pub fn set(
    local_host: &str,
    key: RowKey<'_>,
    payload_json: &str,
    updated_by: &str,
) -> Result<bool> {
    let created = db::table::in_transaction(|tx| {
        set_unannounced_in(tx, local_host, key, payload_json, updated_by)
    })?;
    announce_rows_changed();
    Ok(created)
}

pub fn announce_rows_changed() {
    db::replicate::notify_write(ConfigRow::TABLE);
}

pub fn set_unannounced_in(
    tx: Tx<'_>,
    local_host: &str,
    key: RowKey<'_>,
    payload_json: &str,
    updated_by: &str,
) -> Result<bool> {
    STORE.set_unannounced(
        tx,
        local_host,
        key,
        LocalRowWrite {
            payload_json,
            updated_by,
        },
    )
}

pub fn upsert_mesh_row(key: RowKey<'_>, update: MeshRowUpdate<'_>) -> Result<bool> {
    db::table::in_transaction(|tx| STORE.upsert_mesh_row(tx, key, update))
}

const UNHASHED_COLUMNS: &[&str] = &["version", "origin"];

impl Replicated for ConfigRow {
    fn export(tx: Tx<'_>) -> Result<ReplicaJson> {
        let mut rows = tx.matching::<Self>(&[])?;
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(ReplicaJson::Array(
            rows.into_iter()
                .map(|r| {
                    serde_json::json!({
                        "host_owner": r.host_owner,
                        "noun":       r.noun,
                        "name":       r.name,
                        "json":       r.json,
                        "updated_at": r.updated_at,
                        "updated_by": r.updated_by,
                        "uuidv7":     r.uuidv7.unwrap_or_default(),
                        "version":    r.version,
                        "origin":     r.origin,
                    })
                })
                .collect(),
        ))
    }

    fn merge(tx: Tx<'_>, rows: ReplicaJson) -> Result<usize> {
        STORE.merge(tx, rows)
    }

    fn peer_may_delete(tx: Tx<'_>, row_id: &str) -> bool {
        let sender = ::replicate::replicate_table::current_merge_peer();
        tx.get::<Self, _>(&row_id)
            .ok()
            .flatten()
            .is_some_and(|row| {
                PEER_WRITABLE_NOUNS.contains(&row.noun.as_str())
                    && sender.as_deref() == Some(row.host_owner.as_str())
            })
    }
}

inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: ConfigRow::TABLE,
        export: db::table::export_replica::<ConfigRow>,
        merge: db::table::merge_replica::<ConfigRow>,
        keys: &["id"],
        peer_delete: Some(db::table::peer_may_delete_replica::<ConfigRow>),
        unhashed: UNHASHED_COLUMNS,
    }
}

fn provided_row(tx: Tx<'_>, row: db::ConfigRowName<'_>) -> Result<Option<String>> {
    Ok(get_local_in(tx, row.noun, row.name)?.map(|row| row.json))
}

fn provided_set(tx: Tx<'_>, write: db::ConfigRowWrite<'_>) -> Result<()> {
    set_unannounced_in(
        tx,
        write.local_host,
        RowKey {
            host_owner: write.local_host,
            noun: write.noun,
            name: write.name,
        },
        write.json,
        write.updated_by,
    )?;
    announce_rows_changed();
    Ok(())
}

inventory::submit! { db::ConfigRows { get: provided_row, set: provided_set } }

pub fn delete(local_host: &str, key: RowKey<'_>, deleted_by: &str) -> Result<bool> {
    let removed =
        db::table::in_transaction(|tx| delete_unannounced_in(tx, local_host, key, deleted_by))?;
    if removed {
        announce_rows_changed();
    }
    Ok(removed)
}

pub fn delete_unannounced_in(
    tx: Tx<'_>,
    local_host: &str,
    key: RowKey<'_>,
    deleted_by: &str,
) -> Result<bool> {
    let RowKey {
        host_owner,
        noun,
        name,
    } = key;
    if host_owner != local_host {
        bail!(
            "refusing to delete config row owned by '{host_owner}' from host '{local_host}' \
             — route via mesh once peer dispatch lands (§3.3)"
        );
    }
    let Some(row) = get_owned_in(tx, host_owner, noun, name)? else {
        return Ok(false);
    };
    record_history(tx, &row.id, &row.json, deleted_by)?;
    let removed = tx.delete::<ConfigRow, _>(&row.id)?;
    if removed {
        db::replication_ops::note_delete_in(
            tx,
            ConfigRow::TABLE,
            "id",
            &row.id,
            utils::time::now_millis_since_epoch(),
        )?;
    }
    Ok(removed)
}

pub fn history(row_id: &str) -> Result<Vec<ConfigHistoryEntry>> {
    let mut entries = Table::<ConfigHistoryEntry>::matching(&[("row_id", text(row_id))])?;
    entries.sort_by_key(|e| std::cmp::Reverse(e.id));
    Ok(entries)
}

fn record_history(tx: Tx<'_>, row_id: &str, prior_json: &str, changed_by: &str) -> Result<()> {
    tx.insert(&ConfigHistoryEntry {
        id: 0,
        row_id: row_id.to_owned(),
        prior_json: prior_json.to_owned(),
        changed_at: utils::time::now_rfc3339(),
        changed_by: changed_by.to_owned(),
        uuidv7: None,
    })
}

pub fn newest_per_name<T: serde::de::DeserializeOwned>(noun: &str) -> Result<Vec<(String, T)>> {
    let mut rows = Table::<ConfigRow>::matching(&[("noun", text(noun))])?;
    rows.sort_by(|a, b| (&a.name, b.version, &b.origin).cmp(&(&b.name, a.version, &a.origin)));
    let mut newest: Vec<(String, T)> = Vec::new();
    for row in rows {
        if newest.last().is_some_and(|(held, _)| *held == row.name) {
            continue;
        }
        let value = serde_json::from_str(&row.json)
            .with_context(|| format!("{noun}/{} row is malformed", row.name))?;
        newest.push((row.name, value));
    }
    Ok(newest)
}

pub fn set_local<T: serde::Serialize>(noun: &str, name: &str, value: &T) -> Result<()> {
    let json = serde_json::to_string(value)?;
    db::table::in_transaction(|tx| {
        let owner = db::local_system_id_in(tx);
        set_unannounced_in(
            tx,
            &owner,
            RowKey {
                host_owner: &owner,
                noun,
                name,
            },
            &json,
            &owner,
        )
    })?;
    announce_rows_changed();
    Ok(())
}

#[cfg(test)]
mod tests;
