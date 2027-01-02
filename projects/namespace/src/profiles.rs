use anyhow::Result;
use db::table::{Table, Where};

use crate::Role;

impl db::schema::Column for Role {
    const KIND: db::schema::ColumnKind = db::schema::ColumnKind::Text;
    const CHECK: Option<db::schema::ColumnCheck> =
        Some(db::schema::ColumnCheck::OneOf(&["viewer", "collaborator"]));
}

#[orca::object(
    table = "profiles",
    index(name = "profiles_owner_name", columns = ["owner_user_id", "name"], unique),
    index(name = "idx_profiles_owner", columns = ["owner_user_id"])
)]
#[derive(Debug, Clone)]
pub struct ProfileRow {
    #[orca(key)]
    pub id: String,
    pub name: String,
    pub owner_user_id: String,
    pub description: Option<String>,
    #[orca(default = now)]
    pub created_at: String,
    #[orca(default = now)]
    pub updated_at: utils::time::Timestamp,
}

#[orca::object(
    table = "profile_shares",
    key = ["profile_id", "user_id"],
    index(name = "idx_profile_shares_user", columns = ["user_id"])
)]
#[derive(Debug, Clone)]
pub struct ShareRow {
    #[orca(references = ProfileRow, cascade)]
    pub profile_id: String,
    pub user_id: String,
    pub role: Role,
    #[orca(default = now)]
    pub shared_at: String,
}

#[orca::object(table = "user_active_profile")]
#[derive(Debug, Clone)]
pub struct ActiveProfileRow {
    #[orca(key)]
    pub user_id: String,
    #[orca(references = ProfileRow, cascade)]
    pub profile_id: String,
    #[orca(default = now)]
    pub updated_at: String,
}

#[orca::object(table = "profile_credentials", key = ["profile_id", "key"])]
#[derive(Debug, Clone)]
pub struct ProfileCredentialRow {
    #[orca(references = ProfileRow, cascade)]
    pub profile_id: String,
    pub key: String,
    pub value: String,
    #[orca(default = now)]
    pub updated_at: String,
}

pub fn create(
    id: &str,
    name: &str,
    owner_user_id: &str,
    description: Option<&str>,
) -> Result<ProfileRow> {
    Table::<ProfileRow>::insert_returning(&ProfileRow {
        id: id.to_owned(),
        name: name.to_owned(),
        owner_user_id: owner_user_id.to_owned(),
        description: description.map(str::to_owned),
        created_at: String::new(),
        updated_at: utils::time::now(),
    })
}

pub fn get(id: &str) -> Result<Option<ProfileRow>> {
    Table::<ProfileRow>::get(&id)
}

pub fn get_by_owner_and_name(owner_user_id: &str, name: &str) -> Result<Option<ProfileRow>> {
    let owned = Where::<ProfileRow>::new()
        .is(ProfileRowColumn::OwnerUserId, owner_user_id)?
        .is(ProfileRowColumn::Name, name)?;
    Ok(Table::<ProfileRow>::matching(&owned)?.into_iter().next())
}

pub fn list_for_user(user_id: &str) -> Result<Vec<ProfileRow>> {
    let mut rows = Table::<ProfileRow>::matching(
        &Where::<ProfileRow>::new().is(ProfileRowColumn::OwnerUserId, user_id)?,
    )?;
    let shared = Table::<ShareRow>::join_matching::<ProfileRow>(
        (ShareRowColumn::ProfileId, ProfileRowColumn::Id),
        &Where::<ShareRow>::new().is(ShareRowColumn::UserId, user_id)?,
    )?;
    rows.extend(
        shared
            .into_iter()
            .map(|(_, profile)| profile)
            .filter(|profile| profile.owner_user_id != user_id),
    );
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

pub fn update(id: &str, name: Option<&str>, description: Option<&str>) -> Result<bool> {
    Table::<ProfileRow>::update(
        &id,
        &ProfileRowChanges {
            name: name.map(str::to_owned),
            description: description.map(str::to_owned),
            updated_at: Some(utils::time::now()),
            ..ProfileRowChanges::default()
        },
    )
}

pub fn delete(id: &str) -> Result<bool> {
    Table::<ProfileRow>::delete(&id)
}

pub fn share(profile_id: &str, user_id: &str, role: &str) -> Result<()> {
    Table::<ShareRow>::upsert(&ShareRow {
        profile_id: profile_id.to_owned(),
        user_id: user_id.to_owned(),
        role: Role::parse(role).map_err(|_| {
            anyhow::anyhow!("invalid role '{role}' (expected 'viewer' or 'collaborator')")
        })?,
        shared_at: String::new(),
    })
}

pub fn unshare(profile_id: &str, user_id: &str) -> Result<bool> {
    Table::<ShareRow>::delete(&(profile_id, user_id))
}

pub fn list_shares(profile_id: &str) -> Result<Vec<ShareRow>> {
    let mut rows = Table::<ProfileRow>::children::<ShareRow, _>(&profile_id)?;
    rows.sort_by(|a, b| a.user_id.cmp(&b.user_id));
    Ok(rows)
}

pub fn role_for_user(profile_id: &str, user_id: &str) -> Result<Option<String>> {
    if get(profile_id)?.is_some_and(|p| p.owner_user_id == user_id) {
        return Ok(Some("owner".to_owned()));
    }
    Ok(Table::<ShareRow>::get(&(profile_id, user_id))?.map(|s| s.role.as_str().to_owned()))
}

pub fn set_active(user_id: &str, profile_id: &str) -> Result<()> {
    Table::<ActiveProfileRow>::upsert(&ActiveProfileRow {
        user_id: user_id.to_owned(),
        profile_id: profile_id.to_owned(),
        updated_at: String::new(),
    })
}

pub fn get_active(user_id: &str) -> Result<Option<String>> {
    Ok(Table::<ActiveProfileRow>::get(&user_id)?.map(|row| row.profile_id))
}

pub fn set_credential(profile_id: &str, key: &str, value: &str) -> Result<()> {
    Table::<ProfileCredentialRow>::upsert(&ProfileCredentialRow {
        profile_id: profile_id.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        updated_at: String::new(),
    })
}

pub fn credential(profile_id: &str, key: &str) -> Result<Option<String>> {
    Ok(Table::<ProfileCredentialRow>::get(&(profile_id, key))?.map(|row| row.value))
}
