use contract::api::Finding;
use contract::api::{Mutation, parse_json};
use contract::diagnostics::finding;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::remediation::ManualSteps;
use contract::resource::{
    Listed, Resource, ResourceDecl, ResourceStore, StdinField, SubResource, SubResourceAudit,
    SubResourceDecl,
};
use contract::roles::{RoleName, role_rank};
use contract::{CallerIdentity, OrcaError, Severity, ToolCtx};
use tool_registry::resource::SubResourceAuditStore;
use utils::BoxFuture;
use utils::id::{Id, StoredId};

use crate::invites::{DeviceAccess, InviteStatus, SendTo};

#[orca::object(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "kebab-case",
    description = "Where a user is: invited and not signed up yet, active, or disabled."
)]
pub enum UserState {
    Invited,
    Active,
    Disabled,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca::object(
    copy,
    eq,
    rename_all = "kebab-case",
    description = "What a user may do in a profile."
)]
pub enum ProfileAccess {
    Owner,
    Collaborator,
    Viewer,
    #[orca(other)]
    Unknown,
}

#[orca::object(eq, description = "A profile the user owns or was given access to.")]
pub struct UserProfile {
    pub profile_id: String,
    pub name: String,
    pub access: ProfileAccess,
}

#[orca::object(eq, description = "Access to a profile given to a user.")]
pub struct UserProfileGrant {
    pub profile_id: Id,
    #[orca(description = "`collaborator` or `viewer`.")]
    pub access: ProfileAccess,
}

#[orca::object(
    eq,
    description = "An API token of the user. Its secret is never listed."
)]
pub struct UserToken {
    pub id: StoredId,
    pub name: String,
    pub role: RoleName,
    #[schemars(with = "utils::time::Timestamp")]
    pub created_at: String,
    #[orca(optional)]
    #[schemars(with = "Option<utils::time::Timestamp>")]
    pub last_used_at: Option<String>,
    #[orca(optional)]
    #[schemars(with = "Option<utils::time::Timestamp>")]
    pub expires_at: Option<String>,
    #[orca(description = "A `read` token may still run data writes.")]
    pub can_mutate: bool,
}

#[orca::object(
    no_debug,
    description = "The terms of an invite nobody has accepted yet."
)]
pub struct UserInvite {
    pub invited_by: String,
    #[orca(optional)]
    pub note: Option<String>,
    #[orca(optional)]
    pub send_to: Option<SendTo>,
    #[orca(optional)]
    pub device_access: Option<DeviceAccess>,
    pub uses: u32,
    pub max_uses: u32,
    #[schemars(with = "utils::time::Timestamp")]
    pub expires_at: String,
    #[orca(
        optional,
        description = "`<web.public_url>/signup#invite=<token>`; returned only by the create that makes the invite."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub link: Option<String>,
}

impl std::fmt::Debug for UserInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserInvite")
            .field("invited_by", &self.invited_by)
            .field("note", &self.note)
            .field("send_to", &self.send_to)
            .field("device_access", &self.device_access)
            .field("uses", &self.uses)
            .field("max_uses", &self.max_uses)
            .field("expires_at", &self.expires_at)
            .field("link", &self.link.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[orca::object(
    description = "A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state.",
    filter(name = UserFilter, description = "Which users a list returns."),
    sort(name = UserSortKey, description = "What a user list is ordered by."),
    resource = "users",
    view(group = Access, order = 1),
    verbs(list, get, create, patch(step_up), delete(step_up)),
    sub(
        tokens = UserTokenSecret,
        credentials = crate::accounts::credential::UserCredential,
        second_factor = crate::second_factor::UserSecondFactor,
        recovery_codes = crate::recovery_codes::UserRecoveryCodes,
        passkeys = crate::passkeys::UserPasskeys,
        bootstrap = UserBootstrap,
        password = UserPasswordReset,
    ),
    sublist(passkeys = crate::passkeys::UserPasskeyList),
    step_up(tokens, credentials, second_factor, recovery_codes, passkeys, password),
    second_factor(tokens, credentials, password),
)]
pub struct OrcaUser {
    pub id: Id,
    #[orca(
        description = "The sign-in name; empty for an invite.",
        filter,
        sort(default),
        search
    )]
    pub username: String,
    #[orca(filter, sort)]
    pub role: RoleName,
    #[orca(filter, sort)]
    pub state: UserState,
    #[orca(optional, search)]
    pub email: Option<String>,
    #[orca(sort)]
    #[schemars(with = "utils::time::Timestamp")]
    pub created_at: String,
    #[orca(default)]
    pub tokens: Vec<UserToken>,
    #[orca(default)]
    pub profiles: Vec<UserProfile>,
    #[orca(optional, description = "Present while `state` is `invited`.")]
    pub invite: Option<UserInvite>,
    #[orca(
        optional,
        description = "What an invite sign-up set up: the identity and the passkey setup link. Returned only by that create."
    )]
    pub provisioning: Option<UserProvisioning>,
}

#[orca::object(eq, description = "What an invite sign-up set up for the new user.")]
pub struct UserProvisioning {
    #[orca(description = "`provisioned`, `failed` or `not_available`.")]
    pub identity: String,
    #[orca(optional)]
    pub passkey_setup_url: Option<String>,
    #[orca(
        optional,
        description = "`not_available` when the invite carried device access."
    )]
    pub device_access: Option<String>,
}

#[orca::object(
    description = "Whether a sign-up is open to this caller, and why.",
    resource = "signup",
    view(nav = false),
    singleton,
    verbs(get)
)]
pub struct SignupStatus {
    pub allowed: bool,
    #[orca(
        description = "`bootstrap`, `public_signup_enabled`, `closed`, `invite` or `invite_invalid`."
    )]
    pub reason: String,
    #[orca(optional)]
    pub inviter: Option<String>,
}

#[orca::object(args, default, description = "The invite to check, if any.")]
pub struct SignupKey {
    #[arg(long)]
    #[orca(optional)]
    #[schemars(extend("x-orca-secret" = true))]
    pub invite: Option<String>,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "A sign-up: the first user with the one-time bootstrap token, an invite redemption, or an open public sign-up."
)]
pub struct BootstrapDraft {
    #[arg(long)]
    #[orca(
        optional,
        description = "The token from `<state>/bootstrap-token`; required while no user exists."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub token: Option<String>,
    #[arg(long)]
    pub username: String,
    #[arg(long)]
    #[orca(optional, description = "Required unless redeeming an invite.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub email: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    #[schemars(extend("x-orca-secret" = true))]
    pub invite: Option<String>,
}

