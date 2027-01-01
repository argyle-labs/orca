use contract::api::Mutation;
use contract::resource::SubResource;
use contract::step_up::{Factor, StepUp, StepUpRefusal};
use contract::{CallerIdentity, OrcaError, ToolCtx};
use rand::Rng;
use totp_rs::{Algorithm, Builder, Secret, Totp};
use utils::BoxFuture;

use crate::users::{OrcaUser, UserKey};

const STEP_SECS: u64 = 30;
const DIGITS: u8 = 6;
const SKEW_STEPS: u16 = 1;
const SECRET_BYTES: usize = 20;
const ISSUER: &str = "orca";
pub const POLICY_SETTING: &str = "auth.second_factor_policy";

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Who must hold a second factor. A covered user with a factor enrolled needs a fresh second factor on every step-up; a covered user without one is asked to enroll."
)]
pub enum SecondFactorPolicy {
    Optional,
    #[default]
    RequiredForAdmins,
    RequiredForAll,
}

impl SecondFactorPolicy {
    #[must_use]
    pub fn covers(self, role: &str) -> bool {
        match self {
            Self::Optional => false,
            Self::RequiredForAdmins => contract::roles::satisfies(role, "admin"),
            Self::RequiredForAll => true,
        }
    }

    #[must_use]
    pub fn load() -> Self {
        ::settings::get(POLICY_SETTING)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }
}

pub(crate) fn active_key(user_id: &str) -> String {
    format!("auth.totp.{user_id}")
}

fn pending_key(user_id: &str) -> String {
    format!("auth.totp_pending.{user_id}")
}

pub(crate) fn stored_totp(name: &str) -> anyhow::Result<Option<String>> {
    db::table::reading(|tx| ::secrets::read_inline_value(tx, name))
}

pub(crate) fn store_totp(name: &str, secret: &str) -> anyhow::Result<()> {
    db::table::in_transaction(|tx| ::secrets::write_inline_value(tx, name, secret))
}

fn forget_totp(name: &str) -> anyhow::Result<bool> {
    db::table::in_transaction(|tx| ::secrets::remove_inline_value(tx, name))
}

fn totp(secret: Vec<u8>, digits: u8) -> Option<Totp> {
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(digits)
        .with_skew(SKEW_STEPS)
        .with_step_duration(STEP_SECS)
        .with_secret(secret)
        .build()
        .ok()
}

fn now_secs() -> u64 {
    u64::try_from(utils::time::now().unix_seconds()).unwrap_or_default()
}

fn matching_step(secret: &str, code: &str, now: u64) -> Option<u64> {
    let secret = Secret::try_from_base32(secret).ok()?;
    totp(secret.as_bytes().to_vec(), DIGITS)?.check(code.trim(), now)
}

fn accept(user_id: &str, secret: &str, code: &str) -> anyhow::Result<bool> {
    let Some(step) = matching_step(secret, code, now_secs()) else {
        return Ok(false);
    };
    let step_at_millis = i64::try_from(step.saturating_mul(STEP_SECS * 1000))?;
    claim_totp_step(user_id, step_at_millis)
}

#[orca::object(table = "user_totp_steps")]
#[derive(Debug, Clone)]
pub struct TotpStep {
    #[orca(key)]
    pub user_id: String,
    pub last_step_at: i64,
}

const TOTP_STEPS: &str = "user_totp_steps";
const TOTP_STEP_COLUMNS: &[&str] = &["user_id", "last_step_at"];

fn export_totp_steps(conn: &rusqlite::Connection) -> anyhow::Result<utils::json::ReplicaJson> {
    orca::replicate_table::export_table(conn, TOTP_STEPS, TOTP_STEP_COLUMNS, "user_id")
}

