use contract::api::Mutation;
use contract::resource::SubResource;
use contract::step_up::{Factor, StepUp, StepUpRefusal};
use contract::{OrcaError, ToolCtx};
use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use utils::BoxFuture;

use crate::users::{OrcaUser, UserKey};

const STEP_SECS: i64 = 30;
const DIGITS: u32 = 6;
const SECRET_BYTES: usize = 20;
const ISSUER: &str = "orca";

fn active_key(user_id: &str) -> String {
    format!("auth.totp.{user_id}")
}

fn pending_key(user_id: &str) -> String {
    format!("auth.totp_pending.{user_id}")
}

fn last_step_key(user_id: &str) -> String {
    format!("auth.totp_last_step.{user_id}")
}

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn symbol(index: u32) -> char {
    usize::try_from(index & 31)
        .ok()
        .and_then(|i| ALPHABET.get(i))
        .map_or('A', |b| char::from(*b))
}

fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(symbol(buffer >> bits));
        }
    }
    if bits > 0 {
        out.push(symbol(buffer << (5 - bits)));
    }
    out
}

fn code_at(secret: &[u8], step: i64) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).ok()?;
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest.last()? & 0x0f);
    let word: [u8; 4] = digest.get(offset..offset + 4)?.try_into().ok()?;
    let binary = u32::from_be_bytes(word) & 0x7fff_ffff;
    Some(format!("{:06}", binary % 10u32.pow(DIGITS)))
}

fn current_step() -> i64 {
    utils::time::now().unix_seconds() / STEP_SECS
}

fn matching_step(secret: &[u8], code: &str, now: i64) -> Option<i64> {
    let code = code.trim();
    (now - 1..=now + 1).find(|step| {
        code_at(secret, *step)
            .is_some_and(|want| bool::from(want.as_bytes().ct_eq(code.as_bytes())))
    })
}

fn decode_secret(stored: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in stored.bytes() {
        let Some(value) = ALPHABET.iter().position(|a| *a == c) else {
            continue;
        };
        buffer = (buffer << 5) | u32::try_from(value).unwrap_or_default();
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits).to_be_bytes()[3]);
        }
    }
    out
}

fn accept(conn: &db::Conn, user_id: &str, secret: &str, code: &str) -> anyhow::Result<bool> {
    let Some(step) = matching_step(&decode_secret(secret), code, current_step()) else {
        return Ok(false);
    };
    let last =
        db::settings::get(conn, &last_step_key(user_id))?.and_then(|s| s.parse::<i64>().ok());
    if last.is_some_and(|last| step <= last) {
        return Ok(false);
    }
    db::settings::set(conn, &last_step_key(user_id), &step.to_string())?;
    Ok(true)
}

#[derive(Debug, Clone, Copy)]
pub struct TotpProvider;

impl StepUp for TotpProvider {
    fn factor(&self) -> Factor {
        Factor::Totp
    }

