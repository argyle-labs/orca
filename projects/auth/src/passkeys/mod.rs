pub mod store;
pub mod verify;

#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use contract::api::Mutation;
use contract::paging::{Page, PageParams};
use contract::resource::{SubList, SubResource};
use contract::{OrcaError, ToolCtx};
use rand::Rng;
use utils::BoxFuture;

use crate::throttle::InviteThrottle;
use crate::users::{OrcaUser, UserKey};
use store::{CeremonyKind, NewCeremony, StoredPasskey};
use verify::{Assertion, CredentialKey, Expected, RelyingParty};

const PASSKEYS_TOOL: &str = "users.passkeys.create";
pub const RP_ID_SETTING: &str = "auth.webauthn_rp_id";
pub const ORIGIN_SETTING: &str = "auth.webauthn_origin";
const CHALLENGE_BYTES: usize = 32;
const MAX_NAME_CHARS: usize = 64;
const TIMEOUT_MS: u64 = 300_000;

const CLIENT_BEGIN_CAP: usize = 64;
const USER_BEGIN_CAP: usize = 32;
const SIGN_IN_BEGIN_CAP: usize = 16;
const BEGIN_GLOBAL_CAP: usize = 4096;

pub(crate) fn ceremony_member(args: &utils::json::JsonRpcValue) -> Option<String> {
    args.get("ceremony")?
        .as_str()
        .and_then(store::owner_of)
        .map(str::to_owned)
}

inventory::submit! {
    tool_registry::ownership::MemberRoute {
        tool: <UserPasskeys as contract::resource::SubResourceDecl>::TOOL.name,
        member_of: ceremony_member,
    }
}

inventory::submit! {
    tool_registry::ownership::MemberRoute {
        tool: <crate::signin::OrcaSession as contract::resource::ResourceDecl>::TOOLS.create.name,
        member_of: ceremony_member,
    }
}

pub(crate) static PASSKEY_FAILURES: LazyLock<InviteThrottle> =
    LazyLock::new(InviteThrottle::default);
static CLIENT_BEGINS: LazyLock<InviteThrottle> =
    LazyLock::new(|| InviteThrottle::with_limits(CLIENT_BEGIN_CAP, BEGIN_GLOBAL_CAP));
static USER_BEGINS: LazyLock<InviteThrottle> =
    LazyLock::new(|| InviteThrottle::with_limits(USER_BEGIN_CAP, BEGIN_GLOBAL_CAP));
static SIGN_IN_BEGINS: LazyLock<InviteThrottle> =
    LazyLock::new(|| InviteThrottle::with_limits(SIGN_IN_BEGIN_CAP, BEGIN_GLOBAL_CAP));

#[must_use]
pub fn origin_host(origin: &str) -> Option<&str> {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    let host = rest
        .strip_prefix('[')
        .map_or_else(|| rest.split([':', '/']).next(), |v6| v6.split(']').next());
    host.filter(|h| !h.is_empty())
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[must_use]
pub fn valid_origin(origin: &str) -> bool {
    let Some(host) = origin_host(origin) else {
        return false;
    };
    let bare = !origin
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .contains('/');
    bare && (origin.starts_with("https://") || is_loopback_host(host))
}

fn within(origin: &str, rp_id: &str) -> bool {
    origin_host(origin).is_some_and(|host| host == rp_id || host.ends_with(&format!(".{rp_id}")))
}

fn host_without_port(host: &str) -> &str {
    host.strip_prefix('[').map_or_else(
        || host.split(':').next().unwrap_or(host),
        |v6| v6.split(']').next().unwrap_or(v6),
    )
}

#[derive(Debug, Clone, Copy)]
pub struct ServedHost<'a> {
    pub host: &'a str,
    pub tls: bool,
    pub loopback_client: bool,
}