fn merge_totp_steps(
    conn: &rusqlite::Connection,
    rows: utils::json::ReplicaJson,
) -> anyhow::Result<usize> {
    orca::replicate_table::merge_table(
        conn,
        orca::replicate_table::TableShape {
            table: TOTP_STEPS,
            columns: TOTP_STEP_COLUMNS,
            pk: "user_id",
            lww: "last_step_at",
            peer_writable: &[],
        },
        rows,
    )
}

inventory::submit! {
    orca::ReplicatedRegistration {
        name: TOTP_STEPS,
        export: export_totp_steps,
        merge: merge_totp_steps,
        keys: &["user_id"],
        peer_delete: None,
        unhashed: &[],
    }
}

fn claim_totp_step(user_id: &str, step_at_millis: i64) -> anyhow::Result<bool> {
    db::table::Table::<TotpStep>::writing(|tx| {
        let seen = tx.get::<TotpStep, _>(&user_id)?;
        if seen.is_some_and(|seen| seen.last_step_at >= step_at_millis) {
            return Ok(false);
        }
        tx.upsert(&TotpStep {
            user_id: user_id.to_owned(),
            last_step_at: step_at_millis,
        })?;
        Ok(true)
    })
}

pub(crate) fn totp_accepted(user_id: &str, code: &str) -> anyhow::Result<bool> {
    stored_totp(&active_key(user_id))?
        .map_or_else(|| Ok(false), |secret| accept(user_id, &secret, code))
}

pub(crate) fn totp_enrolled(user_id: &str) -> anyhow::Result<bool> {
    Ok(stored_totp(&active_key(user_id))?.is_some())
}

#[derive(Debug, Clone, Copy)]
pub struct TotpProvider;

impl StepUp for TotpProvider {
    fn factor(&self) -> Factor {
        Factor::Totp
    }

    fn check(&self, user_id: &str, proof: Option<&str>) -> Result<Factor, StepUpRefusal> {
        let proof = proof.ok_or(StepUpRefusal::ProofRejected)?;
        let secret = stored_totp(&active_key(user_id))
            .map_err(|_| StepUpRefusal::FactorUnavailable)?
            .ok_or(StepUpRefusal::FactorUnavailable)?;
        match accept(user_id, &secret, proof) {
            Ok(true) => Ok(Factor::Totp),
            Ok(false) => Err(StepUpRefusal::ProofRejected),
            Err(_) => Err(StepUpRefusal::FactorUnavailable),
        }
    }
}

static TOTP: TotpProvider = TotpProvider;

inventory::submit! {
    crate::signin::SecondFactorProvider(&TOTP)
}

pub(crate) fn own_caller(key: &UserKey, ctx: &ToolCtx) -> anyhow::Result<CallerIdentity> {
    ctx.verified_caller()
        .filter(|c| c.user_id == key.id.as_str())
        .cloned()
        .ok_or_else(|| {
            OrcaError::forbidden("a second factor is managed only by its own user, signed in")
                .into()
        })
}

pub(crate) fn enrolled(user_id: &str) -> anyhow::Result<bool> {
    db::pool::with_read_pooled_or_open(|c| Ok(db::user_two_factor::get(c, user_id)?.enrolled))
}

fn set_enrolled(user_id: &str, enrolled: bool) -> anyhow::Result<()> {
    db::pool::Db::process().tx(|c| {
        let mut setting = db::user_two_factor::get(c, user_id)?;
        setting.enrolled = enrolled;
        db::user_two_factor::put(c, user_id, &setting)
    })
}

pub(crate) fn factor_added(user_id: &str) -> anyhow::Result<Vec<String>> {
    let first = !enrolled(user_id)?;
    set_enrolled(user_id, true)?;
    if !first {
        return Ok(Vec::new());
    }
    let codes = crate::recovery_codes::replace_all(user_id)?;
    tracing::info!(target: "audit", user_id = %user_id, "recovery codes generated");
    Ok(codes)
}

