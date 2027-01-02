use std::time::Duration;

use anyhow::{Result, bail};
use contract::grants::GrantDef;
use db::table::{Json, Table, Tx, Where, in_transaction};
use rand::Rng;
use utils::hash;

const TOKEN_PREFIX: &str = "orca_inv_";
const DEFAULT_EXPIRES_IN: &str = "7d";
const MAX_EXPIRES_IN: Duration = Duration::from_hours(720);
const MAX_USES: u32 = 100;
const PUBLIC_URL_SETTING: &str = "web.public_url";
const MAX_NOTE_CHARS: usize = 500;

#[orca::object(eq, rename_all = "snake_case")]
#[orca(tag = "kind")]
pub enum SendTo {
    Email { address: String },
    Phone { number: String },
}

impl SendTo {
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.contains('@') {
            if !identities::users::is_plausible_email(s) {
                bail!("send_to is not a plausible email address");
            }
            return Ok(Self::Email { address: s.into() });
        }
        let Some(digits) = s.strip_prefix('+') else {
            bail!("send_to must be an email address or an E.164 phone number such as +15551234567");
        };
        if !(8..=15).contains(&digits.len())
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || digits.starts_with('0')
        {
            bail!("send_to is not an E.164 phone number");
        }
        Ok(Self::Phone { number: s.into() })
    }

    fn columns(&self) -> (&'static str, &str) {
        match self {
            Self::Email { address } => ("email", address),
            Self::Phone { number } => ("phone", number),
        }
    }

    fn from_columns(kind: Option<&str>, value: Option<String>) -> Option<Self> {
        match (kind, value) {
            (Some("email"), Some(address)) => Some(Self::Email { address }),
            (Some("phone"), Some(number)) => Some(Self::Phone { number }),
            _ => None,
        }
    }
}

#[orca::object(
    aliases = snake,
    eq,
    description = "Device access the invitee is meant to get through the `network.access` seam. Stored only: nothing is provisioned until that seam exists.",
)]
pub struct DeviceAccess {
    pub provider: String,
    #[orca(default)]
    pub tags: Vec<String>,
}

fn valid_device_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_:.".contains(&b))
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum InviteStatus {
    Pending,
    Used,
    Expired,
    Revoked,
}

#[orca::object(aliases = snake, eq)]
pub struct Redemption {
    pub user_id: String,
    pub username: String,
    pub redeemed_at: String,
}

pub fn validate_grants(ids: &[String], inviter_role: &str) -> Result<Vec<&'static GrantDef>> {
    if ids.is_empty() {
        bail!("an invite needs at least one grant");
    }
    let mut defs: Vec<&'static GrantDef> = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(def) = contract::grants::lookup(id) else {
            bail!("unknown grant '{id}'");
        };
        if defs.iter().any(|d| d.id == def.id) {
            bail!("grant '{id}' is listed twice");
        }
        defs.push(def);
    }
    let [role] = defs.as_slice() else {
        bail!("an invite carries exactly one role grant");
    };
    if contract::roles::role_rank(role.role) > contract::roles::role_rank(inviter_role) {
        return Err(contract::refusal::denied(
            "users.create",
            &format!(
                "grant '{}' outranks the inviter's role '{inviter_role}'",
                role.id
            ),
        )
        .into());
    }
    Ok(defs)
}

pub(crate) fn role_of(grants: &[String]) -> Option<&'static str> {
    match grants {
        [id] => contract::grants::lookup(id).map(|g| g.role),
        _ => None,
    }
}

pub fn parse_expires_in(s: &str) -> Result<Duration> {
    let s = s.trim();
    let (num, unit_secs) = if let Some(hours) = s.strip_suffix('h') {
        (hours, 3_600)
    } else if let Some(days) = s.strip_suffix('d') {
        (days, 86_400)
    } else {
        bail!("expires_in must look like 12h or 7d")
    };
    let n: u64 = num
        .parse()
        .map_err(|_| anyhow::anyhow!("expires_in must look like 12h or 7d"))?;
    let dur = Duration::from_secs(n.saturating_mul(unit_secs));
    if n == 0 || dur > MAX_EXPIRES_IN {
        bail!("expires_in must be between 1h and 30d");
    }
    Ok(dur)
}

