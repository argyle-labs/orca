//! Admin-issued invites. The plaintext token lives only in the link returned
//! once by `auth.invite.create`; rows store `sha256(token)`.

use std::time::Duration;

use anyhow::{Result, bail};
use contract::grants::GrantDef;
use derive_tool::orca_tool;
use rand::Rng;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::hash;

const TOKEN_PREFIX: &str = "orca_inv_";
const DEFAULT_EXPIRES_IN: &str = "7d";
const MAX_EXPIRES_IN: Duration = Duration::from_hours(720);
const MAX_USES: u32 = 100;
const PUBLIC_URL_SETTING: &str = "web.public_url";
const MAX_NOTE_CHARS: usize = 500;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SendTo {
    Email { address: String },
    Phone { number: String },
}

impl SendTo {
    /// An address with `@` is an email; one starting `+` is an E.164 phone number.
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

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Device access the invitee is meant to get through the `network.access` seam. Stored only: nothing is provisioned until that seam exists."
)]
pub struct DeviceAccess {
    pub provider: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn valid_device_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_:.".contains(&b))
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "State of a seam this slice records but cannot act on yet.")]
pub enum SeamStatus {
    NotAvailable,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GrantPreview {
    pub id: String,
    pub preview: String,
}

impl From<&GrantDef> for GrantPreview {
    fn from(g: &GrantDef) -> Self {
        Self {
            id: g.id.into(),
            preview: g.preview.into(),
        }
    }
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAccessPreview {
    pub access: DeviceAccess,
    pub status: SeamStatus,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub send_to: SendTo,
    pub status: SeamStatus,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InviteStatus {
    Pending,
    Used,
    Expired,
    Revoked,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Redemption {
    pub user_id: String,
    pub username: String,
    pub redeemed_at: String,
}

/// The catalog entries for `ids`. Refuses an empty list, an unknown or repeated
/// grant, anything but exactly one role grant, and a role above the inviter's.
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
        return Err(contract::OrcaError::forbidden(utils::refusal::deny(
            "auth.invite.create",
            &format!(
                "grant '{}' outranks the inviter's role '{inviter_role}'",
                role.id
            ),
        ))
        .into());
    }
    Ok(defs)
}

/// The single role an accepted invite assigns. `None` if the stored grants no
/// longer resolve to exactly one catalog role.
fn role_of(grants: &[String]) -> Option<&'static str> {
    match grants {
        [id] => contract::grants::lookup(id).map(|g| g.role),
        _ => None,
    }
}

fn previews(grants: &[String]) -> Vec<GrantPreview> {
    grants
        .iter()
        .map(|id| {
            contract::grants::lookup(id).map_or_else(
                || GrantPreview {
                    id: id.clone(),
                    preview: "Not in the grant catalog; accepting this invite is refused.".into(),
                },
                Into::into,
            )
        })
        .collect()
}

/// `<n>h` or `<n>d`, at least one hour and at most 30 days.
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

fn rfc3339_from_millis(ms: i64) -> String {
    utils::time::Timestamp::from_unix_millis(ms)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}

// ── Store ───────────────────────────────────────────────────────────────────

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

pub fn insert(conn: &Connection, inv: &NewInvite<'_>) -> Result<()> {
    let (kind, to) = inv.send_to.map(SendTo::columns).unzip();
    conn.execute(
        "INSERT INTO invites (id, token_hash, created_by, created_by_name, note, grants,
             send_to_kind, send_to, device_access, max_uses, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            inv.id,
            inv.token_hash,
            inv.created_by,
            inv.created_by_name,
            inv.note,
            serde_json::to_string(inv.grants)?,
            kind,
            to,
            inv.device_access.map(serde_json::to_string).transpose()?,
            inv.max_uses,
            inv.created_at_ms,
            inv.expires_at_ms,
        ],
    )?;
    Ok(())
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
}

