use anyhow::Result;
use contract::OrcaError;
use db::consistent::{Cell, Consistent, DeleteSeal, WriteOutcome};
use db::table::Table;
use rusqlite::{OptionalExtension, params};
use std::path::PathBuf;
use std::sync::OnceLock;

const PASSKEYS: &str = "user_passkeys";
const CEREMONY_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_OPEN_CEREMONIES: usize = 1024;

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, tier = "consistent", table = "user_passkeys", mutable = "name,sign_count,backup,suspect,version,last_used_at,updated_at,sealed_by,sealed_at,seal", verify = seal_holds, delete = "sealed_tombstone", node_only_read = true)
)]
#[derive(orca::SqlRow)]
#[sql(table = "user_passkeys", key = "id")]
pub struct StoredPasskey {
    pub id: String,
    pub user_id: String,
    pub user_handle: String,
    pub rp_id: String,
    pub name: String,
    pub public_key: String,
    pub sign_count: i64,
    pub backup: super::verify::PasskeyBackup,
    pub suspect: bool,
    pub version: i64,
    pub aaguid: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub updated_at: String,
    pub sealed_by: String,
    pub sealed_at: String,
    pub seal: String,
}

type Passkeys = Consistent<StoredPasskey>;

pub fn verified_here(id: &str) -> Result<Option<u32>> {
    let id = id.to_owned();
    db::pool::Db::process().read(move |conn| {
        let count = conn
            .query_row(
                "SELECT sign_count FROM passkey_verified_counts WHERE passkey_id = ?1",
                params![id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(count.map(u32::try_from).transpose()?)
    })
}

pub fn note_verified(id: &str, sign_count: u32) -> Result<()> {
    let id = id.to_owned();
    db::pool::Db::process().write(move |conn| {
        conn.execute(
            "INSERT INTO passkey_verified_counts (passkey_id, sign_count) VALUES (?1, ?2)
             ON CONFLICT(passkey_id) DO UPDATE SET sign_count = excluded.sign_count",
            params![id, sign_count],
        )?;
        Ok(())
    })
}

#[orca::object(no_schema, copy, eq, rename_all = "snake_case")]
pub enum CeremonyKind {
    Register,
    Assert,
    SignIn,
}

#[orca::object(no_schema, eq, verbatim)]
#[derive(orca::SqlRow)]
#[sql(table = "webauthn_ceremonies", key = "id")]
pub struct Ceremony {
    pub id: String,
    pub kind: CeremonyKind,
    pub user_id: String,
    pub challenge: String,
    pub rp_id: String,
    pub origins: String,
    pub name: String,
    pub expires_at: i64,
}

type Ceremonies = Table<Ceremony>;

pub fn of_user(user_id: &str) -> Result<Vec<StoredPasskey>> {
    let mut rows = Passkeys::matching(&[("user_id", db::table::value(user_id)?)])?;
    rows.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(rows)
}

pub fn get(id: &str) -> Result<Option<StoredPasskey>> {
    Passkeys::get(&id)
}

pub trait RowSealer: Send + Sync {
    fn member(&self) -> Result<String>;
    fn seal(&self, message: &[u8]) -> Result<String>;
}

#[derive(Debug)]
pub struct PkiSealer(pub Option<PathBuf>);

impl PkiSealer {
    fn pki(&self) -> Result<PathBuf> {
        self.0
            .clone()
            .map_or_else(contract::config::paths::pki_dir, Ok)
    }
}

impl RowSealer for PkiSealer {
    fn member(&self) -> Result<String> {
        db::mesh::row_seal::member_in(&self.pki()?)
    }

    fn seal(&self, message: &[u8]) -> Result<String> {
        db::mesh::row_seal::seal_in(&self.pki()?, message)
    }
}

static SEALER: OnceLock<Box<dyn RowSealer>> = OnceLock::new();

pub fn install_sealer(sealer: Box<dyn RowSealer>) {
    SEALER.set(sealer).ok();
}

pub(crate) fn sealer() -> &'static dyn RowSealer {
    SEALER.get_or_init(|| Box::new(PkiSealer(None))).as_ref()
}

pub fn sealed_by(
    sealer: &dyn RowSealer,
    mut row: StoredPasskey,
    at: String,
) -> Result<StoredPasskey> {
    row.sealed_by = sealer.member()?;
    row.sealed_at = at;
    row.version += 1;
    row.seal = sealer.seal(&row.seal_message()?)?;
    Ok(row)
}

impl StoredPasskey {
    fn seal_message(&self) -> Result<Vec<u8>> {
        orca::replicate_table::seal_message(
            PASSKEYS,
            &[
                ("id", serde_json::to_value(&self.id)?),
                ("user_id", serde_json::to_value(&self.user_id)?),
                ("user_handle", serde_json::to_value(&self.user_handle)?),
                ("rp_id", serde_json::to_value(&self.rp_id)?),
                ("public_key", serde_json::to_value(&self.public_key)?),
                ("aaguid", serde_json::to_value(&self.aaguid)?),
                ("created_at", serde_json::to_value(&self.created_at)?),
                ("name", serde_json::to_value(&self.name)?),
                ("backup", serde_json::to_value(self.backup)?),
                ("last_used_at", serde_json::to_value(&self.last_used_at)?),
                ("suspect", serde_json::to_value(self.suspect)?),
                ("sign_count", serde_json::to_value(self.sign_count)?),
                ("version", serde_json::to_value(self.version)?),
            ],
            &self.sealed_by,
            &self.sealed_at,
        )
    }
}

const MAX_FIRST_SEEN_SIGN_COUNT: i64 = 1_000_000;
const MAX_SIGN_COUNT_STEP: i64 = 1_000;

fn seal_holds(
    conn: &rusqlite::Connection,
    before: Option<&StoredPasskey>,
    row: &StoredPasskey,
) -> bool {
    (0..=i64::from(u32::MAX)).contains(&row.sign_count)
        && owner_is_a_user(conn, &row.user_id)
        && before.map_or(row.sign_count <= MAX_FIRST_SEEN_SIGN_COUNT, |before| {
            row.version > before.version
                && sign_count_advances(before, row)
                && (!before.suspect || row.suspect)
        })
        && row.seal_message().is_ok_and(|message| {
            orca::replicate_table::seal_holds(conn, &row.sealed_by, &message, &row.seal)
        })
}

fn owner_is_a_user(conn: &rusqlite::Connection, user_id: &str) -> bool {
    identities::users::find_by_id(conn, user_id).is_ok_and(|found| found.is_some())
}

fn sign_count_advances(before: &StoredPasskey, row: &StoredPasskey) -> bool {
    row.sign_count == before.sign_count
        || (row.sign_count > before.sign_count
            && row.sign_count - before.sign_count <= MAX_SIGN_COUNT_STEP
            && used_later(row.last_used_at.as_deref(), before.last_used_at.as_deref()))
}

fn used_later(row: Option<&str>, before: Option<&str>) -> bool {
    let at = |stamp: Option<&str>| stamp.and_then(|s| utils::time::Timestamp::parse_stored(s).ok());
    match (at(row), at(before)) {
        (Some(row), Some(before)) => row > before,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

pub fn insert(row: StoredPasskey) -> Result<StoredPasskey> {
    if Passkeys::get(&row.id)?.is_some() {
        return Err(OrcaError::conflict("this passkey is already registered").into());
    }
    let row = sealed_by(sealer(), row, utils::time::now_rfc3339())?;
    if Passkeys::insert(&row)? == WriteOutcome::Applied {
        note_verified(&row.id, u32::try_from(row.sign_count)?)?;
        Ok(row)
    } else {
        Err(OrcaError::conflict("this passkey is already registered").into())
    }
}

pub fn update(row: &StoredPasskey) -> Result<()> {
    let row = sealed_by(sealer(), row.clone(), utils::time::now_rfc3339())?;
    Passkeys::update(&row)?.require(format_args!("passkey {}", row.id))
}

pub fn mark_suspect(id: &str) -> Result<StoredPasskey> {
    let mut row = Passkeys::get(&id)?.ok_or_else(|| OrcaError::not_found("no such passkey"))?;
    if row.sealed_by != sealer().member()? {
        return Err(OrcaError::conflict(format!(
            "only system {}, which registered this passkey, may flag it",
            row.sealed_by
        ))
        .into());
    }
    let now = utils::time::now_rfc3339();
    row.suspect = true;
    row.updated_at.clone_from(&now);
    let row = sealed_by(sealer(), row, now)?;
    Passkeys::update(&row)?.require(format_args!("passkey {}", row.id))?;
    Ok(row)
}

pub fn delete(id: &str) -> Result<bool> {
    let sealed_by = sealer().member()?;
    let sealed_at = utils::time::now_rfc3339();
    let message = db::consistent::delete_seal_message(
        PASSKEYS,
        &Cell::Text(id.to_owned()),
        &sealed_by,
        &sealed_at,
    )?;
    let seal = DeleteSeal {
        seal: sealer().seal(&message)?,
        sealed_by,
        sealed_at,
    };
    let deleted = Passkeys::sealed_delete(&id, seal)? == WriteOutcome::Applied;
    if deleted {
        let id = id.to_owned();
        db::pool::Db::process().write(move |conn| {
            conn.execute(
                "DELETE FROM passkey_verified_counts WHERE passkey_id = ?1",
                params![id],
            )?;
            Ok(())
        })?;
    }
    Ok(deleted)
}

pub fn user_handle(user_id: &str) -> Result<Vec<u8>> {
    let user_id = user_id.to_owned();
    db::pool::Db::process()
        .read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT user_handle FROM users WHERE id = ?1",
                    params![user_id],
                    |r| r.get::<_, Option<Vec<u8>>>(0),
                )
                .optional()?
                .flatten())
        })?
        .ok_or_else(|| OrcaError::not_found("no such user").into())
}