fn mint_token(raw: &[u8; 32]) -> (String, String) {
    let plaintext = format!("{TOKEN_PREFIX}{}", hash::hex_encode(raw));
    let token_hash = token_hash(&plaintext);
    (plaintext, token_hash)
}

#[must_use]
pub fn token_hash(token: &str) -> String {
    hash::sha256_hex(token.as_bytes())
}

fn signup_link(base: Option<&str>, token: &str) -> String {
    let base = base.map_or("", |b| b.trim().trim_end_matches('/'));
    format!("{base}/signup#invite={token}")
}

pub(crate) fn rfc3339_from_millis(ms: i64) -> String {
    utils::time::Timestamp::from_unix_millis(ms)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}

#[orca::object(table = "invites")]
#[derive(Debug, Clone)]
pub struct Invite {
    #[orca(key)]
    pub id: String,
    #[orca(unique)]
    pub token_hash: String,
    pub created_by: String,
    pub created_by_name: String,
    pub note: Option<String>,
    pub grants: Json<Vec<String>>,
    pub send_to_kind: Option<String>,
    pub send_to: Option<String>,
    pub device_access: Option<Json<DeviceAccess>>,
    pub max_uses: u32,
    #[orca(default = 0)]
    pub uses: u32,
    pub created_at: i64,
    pub expires_at: i64,
    pub revoked_at: Option<i64>,
}

#[orca::object(
    table = "invite_redemptions",
    key = ["invite_id", "user_id"],
    index(name = "idx_invite_redemptions_invite", columns = ["invite_id"])
)]
#[derive(Debug, Clone)]
pub struct InviteRedemption {
    #[orca(references = Invite, cascade)]
    pub invite_id: String,
    pub user_id: String,
    pub username: String,
    pub redeemed_at: i64,
}

impl Invite {
    const fn open(&self, now_ms: i64) -> bool {
        self.revoked_at.is_none() && self.expires_at > now_ms && self.uses < self.max_uses
    }
}

#[derive(Debug)]
pub struct NewInvite<'a> {
    pub id: &'a str,
    pub token_hash: &'a str,
    pub created_by: &'a str,
    pub created_by_name: &'a str,
    pub note: Option<&'a str>,
    pub grants: &'a [String],
    pub send_to: Option<&'a SendTo>,
    pub device_access: Option<&'a DeviceAccess>,
    pub max_uses: u32,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

