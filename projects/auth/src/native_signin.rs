use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use utils::sync::LockExt;

fn pkce_challenge(verifier: &str) -> String {
    utils::encoding::base64url_encode(Sha256::digest(verifier.as_bytes()).as_slice())
}

pub const DEFAULT_REDIRECT_URI: &str = "keelhaven://signin";
pub const DEFAULT_CLIENT: &str = "Keelhaven";
pub const REDIRECT_URIS_SETTING: &str = "auth.native_redirect_uris";

const CODE_TTL: Duration = Duration::from_mins(1);
const MAX_PENDING_CODES: usize = 1024;
const MAX_PENDING_CODES_PER_USER: usize = 5;
const FORBIDDEN_REDIRECT_SCHEMES: [&str; 4] = ["http", "https", "javascript", "data"];
const MAX_STATE_LEN: usize = 256;
const MAX_CLIENT_LEN: usize = 64;
const PKCE_CHALLENGE_LEN: usize = 43;
const PKCE_VERIFIER_LEN: std::ops::RangeInclusive<usize> = 43..=128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSigninError {
    RedirectNotAllowed,
    InvalidState,
    InvalidChallenge,
    UnsupportedChallengeMethod,
    InvalidClient,
    InvalidVerifier,
    UnknownCode,
    TooManyPending,
}

impl std::fmt::Display for NativeSigninError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RedirectNotAllowed => "redirect_uri is not on the native client allowlist",
            Self::InvalidState => "state must be 1-256 URL-unreserved characters",
            Self::InvalidChallenge => "code_challenge must be a 43-character base64url S256 digest",
            Self::UnsupportedChallengeMethod => "code_challenge_method must be S256",
            Self::InvalidClient => "client must be 1-64 characters of [A-Za-z0-9._-]",
            Self::InvalidVerifier => "code_verifier does not match the code_challenge",
            Self::UnknownCode => "code is unknown, expired, or already used",
            Self::TooManyPending => "too many pending sign-in codes; retry shortly",
        })
    }
}

impl std::error::Error for NativeSigninError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAuthorize {
    redirect_uri: String,
    state: String,
    code_challenge: String,
    client: String,
}

#[derive(Debug, Clone, Copy)]
pub struct AuthorizeParams<'a> {
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub code_challenge: &'a str,
    pub code_challenge_method: Option<&'a str>,
    pub client: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeGrant {
    pub user_id: String,
    pub client: String,
    pub insecure: bool,
}

struct PendingCode {
    authorize: NativeAuthorize,
    user_id: String,
    insecure: bool,
    expires_at: Instant,
}

static PENDING: Mutex<Option<HashMap<String, PendingCode>>> = Mutex::new(None);

static CONSENT_KEY: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(|| {
    use rand::Rng as _;
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    key
});

fn with_pending<R>(f: impl FnOnce(&mut HashMap<String, PendingCode>) -> R) -> R {
    let mut guard = PENDING.locked();
    let out = f(guard.get_or_insert_with(HashMap::new));
    drop(guard);
    out
}

#[must_use]
pub fn allowed_redirect_uris(conn: &db::Conn) -> Vec<String> {
    ::settings::get_in(db::table::Tx::on(conn), REDIRECT_URIS_SETTING)
        .ok()
        .flatten()
        .map_or_else(
            || vec![DEFAULT_REDIRECT_URI.to_owned()],
            |csv| {
                csv.split(',')
                    .map(str::trim)
                    .filter(|uri| allowed_redirect_scheme(uri))
                    .map(str::to_owned)
                    .collect()
            },
        )
}

const fn is_unreserved(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~')
}

const fn is_base64url(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

fn allowed_redirect_scheme(uri: &str) -> bool {
    uri.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && !FORBIDDEN_REDIRECT_SCHEMES
                .iter()
                .any(|f| scheme.eq_ignore_ascii_case(f))
    })
}