impl std::fmt::Debug for BootstrapDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootstrapDraft")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("email", &self.email)
            .field("invite", &self.invite.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

const INVITE_REFUSED: &str = "this invite cannot be used; ask the person who sent it for a new one";

#[orca::object(args, no_default, description = "Address a user by id.")]
pub struct UserKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "A new user. `invited` (the default) returns a signup link once; `active` signs up a user with a password."
)]
pub struct UserDraft {
    #[arg(long)]
    pub role: RoleName,
    #[arg(long)]
    #[orca(optional, description = "`invited` when omitted, or `active`.")]
    pub state: Option<UserState>,
    #[arg(long)]
    #[orca(optional, description = "Required for an `active` user.")]
    pub username: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Required for an `active` user. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The user's email; on an invite, an email or E.164 phone number to deliver the link to."
    )]
    pub email: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "An invite's private note for admins.")]
    pub note: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "An invite's lifetime as `<n>h` or `<n>d`, at most 30d; 7d when omitted."
    )]
    pub expires_in: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "How many accounts an invite can create, 1 to 100; 1 when omitted."
    )]
    pub max_uses: Option<u32>,
    #[arg(long, value_parser = parse_json::<DeviceAccess>)]
    #[orca(optional, description = "Device access an invitee is meant to get.")]
    pub device_access: Option<DeviceAccess>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Sign up with this invite token instead of a password; needs no caller."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub invite: Option<String>,
}

impl std::fmt::Debug for UserDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserDraft")
            .field("role", &self.role)
            .field("state", &self.state)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("email", &self.email)
            .field("note", &self.note)
            .field("expires_in", &self.expires_in)
            .field("max_uses", &self.max_uses)
            .field("device_access", &self.device_access)
            .field("invite", &self.invite.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[orca::object(
    args,
    default,
    description = "The user fields to set; every omitted field is left as it is."
)]
pub struct UserChanges {
    #[arg(long)]
    #[orca(optional)]
    pub role: Option<RoleName>,
    #[arg(long)]
    #[orca(optional, description = "`active` or `disabled`.")]
    pub state: Option<UserState>,
    #[arg(long)]
    #[orca(optional, description = "The email; an empty value removes it.")]
    pub email: Option<String>,
    #[arg(long = "token")]
    #[orca(
        optional,
        description = "Every token the user keeps, by id; the tokens left out are revoked."
    )]
    pub tokens: Option<Vec<StoredId>>,
    #[arg(long = "profile", value_parser = parse_json::<UserProfileGrant>)]
    #[orca(
        optional,
        description = "Every profile the user is given access to; replaces the current grants. Owned profiles are untouched."
    )]
    pub profiles: Option<Vec<UserProfileGrant>>,
}

#[orca::object(args, no_default, description = "A new API token for the user.")]
pub struct UserTokenBody {
    #[arg(long)]
    #[orca(description = "A label unique on this host, e.g. `ci-runner`.")]
    pub name: String,
    #[arg(long)]
    #[orca(description = "`super-admin`, `admin` or `read`; never above the user's role.")]
    pub role: RoleName,
    #[arg(long)]
    #[orca(
        optional,
        description = "Days until it expires; it never expires when omitted."
    )]
    pub expires_in_days: Option<u32>,
    #[arg(long)]
    #[orca(default, description = "Let a `read` token run data writes.")]
    pub can_mutate: bool,
    #[arg(long)]
    #[orca(description = "Why the token is minted; recorded in the audit log.")]
    pub reason: String,
}

#[orca::object(
    args,
    no_default,
    no_debug,
    description = "A new password for the user."
)]
pub struct UserPasswordBody {
    #[arg(long)]
    #[orca(description = "At least 8 characters. Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: String,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    #[orca(
        default,
        description = "Revoke every session the user holds. Defaults to true."
    )]
    pub revoke_sessions: bool,
}

impl std::fmt::Debug for UserPasswordBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserPasswordBody")
            .field("password", &"<redacted>")
            .field("revoke_sessions", &self.revoke_sessions)
            .finish()
    }
}

#[orca::object(description = "A reset password and the sessions it ended.")]
pub struct UserPasswordReset {
    pub username: String,
    pub sessions_revoked: usize,
}

#[orca::object(
    no_debug,
    description = "A minted token and its secret, returned once."
)]
pub struct UserTokenSecret {
    pub id: StoredId,
    pub name: String,
    #[schemars(extend("x-orca-secret" = true))]
    pub token: String,
}

impl std::fmt::Debug for UserTokenSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserTokenSecret")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("token", &"<redacted>")
            .finish()
    }
}

fn not_found(id: &str) -> anyhow::Error {
    OrcaError::not_found(format!("no user has the id `{id}`"))
        .with_code("users.not_found")
        .into()
}

fn tokens_of(
    rows: &[crate::api_tokens::ApiToken],
    user_id: &str,
) -> anyhow::Result<Vec<UserToken>> {
    rows.iter()
        .filter(|row| row.user_id.as_deref() == Some(user_id))
        .map(|row| {
            Ok(UserToken {
                id: StoredId::stored(row.id.clone()),
                name: row.name.clone(),
                role: RoleName::parse(&row.role)?,
                created_at: row.created_at.clone(),
                last_used_at: row.last_used_at.clone(),
                expires_at: row.expires_at.clone(),
                can_mutate: row.can_mutate,
            })
        })
        .collect()
}

fn profiles_of(user_id: &str) -> anyhow::Result<Vec<UserProfile>> {
    namespace::profiles::list_for_user(user_id)?
        .into_iter()
        .map(|row| {
            let access = namespace::profiles::role_for_user(&row.id, user_id)?
                .map_or(ProfileAccess::Unknown, |r| {
                    ProfileAccess::parse(&r).unwrap_or(ProfileAccess::Unknown)
                });
            Ok(UserProfile {
                profile_id: row.id,
                name: row.name,
                access,
            })
        })
        .collect()
}

fn invited(row: crate::invites::InviteRow) -> anyhow::Result<OrcaUser> {
    let granted = crate::invites::role_of(&row.grants)
        .ok_or_else(|| OrcaError::invalid(format!("invite `{}` grants no role", row.id)))?;
    let role = RoleName::parse(granted)?;
    Ok(OrcaUser {
        id: row.id.parse()?,
        username: String::new(),
        role,
        state: UserState::Invited,
        email: match &row.send_to {
            Some(SendTo::Email { address }) => Some(address.clone()),
            _ => None,
        },
        created_at: crate::invites::rfc3339_from_millis(row.created_at_ms),
        tokens: Vec::new(),
        profiles: Vec::new(),
        provisioning: None,
        invite: Some(UserInvite {
            invited_by: row.created_by_name,
            note: row.note,
            send_to: row.send_to,
            device_access: row.device_access,
            uses: row.uses,
            max_uses: row.max_uses,
            expires_at: crate::invites::rfc3339_from_millis(row.expires_at_ms),
            link: None,
        }),
    })
}

fn unaddressable(username: &str) -> Finding {
    finding(
        "legacy-id",
        username,
        Severity::Warn,
        format!("User `{username}` has an id that is not a UUID and could not be moved to one, so it is not listed."),
        "",
    )
    .fix(ManualSteps::new("Recreate the user").step(
        "Invite them again",
        "Run `orca users create --role <role>`, then remove the old account from the host's database.",
    ))
}

fn signed_up(id: Id, user: identities::users::User) -> anyhow::Result<OrcaUser> {
    Ok(OrcaUser {
        id,
        role: RoleName::parse(&user.role)?,
        state: if user.disabled {
            UserState::Disabled
        } else {
            UserState::Active
        },
        username: user.username,
        email: user.email,
        created_at: user.created_at,
        tokens: Vec::new(),
        profiles: Vec::new(),
        invite: None,
        provisioning: None,
    })
}