pub fn insert(inv: &NewInvite<'_>) -> Result<()> {
    let (kind, to) = inv.send_to.map(SendTo::columns).unzip();
    Table::<Invite>::insert(&Invite {
        id: inv.id.to_owned(),
        token_hash: inv.token_hash.to_owned(),
        created_by: inv.created_by.to_owned(),
        created_by_name: inv.created_by_name.to_owned(),
        note: inv.note.map(ToOwned::to_owned),
        grants: Json(inv.grants.to_vec()),
        send_to_kind: kind.map(ToOwned::to_owned),
        send_to: to.map(ToOwned::to_owned),
        device_access: inv.device_access.cloned().map(Json),
        max_uses: inv.max_uses,
        uses: 0,
        created_at: inv.created_at_ms,
        expires_at: inv.expires_at_ms,
        revoked_at: None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRow {
    pub id: String,
    pub created_by_name: String,
    pub note: Option<String>,
    pub grants: Vec<String>,
    pub send_to: Option<SendTo>,
    pub device_access: Option<DeviceAccess>,
    pub max_uses: u32,
    pub uses: u32,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub redemptions: Vec<Redemption>,
}

impl InviteRow {
    #[must_use]
    pub const fn status(&self, now_ms: i64) -> InviteStatus {
        if self.revoked_at_ms.is_some() {
            InviteStatus::Revoked
        } else if self.uses >= self.max_uses {
            InviteStatus::Used
        } else if self.expires_at_ms <= now_ms {
            InviteStatus::Expired
        } else {
            InviteStatus::Pending
        }
    }

    fn of(invite: Invite, mut redeemed: Vec<InviteRedemption>) -> Self {
        redeemed.sort_by_key(|r| r.redeemed_at);
        Self {
            send_to: SendTo::from_columns(invite.send_to_kind.as_deref(), invite.send_to),
            id: invite.id,
            created_by_name: invite.created_by_name,
            note: invite.note,
            grants: invite.grants.0,
            device_access: invite.device_access.map(|d| d.0),
            max_uses: invite.max_uses,
            uses: invite.uses,
            created_at_ms: invite.created_at,
            expires_at_ms: invite.expires_at,
            revoked_at_ms: invite.revoked_at,
            redemptions: redeemed
                .into_iter()
                .map(|r| Redemption {
                    user_id: r.user_id,
                    username: r.username,
                    redeemed_at: rfc3339_from_millis(r.redeemed_at),
                })
                .collect(),
        }
    }
}

pub fn list() -> Result<Vec<InviteRow>> {
    let mut invites = Table::<Invite>::all()?;
    invites.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
    Ok(Table::<Invite>::with::<InviteRedemption>(invites)?
        .into_iter()
        .map(|(invite, redeemed)| InviteRow::of(invite, redeemed))
        .collect())
}

pub fn revoke(id: &str, now_ms: i64) -> Result<bool> {
    in_transaction(|tx| {
        let open = tx
            .get::<Invite, _>(id)?
            .is_some_and(|invite| invite.revoked_at.is_none());
        if open {
            tx.update::<Invite, _>(
                id,
                &InviteChanges {
                    revoked_at: Some(now_ms),
                    ..InviteChanges::default()
                },
            )?;
        }
        Ok(open)
    })
}

fn open_invite(token: &str, now_ms: i64) -> Result<Option<Invite>> {
    Ok(Table::<Invite>::matching(
        &Where::<Invite>::new().is(InviteColumn::TokenHash, &token_hash(token))?,
    )?
    .pop()
    .filter(|invite| invite.open(now_ms)))
}

fn creator_role(user_id: &str) -> Result<Option<String>> {
    Ok(db::pool::Db::process()
        .read(|c| identities::users::find_by_id(c, user_id))?
        .map(|u| u.role))
}

pub fn redeemable_inviter(token: &str, now_ms: i64) -> Result<Option<String>> {
    let Some(invite) = open_invite(token, now_ms)? else {
        return Ok(None);
    };
    let creator = creator_role(&invite.created_by)?;
    Ok(role_of(&invite.grants.0)
        .filter(|role| creator_still_outranks(creator.as_deref(), role))
        .map(|_| invite.created_by_name))
}

fn creator_still_outranks(creator_role: Option<&str>, granted_role: &str) -> bool {
    creator_role
        .is_some_and(|r| contract::roles::role_rank(r) >= contract::roles::role_rank(granted_role))
}

#[derive(Debug)]
pub enum RedeemError {
    Invalid,
    InvalidUsername,
    UsernameTaken,
    Db(anyhow::Error),
}

impl std::fmt::Display for RedeemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid => f.write_str("invite not valid"),
            Self::InvalidUsername => f.write_str("username is not allowed"),
            Self::UsernameTaken => f.write_str("username already taken"),
            Self::Db(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for RedeemError {}

impl From<anyhow::Error> for RedeemError {
    fn from(e: anyhow::Error) -> Self {
        e.downcast::<Self>().unwrap_or_else(Self::Db)
    }
}

#[derive(Debug)]
pub struct Redeemed {
    pub user: identities::users::User,
    pub invite_id: String,
    pub email: Option<String>,
    pub device_access: Option<DeviceAccess>,
}

pub(crate) fn username_taken(username: &str) -> Result<bool> {
    Ok(db::pool::Db::process()
        .read(|c| identities::users::find_auth_by_username(c, username))?
        .is_some())
}

fn claim_use(
    token: &str,
    username: &str,
    user_id: &str,
    now_ms: i64,
) -> Result<(Invite, &'static str)> {
    in_transaction(|tx| {
        let invite = open_invite(token, now_ms)?.ok_or(RedeemError::Invalid)?;
        let role = role_of(&invite.grants.0).ok_or(RedeemError::Invalid)?;
        if !creator_still_outranks(creator_role(&invite.created_by)?.as_deref(), role) {
            return Err(RedeemError::Invalid.into());
        }
        if username_taken(username)? {
            return Err(RedeemError::UsernameTaken.into());
        }
        count_use(tx, &invite.id, invite.uses + 1)?;
        tx.insert(&InviteRedemption {
            invite_id: invite.id.clone(),
            user_id: user_id.to_owned(),
            username: username.to_owned(),
            redeemed_at: now_ms,
        })?;
        Ok((invite, role))
    })
}

fn count_use(tx: Tx<'_>, invite_id: &str, uses: u32) -> Result<bool> {
    tx.update::<Invite, _>(
        invite_id,
        &InviteChanges {
            uses: Some(uses),
            ..InviteChanges::default()
        },
    )
}

fn release_use(invite_id: &str, user_id: &str) -> Result<()> {
    in_transaction(|tx| {
        if db::pool::Db::process()
            .read(|c| identities::users::find_by_id(c, user_id))?
            .is_none()
            && tx.delete::<InviteRedemption, _>(&(invite_id, user_id))?
            && let Some(invite) = tx.get::<Invite, _>(invite_id)?
        {
            count_use(tx, invite_id, invite.uses.saturating_sub(1))?;
        }
        Ok(())
    })
}

pub fn redeem(
    token: &str,
    username: &str,
    now_ms: i64,
) -> std::result::Result<Redeemed, RedeemError> {
    if !identities::users::is_valid_username(username) {
        return Err(RedeemError::InvalidUsername);
    }
    let user_id = utils::id::new();
    let (invite, role) = claim_use(token, username, &user_id, now_ms)?;
    let created = db::pool::Db::process().write(|c| {
        identities::users::insert(
            c,
            &identities::users::NewUser {
                id: &user_id,
                username,
                password_hash: identities::users::NO_LOCAL_PASSWORD,
                role,
                now: &rfc3339_from_millis(now_ms),
            },
        )
    });
    let user = match created {
        Ok(user) => user,
        Err(e) => {
            if let Err(e) = release_use(&invite.id, &user_id) {
                tracing::error!(invite_id = %invite.id, "an invite use was spent but no user was created: {e:#}");
            }
            return Err(if username_taken(username)? {
                RedeemError::UsernameTaken
            } else {
                e.into()
            });
        }
    };
    tracing::info!(target: "audit", invite_id = %invite.id, user_id = %user.id, username = %user.username, "invite redeemed");
    let email = match SendTo::from_columns(invite.send_to_kind.as_deref(), invite.send_to) {
        Some(SendTo::Email { address }) => Some(address),
        _ => None,
    };
    Ok(Redeemed {
        user,
        invite_id: invite.id,
        email,
        device_access: invite.device_access.map(|d| d.0),
    })
}

fn clean_note(raw: &str) -> Result<Option<String>> {
    let note: String = raw.chars().filter(|c| !c.is_control()).collect();
    let note = note.trim();
    if note.chars().count() > MAX_NOTE_CHARS {
        bail!("note must be at most {MAX_NOTE_CHARS} characters");
    }
    Ok((!note.is_empty()).then(|| note.to_owned()))
}

fn device_access_from(
    device_provider: Option<&str>,
    device_tags: Vec<String>,
) -> Result<Option<DeviceAccess>> {
    let Some(provider) = device_provider.map(str::trim) else {
        if !device_tags.is_empty() {
            bail!("device_tags need a device_provider");
        }
        return Ok(None);
    };
    if !valid_device_word(provider) {
        bail!("device_provider must be lowercase letters, digits, '-', '_', ':' or '.'");
    }
    for tag in &device_tags {
        if !valid_device_word(tag) {
            bail!("device tag '{tag}' must be lowercase letters, digits, '-', '_', ':' or '.'");
        }
    }
    Ok(Some(DeviceAccess {
        provider: provider.into(),
        tags: device_tags,
    }))
}

pub(crate) struct InviteDraft {
    pub(crate) grants: Vec<String>,
    pub(crate) note: Option<String>,
    pub(crate) expires_in: Option<String>,
    pub(crate) max_uses: Option<u32>,
    pub(crate) send_to: Option<String>,
    pub(crate) device_access: Option<DeviceAccess>,
}

pub(crate) fn issue(
    draft: InviteDraft,
    caller: &contract::CallerIdentity,
) -> Result<(String, String)> {
    let expires_in = parse_expires_in(draft.expires_in.as_deref().unwrap_or(DEFAULT_EXPIRES_IN))?;
    let max_uses = draft.max_uses.unwrap_or(1);
    if !(1..=MAX_USES).contains(&max_uses) {
        bail!("max_uses must be between 1 and {MAX_USES}");
    }
    let send_to = draft.send_to.as_deref().map(SendTo::parse).transpose()?;
    let device_access = draft
        .device_access
        .map(|access| device_access_from(Some(&access.provider), access.tags))
        .transpose()?
        .flatten();
    let note = draft.note.as_deref().map(clean_note).transpose()?.flatten();

    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let (token, token_hash) = mint_token(&raw);
    let id = utils::id::new();
    let now = utils::time::now();
    let expires = now.plus(expires_in);

    insert(&NewInvite {
        id: &id,
        token_hash: &token_hash,
        created_by: &caller.user_id,
        created_by_name: &caller.username,
        note: note.as_deref(),
        grants: &draft.grants,
        send_to: send_to.as_ref(),
        device_access: device_access.as_ref(),
        max_uses,
        created_at_ms: now.unix_millis(),
        expires_at_ms: expires.unix_millis(),
    })?;
    let base = ::settings::get(PUBLIC_URL_SETTING)?;
    tracing::info!(target: "audit", caller = %caller.username, invite_id = %id, grants = ?draft.grants, max_uses, expires_at = %expires.to_rfc3339(), send_to = send_to.is_some(), device_access = device_access.is_some(), "invite create");
    Ok((id, signup_link(base.as_deref(), &token)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::with_db;

    const HOUR_MS: i64 = 3_600_000;

    fn seed(grants: &[&str], max_uses: u32, expires_at_ms: i64) -> String {
        if creator_role("u_admin").unwrap().is_none() {
            crate::testing::seed_user("u_admin", "admin");
        }
        let mut raw = [0u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let (token, hash) = mint_token(&raw);
        let grants: Vec<String> = grants.iter().map(ToString::to_string).collect();
        insert(&NewInvite {
            id: &utils::id::new(),
            token_hash: &hash,
            created_by: "u_admin",
            created_by_name: "u_admin",
            note: Some("for alice"),
            grants: &grants,
            send_to: None,
            device_access: None,
            max_uses,
            created_at_ms: 0,
            expires_at_ms,
        })
        .unwrap();
        token
    }

    fn now() -> i64 {
        utils::time::now_millis_since_epoch()
    }

    fn user_named(username: &str) -> bool {
        db::pool::Db::process()
            .read(|c| identities::users::find_auth_by_username(c, username))
            .unwrap()
            .is_some()
    }

    fn set_admin_role(role: &str) {
        db::pool::Db::process()
            .write(|c| identities::users::set_role(c, "u_admin", role, "t2"))
            .unwrap();
    }

    #[test]
    fn note_is_stripped_of_control_characters_and_capped() {
        assert_eq!(
            clean_note("  for\u{7} al\nice\u{1b}[31m ")
                .unwrap()
                .as_deref(),
            Some("for alice[31m")
        );
        assert_eq!(clean_note("\n\t ").unwrap(), None);
        assert!(clean_note(&"é".repeat(500)).unwrap().is_some());
        assert!(clean_note(&"é".repeat(501)).is_err());
    }

    #[test]
    fn a_deleted_inviter_voids_the_invite() {
        with_db(|| {
            let token = seed(&["role:user"], 1, now() + HOUR_MS);
            crate::testing::seed_user("u_other_admin", "admin");
            db::pool::Db::process()
                .write(|c| identities::users::delete_by_id(c, "u_admin"))
                .unwrap();
            assert_eq!(list().unwrap()[0].status(now()), InviteStatus::Revoked);
            assert!(matches!(
                redeem(&token, "kim", now()),
                Err(RedeemError::Invalid)
            ));
        });
    }

    #[test]
    fn a_demoted_inviter_voids_invites_above_their_new_rank() {
        with_db(|| {
            let token = seed(&["role:admin"], 1, now() + HOUR_MS);
            set_admin_role("user");
            assert_eq!(list().unwrap()[0].status(now()), InviteStatus::Revoked);
            assert!(matches!(
                redeem(&token, "lee", now()),
                Err(RedeemError::Invalid)
            ));
            assert!(redeemable_inviter(&token, now()).unwrap().is_none());
            assert!(!user_named("lee"));
        });
    }

    #[test]
    fn promotion_leaves_invites_open() {
        with_db(|| {
            seed(&["role:user"], 1, now() + HOUR_MS);
            set_admin_role("super-admin");
            assert_eq!(list().unwrap()[0].status(now()), InviteStatus::Pending);
        });
    }

    #[test]
    fn redeem_refuses_a_bad_username_without_consuming() {
        with_db(|| {
            let token = seed(&["role:user"], 1, now() + HOUR_MS);
            assert!(matches!(
                redeem(&token, "\u{430}lice", now()),
                Err(RedeemError::InvalidUsername)
            ));
            assert_eq!(list().unwrap()[0].uses, 0);
        });
    }

    #[test]
    fn redeem_creates_user_with_exactly_the_invite_role_and_no_password() {
        with_db(|| {
            let token = seed(&["role:read-only"], 1, now() + HOUR_MS);
            let r = redeem(&token, "alice", now()).unwrap();
            assert_eq!(r.user.role, "read-only");
            let auth = db::pool::Db::process()
                .read(|c| identities::users::find_auth_by_username(c, "alice"))
                .unwrap()
                .unwrap();
            assert_eq!(auth.password_hash, identities::users::NO_LOCAL_PASSWORD);
            assert!(!crate::password::verify_password("!", &auth.password_hash).unwrap_or(false));
            let rows = list().unwrap();
            assert_eq!(rows[0].status(now()), InviteStatus::Used);
            assert_eq!(rows[0].redemptions[0].username, "alice");
            assert!(redeemable_inviter(&token, now()).unwrap().is_none());
        });
    }

    #[test]
    fn expired_exhausted_revoked_and_unknown_invites_are_refused() {
        with_db(|| {
            let expired = seed(&["role:user"], 1, now() - 1);
            assert!(matches!(
                redeem(&expired, "bob", now()),
                Err(RedeemError::Invalid)
            ));
            assert!(!user_named("bob"));

            let twice = seed(&["role:user"], 2, now() + HOUR_MS);
            redeem(&twice, "a1", now()).unwrap();
            redeem(&twice, "a2", now()).unwrap();
            assert!(matches!(
                redeem(&twice, "a3", now()),
                Err(RedeemError::Invalid)
            ));

            let revoked = seed(&["role:user"], 1, now() + HOUR_MS);
            let id = open_invite(&revoked, now()).unwrap().unwrap().id;
            assert!(revoke(&id, now()).unwrap());
            assert!(!revoke(&id, now()).unwrap());
            assert!(matches!(
                redeem(&revoked, "carol", now()),
                Err(RedeemError::Invalid)
            ));
            assert!(redeemable_inviter(&revoked, now()).unwrap().is_none());

            assert!(matches!(
                redeem("orca_inv_nope", "dan", now()),
                Err(RedeemError::Invalid)
            ));
            assert!(matches!(
                redeem(
                    &seed(&["service:sonarr:request"], 1, now() + HOUR_MS),
                    "frank",
                    now()
                ),
                Err(RedeemError::Invalid)
            ));
        });
    }

    #[test]
    fn taken_username_rolls_the_use_back() {
        with_db(|| {
            crate::testing::seed_user("erin", "admin");
            let token = seed(&["role:user"], 1, now() + HOUR_MS);
            assert!(matches!(
                redeem(&token, "Erin", now()),
                Err(RedeemError::UsernameTaken)
            ));
            assert_eq!(open_invite(&token, now()).unwrap().unwrap().uses, 0);
            redeem(&token, "erin2", now()).unwrap();
        });
    }

    #[test]
    fn a_failed_user_creation_gives_the_use_back() {
        with_db(|| {
            let token = seed(&["role:user"], 1, now() + HOUR_MS);
            let sql = |batch: &str| {
                db::pool::Db::process()
                    .write(|c| Ok(c.execute_batch(batch)?))
                    .unwrap();
            };
            sql("CREATE TRIGGER refuse_users BEFORE INSERT ON users
                 BEGIN SELECT RAISE(ABORT, 'refused by the test'); END");
            assert!(matches!(
                redeem(&token, "ivy", now()),
                Err(RedeemError::Db(_))
            ));
            let invite = &list().unwrap()[0];
            assert_eq!((invite.uses, invite.redemptions.len()), (0, 0));
            sql("DROP TRIGGER refuse_users");
            redeem(&token, "ivy", now()).unwrap();
        });
    }

    #[test]
    fn concurrent_redeemers_of_the_last_use_produce_exactly_one_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        db::open_unencrypted(&path).unwrap();
        let token = db::with_thread_db_path(&path, || seed(&["role:user"], 1, now() + HOUR_MS));
        let barrier = std::sync::Barrier::new(8);
        let race = |i: usize| {
            db::with_thread_db_path(&path, || {
                barrier.wait();
                redeem(&token, &format!("racer{i}"), now())
            })
        };
        let results: Vec<_> = std::thread::scope(|s| {
            let mut racers = Vec::with_capacity(8);
            for i in 0..8 {
                racers.push(s.spawn(move || race(i)));
            }
            racers.into_iter().map(|r| r.join().unwrap()).collect()
        });
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(
            results
                .iter()
                .all(|r| r.is_ok() || matches!(r, Err(RedeemError::Invalid))),
            "{results:?}"
        );
        db::with_thread_db_path(&path, || assert_eq!(list().unwrap()[0].uses, 1));
    }

    #[test]
    fn list_never_carries_the_token_or_its_hash() {
        with_db(|| {
            let token = seed(&["role:user"], 1, now() + HOUR_MS);
            let dump = format!("{:?}", list().unwrap());
            assert!(!dump.contains(&token));
            assert!(!dump.contains(&token_hash(&token)));
            assert!(!dump.contains(TOKEN_PREFIX));
            assert_eq!(
                redeemable_inviter(&token, now()).unwrap().as_deref(),
                Some("u_admin")
            );
        });
    }

    #[test]
    fn grants_are_validated_against_the_catalog() {
        let g = |ids: &[&str]| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(validate_grants(&[], "admin").is_err());
        assert!(validate_grants(&g(&["service:sonarr:request"]), "admin").is_err());
        assert!(validate_grants(&g(&["role:super-admin"]), "super-admin").is_err());
        assert!(validate_grants(&g(&["role:user", "role:user"]), "admin").is_err());
        assert!(validate_grants(&g(&["role:user", "role:read-only"]), "admin").is_err());
        let defs = validate_grants(&g(&["role:user"]), "admin").unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].role, "user");
        assert!(validate_grants(&g(&["role:admin"]), "admin").is_ok());
    }

    #[test]
    fn a_grant_above_the_inviter_is_refused_without_naming_roles() {
        let err = validate_grants(&["role:admin".to_owned()], "user").unwrap_err();
        let text = err.to_string();
        assert!(text.contains("permission denied"), "{text}");
        assert!(!text.contains("admin"), "{text}");
    }

    #[test]
    fn expires_in_parses_hours_and_days_within_bounds() {
        assert_eq!(parse_expires_in("7d").unwrap(), Duration::from_hours(168));
        assert_eq!(parse_expires_in("12h").unwrap(), Duration::from_hours(12));
        for bad in ["0d", "31d", "721h", "7", "d", "-1d", "7w", ""] {
            assert!(parse_expires_in(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn send_to_accepts_email_or_e164_only() {
        assert_eq!(
            SendTo::parse("a@example.test").unwrap(),
            SendTo::Email {
                address: "a@example.test".into()
            }
        );
        assert_eq!(
            SendTo::parse("+15551234567").unwrap(),
            SendTo::Phone {
                number: "+15551234567".into()
            }
        );
        for bad in [
            "a@b",
            "5551234567",
            "+0123456789",
            "+12",
            "+1555abc4567",
            "",
        ] {
            assert!(SendTo::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn minted_token_carries_32_random_bytes_and_hashes_stably() {
        let (token, hash) = mint_token(&[7u8; 32]);
        assert_eq!(token.len(), TOKEN_PREFIX.len() + 64);
        assert_eq!(hash, token_hash(&token));
        assert_ne!(hash, token);
    }

    #[test]
    fn signup_link_joins_base_and_token() {
        assert_eq!(
            signup_link(Some("https://orca.example/"), "t"),
            "https://orca.example/signup#invite=t"
        );
        assert_eq!(signup_link(None, "t"), "/signup#invite=t");
    }
}