fn client_from_redirect(redirect_uri: &str) -> Option<&str> {
    if redirect_uri == DEFAULT_REDIRECT_URI {
        return Some(DEFAULT_CLIENT);
    }
    redirect_uri.split_once("://").map(|(scheme, _)| scheme)
}

#[must_use]
pub fn valid_client(client: &str) -> bool {
    (1..=MAX_CLIENT_LEN).contains(&client.len())
        && client
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

impl NativeAuthorize {
    pub fn validate(
        allowed: &[String],
        params: AuthorizeParams<'_>,
    ) -> Result<Self, NativeSigninError> {
        if !allowed_redirect_scheme(params.redirect_uri)
            || !allowed.iter().any(|uri| uri == params.redirect_uri)
        {
            return Err(NativeSigninError::RedirectNotAllowed);
        }
        if !(1..=MAX_STATE_LEN).contains(&params.state.len())
            || !params.state.chars().all(is_unreserved)
        {
            return Err(NativeSigninError::InvalidState);
        }
        if params.code_challenge_method.is_some_and(|m| m != "S256") {
            return Err(NativeSigninError::UnsupportedChallengeMethod);
        }
        if params.code_challenge.len() != PKCE_CHALLENGE_LEN
            || !params.code_challenge.chars().all(is_base64url)
        {
            return Err(NativeSigninError::InvalidChallenge);
        }
        let client = params
            .client
            .or_else(|| client_from_redirect(params.redirect_uri))
            .filter(|c| valid_client(c))
            .ok_or(NativeSigninError::InvalidClient)?;
        Ok(Self {
            redirect_uri: params.redirect_uri.to_owned(),
            state: params.state.to_owned(),
            code_challenge: params.code_challenge.to_owned(),
            client: client.to_owned(),
        })
    }

    #[must_use]
    pub fn client(&self) -> &str {
        &self.client
    }

    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    #[must_use]
    pub fn redirect_scheme(&self) -> &str {
        self.redirect_uri
            .split_once(':')
            .map_or("", |(scheme, _)| scheme)
    }

    fn consent_message(&self, session_id: &str) -> String {
        [
            session_id,
            &self.redirect_uri,
            &self.state,
            &self.code_challenge,
            &self.client,
        ]
        .join("\0")
    }

    #[must_use]
    pub fn consent_token(&self, session_id: &str) -> String {
        utils::hash::hex_encode(&utils::hash::hmac_sha256(
            &*CONSENT_KEY,
            self.consent_message(session_id).as_bytes(),
        ))
    }

    #[must_use]
    pub fn consent_matches(&self, session_id: &str, token: &str) -> bool {
        utils::hash::hmac_sha256_hex_matches(
            &*CONSENT_KEY,
            self.consent_message(session_id).as_bytes(),
            token,
        )
    }

    #[must_use]
    pub fn denied_location(&self) -> String {
        let separator = if self.redirect_uri.contains('?') {
            '&'
        } else {
            '?'
        };
        format!(
            "{}{separator}error=access_denied&state={}",
            self.redirect_uri, self.state
        )
    }

    pub fn issue_code(self, user_id: &str, insecure: bool) -> Result<String, NativeSigninError> {
        self.issue_code_at(user_id, insecure, Instant::now())
    }

    fn issue_code_at(
        self,
        user_id: &str,
        insecure: bool,
        now: Instant,
    ) -> Result<String, NativeSigninError> {
        use rand::Rng as _;
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        let code = utils::encoding::base64url_encode(&bytes);
        let separator = if self.redirect_uri.contains('?') {
            '&'
        } else {
            '?'
        };
        let location = format!(
            "{}{separator}code={code}&state={}",
            self.redirect_uri, self.state
        );
        with_pending(|pending| {
            pending.retain(|_, p| p.expires_at > now);
            let for_user = pending.values().filter(|p| p.user_id == user_id).count();
            if pending.len() >= MAX_PENDING_CODES || for_user >= MAX_PENDING_CODES_PER_USER {
                return Err(NativeSigninError::TooManyPending);
            }
            pending.insert(
                utils::hash::sha256_hex(code.as_bytes()),
                PendingCode {
                    authorize: self,
                    user_id: user_id.to_owned(),
                    insecure,
                    expires_at: now + CODE_TTL,
                },
            );
            Ok(location)
        })
    }
}

pub fn redeem(
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<NativeGrant, NativeSigninError> {
    redeem_at(code, code_verifier, redirect_uri, Instant::now())
}

fn redeem_at(
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    now: Instant,
) -> Result<NativeGrant, NativeSigninError> {
    let pending = with_pending(|pending| pending.remove(&utils::hash::sha256_hex(code.as_bytes())))
        .filter(|p| p.expires_at > now && p.authorize.redirect_uri == redirect_uri)
        .ok_or(NativeSigninError::UnknownCode)?;
    if !PKCE_VERIFIER_LEN.contains(&code_verifier.len())
        || !code_verifier.chars().all(is_unreserved)
        || pkce_challenge(code_verifier) != pending.authorize.code_challenge
    {
        return Err(NativeSigninError::InvalidVerifier);
    }
    Ok(NativeGrant {
        user_id: pending.user_id,
        client: pending.authorize.client,
        insecure: pending.insecure,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_consent_token_binds_the_session_and_every_request_param() {
        let allowed = vec![DEFAULT_REDIRECT_URI.to_owned()];
        let params = |state: &'static str| AuthorizeParams {
            redirect_uri: DEFAULT_REDIRECT_URI,
            state,
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            code_challenge_method: Some("S256"),
            client: None,
        };
        let a = NativeAuthorize::validate(&allowed, params("one")).unwrap();
        let token = a.consent_token("session-1");
        assert!(a.consent_matches("session-1", &token));
        assert!(!a.consent_matches("session-2", &token));
        assert!(!a.consent_matches("session-1", ""));
        let other = NativeAuthorize::validate(&allowed, params("two")).unwrap();
        assert!(!other.consent_matches("session-1", &token));
        assert_eq!(
            a.denied_location(),
            "keelhaven://signin?error=access_denied&state=one"
        );
        assert_eq!(a.redirect_scheme(), "keelhaven");
    }

    use super::*;

    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn allowed() -> Vec<String> {
        vec![DEFAULT_REDIRECT_URI.to_owned()]
    }

    fn params(redirect_uri: &str) -> AuthorizeParams<'_> {
        AuthorizeParams {
            redirect_uri,
            state: "xyz-123",
            code_challenge: CHALLENGE,
            code_challenge_method: Some("S256"),
            client: None,
        }
    }

    fn code_of(location: &str) -> &str {
        location
            .split_once("code=")
            .and_then(|(_, rest)| rest.split('&').next())
            .unwrap()
    }

    #[test]
    fn the_challenge_matches_the_rfc_7636_example() {
        assert_eq!(pkce_challenge(VERIFIER), CHALLENGE);
    }

    #[test]
    fn only_an_allowlisted_redirect_is_accepted() {
        assert_eq!(
            NativeAuthorize::validate(&allowed(), params("evil://signin")),
            Err(NativeSigninError::RedirectNotAllowed)
        );
        let ok = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI)).unwrap();
        assert_eq!(ok.client, DEFAULT_CLIENT);
    }

    #[test]
    fn malformed_state_challenge_and_method_are_refused() {
        let mut p = params(DEFAULT_REDIRECT_URI);
        p.state = "has space";
        assert_eq!(
            NativeAuthorize::validate(&allowed(), p),
            Err(NativeSigninError::InvalidState)
        );
        let mut p = params(DEFAULT_REDIRECT_URI);
        p.code_challenge = "short";
        assert_eq!(
            NativeAuthorize::validate(&allowed(), p),
            Err(NativeSigninError::InvalidChallenge)
        );
        let mut p = params(DEFAULT_REDIRECT_URI);
        p.code_challenge_method = Some("plain");
        assert_eq!(
            NativeAuthorize::validate(&allowed(), p),
            Err(NativeSigninError::UnsupportedChallengeMethod)
        );
        let mut p = params(DEFAULT_REDIRECT_URI);
        p.client = Some("bad client");
        assert_eq!(
            NativeAuthorize::validate(&allowed(), p),
            Err(NativeSigninError::InvalidClient)
        );
    }

    #[test]
    fn a_code_redeems_once_with_the_right_verifier() {
        let location = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
            .unwrap()
            .issue_code("u1", false)
            .unwrap();
        assert!(
            location.starts_with("keelhaven://signin?code="),
            "{location}"
        );
        assert!(location.ends_with("&state=xyz-123"), "{location}");
        let code = code_of(&location).to_owned();
        let grant = redeem(&code, VERIFIER, DEFAULT_REDIRECT_URI).unwrap();
        assert_eq!(grant.user_id, "u1");
        assert_eq!(grant.client, DEFAULT_CLIENT);
        assert_eq!(
            redeem(&code, VERIFIER, DEFAULT_REDIRECT_URI),
            Err(NativeSigninError::UnknownCode)
        );
    }

    #[test]
    fn a_wrong_verifier_burns_the_code() {
        let location = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
            .unwrap()
            .issue_code("u1", false)
            .unwrap();
        let code = code_of(&location).to_owned();
        let wrong = "x".repeat(43);
        assert_eq!(
            redeem(&code, &wrong, DEFAULT_REDIRECT_URI),
            Err(NativeSigninError::InvalidVerifier)
        );
        assert_eq!(
            redeem(&code, VERIFIER, DEFAULT_REDIRECT_URI),
            Err(NativeSigninError::UnknownCode)
        );
    }

    #[test]
    fn an_expired_code_or_other_redirect_is_unknown() {
        let now = Instant::now();
        let location = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
            .unwrap()
            .issue_code_at("u1", false, now)
            .unwrap();
        let code = code_of(&location).to_owned();
        assert_eq!(
            redeem_at(&code, VERIFIER, DEFAULT_REDIRECT_URI, now + CODE_TTL),
            Err(NativeSigninError::UnknownCode)
        );
        let location = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
            .unwrap()
            .issue_code("u1", false)
            .unwrap();
        assert_eq!(
            redeem(code_of(&location), VERIFIER, "other://signin"),
            Err(NativeSigninError::UnknownCode)
        );
    }

    #[test]
    fn web_and_script_schemes_are_never_allowed_redirects() {
        for uri in [
            "https://evil.example/cb",
            "http://x/cb",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            let allowed = vec![uri.to_owned()];
            assert_eq!(
                NativeAuthorize::validate(&allowed, params(uri)),
                Err(NativeSigninError::RedirectNotAllowed),
                "{uri}"
            );
        }
        assert!(allowed_redirect_scheme(DEFAULT_REDIRECT_URI));
    }

    #[test]
    fn one_user_holds_at_most_five_pending_codes() {
        let issue = || {
            NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
                .unwrap()
                .issue_code("capped-user", true)
        };
        for _ in 0..MAX_PENDING_CODES_PER_USER {
            issue().unwrap();
        }
        assert_eq!(issue(), Err(NativeSigninError::TooManyPending));
    }

    #[test]
    fn the_grant_carries_the_insecure_flag() {
        let location = NativeAuthorize::validate(&allowed(), params(DEFAULT_REDIRECT_URI))
            .unwrap()
            .issue_code("u2", true)
            .unwrap();
        let grant = redeem(code_of(&location), VERIFIER, DEFAULT_REDIRECT_URI).unwrap();
        assert!(grant.insecure);
    }
}