fn configured(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn public_suffix(id: &str) -> bool {
    !is_loopback_host(id) && psl::suffix_str(id).is_some_and(|suffix| suffix == id)
}

pub fn resolve(
    rp_id: Option<String>,
    origins: Option<String>,
    served: Option<ServedHost<'_>>,
) -> anyhow::Result<RelyingParty> {
    let unset = || {
        OrcaError::invalid(
            "passkeys need `settings.webauthnRpId` and `settings.webauthnOrigin` outside loopback",
        )
    };
    let origins = configured(origins).map(|list| {
        list.split(',')
            .map(str::trim)
            .filter(|o| !o.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    let (id, origins) = match (configured(rp_id), origins) {
        (Some(id), Some(origins)) => (id, origins),
        (id, origins) => {
            let served = served
                .filter(|s| s.loopback_client && is_loopback_host(host_without_port(s.host)))
                .ok_or_else(unset)?;
            let scheme = if served.tls { "https" } else { "http" };
            (
                id.unwrap_or_else(|| host_without_port(served.host).to_owned()),
                origins.unwrap_or_else(|| vec![format!("{scheme}://{}", served.host)]),
            )
        }
    };
    if public_suffix(&id) {
        return Err(OrcaError::invalid(format!(
            "the WebAuthn relying party id `{id}` is a public suffix"
        ))
        .into());
    }
    if let Some(bad) = origins.iter().find(|o| !valid_origin(o) || !within(o, &id)) {
        return Err(OrcaError::invalid(format!(
            "the WebAuthn origin `{bad}` is not https (or http on loopback) under `{id}`"
        ))
        .into());
    }
    Ok(RelyingParty { id, origins })
}

struct PasskeyRequest {
    rp: RelyingParty,
    client: String,
}

fn request(ctx: &ToolCtx) -> anyhow::Result<PasskeyRequest> {
    let (rp_id, origins, trusted) = db::pool::Db::process().read(|c| {
        Ok((
            db::settings::get(c, RP_ID_SETTING)?,
            db::settings::get(c, ORIGIN_SETTING)?,
            crate::client_addr::TrustedProxies::load(c),
        ))
    })?;
    let client = crate::signin::client_ip(ctx, &trusted).ip;
    let transport = ctx.transport();
    let served = transport.as_ref().and_then(|t| {
        t.host.as_deref().map(|host| ServedHost {
            host,
            tls: t.tls,
            loopback_client: client.is_loopback(),
        })
    });
    Ok(PasskeyRequest {
        rp: resolve(rp_id, origins, served)?,
        client: crate::client_addr::throttle_key(client),
    })
}

fn begin_counted(user_id: &str, client: &str, ctx: &ToolCtx) -> anyhow::Result<()> {
    crate::signin::failure_counted(&CLIENT_BEGINS, client, ctx)?;
    if user_id.is_empty() {
        crate::signin::failure_counted(&SIGN_IN_BEGINS, client, ctx)
    } else {
        crate::signin::failure_counted(&USER_BEGINS, user_id, ctx)
    }
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "`begin` returns the options for the browser; `finish` takes its reply."
)]
pub enum PasskeyPhase {
    Begin,
    Finish,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "`register` adds a passkey in two phases; `delete` removes one; `confirm` clears a `suspect` passkey after a step-up."
)]
pub enum PasskeyAction {
    Register,
    Delete,
    Confirm,
}

#[orca::object(
    no_debug,
    description = "The browser's `AuthenticatorResponse`, base64url fields as in `PublicKeyCredential.toJSON()`."
)]
pub struct PasskeyResponse {
    #[orca(rename = "clientDataJSON")]
    pub client_data_json: String,
    #[orca(optional, description = "Registration only.")]
    pub attestation_object: Option<String>,
    #[orca(optional, description = "Assertion only.")]
    pub authenticator_data: Option<String>,
    #[orca(optional, description = "Assertion only.")]
    pub signature: Option<String>,
    #[orca(optional, description = "Assertion only.")]
    pub user_handle: Option<String>,
}