fn all() -> anyhow::Result<Listed<OrcaUser>> {
    let tokens = crate::api_tokens::list()?;
    let mut users = Vec::new();
    let mut findings = Vec::new();
    for user in db::pool::Db::process().read(identities::users::list)? {
        let Ok(id) = user.id.parse::<Id>() else {
            findings.push(unaddressable(&user.username));
            continue;
        };
        users.push(OrcaUser {
            tokens: tokens_of(&tokens, &user.id)?,
            profiles: profiles_of(&user.id)?,
            ..signed_up(id, user)?
        });
    }
    let now_ms = utils::time::now_millis_since_epoch();
    for row in crate::invites::list()? {
        if row.status(now_ms) == InviteStatus::Pending {
            users.push(invited(row)?);
        }
    }
    Ok((users, findings))
}

fn load(id: &Id) -> anyhow::Result<OrcaUser> {
    all()?
        .0
        .into_iter()
        .find(|user| user.id == *id)
        .ok_or_else(|| not_found(id.as_str()))
}

fn caller_of(ctx: &ToolCtx) -> anyhow::Result<CallerIdentity> {
    ctx.relay_caller()
        .filter(|c| !c.user_id.is_empty() && !c.username.is_empty())
        .ok_or_else(|| OrcaError::forbidden("a user write needs a signed-in caller").into())
}

fn within(tool: &str, role: RoleName, ceiling: &str) -> anyhow::Result<()> {
    if role_rank(role.as_str()) > role_rank(ceiling) {
        return Err(contract::refusal::denied(
            tool,
            &format!("role `{}` outranks `{ceiling}`", role.as_str()),
        )
        .into());
    }
    Ok(())
}

fn outranked(tool: &str, target: &OrcaUser, caller: &CallerIdentity) -> anyhow::Result<()> {
    if role_rank(target.role.as_str()) > role_rank(&caller.role) {
        return Err(contract::refusal::denied(
            tool,
            &format!("user `{}` outranks role `{}`", target.username, caller.role),
        )
        .into());
    }
    Ok(())
}

fn plan<T>(tool: &str, id: &str, summary: String, changes: Vec<PlannedChange>) -> Mutation<T> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({ "id": id }).into())
        .detailed(summary, changes);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

fn change(id: &str, field: &str) -> PlannedChange {
    PlannedChange::new(format!("users/{id}.{field}"), "set")
}

fn planned_changes(id: &str, changes: &UserChanges) -> Vec<PlannedChange> {
    [
        ("role", changes.role.is_some()),
        ("state", changes.state.is_some()),
        ("email", changes.email.is_some()),
        ("tokens", changes.tokens.is_some()),
        ("profiles", changes.profiles.is_some()),
    ]
    .into_iter()
    .filter(|(_, set)| *set)
    .map(|(field, _)| change(id, field))
    .collect()
}

fn invite(draft: UserDraft, caller: &CallerIdentity) -> anyhow::Result<OrcaUser> {
    let grant = format!("role:{}", draft.role.as_str());
    let defs = crate::invites::validate_grants(std::slice::from_ref(&grant), &caller.role)
        .map_err(|e| OrcaError::invalid_field("role", e.to_string()))?;
    let drafted = crate::invites::InviteDraft {
        grants: defs.iter().map(|d| d.id.to_owned()).collect(),
        note: draft.note,
        expires_in: draft.expires_in,
        max_uses: draft.max_uses,
        send_to: draft.email,
        device_access: draft.device_access,
    };
    let (id, link) = crate::invites::issue(drafted, caller)?;
    let mut user = load(&id.parse()?)?;
    if let Some(terms) = user.invite.as_mut() {
        terms.link = Some(link);
    }
    Ok(user)
}

struct Account<'a> {
    id: &'a str,
    username: &'a str,
    password_hash: String,
    email: Option<&'a str>,
}

impl<'a> Account<'a> {
    fn checked(id: &'a str, draft: &'a UserDraft) -> anyhow::Result<Self> {
        let username = draft
            .username
            .as_deref()
            .map(str::trim)
            .filter(|u| identities::users::is_valid_username(u))
            .ok_or_else(|| {
                OrcaError::invalid_field(
                    "username",
                    "an active user needs a username of letters, digits, '.', '_' or '-'",
                )
            })?;
        let password = draft
            .password
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                OrcaError::invalid_field("password", "an active user needs a password")
            })?;
        Ok(Self {
            id,
            username,
            email: draft
                .email
                .as_deref()
                .map(written_email)
                .transpose()?
                .flatten(),
            password_hash: crate::password::hash_password(password)?,
        })
    }

    fn create(&self, role: RoleName) -> anyhow::Result<OrcaUser> {
        let user = db::pool::Db::process().write(|conn| {
            identities::users::insert_with_email(
                conn,
                &identities::users::NewUser {
                    id: self.id,
                    username: self.username,
                    password_hash: &self.password_hash,
                    role: role.as_str(),
                    now: &utils::time::now_rfc3339(),
                },
                self.email,
            )
        })?;
        signed_up(user.id.parse()?, user)
    }
}

fn sign_up(draft: &UserDraft) -> anyhow::Result<OrcaUser> {
    Account::checked(&utils::id::new(), draft)?.create(draft.role)
}

struct ProfileShare<'a> {
    profile_id: &'a str,
    owner: String,
    access: &'static str,
}

fn profile_shares(grants: &[UserProfileGrant]) -> anyhow::Result<Vec<ProfileShare<'_>>> {
    grants
        .iter()
        .map(|grant| {
            let access = match grant.access {
                ProfileAccess::Collaborator => "collaborator",
                ProfileAccess::Viewer => "viewer",
                ProfileAccess::Owner | ProfileAccess::Unknown => {
                    return Err(OrcaError::invalid_field(
                        "profiles",
                        "a profile grant is `collaborator` or `viewer`",
                    ));
                }
            };
            let profile_id = grant.profile_id.as_str();
            let owner = namespace::profiles::get(profile_id)?
                .ok_or_else(|| {
                    OrcaError::invalid_field(
                        "profiles",
                        format!("no profile has the id `{profile_id}`"),
                    )
                })?
                .owner_user_id;
            Ok(ProfileShare {
                profile_id,
                owner,
                access,
            })
        })
        .collect()
}

fn set_profiles(user_id: &str, shares: &[ProfileShare<'_>]) -> anyhow::Result<()> {
    let current = namespace::profiles::list_for_user(user_id)?;
    for row in current.iter().filter(|row| row.owner_user_id != user_id) {
        if !shares.iter().any(|share| share.profile_id == row.id) {
            namespace::profiles::unshare(&row.id, user_id)?;
        }
    }
    for share in shares.iter().filter(|share| share.owner != user_id) {
        namespace::profiles::share(share.profile_id, user_id, share.access)?;
    }
    Ok(())
}

fn row_edit(changes: &UserChanges) -> anyhow::Result<Option<identities::users::UserEdit<'_>>> {
    let disabled = match changes.state {
        Some(UserState::Active) => Some(false),
        Some(UserState::Disabled) => Some(true),
        Some(UserState::Invited | UserState::Unknown) => {
            return Err(OrcaError::invalid_field(
                "state",
                "a user is set `active` or `disabled`",
            ));
        }
        None => None,
    };
    let edit = identities::users::UserEdit {
        role: changes.role.map(RoleName::as_str),
        disabled,
        email: changes.email.as_deref().map(written_email).transpose()?,
    };
    let edits = edit.role.is_some() || edit.disabled.is_some() || edit.email.is_some();
    Ok(edits.then_some(edit))
}