#[derive(Debug, Clone, Copy)]
pub struct NewCeremony<'a> {
    pub kind: CeremonyKind,
    pub user_id: &'a str,
    pub challenge: &'a str,
    pub rp: &'a super::verify::RelyingParty,
    pub name: &'a str,
}

const OWNER_SEPARATOR: char = '.';

#[must_use]
pub fn owner_of(id: &str) -> Option<&str> {
    id.split_once(OWNER_SEPARATOR).map(|(owner, _)| owner)
}

pub fn open(new: NewCeremony<'_>) -> Result<String> {
    open_as(&sealer().member()?, new)
}

pub fn open_as(member: &str, new: NewCeremony<'_>) -> Result<String> {
    let now = utils::time::now_millis_since_epoch();
    Ceremonies::delete_below("expires_at", now.into())?;
    if Ceremonies::count_above("expires_at", now.into())? >= MAX_OPEN_CEREMONIES {
        return Err(OrcaError::rate_limited("too many passkey ceremonies are open").into());
    }
    let id = format!("{member}{OWNER_SEPARATOR}{}", utils::id::new());
    Ceremonies::insert(&Ceremony {
        id: id.clone(),
        kind: new.kind,
        user_id: new.user_id.to_owned(),
        challenge: new.challenge.to_owned(),
        rp_id: new.rp.id.clone(),
        origins: new.rp.origins.join(","),
        name: new.name.to_owned(),
        expires_at: now + CEREMONY_TTL_MS,
    })?;
    Ok(id)
}

pub fn take(id: &str, kind: CeremonyKind, user_id: &str) -> Result<Ceremony> {
    take_as(&sealer().member()?, id, kind, user_id)
}

pub fn take_as(member: &str, id: &str, kind: CeremonyKind, user_id: &str) -> Result<Ceremony> {
    let refused = || OrcaError::unauthorized("that passkey ceremony is unknown or expired");
    let owner = owner_of(id).ok_or_else(refused)?;
    if owner != member {
        return Err(OrcaError::conflict(format!(
            "this passkey ceremony began on system {owner}; finish it there"
        ))
        .into());
    }
    let row = Ceremonies::take_matching(&[
        ("id", db::table::value(id)?),
        ("user_id", db::table::value(user_id)?),
        ("kind", db::table::value(&kind)?),
    ])?
    .ok_or_else(refused)?;
    if row.expires_at <= utils::time::now_millis_since_epoch() {
        return Err(refused().into());
    }
    Ok(row)
}

impl Ceremony {
    #[must_use]
    pub fn relying_party(&self) -> super::verify::RelyingParty {
        super::verify::RelyingParty {
            id: self.rp_id.clone(),
            origins: self
                .origins
                .split(',')
                .filter(|o| !o.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }
}