    fn check(&self, user_id: &str, proof: Option<&str>) -> Result<Factor, StepUpRefusal> {
        let proof = proof.ok_or(StepUpRefusal::ProofRejected)?;
        let conn = db::open_default().map_err(|_| StepUpRefusal::FactorUnavailable)?;
        let secret = db::settings::secret_get(&conn, &active_key(user_id))
            .map_err(|_| StepUpRefusal::FactorUnavailable)?
            .ok_or(StepUpRefusal::FactorUnavailable)?;
        match accept(&conn, user_id, &secret, proof) {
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
    description = "What to do with your second factor."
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
    description = "Your TOTP second factor (HMAC-SHA256, 6 digits, 30 seconds). The secret is returned once, by `enroll`."
)]
pub struct UserSecondFactor {
    pub enrolled: bool,
    #[orca(optional, description = "`otpauth://` URI for an authenticator app.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub otpauth_uri: Option<String>,
}

impl std::fmt::Debug for UserSecondFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSecondFactor")
            .field("enrolled", &self.enrolled)
            .field(
                "otpauth_uri",
                &self.otpauth_uri.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

fn set_enrolled(conn: &db::Conn, user_id: &str, enrolled: bool) -> anyhow::Result<()> {
    let mut setting = db::user_two_factor::get(conn, user_id)?;
    setting.enrolled = enrolled;
    db::user_two_factor::put(conn, user_id, &setting)
}

fn needs_code(body: &SecondFactorBody) -> anyhow::Result<&str> {
    body.code
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| {
            OrcaError::invalid_field("code", "give a current code from your authenticator")
        })
}

fn act(key: &UserKey, body: &SecondFactorBody, ctx: &ToolCtx) -> anyhow::Result<UserSecondFactor> {
    let caller = ctx
        .verified_caller()
        .filter(|c| c.user_id == key.id.as_str())
        .cloned()
        .ok_or_else(|| {
            OrcaError::forbidden("a second factor is managed only by its own user, signed in")
        })?;
    let user_id = caller.user_id.as_str();
    let conn = db::open_default()?;
    match body.action {
        SecondFactorAction::Enroll => {
            let mut raw = [0u8; SECRET_BYTES];
            rand::rng().fill_bytes(&mut raw);
            let secret = base32(&raw);
            db::settings::secret_set(&conn, &pending_key(user_id), &secret)?;
            let uri = format!(
                "otpauth://totp/{ISSUER}:{name}?secret={secret}&issuer={ISSUER}&algorithm=SHA256&digits={DIGITS}&period={STEP_SECS}",
                name = caller.username,
            );
            Ok(UserSecondFactor {
                enrolled: db::user_two_factor::get(&conn, user_id)?.enrolled,
                otpauth_uri: Some(uri),
            })
        }
        SecondFactorAction::Confirm => {
            let code = needs_code(body)?;
            let pending = db::settings::secret_get(&conn, &pending_key(user_id))?
                .ok_or_else(|| OrcaError::invalid("start with `enroll`"))?;
            if !accept(&conn, user_id, &pending, code)? {
                return Err(OrcaError::forbidden("that code does not match").into());
            }
            db::settings::secret_set(&conn, &active_key(user_id), &pending)?;
            db::settings::secret_delete(&conn, &pending_key(user_id))?;
            set_enrolled(&conn, user_id, true)?;
            Ok(UserSecondFactor {
                enrolled: true,
                otpauth_uri: None,
            })
        }
        SecondFactorAction::Delete => {
            let code = needs_code(body)?;
            let active = db::settings::secret_get(&conn, &active_key(user_id))?
                .ok_or_else(|| OrcaError::not_found("no second factor is enrolled"))?;
            if !accept(&conn, user_id, &active, code)? {
                return Err(OrcaError::forbidden("that code does not match").into());
            }
            db::settings::secret_delete(&conn, &active_key(user_id))?;
            set_enrolled(&conn, user_id, false)?;
            Ok(UserSecondFactor {
                enrolled: false,
                otpauth_uri: None,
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
                    tracing::info!(target: "audit", user_id = %key.id.as_str(), action = ?action, "second factor");
                }
                Err(e) => {
                    tracing::warn!(target: "audit", user_id = %key.id.as_str(), action = ?action, error = %e, "second factor refused");
                }
            }
            Ok(Mutation::Applied { value: result? })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_round_trips() {
        let raw = [0x48u8, 0x65, 0x6c, 0x6c, 0x6f, 0x21, 0xde, 0xad, 0xbe, 0xef];
        assert_eq!(decode_secret(&base32(&raw)), raw);
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
    }

    #[test]
    fn rfc6238_sha256_vector() {
        let key = b"12345678901234567890123456789012";
        assert_eq!(code_at(key, 59 / STEP_SECS).as_deref(), Some("119246"));
        assert_eq!(
            code_at(key, 1_111_111_109 / STEP_SECS).as_deref(),
            Some("084774")
        );
    }

    #[test]
    fn a_code_matches_within_one_step_only() {
        let key = b"12345678901234567890123456789012";
        let code = code_at(key, 100).unwrap();
        assert_eq!(matching_step(key, &code, 100), Some(100));
        assert_eq!(matching_step(key, &code, 101), Some(100));
        assert_eq!(matching_step(key, &code, 103), None);
    }
}