fn written_email(email: &str) -> anyhow::Result<Option<&str>> {
    let email = Some(email.trim()).filter(|e| !e.is_empty());
    if !email.is_none_or(identities::users::is_plausible_email) {
        return Err(OrcaError::invalid_field(
            "email",
            "not a plausible email address",
        ));
    }
    Ok(email)
}

fn apply(user: &OrcaUser, changes: &UserChanges) -> anyhow::Result<()> {
    let id = user.id.as_str();
    let shares = changes
        .profiles
        .as_deref()
        .map(profile_shares)
        .transpose()?;
    if let Some(edit) = row_edit(changes)? {
        let field = if edit.role.is_some() { "role" } else { "state" };
        db::pool::Db::process()
            .write(|conn| identities::users::edit(conn, id, &edit, &utils::time::now_rfc3339()))
            .map_err(|e| match e.downcast::<db::consistent::Unavailable>() {
                Ok(unavailable) => unavailable.into(),
                Err(e) => OrcaError::invalid_field(field, e.to_string()),
            })?;
    }
    db::table::in_transaction(|_| {
        if let Some(keep) = &changes.tokens {
            for token in user.tokens.iter().filter(|t| !keep.contains(&t.id)) {
                crate::api_tokens::revoke(token.id.as_str())?;
            }
        }
        shares.map_or(Ok(()), |shares| set_profiles(id, &shares))
    })
}

fn public_signup_enabled() -> bool {
    db::pool::Db::process()
        .read(|c| db::feature_flags::get(c, "auth.public_signup_enabled"))
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn user_count() -> anyhow::Result<i64> {
    db::pool::Db::process().read(identities::users::count)
}

const BOOTSTRAP_REFUSED: &str = "the first user signs up with the bootstrap token the daemon wrote to `<state>/bootstrap-token`";

fn open_signup() -> anyhow::Result<()> {
    if user_count()? == 0 {
        return Err(OrcaError::forbidden(BOOTSTRAP_REFUSED).into());
    }
    if !public_signup_enabled() {
        return Err(OrcaError::forbidden(
            "public sign-up is closed; ask an admin to create your account",
        )
        .into());
    }
    Ok(())
}

fn signup_username(draft: &UserDraft) -> anyhow::Result<String> {
    let username = draft.username.as_deref().map(str::trim).unwrap_or_default();
    if username.is_empty() {
        return Err(OrcaError::invalid_field("username", "username required"));
    }
    if username.len() > 64 {
        return Err(OrcaError::invalid_field(
            "username",
            "username too long (max 64)",
        ));
    }
    if !identities::users::is_valid_username(username) {
        return Err(OrcaError::invalid_field(
            "username",
            "username may use only letters, digits, '.', '_' and '-'",
        ));
    }
    Ok(username.to_owned())
}

fn session_user(user: &OrcaUser) -> crate::signin::SessionUser<'_> {
    crate::signin::SessionUser {
        user_id: user.id.as_str(),
        username: &user.username,
        role: user.role.as_str(),
    }
}

fn start_session_unless_signed_in(ctx: &ToolCtx, user: &OrcaUser) {
    if caller_of(ctx).is_err()
        && let Err(e) =
            crate::signin::start_web_session(ctx, session_user(user), insecure_signup(ctx))
    {
        tracing::warn!(user_id = %user.id.as_str(), "signed up without a session; the user signs in next: {e:#}");
    }
}

fn insecure_signup(ctx: &ToolCtx) -> bool {
    ctx.transport()
        .is_some_and(|t| crate::signin::insecure_transport(t.peer, t.tls))
}

async fn signup(
    id: &Id,
    body: BootstrapDraft,
    ctx: &ToolCtx,
) -> anyhow::Result<Mutation<OrcaUser>> {
    let draft = UserDraft {
        state: Some(UserState::Active),
        username: Some(body.username),
        password: body.password,
        email: body.email,
        ..member_draft()
    };
    let username = signup_username(&draft)?;
    if let Some(invite) = body.invite.as_deref() {
        if draft.password.is_some() || body.token.is_some() {
            return Err(OrcaError::invalid_field(
                "password",
                "invite sign-up takes no password or token",
            ));
        }
        return redeem_invite(&username, invite, ctx).await;
    }
    let password = draft.password.as_deref().unwrap_or_default();
    if password.len() < 8 {
        return Err(OrcaError::invalid_field(
            "password",
            "password must be at least 8 characters",
        ));
    }
    if ctx.dry_run() {
        if body.token.is_none() {
            open_signup()?;
        }
        if crate::invites::username_taken(&username)? {
            return Err(OrcaError::conflict("username already taken").into());
        }
        let role = if body.token.is_some() {
            RoleName::SuperAdmin
        } else {
            RoleName::Member
        };
        return Ok(plan(
            OrcaUser::TOOLS.create.name,
            &username,
            format!("`{username}` would sign up as `{}`", role.as_str()),
            vec![PlannedChange::new("users", "create")],
        ));
    }
    let draft = UserDraft {
        username: Some(username),
        ..draft
    };
    let value = if let Some(token) = body.token {
        let client = crate::signin::client_key(ctx);
        let (id, path) = (id.clone(), db::db_path_override_snapshot());
        let attempt = utils::task::blocking(
            || "users bootstrap".to_owned(),
            move || {
                let claim = || bootstrap(&id, &token, &draft);
                path.map_or_else(claim, |path| db::with_thread_db_path(&path, claim))
            },
        )
        .await?;
        if attempt.is_err() {
            crate::signin::failure_counted(&crate::signin::INVITE_FAILURES, &client, ctx)?;
        }
        attempt?
    } else {
        open_signup()?;
        Account::checked(id.as_str(), &draft)?.create(RoleName::Member)?
    };
    start_session_unless_signed_in(ctx, &value);
    tracing::info!(target: "audit", user_id = %value.id.as_str(), role = %value.role.as_str(), "user signed up");
    Ok(Mutation::Applied { value })
}

fn bootstrap(id: &Id, token: &str, draft: &UserDraft) -> anyhow::Result<OrcaUser> {
    let now_ms = utils::time::now_millis_since_epoch();
    let account = Account::checked(id.as_str(), draft)?;
    if !crate::bootstrap::claim(token, now_ms)? {
        return Err(OrcaError::forbidden(BOOTSTRAP_REFUSED).into());
    }
    let created =
        crate::bootstrap::make_store_ready().and_then(|()| account.create(RoleName::SuperAdmin));
    let value = created.inspect_err(|_| {
        if let Err(e) = crate::bootstrap::release(token) {
            tracing::error!("no user was created and the bootstrap token was not released: {e:#}; restart orca for a new one");
        }
    })?;
    crate::bootstrap::forget_token_file();
    tracing::info!(target: "audit", user_id = %value.id.as_str(), "first user bootstrapped");
    Ok(value)
}

const fn member_draft() -> UserDraft {
    UserDraft {
        role: RoleName::Member,
        state: None,
        username: None,
        password: None,
        email: None,
        note: None,
        expires_in: None,
        max_uses: None,
        device_access: None,
        invite: None,
    }
}

