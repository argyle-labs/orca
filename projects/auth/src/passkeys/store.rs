use anyhow::Result;
use contract::OrcaError;
use db::table::Table;

const PASSKEYS: &str = "user_passkeys";
const CEREMONIES: &str = "webauthn_ceremonies";
const CEREMONY_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_OPEN_CEREMONIES: usize = 1024;

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, table = "user_passkeys", lww = "updated_at", peer_writable = "user_id,name,public_key,sign_count,backup_eligible,backed_up,aaguid,created_at,last_used_at")
)]
#[derive(orca::SqlRow)]
#[sql(table = "user_passkeys", key = "id")]
pub struct StoredPasskey {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub public_key: String,
    pub sign_count: i64,
    pub backup_eligible: bool,
    pub backed_up: bool,
    pub aaguid: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub updated_at: String,
}

type Passkeys = Table<StoredPasskey>;

#[orca::object(no_schema, copy, eq, rename_all = "snake_case")]
pub enum CeremonyKind {
    Register,
    Assert,
    SignIn,
}

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, table = "webauthn_ceremonies", lww = "updated_at", immutable = "true")
)]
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
    pub updated_at: String,
}

type Ceremonies = Table<Ceremony>;

fn forget(entity: &'static str, id: &str) -> Result<()> {
    let id = id.to_owned();
    db::pool::Db::process().write(move |conn| {
        db::replication_ops::note_delete(
            conn,
            entity,
            "id",
            &id,
            utils::time::now_millis_since_epoch(),
        )
    })?;
    db::replicate::notify_write(entity);
    Ok(())
}

pub fn of_user(user_id: &str) -> Result<Vec<StoredPasskey>> {
    let mut rows = Passkeys::matching(&[("user_id", db::table::value(user_id)?)])?;
    rows.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(rows)
}

pub fn get(id: &str) -> Result<Option<StoredPasskey>> {
    Passkeys::get(&id)
}

pub fn insert(row: &StoredPasskey) -> Result<()> {
    if Passkeys::get(&row.id)?.is_some() {
        return Err(OrcaError::conflict("this passkey is already registered").into());
    }
    Passkeys::insert(row)?;
    db::replicate::notify_write(PASSKEYS);
    Ok(())
}

pub fn update(row: &StoredPasskey) -> Result<()> {
    Passkeys::overwrite(row)?;
    db::replicate::notify_write(PASSKEYS);
    Ok(())
}

pub fn delete(id: &str) -> Result<bool> {
    let deleted = Passkeys::delete(&id)?;
    if deleted {
        forget(PASSKEYS, id)?;
    }
    Ok(deleted)
}

#[derive(Debug, Clone, Copy)]
pub struct NewCeremony<'a> {
    pub kind: CeremonyKind,
    pub user_id: &'a str,
    pub challenge: &'a str,
    pub rp: &'a super::verify::RelyingParty,
    pub name: &'a str,
}

pub fn open(new: NewCeremony<'_>) -> Result<String> {
    let now = utils::time::now_millis_since_epoch();
    let (live, expired): (Vec<_>, Vec<_>) = Ceremonies::all()?
        .into_iter()
        .partition(|c| c.expires_at > now);
    for stale in expired {
        if Ceremonies::delete(&stale.id)? {
            forget(CEREMONIES, &stale.id)?;
        }
    }
    if live.len() >= MAX_OPEN_CEREMONIES {
        return Err(OrcaError::rate_limited("too many passkey ceremonies are open").into());
    }
    let id = utils::id::new();
    Ceremonies::insert(&Ceremony {
        id: id.clone(),
        kind: new.kind,
        user_id: new.user_id.to_owned(),
        challenge: new.challenge.to_owned(),
        rp_id: new.rp.id.clone(),
        origins: new.rp.origins.join(","),
        name: new.name.to_owned(),
        expires_at: now + CEREMONY_TTL_MS,
        updated_at: utils::time::now_rfc3339(),
    })?;
    db::replicate::notify_write(CEREMONIES);
    Ok(id)
}

pub fn take(id: &str, kind: CeremonyKind, user_id: &str) -> Result<Ceremony> {
    let refused = || OrcaError::unauthorized("that passkey ceremony is unknown or expired");
    let row = Ceremonies::get(&id)?.ok_or_else(refused)?;
    if !Ceremonies::delete(&id)? {
        return Err(refused().into());
    }
    forget(CEREMONIES, id)?;
    if row.kind != kind
        || row.user_id != user_id
        || row.expires_at <= utils::time::now_millis_since_epoch()
    {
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