impl std::fmt::Debug for PasskeyResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasskeyResponse").finish_non_exhaustive()
    }
}

#[orca::object(
    description = "The browser's reply to `navigator.credentials.create` or `get`, as `PublicKeyCredential.toJSON()`."
)]
pub struct PasskeyCredential {
    pub raw_id: String,
    pub response: PasskeyResponse,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum CredentialType {
    PublicKey,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum Requirement {
    Required,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum AttestationConveyance {
    None,
}

#[orca::object(eq)]
pub struct PasskeyRp {
    pub id: String,
    pub name: String,
}

#[orca::object(eq)]
pub struct PasskeyUser {
    pub id: String,
    pub name: String,
    pub display_name: String,
}

#[orca::object(copy, eq)]
pub struct PasskeyAlgorithm {
    #[orca(rename = "type")]
    pub kind: CredentialType,
    pub alg: i64,
}

#[orca::object(eq)]
pub struct PasskeyDescriptor {
    #[orca(rename = "type")]
    pub kind: CredentialType,
    pub id: String,
}

#[orca::object(copy, eq)]
pub struct PasskeySelection {
    pub resident_key: Requirement,
    pub require_resident_key: bool,
    pub user_verification: Requirement,
}

#[orca::object(
    omit_empty,
    eq,
    description = "The `publicKey` options for `navigator.credentials.create` (with `rp` and `user`) or `get` (with `rpId`)."
)]
pub struct PasskeyOptions {
    pub challenge: String,
    pub timeout: u64,
    pub user_verification: Requirement,
    #[orca(optional)]
    pub rp: Option<PasskeyRp>,
    #[orca(optional)]
    pub rp_id: Option<String>,
    #[orca(optional)]
    pub user: Option<PasskeyUser>,
    #[orca(default)]
    pub pub_key_cred_params: Vec<PasskeyAlgorithm>,
    #[orca(optional)]
    pub authenticator_selection: Option<PasskeySelection>,
    #[orca(optional)]
    pub attestation: Option<AttestationConveyance>,
    #[orca(default)]
    pub exclude_credentials: Vec<PasskeyDescriptor>,
    #[orca(default)]
    pub allow_credentials: Vec<PasskeyDescriptor>,
}

#[orca::object(
    eq,
    description = "An open passkey ceremony: finish it with `ceremony` within 5 minutes, once."
)]
pub struct PasskeyChallenge {
    pub ceremony: String,
    pub options: PasskeyOptions,
}

#[orca::object(eq, description = "A passkey of the user's.")]
pub struct UserPasskey {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[orca(optional)]
    pub last_used_at: Option<String>,
    #[orca(description = "The authenticator says the passkey is synced.")]
    pub backed_up: bool,
    #[orca(
        description = "Its signature counter did not grow, so it may be cloned; refused until `confirm`."
    )]
    pub suspect: bool,
}

impl From<StoredPasskey> for UserPasskey {
    fn from(row: StoredPasskey) -> Self {
        Self {
            id: row.id,
            name: row.name,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            backed_up: row.backup == verify::PasskeyBackup::BackedUp,
            suspect: row.suspect,
        }
    }
}

#[orca::object(
    args,
    no_default,
    description = "Register a passkey (`begin`, then `finish` with the browser's reply) or delete one."
)]
pub struct PasskeyBody {
    #[arg(long, value_enum)]
    pub action: PasskeyAction,
    #[arg(long, value_enum)]
    #[orca(optional, description = "`register` only.")]
    pub phase: Option<PasskeyPhase>,
    #[arg(long)]
    #[orca(
        optional,
        description = "At most 64 characters; `register` `begin` only."
    )]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The ceremony `begin` returned; `finish` only."
    )]
    pub ceremony: Option<String>,
    #[arg(long, value_parser = contract::api::parse_json::<PasskeyCredential>)]
    #[orca(optional, description = "The browser's reply; `finish` only.")]
    pub credential: Option<PasskeyCredential>,
    #[arg(long)]
    #[orca(optional, description = "The passkey to delete or confirm.")]
    pub passkey_id: Option<String>,
}