async fn redeem_invite(
    username: &str,
    invite: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<Mutation<OrcaUser>> {
    let key = crate::signin::client_key(ctx);
    let now_ms = utils::time::now_millis_since_epoch();
    let redeemed = match crate::invites::redeem(invite, username, now_ms) {
        Ok(r) => r,
        Err(crate::invites::RedeemError::Invalid) => {
            tracing::warn!(target: "audit", client = %key, "invite sign-up refused");
            crate::signin::failure_counted(&crate::signin::INVITE_FAILURES, &key, ctx)?;
            return Err(OrcaError::forbidden(INVITE_REFUSED).into());
        }
        Err(crate::invites::RedeemError::UsernameTaken) => {
            return Err(OrcaError::conflict("username already taken").into());
        }
        Err(crate::invites::RedeemError::InvalidUsername) => {
            return Err(OrcaError::invalid_field(
                "username",
                "username may use only letters, digits, '.', '_' and '-'",
            ));
        }
        Err(crate::invites::RedeemError::Db(e)) => return Err(e),
    };
    let identity =
        contract::identity_provision::provision(&contract::identity_provision::ProvisionRequest {
            user_id: redeemed.user.id.clone(),
            username: redeemed.user.username.clone(),
            email: redeemed.email.clone(),
        })
        .await;
    let mut value = signed_up(redeemed.user.id.parse()?, redeemed.user)?;
    start_session_unless_signed_in(ctx, &value);
    let (identity, passkey_setup_url) = match identity {
        contract::identity_provision::ProvisionOutcome::NotAvailable => ("not_available", None),
        contract::identity_provision::ProvisionOutcome::Provisioned { setup_url } => {
            ("provisioned", Some(setup_url))
        }
        contract::identity_provision::ProvisionOutcome::Failed => ("failed", None),
    };
    value.provisioning = Some(UserProvisioning {
        identity: identity.to_owned(),
        passkey_setup_url,
        device_access: redeemed
            .device_access
            .is_some()
            .then(|| "not_available".to_owned()),
    });
    tracing::info!(target: "audit", user_id = %value.id.as_str(), "invite redeemed");
    Ok(Mutation::Applied { value })
}

fn signup_status(key: &SignupKey, ctx: &ToolCtx) -> anyhow::Result<SignupStatus> {
    if let Some(invite) = key.invite.as_deref() {
        let inviter =
            crate::invites::redeemable_inviter(invite, utils::time::now_millis_since_epoch())?;
        if inviter.is_none() {
            let client = crate::signin::client_key(ctx);
            crate::signin::failure_counted(&crate::signin::INVITE_FAILURES, &client, ctx)?;
        }
        return Ok(SignupStatus {
            allowed: inviter.is_some(),
            reason: if inviter.is_some() {
                "invite"
            } else {
                "invite_invalid"
            }
            .to_owned(),
            inviter,
        });
    }
    let (allowed, reason) = if user_count()? == 0 {
        (false, "bootstrap")
    } else if public_signup_enabled() {
        (true, "public_signup_enabled")
    } else {
        (false, "closed")
    };
    Ok(SignupStatus {
        allowed,
        reason: reason.to_owned(),
        inviter: None,
    })
}

impl Resource for SignupStatus {
    type Item = Self;
    type Filter = contract::api::NoFilter;
    type SortKey = contract::api::NoSortKey;
    type Store = contract::resource::NoStore;
    type Key = SignupKey;
    type Draft = contract::api::Singleton;
    type Changes = contract::api::Singleton;

    fn get(key: SignupKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { signup_status(&key, ctx) })
    }
}

impl ResourceStore<Self> for OrcaUser {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { db::table::reading_async(|_| all()).await })
    }
}

impl Resource for OrcaUser {
    type Item = Self;
    type Filter = UserFilter;
    type SortKey = UserSortKey;
    type Store = Self;
    type Key = UserKey;
    type Draft = UserDraft;
    type Changes = UserChanges;
    const READ_ROLE: &'static str = "admin";
    const STDIN_FIELDS: &'static [StdinField] = &[StdinField {
        field: "password",
        flag: "password-stdin",
    }];

    fn check_bulk_changes(changes: &UserChanges) -> anyhow::Result<()> {
        if changes.tokens.is_some() {
            return Err(OrcaError::invalid_field(
                "tokens",
                "tokens are revoked by a PATCH of one user, never a bulk patch",
            ));
        }
        Ok(())
    }

    fn get(key: UserKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { load(&key.id) })
    }

    fn create(draft: UserDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let caller = caller_of(ctx)?;
            within(Self::TOOLS.create.name, draft.role, &caller.role)?;
            let state = draft.state.unwrap_or(UserState::Invited);
            if !matches!(state, UserState::Invited | UserState::Active) {
                return Err(OrcaError::invalid_field(
                    "state",
                    "a new user is `invited` or `active`",
                ));
            }
            if ctx.dry_run() {
                let target = draft.username.clone().unwrap_or_default();
                return Ok(plan(
                    Self::TOOLS.create.name,
                    &target,
                    format!("a `{}` user would be created", draft.role.as_str()),
                    vec![PlannedChange::new("users", "create")],
                ));
            }
            let value = if state == UserState::Invited {
                invite(draft, &caller)?
            } else {
                sign_up(&draft)?
            };
            tracing::info!(target: "audit", caller = %caller.username, user_id = %value.id.as_str(), state = ?value.state, "user create");
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: UserKey,
        changes: UserChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let caller = caller_of(ctx)?;
            if let Some(role) = changes.role {
                within(Self::TOOLS.patch.name, role, &caller.role)?;
            }
            let current = load(&key.id)?;
            outranked(Self::TOOLS.patch.name, &current, &caller)?;
            if current.state == UserState::Invited {
                return Err(OrcaError::invalid(
                    "an invite is not patched; delete it and invite again",
                )
                .into());
            }
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.patch.name,
                    key.id.as_str(),
                    format!("user `{}` would change as listed", current.username),
                    planned_changes(key.id.as_str(), &changes),
                ));
            }
            apply(&current, &changes)?;
            let value = load(&key.id)?;
            tracing::info!(target: "audit", caller = %caller.username, user_id = %key.id.as_str(), "user patch");
            Ok(Mutation::Applied { value })
        })
    }

    fn delete(key: UserKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let caller = caller_of(ctx)?;
            let current = load(&key.id)?;
            outranked(Self::TOOLS.delete.name, &current, &caller)?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    key.id.as_str(),
                    format!("user `{}` would be deleted", current.username),
                    vec![PlannedChange::new(
                        format!("users/{}", key.id.as_str()),
                        "delete",
                    )],
                ));
            }
            let id = key.id.as_str();
            db::pool::Db::process().write(|conn| {
                if current.state == UserState::Invited {
                    return crate::invites::revoke(id, utils::time::now_millis_since_epoch())
                        .map(|_| ());
                }
                let last_super_admin = current.role == RoleName::SuperAdmin
                    && current.state == UserState::Active
                    && identities::users::count_super_admins(conn)? <= 1;
                if last_super_admin {
                    return Err(OrcaError::conflict(
                        "refusing to delete the last super-admin on this system",
                    )
                    .into());
                }
                identities::users::delete_by_id(conn, id).map(|_| ())
            })?;
            tracing::info!(target: "audit", caller = %caller.username, user_id = %id, "user delete");
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UserBootstrap;