fn json_col<T: serde::de::DeserializeOwned>(i: usize, s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

/// Every invite, newest first. Never reads `token_hash`.
pub fn list(conn: &Connection) -> Result<Vec<InviteRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, created_by_name, note, grants, send_to_kind, send_to, device_access,
                max_uses, uses, created_at, expires_at, revoked_at
         FROM invites ORDER BY created_at DESC, id DESC",
    )?;
    let mut rows = stmt
        .query_map([], |r| {
            let grants: String = r.get(3)?;
            let device: Option<String> = r.get(6)?;
            Ok(InviteRow {
                id: r.get(0)?,
                created_by_name: r.get(1)?,
                note: r.get(2)?,
                grants: json_col(3, &grants)?,
                send_to: SendTo::from_columns(r.get::<_, Option<String>>(4)?.as_deref(), r.get(5)?),
                device_access: device.as_deref().map(|d| json_col(6, d)).transpose()?,
                max_uses: r.get(7)?,
                uses: r.get(8)?,
                created_at_ms: r.get(9)?,
                expires_at_ms: r.get(10)?,
                revoked_at_ms: r.get(11)?,
                redemptions: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut red = conn.prepare(
        "SELECT user_id, username, redeemed_at FROM invite_redemptions
         WHERE invite_id = ?1 ORDER BY redeemed_at ASC",
    )?;
    for row in &mut rows {
        row.redemptions = red
            .query_map(params![row.id], |r| {
                Ok(Redemption {
                    user_id: r.get(0)?,
                    username: r.get(1)?,
                    redeemed_at: rfc3339_from_millis(r.get(2)?),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    Ok(rows)
}

/// Returns false if no such invite or it was already revoked.
pub fn revoke(conn: &Connection, id: &str, now_ms: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE invites SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![id, now_ms],
    )?;
    Ok(n > 0)
}

/// The inviter's display name if `token` is a redeemable invite right now.
/// The inviter's display name if `token` is redeemable right now, under the
/// same creator check as [`redeem`].
pub fn redeemable_inviter(conn: &Connection, token: &str, now_ms: i64) -> Result<Option<String>> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT i.created_by_name, i.grants, u.role FROM invites i
             LEFT JOIN users u ON u.id = i.created_by
             WHERE i.token_hash = ?1 AND i.revoked_at IS NULL AND i.expires_at > ?2
               AND i.uses < i.max_uses",
            params![token_hash(token), now_ms],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((name, grants, creator_role)) = row else {
        return Ok(None);
    };
    let grants: Vec<String> = serde_json::from_str(&grants)?;
    Ok(role_of(&grants)
        .filter(|role| creator_still_outranks(creator_role.as_deref(), role))
        .map(|_| name))
}

/// An invite is only as good as its creator: the creator must still exist and
/// still hold at least the role the invite grants.
fn creator_still_outranks(creator_role: Option<&str>, granted_role: &str) -> bool {
    creator_role
        .is_some_and(|r| contract::roles::role_rank(r) >= contract::roles::role_rank(granted_role))
}

#[derive(Debug)]
pub enum RedeemError {
    /// Unknown, expired, used up, revoked, or carrying grants no longer in the
    /// catalog. One variant so callers cannot tell which.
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

impl From<rusqlite::Error> for RedeemError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e.into())
    }
}

impl From<anyhow::Error> for RedeemError {
    fn from(e: anyhow::Error) -> Self {
        Self::Db(e)
    }
}

/// `(id, created_by, grants, device_access, send_to_kind, send_to)` of the use just taken.
type ConsumedInvite = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[derive(Debug)]
pub struct Redeemed {
    pub user: identities::users::User,
    pub invite_id: String,
    pub email: Option<String>,
    pub device_access: Option<DeviceAccess>,
}

pub fn redeem(
    conn: &mut Connection,
    token: &str,
    username: &str,
    now_ms: i64,
) -> std::result::Result<Redeemed, RedeemError> {
    if !identities::users::is_valid_username(username) {
        return Err(RedeemError::InvalidUsername);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let consumed: Option<ConsumedInvite> = tx
        .query_row(
            "UPDATE invites SET uses = uses + 1
             WHERE token_hash = ?1 AND revoked_at IS NULL AND expires_at > ?2 AND uses < max_uses
             RETURNING id, created_by, grants, device_access, send_to_kind, send_to",
            params![token_hash(token), now_ms],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((invite_id, created_by, grants, device, send_kind, send_to)) = consumed else {
        return Err(RedeemError::Invalid);
    };
    let grants: Vec<String> = serde_json::from_str(&grants).map_err(anyhow::Error::from)?;
    let role = role_of(&grants).ok_or(RedeemError::Invalid)?;
    let creator_role = identities::users::find_by_id(&tx, &created_by)?.map(|u| u.role);
    if !creator_still_outranks(creator_role.as_deref(), role) {
        return Err(RedeemError::Invalid);
    }
    if identities::users::find_auth_by_username(&tx, username)?.is_some() {
        return Err(RedeemError::UsernameTaken);
    }
    let user = identities::users::insert(
        &tx,
        &identities::users::NewUser {
            id: &utils::id::new(),
            username,
            password_hash: identities::users::NO_LOCAL_PASSWORD,
            role,
            now: &rfc3339_from_millis(now_ms),
        },
    )?;
    tx.execute(
        "INSERT INTO invite_redemptions (invite_id, user_id, username, redeemed_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![invite_id, user.id, user.username, now_ms],
    )?;
    let device_access = device
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(anyhow::Error::from)?;
    tx.commit()?;
    tracing::info!(target: "audit", invite_id = %invite_id, user_id = %user.id, username = %user.username, role, "invite redeemed");
    let email = match SendTo::from_columns(send_kind.as_deref(), send_to) {
        Some(SendTo::Email { address }) => Some(address),
        _ => None,
    };
    Ok(Redeemed {
        user,
        invite_id,
        email,
        device_access,
    })
}

// ── Verbs ───────────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InviteCreateArgs {
    #[arg(long = "grant", required = true, action = clap::ArgAction::Append)]
    #[schemars(
        description = "Grant catalog id to give the invitee, e.g. `role:user`. Repeatable; exactly one role grant is required and nothing else is implied."
    )]
    #[arg(
        help = "Grant catalog id to give the invitee, e.g. `role:user`. Repeatable; exactly one role grant is required and nothing else is implied."
    )]
    pub grants: Vec<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Private note for admins, e.g. who the invite is for.")]
    #[arg(help = "Private note for admins, e.g. who the invite is for.")]
    pub note: Option<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Lifetime as `<n>h` or `<n>d`, at most 30d. Default 7d.")]
    #[arg(help = "Lifetime as `<n>h` or `<n>d`, at most 30d. Default 7d.")]
    pub expires_in: Option<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Accounts the link can create, 1 to 100. Default 1.")]
    #[arg(help = "Accounts the link can create, 1 to 100. Default 1.")]
    pub max_uses: Option<u32>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Email address or E.164 phone number to deliver the link to. Stored; delivery is not available yet."
    )]
    #[arg(
        help = "Email address or E.164 phone number to deliver the link to. Stored; delivery is not available yet."
    )]
    pub send_to: Option<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Network-access provider for the invitee's devices, e.g. `tailscale`. Stored; provisioning is not available yet."
    )]
    #[arg(
        help = "Network-access provider for the invitee's devices, e.g. `tailscale`. Stored; provisioning is not available yet."
    )]
    pub device_provider: Option<String>,
    #[arg(long = "device-tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    #[schemars(description = "Provider tag scoping that device access. Repeatable.")]
    #[arg(help = "Provider tag scoping that device access. Repeatable.")]
    pub device_tags: Vec<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InviteCreateOutput {
    pub id: String,
    #[schemars(
        description = "`<web.public_url>/signup#invite=<token>`, returned exactly once. The token rides in the fragment so it never reaches a server log. A bare path when `web.public_url` is unset."
    )]
    pub link: String,
    pub expires_at: String,
    pub max_uses: u32,
    #[schemars(description = "Exactly what the invitee will be able to do.")]
    pub grants: Vec<GrantPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_access: Option<DeviceAccessPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct InviteListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InviteSummary {
    pub id: String,
    pub status: InviteStatus,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub grants: Vec<GrantPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_to: Option<SendTo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_access: Option<DeviceAccess>,
    pub max_uses: u32,
    pub uses: u32,
    pub redeemed_by: Vec<Redemption>,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InviteListOutput {
    pub invites: Vec<InviteSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct InviteDeleteArgs {
    pub id: utils::id::Id,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
pub struct InviteDeleteOutput {
    pub revoked: bool,
}

/// Control characters removed and whitespace trimmed; `None` when nothing is
/// left. Longer than 500 characters is refused rather than truncated.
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

#[orca_tool(
    id = "9ece3653-1fa7-7024-80b0-0b3b97136d5f",
    domain = "auth.invite",
    verb = "create",
    role = "admin",
    data_mutation = false,
    description = "[MUTATES STATE] Create an invite link that signs up one person (or up to `max_uses`) holding exactly the listed grants. The link is returned once; only its hash is stored."
)]
fn auth_invite_create(
    args: InviteCreateArgs,
    ctx: &contract::ToolCtx,
) -> Result<InviteCreateOutput> {
    let caller = ctx
        .relay_caller()
        .filter(|c| !c.user_id.is_empty() && !c.username.is_empty())
        .ok_or_else(|| anyhow::anyhow!("an invite needs a signed-in inviter"))?;
    let defs = validate_grants(&args.grants, &caller.role)?;
    let expires_in = parse_expires_in(args.expires_in.as_deref().unwrap_or(DEFAULT_EXPIRES_IN))?;
    let max_uses = args.max_uses.unwrap_or(1);
    if !(1..=MAX_USES).contains(&max_uses) {
        bail!("max_uses must be between 1 and {MAX_USES}");
    }
    let send_to = args.send_to.as_deref().map(SendTo::parse).transpose()?;
    let device_access = device_access_from(args.device_provider.as_deref(), args.device_tags)?;
    let note = args.note.as_deref().map(clean_note).transpose()?.flatten();

    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let (token, token_hash) = mint_token(&raw);
    let id = utils::id::new();
    let now = utils::time::now();
    let expires = now.plus(expires_in);
    let grants: Vec<String> = defs.iter().map(|d| d.id.to_owned()).collect();

    let conn = db::open_default()?;
    insert(
        &conn,
        &NewInvite {
            id: &id,
            token_hash: &token_hash,
            created_by: &caller.user_id,
            created_by_name: &caller.username,
            note: note.as_deref(),
            grants: &grants,
            send_to: send_to.as_ref(),
            device_access: device_access.as_ref(),
            max_uses,
            created_at_ms: now.unix_millis(),
            expires_at_ms: expires.unix_millis(),
        },
    )?;
    let base = db::settings::get(&conn, PUBLIC_URL_SETTING)?;
    tracing::info!(target: "audit", caller = %caller.username, invite_id = %id, grants = ?grants, max_uses, expires_at = %expires.to_rfc3339(), send_to = send_to.is_some(), device_access = device_access.is_some(), "invite create");
    Ok(InviteCreateOutput {
        id,
        link: signup_link(base.as_deref(), &token),
        expires_at: expires.to_rfc3339(),
        max_uses,
        grants: defs.into_iter().map(GrantPreview::from).collect(),
        device_access: device_access.map(|access| DeviceAccessPreview {
            access,
            status: SeamStatus::NotAvailable,
        }),
        delivery: send_to.map(|send_to| Delivery {
            send_to,
            status: SeamStatus::NotAvailable,
        }),
    })
}

#[orca_tool(
    id = "69b7343b-24e9-7ce8-a1e5-fed51b71d51f",
    domain = "auth.invite",
    verb = "list",
    role = "admin",
    description = "List invites with their status, grants, and who redeemed them. Never returns a token or its hash."
)]
fn auth_invite_list(args: InviteListArgs, ctx: &contract::ToolCtx) -> Result<InviteListOutput> {
    let conn = db::open_default()?;
    let now_ms = utils::time::now_millis_since_epoch();
    let invites: Vec<InviteSummary> = list(&conn)?
        .into_iter()
        .map(|r| InviteSummary {
            status: r.status(now_ms),
            grants: previews(&r.grants),
            id: r.id,
            created_by: r.created_by_name,
            note: r.note,
            send_to: r.send_to,
            device_access: r.device_access,
            max_uses: r.max_uses,
            uses: r.uses,
            redeemed_by: r.redemptions,
            created_at: rfc3339_from_millis(r.created_at_ms),
            expires_at: rfc3339_from_millis(r.expires_at_ms),
            revoked_at: r.revoked_at_ms.map(rfc3339_from_millis),
        })
        .collect();
    let caller = ctx.relay_caller().map(|c| c.username).unwrap_or_default();
    tracing::info!(target: "audit", caller = %caller, count = invites.len(), "invite list");
    let page = contract::paging::Page::from_slice(
        invites,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    );
    Ok(InviteListOutput {
        invites: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    id = "43ee1df7-1631-717b-9254-fb70dd91a064",
    domain = "auth.invite",
    verb = "delete",
    role = "admin",
    data_mutation = false,
    description = "[MUTATES STATE] Revoke an invite so its link signs no one up. Accounts it already created are untouched. `revoked=false` if the id is unknown or already revoked."
)]
fn auth_invite_delete(
    InviteDeleteArgs { id }: InviteDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<InviteDeleteOutput> {
    let conn = db::open_default()?;
    let revoked = revoke(&conn, &id, utils::time::now_millis_since_epoch())?;
    let caller = ctx.relay_caller().map(|c| c.username).unwrap_or_default();
    tracing::info!(target: "audit", caller = %caller, invite_id = %id, revoked, "invite revoke");
    Ok(InviteDeleteOutput { revoked })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;

    fn file_db() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        db::open_unencrypted(&path).unwrap();
        (dir, path)
    }

    fn seed(conn: &Connection, grants: &[&str], max_uses: u32, expires_at_ms: i64) -> String {
        if identities::users::find_by_id(conn, "u_admin")
            .unwrap()
            .is_none()
        {
            identities::users::insert(
                conn,
                &identities::users::NewUser {
                    id: "u_admin",
                    username: "admin",
                    password_hash: "h",
                    role: "admin",
                    now: "t",
                },
            )
            .unwrap();
        }
        let mut raw = [0u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let (token, hash) = mint_token(&raw);
        let grants: Vec<String> = grants.iter().map(ToString::to_string).collect();
        insert(
            conn,
            &NewInvite {
                id: &utils::id::new(),
                token_hash: &hash,
                created_by: "u_admin",
                created_by_name: "admin",
                note: Some("for alice"),
                grants: &grants,
                send_to: None,
                device_access: None,
                max_uses,
                created_at_ms: 0,
                expires_at_ms,
            },
        )
        .unwrap();
        token
    }

    fn now() -> i64 {
        utils::time::now_millis_since_epoch()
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
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        identities::users::delete_by_id(&conn, "u_admin").unwrap();
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Revoked);
        conn.execute("UPDATE invites SET revoked_at = NULL", [])
            .unwrap();
        assert!(matches!(
            redeem(&mut conn, &token, "kim", now()),
            Err(RedeemError::Invalid)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 0);
    }

    #[test]
    fn a_demoted_inviter_voids_invites_above_their_new_rank() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:admin"], 1, now() + HOUR_MS);
        identities::users::set_role(&conn, "u_admin", "user", "t2").unwrap();
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Revoked);
        conn.execute("UPDATE invites SET revoked_at = NULL", [])
            .unwrap();
        assert!(matches!(
            redeem(&mut conn, &token, "lee", now()),
            Err(RedeemError::Invalid)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 0);
        assert!(
            identities::users::find_auth_by_username(&conn, "lee")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn redeemable_inviter_hides_invites_whose_creator_was_outranked() {
        let (_d, path) = file_db();
        let conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:admin"], 1, now() + HOUR_MS);
        assert!(redeemable_inviter(&conn, &token, now()).unwrap().is_some());
        conn.execute("DROP TRIGGER users_demotion_revokes_invites", [])
            .unwrap();
        identities::users::set_role(&conn, "u_admin", "user", "t2").unwrap();
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Pending);
        assert!(redeemable_inviter(&conn, &token, now()).unwrap().is_none());
        conn.execute("DELETE FROM users WHERE id = 'u_admin'", [])
            .unwrap();
        assert!(redeemable_inviter(&conn, &token, now()).unwrap().is_none());
    }

    #[test]
    fn redeem_refuses_a_bad_username_without_consuming() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        assert!(matches!(
            redeem(&mut conn, &token, "\u{430}lice", now()),
            Err(RedeemError::InvalidUsername)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 0);
    }

    /// Every role pair: the demotion trigger revokes exactly when
    /// `role_rank` drops, so the SQL CASE cannot drift from the Rust ranks.
    #[test]
    fn demotion_trigger_agrees_with_role_rank_for_every_pair() {
        const ROLES: [&str; 7] = [
            "super-admin",
            "admin",
            "user",
            "member",
            "read-only",
            "read",
            "bogus",
        ];
        let (_d, path) = file_db();
        let conn = db::open_unencrypted(&path).unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        for from in ROLES {
            for to in ROLES {
                conn.execute("DELETE FROM invites", []).unwrap();
                conn.execute("DELETE FROM users", []).unwrap();
                identities::users::insert(
                    &conn,
                    &identities::users::NewUser {
                        id: "u_admin",
                        username: "admin",
                        password_hash: "h",
                        role: from,
                        now: "t",
                    },
                )
                .unwrap();
                seed(&conn, &["role:read-only"], 1, now() + HOUR_MS);
                conn.execute(
                    "UPDATE users SET role = ?1 WHERE id = 'u_admin'",
                    params![to],
                )
                .unwrap();
                let revoked = list(&conn).unwrap()[0].revoked_at_ms.is_some();
                let dropped = contract::roles::role_rank(to) < contract::roles::role_rank(from);
                assert_eq!(revoked, dropped, "{from} -> {to}");
            }
        }
    }

    #[test]
    fn replication_neither_carries_invites_nor_restores_a_demoted_inviter() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:admin"], 1, now() + HOUR_MS);
        let mut bundle = db::replicate::export_all(&conn).unwrap();
        assert!(!bundle.contains_key("invites"));
        assert!(!bundle.contains_key("invite_redemptions"));
        identities::users::set_role(&conn, "u_admin", "user", &utils::time::now_rfc3339()).unwrap();
        let newer = utils::time::now().plus(Duration::from_secs(1)).to_rfc3339();
        for row in bundle.get_mut("users").unwrap().as_array_mut().unwrap() {
            row["updated_at"] = serde_json::json!(newer);
        }
        db::replicate::merge_bundle(&conn, bundle).unwrap();
        assert_eq!(
            identities::users::find_by_id(&conn, "u_admin")
                .unwrap()
                .unwrap()
                .role,
            "user"
        );
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Revoked);
        assert!(matches!(
            redeem(&mut conn, &token, "quinn", now()),
            Err(RedeemError::Invalid)
        ));
    }

    #[test]
    fn promotion_leaves_invites_open() {
        let (_d, path) = file_db();
        let conn = db::open_unencrypted(&path).unwrap();
        seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        identities::users::set_role(&conn, "u_admin", "super-admin", "t2").unwrap();
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Pending);
    }

    #[test]
    fn redeem_creates_user_with_exactly_the_invite_role_and_no_password() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:read-only"], 1, now() + HOUR_MS);
        let r = redeem(&mut conn, &token, "alice", now()).unwrap();
        assert_eq!(r.user.role, "read-only");
        let auth = identities::users::find_auth_by_username(&conn, "alice")
            .unwrap()
            .unwrap();
        assert_eq!(auth.role, "read-only");
        assert_eq!(auth.password_hash, identities::users::NO_LOCAL_PASSWORD);
        assert!(!crate::password::verify_password("!", &auth.password_hash).unwrap_or(false));
        assert!(!contract::roles::satisfies(&auth.role, "admin"));
        let rows = list(&conn).unwrap();
        assert_eq!(rows[0].uses, 1);
        assert_eq!(rows[0].status(now()), InviteStatus::Used);
        assert_eq!(rows[0].redemptions[0].username, "alice");
    }

    #[test]
    fn expired_invite_is_refused_and_nothing_is_created() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() - 1);
        assert!(matches!(
            redeem(&mut conn, &token, "bob", now()),
            Err(RedeemError::Invalid)
        ));
        assert!(
            identities::users::find_auth_by_username(&conn, "bob")
                .unwrap()
                .is_none()
        );
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Expired);
    }

    #[test]
    fn exhausted_invite_is_refused() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 2, now() + HOUR_MS);
        redeem(&mut conn, &token, "a1", now()).unwrap();
        redeem(&mut conn, &token, "a2", now()).unwrap();
        assert!(matches!(
            redeem(&mut conn, &token, "a3", now()),
            Err(RedeemError::Invalid)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 2);
    }

    #[test]
    fn revoked_invite_is_refused() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        let id = list(&conn).unwrap()[0].id.clone();
        assert!(revoke(&conn, &id, now()).unwrap());
        assert!(!revoke(&conn, &id, now()).unwrap());
        assert!(matches!(
            redeem(&mut conn, &token, "carol", now()),
            Err(RedeemError::Invalid)
        ));
        assert!(redeemable_inviter(&conn, &token, now()).unwrap().is_none());
        assert_eq!(list(&conn).unwrap()[0].status(now()), InviteStatus::Revoked);
    }

    #[test]
    fn unknown_token_is_refused_like_every_other_failure() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        assert!(matches!(
            redeem(&mut conn, "orca_inv_nope", "dan", now()),
            Err(RedeemError::Invalid)
        ));
    }

    #[test]
    fn taken_username_rolls_the_use_back() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        identities::users::insert(
            &conn,
            &identities::users::NewUser {
                id: "u0",
                username: "erin",
                password_hash: "h",
                role: "admin",
                now: "t",
            },
        )
        .unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        assert!(matches!(
            redeem(&mut conn, &token, "Erin", now()),
            Err(RedeemError::UsernameTaken)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 0);
        redeem(&mut conn, &token, "erin2", now()).unwrap();
    }

    #[test]
    fn grants_outside_the_catalog_are_refused_at_redeem() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["service:sonarr:request"], 1, now() + HOUR_MS);
        assert!(matches!(
            redeem(&mut conn, &token, "frank", now()),
            Err(RedeemError::Invalid)
        ));
        assert_eq!(list(&conn).unwrap()[0].uses, 0);
    }

    #[test]
    fn concurrent_redeemers_of_the_last_use_produce_exactly_one_user() {
        let (_d, path) = file_db();
        let conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        drop(conn);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::with_capacity(8);
        for i in 0..8 {
            let (path, token, barrier) =
                (path.clone(), token.clone(), std::sync::Arc::clone(&barrier));
            handles.push(std::thread::spawn(move || {
                let mut conn = db::open_unencrypted(&path).unwrap();
                barrier.wait();
                redeem(&mut conn, &token, &format!("racer{i}"), now())
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let won = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(won, 1, "{results:?}");
        assert!(
            results
                .iter()
                .all(|r| r.is_ok() || matches!(r, Err(RedeemError::Invalid))),
            "{results:?}"
        );
        let conn = db::open_unencrypted(&path).unwrap();
        assert_eq!(identities::users::count(&conn).unwrap(), 2);
        assert_eq!(list(&conn).unwrap()[0].uses, 1);
    }

    #[test]
    fn list_never_carries_the_token_or_its_hash() {
        let (_d, path) = file_db();
        let conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        let rows = list(&conn).unwrap();
        let dump = format!("{rows:?}");
        assert!(!dump.contains(&token));
        assert!(!dump.contains(&token_hash(&token)));
        assert!(!dump.contains(TOKEN_PREFIX));
    }

    #[test]
    fn redeemable_inviter_names_the_inviter_only_while_open() {
        let (_d, path) = file_db();
        let mut conn = db::open_unencrypted(&path).unwrap();
        let token = seed(&conn, &["role:user"], 1, now() + HOUR_MS);
        assert_eq!(
            redeemable_inviter(&conn, &token, now()).unwrap().as_deref(),
            Some("admin")
        );
        redeem(&mut conn, &token, "gina", now()).unwrap();
        assert!(redeemable_inviter(&conn, &token, now()).unwrap().is_none());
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
        assert!(
            !text.contains("admin") || utils::refusal::detail_enabled(),
            "{text}"
        );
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