pub(crate) fn factor_removed(user_id: &str) -> anyhow::Result<()> {
    let remaining = totp_enrolled(user_id)?;
    set_enrolled(user_id, remaining)?;
    if !remaining {
        crate::recovery_codes::delete_all(user_id)?;
        tracing::info!(target: "audit", user_id = %user_id, "recovery codes removed with the last factor");
    }
    Ok(())
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "`enroll` starts a TOTP enrollment and returns its secret once; `confirm` finishes it with a code; `delete` removes it, with a code."
)]
pub enum SecondFactorAction {
    Enroll,
    Confirm,
    Delete,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "What to do with your TOTP second factor."
)]
pub struct SecondFactorBody {
    #[arg(long, value_enum)]
    pub action: SecondFactorAction,
    #[arg(long)]
    #[orca(
        optional,
        description = "A current code from the authenticator; `confirm` and `delete` need it."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub code: Option<String>,
}

impl std::fmt::Debug for SecondFactorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecondFactorBody")
            .field("action", &self.action)
            .field("code", &self.code.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[orca::object(
    no_debug,
    description = "Your TOTP second factor (RFC 6238: SHA-1, 6 digits, 30 seconds). The secret is returned once, by `enroll`."
)]
pub struct UserSecondFactor {
    pub enrolled: bool,
    #[orca(optional, description = "`otpauth://` URI for an authenticator app.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub otpauth_uri: Option<String>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Recovery codes, returned once, when this is your first factor."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub recovery_codes: Vec<String>,
}

impl std::fmt::Debug for UserSecondFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSecondFactor")
            .field("enrolled", &self.enrolled)
            .field(
                "otpauth_uri",
                &self.otpauth_uri.as_ref().map(|_| "<redacted>"),
            )
            .field("recovery_codes", &self.recovery_codes.len())
            .finish()
    }
}

fn needs_code(body: &SecondFactorBody) -> anyhow::Result<&str> {
    body.code
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| {
            OrcaError::invalid_field("code", "give a current code from your authenticator")
        })
}

fn otpauth_uri(username: &str, secret: &str) -> String {
    format!(
        "otpauth://totp/{ISSUER}:{username}?secret={secret}&issuer={ISSUER}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECS}"
    )
}

fn act(key: &UserKey, body: &SecondFactorBody, ctx: &ToolCtx) -> anyhow::Result<UserSecondFactor> {
    let caller = own_caller(key, ctx)?;
    let user_id = caller.user_id.as_str();
    match body.action {
        SecondFactorAction::Enroll => {
            let mut raw = [0u8; SECRET_BYTES];
            rand::rng().fill_bytes(&mut raw);
            let secret = Secret::from(raw.to_vec()).to_base32();
            store_totp(&pending_key(user_id), &secret)?;
            Ok(UserSecondFactor {
                enrolled: totp_enrolled(user_id)?,
                otpauth_uri: Some(otpauth_uri(&caller.username, &secret)),
                recovery_codes: Vec::new(),
            })
        }
        SecondFactorAction::Confirm => {
            let code = needs_code(body)?;
            let pending = stored_totp(&pending_key(user_id))?
                .ok_or_else(|| OrcaError::invalid("start with `enroll`"))?;
            if !accept(user_id, &pending, code)? {
                return Err(OrcaError::forbidden("that code does not match").into());
            }
            store_totp(&active_key(user_id), &pending)?;
            forget_totp(&pending_key(user_id))?;
            Ok(UserSecondFactor {
                enrolled: true,
                otpauth_uri: None,
                recovery_codes: factor_added(user_id)?,
            })
        }
        SecondFactorAction::Delete => {
            let code = needs_code(body)?;
            let active = stored_totp(&active_key(user_id))?
                .ok_or_else(|| OrcaError::not_found("no TOTP factor is enrolled"))?;
            if !accept(user_id, &active, code)? {
                return Err(OrcaError::forbidden("that code does not match").into());
            }
            forget_totp(&active_key(user_id))?;
            factor_removed(user_id)?;
            Ok(UserSecondFactor {
                enrolled: false,
                otpauth_uri: None,
                recovery_codes: Vec::new(),
            })
        }
    }
}