#[orca::object(omit_empty, description = "What a passkey action did.")]
pub struct PasskeyChange {
    #[orca(optional)]
    pub challenge: Option<PasskeyChallenge>,
    #[orca(optional)]
    pub passkey: Option<UserPasskey>,
    #[orca(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct UserPasskeys;

#[derive(Debug, Clone, Copy)]
pub struct UserPasskeyList;

fn new_challenge() -> String {
    let mut raw = [0u8; CHALLENGE_BYTES];
    rand::rng().fill_bytes(&mut raw);
    utils::encoding::base64url_encode(&raw)
}

fn decoded(field: &str, value: Option<&str>) -> anyhow::Result<Vec<u8>> {
    value
        .and_then(|v| utils::encoding::base64url_decode(v.trim_end_matches('=')).ok())
        .ok_or_else(|| OrcaError::invalid_field(field, "give the browser's base64url value"))
}

fn descriptor(row: &StoredPasskey) -> PasskeyDescriptor {
    PasskeyDescriptor {
        kind: CredentialType::PublicKey,
        id: row.id.clone(),
    }
}

fn request_options(
    challenge: String,
    rp: &RelyingParty,
    allow: Vec<PasskeyDescriptor>,
) -> PasskeyOptions {
    PasskeyOptions {
        challenge,
        timeout: TIMEOUT_MS,
        user_verification: Requirement::Required,
        rp: None,
        rp_id: Some(rp.id.clone()),
        user: None,
        pub_key_cred_params: Vec::new(),
        authenticator_selection: None,
        attestation: None,
        exclude_credentials: Vec::new(),
        allow_credentials: allow,
    }
}

fn refused(e: verify::PasskeyRefusal) -> anyhow::Error {
    OrcaError::unauthorized(e.to_string()).into()
}

pub(crate) fn refusal() -> anyhow::Error {
    OrcaError::unauthorized("the passkey was refused").into()
}

fn owner(key: &UserKey, ctx: &ToolCtx) -> anyhow::Result<contract::CallerIdentity> {
    ctx.verified_caller()
        .filter(|c| c.user_id == key.id.as_str())
        .cloned()
        .ok_or_else(|| {
            OrcaError::forbidden("passkeys are managed only by their own user, signed in").into()
        })
}

fn begin_register(
    caller: &contract::CallerIdentity,
    name: Option<&str>,
    ctx: &ToolCtx,
) -> anyhow::Result<PasskeyChallenge> {
    let name = name.map_or("passkey", str::trim);
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(OrcaError::invalid_field("name", "give 1-64 characters"));
    }
    let PasskeyRequest { rp, client } = request(ctx)?;
    begin_counted(&caller.user_id, &client, ctx)?;
    let challenge = new_challenge();
    let ceremony = store::open(NewCeremony {
        kind: CeremonyKind::Register,
        user_id: &caller.user_id,
        challenge: &challenge,
        rp: &rp,
        name,
    })?;
    let exclude = store::of_user(&caller.user_id)?
        .iter()
        .map(descriptor)
        .collect();
    Ok(PasskeyChallenge {
        ceremony,
        options: PasskeyOptions {
            challenge,
            timeout: TIMEOUT_MS,
            user_verification: Requirement::Required,
            rp: Some(PasskeyRp {
                id: rp.id,
                name: "orca".to_owned(),
            }),
            rp_id: None,
            user: Some(PasskeyUser {
                id: utils::encoding::base64url_encode(&store::user_handle(&caller.user_id)?),
                name: caller.username.clone(),
                display_name: caller.username.clone(),
            }),
            pub_key_cred_params: [-7, -8, -257]
                .into_iter()
                .map(|alg| PasskeyAlgorithm {
                    kind: CredentialType::PublicKey,
                    alg,
                })
                .collect(),
            authenticator_selection: Some(PasskeySelection {
                resident_key: Requirement::Required,
                require_resident_key: true,
                user_verification: Requirement::Required,
            }),
            attestation: Some(AttestationConveyance::None),
            exclude_credentials: exclude,
            allow_credentials: Vec::new(),
        },
    })
}