impl SubResource for UserBootstrap {
    type Of = OrcaUser;
    type Body = BootstrapDraft;
    type Output = OrcaUser;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: UserKey,
        draft: BootstrapDraft,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<OrcaUser>>> {
        Box::pin(async move { signup(&key.id, draft, ctx).await })
    }
}

impl SubResource for UserPasswordReset {
    type Of = OrcaUser;
    type Body = UserPasswordBody;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: UserKey,
        body: UserPasswordBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if body.password.len() < 8 {
                return Err(OrcaError::invalid_field(
                    "password",
                    "password must be at least 8 characters",
                ));
            }
            let caller = caller_of(ctx)?;
            let user = load(&key.id)?;
            outranked(Self::TOOL.name, &user, &caller)?;
            if user.state != UserState::Active {
                return Err(OrcaError::invalid("only an active user has a password").into());
            }
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!("the password of `{}` would be reset", user.username),
                    vec![PlannedChange::new(
                        format!("users/{}/password", key.id.as_str()),
                        "create",
                    )],
                ));
            }
            let hash = crate::password::hash_password(&body.password)?;
            let now = utils::time::now_rfc3339();
            let updated = db::pool::Db::process().write(|conn| {
                identities::users::set_password_hash(conn, key.id.as_str(), &hash, &now)
            })?;
            anyhow::ensure!(updated, "user row vanished mid-operation");
            let sessions_revoked = if body.revoke_sessions {
                crate::sessions::revoke_all_for_user(key.id.as_str(), &now)?
            } else {
                0
            };
            tracing::info!(target: "audit", caller = %caller.username, user_id = %key.id.as_str(), sessions_revoked, "password reset");
            Ok(Mutation::Applied {
                value: Self {
                    username: user.username,
                    sessions_revoked,
                },
            })
        })
    }
}

impl SubResource for UserTokenSecret {
    type Of = OrcaUser;
    type Body = UserTokenBody;
    type Output = Self;
    const SENSITIVE: bool = true;
    const REVEALS: bool = false;

    fn reason(body: &UserTokenBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: UserKey,
        body: UserTokenBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if !matches!(
                body.role,
                RoleName::SuperAdmin | RoleName::Admin | RoleName::Read
            ) {
                return Err(OrcaError::invalid_field(
                    "role",
                    "a token is `super-admin`, `admin` or `read`",
                ));
            }
            let caller = caller_of(ctx)?;
            let user = load(&key.id)?;
            if user.state != UserState::Active {
                return Err(OrcaError::invalid("only an active user gets a token").into());
            }
            let outranks = role_rank(&caller.role) > role_rank(user.role.as_str());
            if caller.user_id != key.id.as_str() && !outranks {
                return Err(contract::refusal::denied(
                    Self::TOOL.name,
                    "a token is minted for yourself or for a user you outrank",
                )
                .into());
            }
            within(Self::TOOL.name, body.role, &caller.role)?;
            within(Self::TOOL.name, body.role, user.role.as_str())?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!(
                        "token `{}` would be minted for `{}`",
                        body.name, user.username
                    ),
                    vec![PlannedChange::new(
                        format!("users/{}/tokens", key.id.as_str()),
                        "create",
                    )],
                ));
            }
            let (id, token) = crate::auth::mint(
                &body.name,
                body.role.as_str(),
                body.expires_in_days,
                body.can_mutate,
                key.id.as_str(),
            )?;
            tracing::info!(target: "audit", caller = %caller.username, user_id = %key.id.as_str(), token_id = %id, "token minted");
            Ok(Mutation::Applied {
                value: Self {
                    id: StoredId::stored(id),
                    name: body.name,
                    token,
                },
            })
        })
    }
}

fn record_token_mint(audit: SubResourceAudit) -> BoxFuture<'static, anyhow::Result<()>> {
    Box::pin(async move {
        tracing::info!(target: "audit", actor = %audit.actor, user_id = %audit.id, reason = %audit.reason, outcome = ?audit.outcome, "token mint");
        Ok(())
    })
}