impl SubResource for UserSecondFactor {
    type Of = OrcaUser;
    type Body = SecondFactorBody;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: UserKey,
        body: SecondFactorBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let action = body.action;
            let result = act(&key, &body, ctx);
            match &result {
                Ok(_) => {
                    tracing::info!(target: "audit", user_id = %key.id.as_str(), action = ?action, "totp factor");
                }
                Err(e) => {
                    tracing::warn!(target: "audit", user_id = %key.id.as_str(), action = ?action, error = %e, "totp factor refused");
                }
            }
            Ok(Mutation::Applied { value: result? })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_KEY: &[u8] = b"12345678901234567890";

    fn rfc_code(time: u64) -> String {
        totp(RFC_KEY.to_vec(), 8)
            .unwrap()
            .generate(time)
            .to_string()
    }

    fn base32_key() -> String {
        Secret::from(RFC_KEY.to_vec()).to_base32()
    }

    fn code_at(time: u64) -> String {
        totp(RFC_KEY.to_vec(), DIGITS)
            .unwrap()
            .generate(time)
            .to_string()
    }

    #[test]
    fn rfc6238_sha1_vectors() {
        for (time, want) in [
            (59, "94287082"),
            (1_111_111_109, "07081804"),
            (1_111_111_111, "14050471"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
            (20_000_000_000, "65353130"),
        ] {
            assert_eq!(rfc_code(time), want, "at {time}");
        }
    }

    #[test]
    fn a_code_matches_within_one_step_only() {
        let code = code_at(3000);
        assert_eq!(matching_step(&base32_key(), &code, 3000), Some(100));
        assert_eq!(matching_step(&base32_key(), &code, 3030), Some(100));
        assert_eq!(matching_step(&base32_key(), &code, 2970), Some(100));
        assert_eq!(matching_step(&base32_key(), &code, 3090), None);
        assert_eq!(matching_step(&base32_key(), "12345", 3000), None);
    }

    #[test]
    fn a_code_is_never_accepted_twice() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            let code = code_at(now_secs());
            assert!(accept("u1", &base32_key(), &code).unwrap());
            assert!(!accept("u1", &base32_key(), &code).unwrap());
        });
    }

    fn accept_at(path: &std::path::Path, code: &str) -> bool {
        db::with_thread_db_path(path, || accept("u1", &base32_key(), code).unwrap())
    }

    #[test]
    fn parallel_accepts_of_one_code_let_exactly_one_through() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open(&path).unwrap());
        let code = code_at(now_secs());
        let accepted = std::thread::scope(|s| {
            let workers: [_; 8] = std::array::from_fn(|_| {
                let (path, code) = (&path, &code);
                s.spawn(move || {
                    accept_at(path, code)
                })
            });
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(|ok| *ok)
                .count()
        });
        assert_eq!(accepted, 1);
    }

    #[test]
    fn the_enrolment_uri_names_sha1_six_digits_and_thirty_seconds() {
        let uri = otpauth_uri("alice", "ABC");
        assert!(uri.starts_with("otpauth://totp/orca:alice?secret=ABC"));
        assert!(uri.contains("algorithm=SHA1&digits=6&period=30"));
    }

    #[test]
    fn the_policy_covers_whom_it_names() {
        assert!(!SecondFactorPolicy::Optional.covers("super-admin"));
        assert!(SecondFactorPolicy::RequiredForAdmins.covers("admin"));
        assert!(SecondFactorPolicy::RequiredForAdmins.covers("super-admin"));
        assert!(!SecondFactorPolicy::RequiredForAdmins.covers("member"));
        assert!(SecondFactorPolicy::RequiredForAll.covers("member"));
        assert_eq!(
            SecondFactorPolicy::default(),
            SecondFactorPolicy::RequiredForAdmins
        );
    }
}