fn ceremony_of(body_ceremony: Option<&str>) -> anyhow::Result<&str> {
    body_ceremony
        .ok_or_else(|| OrcaError::invalid_field("ceremony", "give the ceremony `begin` returned"))
}

fn credential_of(credential: Option<&PasskeyCredential>) -> anyhow::Result<&PasskeyCredential> {
    credential.ok_or_else(|| OrcaError::invalid_field("credential", "give the browser's reply"))
}

fn second_factor_once_enrolled(user_id: &str, ctx: &ToolCtx) -> anyhow::Result<()> {
    if !db::pool::Db::process().read(|c| crate::second_factor::enrolled(c, user_id))? {
        return Ok(());
    }
    let needs = tool_registry::Needs {
        step_up: false,
        second_factor: true,
    };
    tool_registry::missing_factor(needs, ctx).map_or(Ok(()), |needed| {
        Err(
            contract::refusal::denied(PASSKEYS_TOOL, &format!("this needs {needed}"))
                .with_code(contract::ErrorCode::AuthForbidden)
                .into(),
        )
    })
}

fn set_enrolled(user_id: &str) -> anyhow::Result<()> {
    let enrolled = !store::of_user(user_id)?.is_empty();
    let user_id = user_id.to_owned();
    db::pool::Db::process().write(move |c| {
        let totp =
            db::settings::secret_get(c, &crate::second_factor::active_key(&user_id))?.is_some();
        let mut setting = db::user_two_factor::get(c, &user_id)?;
        setting.enrolled = enrolled || totp;
        db::user_two_factor::put(c, &user_id, &setting)
    })
}

fn finish_register(
    user_id: &str,
    ceremony: &str,
    credential: &PasskeyCredential,
) -> anyhow::Result<UserPasskey> {
    let ceremony = store::take(ceremony, CeremonyKind::Register, user_id)?;
    let rp = ceremony.relying_party();
    let challenge = decoded("ceremony", Some(&ceremony.challenge))?;
    let client_data_json = decoded(
        "credential.response.clientDataJSON",
        Some(&credential.response.client_data_json),
    )?;
    let attestation = decoded(
        "credential.response.attestationObject",
        credential.response.attestation_object.as_deref(),
    )?;
    let registration = verify::register(
        Expected {
            rp: &rp,
            challenge: &challenge,
        },
        &client_data_json,
        &attestation,
    )
    .map_err(refused)?;
    let id = utils::encoding::base64url_encode(&registration.credential.id);
    if decoded("credential.rawId", Some(&credential.raw_id))? != registration.credential.id {
        return Err(OrcaError::invalid_field(
            "credential.rawId",
            "it is not the attested credential",
        ));
    }
    let now = utils::time::now_rfc3339();
    let row = StoredPasskey {
        id,
        user_id: user_id.to_owned(),
        user_handle: utils::encoding::base64url_encode(&store::user_handle(user_id)?),
        rp_id: ceremony.rp_id,
        name: ceremony.name,
        public_key: utils::encoding::base64url_encode(&registration.credential.cose),
        sign_count: i64::from(registration.authenticated.sign_count),
        backup: registration.authenticated.backup,
        suspect: false,
        aaguid: utils::encoding::base64url_encode(&registration.credential.aaguid),
        created_at: now.clone(),
        last_used_at: None,
        updated_at: now,
        sealed_by: String::new(),
        sealed_at: String::new(),
        seal: String::new(),
    };
    let row = store::insert(row)?;
    store::note_verified(&row.id, registration.authenticated.sign_count)?;
    set_enrolled(user_id)?;
    Ok(row.into())
}