inventory::submit! {
    SubResourceAuditStore { tool: UserTokenSecret::TOOL.name, record: record_token_mint }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::resource::Query;

    #[test]
    fn changing_deleting_and_resetting_a_user_need_step_up() {
        use contract::OrcaToolDef;
        use tool_registry::resource::{DeleteTool, PatchTool, SubPostTool};
        const { assert!(<PatchTool<OrcaUser> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<DeleteTool<OrcaUser> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<SubPostTool<UserPasswordReset> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<SubPostTool<UserPasswordReset> as OrcaToolDef>::REQUIRES_SECOND_FACTOR) };
    }

    #[tokio::test]
    async fn minting_a_token_needs_a_reason() {
        use contract::OrcaTool;
        use tool_registry::resource::{PostArgs, SubPostTool};
        with_db(|| async {
            let (root, ctx) = root().await;
            let mint = |reason: &str| PostArgs {
                key: UserKey {
                    id: root.id.clone(),
                },
                body: UserTokenBody {
                    reason: reason.into(),
                    ..token("ci", RoleName::Read)
                },
            };
            let refused = <SubPostTool<UserTokenSecret> as OrcaTool>::run(mint("  "), &ctx)
                .await
                .unwrap_err();
            assert!(
                refused.to_string().contains("needs a `reason`"),
                "{refused}"
            );
            let minted = applied(
                <SubPostTool<UserTokenSecret> as OrcaTool>::run(mint("ci runner"), &ctx).await,
            );
            assert_eq!(minted.name, "ci");
        })
        .await;
    }

    #[test]
    fn minting_a_token_needs_step_up_and_a_fresh_second_factor() {
        use contract::OrcaToolDef;
        use tool_registry::resource::SubPostTool;
        const { assert!(<SubPostTool<UserTokenSecret> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<SubPostTool<UserTokenSecret> as OrcaToolDef>::REQUIRES_SECOND_FACTOR) };
    }

    fn ctx_as(user_id: &str, role: &str) -> ToolCtx {
        let mut ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        ctx.set_verified_caller(Some(CallerIdentity {
            user_id: user_id.into(),
            username: "root".into(),
            role: role.into(),
            can_mutate: false,
            tool_domain: None,
        }));
        ctx
    }

    fn applied<T>(mutation: anyhow::Result<Mutation<T>>) -> T {
        let Mutation::Applied { value } = mutation.unwrap() else {
            panic!("expected an applied write");
        };
        value
    }

    fn draft(role: RoleName, state: UserState, username: &str) -> UserDraft {
        UserDraft {
            role,
            state: Some(state),
            username: Some(username.into()),
            password: Some("correct horse battery".into()),
            email: None,
            note: None,
            expires_in: None,
            max_uses: None,
            device_access: None,
            invite: None,
        }
    }

    async fn with_db<F, Fut, T>(f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        crate::testing::member_pki().unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("users.db");
        db::with_db_path(path, async move { f().await }).await
    }

    async fn root() -> (OrcaUser, ToolCtx) {
        let bootstrap = ctx_as("bootstrap", "super-admin");
        let root = applied(
            OrcaUser::create(
                draft(RoleName::SuperAdmin, UserState::Active, "root"),
                &bootstrap,
            )
            .await,
        );
        let ctx = ctx_as(root.id.as_str(), "super-admin");
        (root, ctx)
    }

    async fn listed(ctx: &ToolCtx) -> Vec<OrcaUser> {
        OrcaUser::list(
            Query::<OrcaUser> {
                cursor: None,
                limit: None,
                q: None,
                filter: UserFilter::default(),
                sort: None,
            },
            ctx,
        )
        .await
        .unwrap()
        .items
    }

    #[tokio::test]
    async fn an_invite_is_listed_as_an_invited_user_with_its_link_returned_once() {
        with_db(|| async {
            let (_, ctx) = root().await;
            let created = applied(
                OrcaUser::create(
                    UserDraft {
                        state: None,
                        ..draft(RoleName::User, UserState::Invited, "")
                    },
                    &ctx,
                )
                .await,
            );
            assert_eq!(created.state, UserState::Invited);
            let link = created
                .invite
                .as_ref()
                .and_then(|i| i.link.clone())
                .unwrap();
            assert!(link.contains("/signup#invite=orca_inv_"), "{link}");
            let got = OrcaUser::get(UserKey { id: created.id }, &ctx)
                .await
                .unwrap();
            assert!(got.invite.unwrap().link.is_none());
            assert_eq!(listed(&ctx).await.len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn a_role_above_the_callers_is_refused() {
        with_db(|| async {
            let ctx = ctx_as("u-1", "admin");
            let err =
                OrcaUser::create(draft(RoleName::SuperAdmin, UserState::Active, "boss"), &ctx)
                    .await
                    .unwrap_err()
                    .to_string();
            assert!(err.contains("permission denied"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_minted_token_is_listed_without_its_secret_and_revoked_by_a_patch() {
        with_db(|| async {
            let (root, ctx) = root().await;
            let minted = applied(
                UserTokenSecret::post(
                    UserKey {
                        id: root.id.clone(),
                    },
                    UserTokenBody {
                        name: "ci".into(),
                        role: RoleName::Read,
                        expires_in_days: Some(1),
                        can_mutate: false,
                        reason: "ci".into(),
                    },
                    &ctx,
                )
                .await,
            );
            assert!(minted.token.starts_with("orca_"));
            let got = OrcaUser::get(
                UserKey {
                    id: root.id.clone(),
                },
                &ctx,
            )
            .await
            .unwrap();
            assert_eq!(got.tokens.len(), 1);
            assert_eq!(got.tokens[0].id, minted.id);
            let patched = applied(
                OrcaUser::patch(
                    UserKey { id: root.id },
                    UserChanges {
                        tokens: Some(Vec::new()),
                        ..UserChanges::default()
                    },
                    &ctx,
                )
                .await,
            );
            assert!(patched.tokens.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_disabled_user_cannot_sign_in_and_the_last_super_admin_stays_enabled() {
        with_db(|| async {
            let (root, ctx) = root().await;
            let err = OrcaUser::patch(
                UserKey {
                    id: root.id.clone(),
                },
                UserChanges {
                    state: Some(UserState::Disabled),
                    ..UserChanges::default()
                },
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(err.contains("last super-admin"), "{err}");
            let member = applied(
                OrcaUser::create(draft(RoleName::User, UserState::Active, "amy"), &ctx).await,
            );
            let disabled = applied(
                OrcaUser::patch(
                    UserKey { id: member.id },
                    UserChanges {
                        state: Some(UserState::Disabled),
                        ..UserChanges::default()
                    },
                    &ctx,
                )
                .await,
            );
            assert_eq!(disabled.state, UserState::Disabled);
            let outcome =
                crate::login::verify_credentials("10.0.0.9", "amy", "correct horse battery")
                    .unwrap();
            assert!(matches!(outcome, crate::login::VerifyOutcome::Invalid));
        })
        .await;
    }

    async fn admin_of(ctx: &ToolCtx, username: &str) -> (OrcaUser, ToolCtx) {
        let admin = applied(
            OrcaUser::create(draft(RoleName::Admin, UserState::Active, username), ctx).await,
        );
        let as_admin = ctx_as(admin.id.as_str(), "admin");
        (admin, as_admin)
    }

    fn token(name: &str, role: RoleName) -> UserTokenBody {
        UserTokenBody {
            name: name.into(),
            role,
            expires_in_days: Some(1),
            can_mutate: false,
            reason: "test".into(),
        }
    }

    fn refused<T>(mutation: anyhow::Result<Mutation<T>>) -> String {
        let Err(err) = mutation else {
            panic!("expected a refusal");
        };
        err.to_string()
    }

    #[tokio::test]
    async fn an_admin_cannot_demote_disable_revoke_or_delete_a_super_admin() {
        with_db(|| async {
            let (root, ctx) = root().await;
            let (_, as_admin) = admin_of(&ctx, "adam").await;
            let attempts = [
                UserChanges {
                    role: Some(RoleName::Admin),
                    ..UserChanges::default()
                },
                UserChanges {
                    state: Some(UserState::Disabled),
                    ..UserChanges::default()
                },
                UserChanges {
                    tokens: Some(Vec::new()),
                    ..UserChanges::default()
                },
            ];
            for changes in attempts {
                let key = UserKey {
                    id: root.id.clone(),
                };
                let err = refused(OrcaUser::patch(key, changes, &as_admin).await);
                assert!(err.contains("permission denied"), "{err}");
            }
            let key = UserKey {
                id: root.id.clone(),
            };
            let err = refused(OrcaUser::delete(key, &as_admin).await);
            assert!(err.contains("permission denied"), "{err}");
            assert_eq!(load(&root.id).unwrap().role, RoleName::SuperAdmin);
        })
        .await;
    }

    #[tokio::test]
    async fn a_token_is_minted_only_for_yourself_or_a_user_you_outrank() {
        with_db(|| async {
            let (root, ctx) = root().await;
            let (adam, as_adam) = admin_of(&ctx, "adam").await;
            let (eve, _) = admin_of(&ctx, "eve").await;
            for target in [&root, &eve] {
                let key = UserKey {
                    id: target.id.clone(),
                };
                let err = refused(
                    UserTokenSecret::post(key, token("t1", RoleName::Read), &as_adam).await,
                );
                assert!(err.contains("permission denied"), "{err}");
            }
            let own = UserKey {
                id: adam.id.clone(),
            };
            applied(UserTokenSecret::post(own, token("t2", RoleName::Read), &as_adam).await);
            let outranked = UserKey { id: eve.id };
            applied(UserTokenSecret::post(outranked, token("t3", RoleName::Admin), &ctx).await);
            const { assert!(<UserTokenSecret as SubResource>::SENSITIVE) };
        })
        .await;
    }

    fn loopback_ctx() -> ToolCtx {
        let mut ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        ctx.register_service(contract::transport::CallerTransport {
            peer: std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
            tls: false,
            forwarded_for: Vec::new(),
            session_id: None,
            host: None,
        });
        ctx.register_service(contract::transport::ReplyHeaders::default());
        ctx
    }

    fn first(token: &str, username: &str) -> BootstrapDraft {
        BootstrapDraft {
            token: Some(token.into()),
            username: username.into(),
            password: Some("correct horse battery".into()),
            email: None,
            invite: None,
        }
    }

    async fn claim_first(body: BootstrapDraft, ctx: &ToolCtx) -> anyhow::Result<OrcaUser> {
        UserBootstrap::post(
            UserKey {
                id: utils::id::new().parse()?,
            },
            body,
            ctx,
        )
        .await
        .map(|m| applied(Ok(m)))
    }

    fn issued_token() -> String {
        crate::bootstrap::issue(0).unwrap().unwrap()
    }

    fn user_count() -> i64 {
        super::user_count().unwrap()
    }

    fn used_token() -> String {
        let token = issued_token();
        assert!(crate::bootstrap::claim(&token, 0).unwrap());
        token
    }

    #[tokio::test]
    async fn a_first_signup_without_the_bootstrap_token_is_refused_even_from_loopback() {
        with_db(|| async {
            issued_token();
            let signup = BootstrapDraft {
                token: None,
                ..first("", "root")
            };
            let err = claim_first(signup, &loopback_ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("bootstrap token"), "{err}");
            let err = claim_first(first("orca_boot_wrong", "root"), &loopback_ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("bootstrap token"), "{err}");
            assert_eq!(user_count(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn repeated_wrong_bootstrap_tokens_are_rate_limited() {
        with_db(|| async {
            issued_token();
            let mut last = String::new();
            for _ in 0..16 {
                last = claim_first(first("orca_boot_wrong", "root"), &loopback_ctx())
                    .await
                    .unwrap_err()
                    .to_string();
            }
            assert!(last.contains("too many signin attempts"), "{last}");
        })
        .await;
    }

    fn session_count() -> usize {
        db::table::Table::<crate::sessions::Session>::count(&[]).unwrap()
    }

    #[tokio::test]
    async fn a_signed_in_caller_who_bootstraps_keeps_their_own_session() {
        with_db(|| async {
            let token = issued_token();
            let mut signed_in = loopback_ctx();
            signed_in.set_verified_caller(Some(CallerIdentity {
                user_id: "u_existing".into(),
                username: "someone".into(),
                role: "member".into(),
                can_mutate: false,
                tool_domain: None,
            }));
            claim_first(first(&token, "root"), &signed_in)
                .await
                .unwrap();
            assert_eq!(session_count(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn an_anonymous_bootstrap_starts_the_new_user_a_session() {
        with_db(|| async {
            let token = issued_token();
            claim_first(first(&token, "root"), &loopback_ctx())
                .await
                .unwrap();
            assert_eq!(session_count(), 1);
            assert!(crate::bootstrap::issue(0).unwrap().is_none());
        })
        .await;
    }

    fn sql(batch: &str) {
        db::pool::Db::process()
            .write(|c| Ok(c.execute_batch(batch)?))
            .unwrap();
    }

    fn refuse_inserts(table: &str) {
        sql(&format!(
            "CREATE TRIGGER refuse_{table} BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(ABORT, 'refused by the test'); END"
        ));
    }

    #[tokio::test]
    async fn a_failed_first_signup_leaves_the_bootstrap_token_usable() {
        with_db(|| async {
            let token = issued_token();
            refuse_inserts("users");
            let err = claim_first(first(&token, "root"), &loopback_ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("user `root` was not written"), "{err}");
            sql("DROP TRIGGER refuse_users");
            let implausible = BootstrapDraft {
                email: Some("nowhere".into()),
                ..first(&token, "root")
            };
            claim_first(implausible, &loopback_ctx()).await.unwrap_err();
            assert_eq!(user_count(), 0);
            let root = claim_first(first(&token, "root"), &loopback_ctx())
                .await
                .unwrap();
            assert_eq!(root.role, RoleName::SuperAdmin);
        })
        .await;
    }

    #[tokio::test]
    async fn a_created_user_is_reported_even_when_no_session_starts() {
        with_db(|| async {
            let token = issued_token();
            refuse_inserts("sessions");
            let ctx = loopback_ctx();
            claim_first(first(&token, "root"), &ctx).await.unwrap();
            assert_eq!((user_count(), session_count()), (1, 0));
        })
        .await;
    }

    #[tokio::test]
    async fn a_used_bootstrap_token_is_refused() {
        with_db(|| async {
            let token = used_token();
            let err = claim_first(first(&token, "again"), &loopback_ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("bootstrap token"), "{err}");
            assert_eq!(user_count(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn an_empty_mesh_with_a_used_token_gets_a_fresh_one() {
        with_db(|| async {
            let token = used_token();
            let fresh = crate::bootstrap::issue(1)
                .unwrap()
                .expect("a fresh token once no user exists");
            assert_ne!(fresh, token);
            claim_first(first(&fresh, "again"), &loopback_ctx())
                .await
                .unwrap();
            assert_eq!(user_count(), 1);
        })
        .await;
    }

    #[test]
    fn concurrent_first_signups_make_exactly_one_super_admin() {
        crate::testing::member_pki().unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("users.db");
        let token = db::with_thread_db_path(&path, issued_token);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let outcomes: Vec<Result<OrcaUser, String>> = (0..8)
            .map(|i| {
                let (path, token, barrier) =
                    (path.clone(), token.clone(), std::sync::Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    barrier.wait();
                    runtime.block_on(db::with_db_path(path, async move {
                        claim_first(first(&token, &format!("root{i}")), &loopback_ctx())
                            .await
                            .map_err(|e| format!("{e:#}"))
                    }))
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        let refusals: Vec<&String> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
        assert!(
            refusals
                .iter()
                .all(|e| e.contains(BOOTSTRAP_REFUSED) || e.contains("too many signin attempts")),
            "{refusals:#?}"
        );
        assert_eq!(outcomes.len() - refusals.len(), 1, "{refusals:#?}");
        let super_admins = db::with_thread_db_path(&path, || {
            db::pool::Db::process().read(identities::users::count_super_admins)
        })
        .unwrap();
        assert_eq!(super_admins, 1);
        assert_eq!(db::with_thread_db_path(&path, session_count), 1);
    }

    #[tokio::test]
    async fn a_token_is_never_minted_without_a_caller() {
        with_db(|| async {
            let (root, _) = root().await;
            let mut anonymous = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
                std::path::Path::new("/tmp"),
            )));
            let key = || UserKey {
                id: root.id.clone(),
            };
            let err = refused(
                UserTokenSecret::post(key(), token("t4", RoleName::Read), &anonymous).await,
            );
            assert!(err.contains("signed-in caller"), "{err}");
            anonymous.set_local_transport(true);
            let err = refused(
                UserTokenSecret::post(key(), token("t5", RoleName::Read), &anonymous).await,
            );
            assert!(err.contains("signed-in caller"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_deleted_invite_is_no_longer_listed() {
        with_db(|| async {
            let (_, ctx) = root().await;
            let created = applied(
                OrcaUser::create(draft(RoleName::User, UserState::Invited, ""), &ctx).await,
            );
            applied(OrcaUser::delete(UserKey { id: created.id }, &ctx).await);
            assert_eq!(listed(&ctx).await.len(), 1);
        })
        .await;
    }
}