pub fn begin_assertion(
    kind: CeremonyKind,
    user_id: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<PasskeyChallenge> {
    let PasskeyRequest { rp, client } = request(ctx)?;
    begin_counted(user_id, &client, ctx)?;
    let allow: Vec<PasskeyDescriptor> = if user_id.is_empty() {
        Vec::new()
    } else {
        let allow: Vec<_> = store::of_user(user_id)?.iter().map(descriptor).collect();
        if allow.is_empty() {
            return Err(OrcaError::not_found("no passkey is registered").into());
        }
        allow
    };
    let challenge = new_challenge();
    let ceremony = store::open(NewCeremony {
        kind,
        user_id,
        challenge: &challenge,
        rp: &rp,
        name: "",
    })?;
    Ok(PasskeyChallenge {
        ceremony,
        options: request_options(challenge, &rp, allow),
    })
}

pub fn finish_assertion(
    kind: CeremonyKind,
    user_id: &str,
    ceremony: Option<&str>,
    credential: Option<&PasskeyCredential>,
) -> anyhow::Result<StoredPasskey> {
    let credential = credential_of(credential)?;
    let ceremony = ceremony_of(ceremony)?;
    asserted(kind, user_id, ceremony, credential).map_err(|e| {
        tracing::warn!(target: "audit", user_id = %user_id, error = %e, "passkey assertion refused");
        refusal()
    })
}

fn asserted(
    kind: CeremonyKind,
    user_id: &str,
    ceremony: &str,
    credential: &PasskeyCredential,
) -> anyhow::Result<StoredPasskey> {
    let ceremony = store::take(ceremony, kind, user_id)?;
    let mut row = store::get(&utils::encoding::base64url_encode(&decoded(
        "credential.rawId",
        Some(&credential.raw_id),
    )?))?
    .ok_or_else(|| OrcaError::unauthorized("that passkey is not registered"))?;
    let handle = decoded(
        "credential.response.userHandle",
        credential.response.user_handle.as_deref(),
    )
    .ok()
    .map(|h| utils::encoding::base64url_encode(&h));
    let bound = if user_id.is_empty() {
        handle.is_some_and(|h| h == row.user_handle)
    } else {
        row.user_id == user_id && handle.is_none_or(|h| h == row.user_handle)
    };
    if !bound || row.rp_id != ceremony.rp_id {
        return Err(refusal());
    }
    if row.suspect {
        return Err(
            OrcaError::unauthorized("the passkey is suspect until its owner confirms it").into(),
        );
    }
    let rp = ceremony.relying_party();
    let challenge = decoded("ceremony", Some(&ceremony.challenge))?;
    let client_data_json = decoded(
        "credential.response.clientDataJSON",
        Some(&credential.response.client_data_json),
    )?;
    let authenticator_data = decoded(
        "credential.response.authenticatorData",
        credential.response.authenticator_data.as_deref(),
    )?;
    let signature = decoded(
        "credential.response.signature",
        credential.response.signature.as_deref(),
    )?;
    let key =
        CredentialKey::decode(&decoded("publicKey", Some(&row.public_key))?).map_err(refused)?;
    let verified = verify::assert(
        Expected {
            rp: &rp,
            challenge: &challenge,
        },
        &key,
        verify::SignCounters {
            stored: u32::try_from(row.sign_count)?,
            verified_here: store::verified_here(&row.id)?.unwrap_or_default(),
        },
        Assertion {
            client_data_json: &client_data_json,
            authenticator_data: &authenticator_data,
            signature: &signature,
        },
    );
    let now = utils::time::now_rfc3339();
    let authenticated = match verified {
        Err(verify::PasskeyRefusal::CounterRollback) => {
            row.suspect = true;
            row.updated_at = now;
            store::update(&row)?;
            tracing::warn!(target: "audit", user_id = %row.user_id, passkey_id = %row.id, "passkey marked suspect: its signature counter did not grow");
            return Err(refused(verify::PasskeyRefusal::CounterRollback));
        }
        other => other.map_err(refused)?,
    };
    store::note_verified(&row.id, authenticated.sign_count)?;
    row.sign_count = row.sign_count.max(i64::from(authenticated.sign_count));
    row.backup = authenticated.backup;
    row.last_used_at = Some(now.clone());
    row.updated_at = now;
    store::update(&row)?;
    Ok(row)
}

fn own(passkey_id: Option<&str>, user_id: &str) -> anyhow::Result<StoredPasskey> {
    let id = passkey_id.ok_or_else(|| OrcaError::invalid_field("passkeyId", "give the passkey"))?;
    store::get(id)?
        .filter(|row| row.user_id == user_id)
        .ok_or_else(|| OrcaError::not_found("no passkey of yours has this id").into())
}

fn reconfirm(passkey_id: Option<&str>, user_id: &str) -> anyhow::Result<UserPasskey> {
    let mut row = own(passkey_id, user_id)?;
    row.suspect = false;
    row.updated_at = utils::time::now_rfc3339();
    store::update(&row)?;
    tracing::info!(target: "audit", user_id = %user_id, passkey_id = %row.id, "suspect passkey confirmed");
    Ok(row.into())
}

fn act(key: &UserKey, body: &PasskeyBody, ctx: &ToolCtx) -> anyhow::Result<PasskeyChange> {
    let caller = owner(key, ctx)?;
    second_factor_once_enrolled(&caller.user_id, ctx)?;
    let mut change = PasskeyChange {
        challenge: None,
        passkey: None,
        deleted: false,
    };
    match (body.action, body.phase) {
        (PasskeyAction::Register, Some(PasskeyPhase::Begin)) => {
            change.challenge = Some(begin_register(&caller, body.name.as_deref(), ctx)?);
        }
        (PasskeyAction::Register, Some(PasskeyPhase::Finish)) => {
            change.passkey = Some(finish_register(
                &caller.user_id,
                ceremony_of(body.ceremony.as_deref())?,
                credential_of(body.credential.as_ref())?,
            )?);
        }
        (PasskeyAction::Register, None) => {
            return Err(OrcaError::invalid_field(
                "phase",
                "give `begin` or `finish`",
            ));
        }
        (PasskeyAction::Delete, _) => {
            let row = own(body.passkey_id.as_deref(), &caller.user_id)?;
            change.deleted = store::delete(&row.id)?;
            set_enrolled(&caller.user_id)?;
        }
        (PasskeyAction::Confirm, _) => {
            change.passkey = Some(reconfirm(body.passkey_id.as_deref(), &caller.user_id)?);
        }
    }
    Ok(change)
}

impl SubResource for UserPasskeys {
    type Of = OrcaUser;
    type Body = PasskeyBody;
    type Output = PasskeyChange;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: UserKey,
        body: PasskeyBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<PasskeyChange>>> {
        Box::pin(async move {
            let result = act(&key, &body, ctx);
            match &result {
                Ok(_) => {
                    tracing::info!(target: "audit", user_id = %key.id.as_str(), action = ?body.action, phase = ?body.phase, "passkey");
                }
                Err(e) => {
                    tracing::warn!(target: "audit", user_id = %key.id.as_str(), action = ?body.action, phase = ?body.phase, error = %e, "passkey refused");
                }
            }
            Ok(Mutation::Applied { value: result? })
        })
    }
}

impl SubList for UserPasskeyList {
    type Of = OrcaUser;
    type Item = UserPasskey;
    const READ_ROLE: &'static str = "any";

    fn list(
        key: UserKey,
        page: PageParams,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Page<UserPasskey>>> {
        Box::pin(async move {
            let caller = owner(&key, ctx)?;
            let rows: Vec<UserPasskey> = store::of_user(&caller.user_id)?
                .into_iter()
                .map(UserPasskey::from)
                .collect();
            Ok(Page::from_slice(rows, &page))
        })
    }
}
