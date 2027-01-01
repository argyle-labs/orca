use crate::{password, throttle};
use identities::users;

#[derive(Debug)]
pub enum VerifyOutcome {
    Verified(users::UserAuth),
    Throttled { retry_after_secs: u64 },
    Invalid,
}

pub fn verify_credentials(
    ip: &str,
    username: &str,
    password: &str,
) -> anyhow::Result<VerifyOutcome> {
    if let throttle::CheckOutcome::Throttled { retry_after_secs } = throttle::check(ip, username) {
        return Ok(VerifyOutcome::Throttled { retry_after_secs });
    }

    let Some(row) =
        db::pool::Db::process().read(|c| users::find_auth_by_username(c, username))?
    else {
        throttle::record_failure(ip, username);
        return Ok(VerifyOutcome::Invalid);
    };

    if !password::verify_password(password, &row.password_hash).unwrap_or(false) || row.disabled {
        throttle::record_failure(ip, username);
        return Ok(VerifyOutcome::Invalid);
    }

    throttle::record_success(ip, username);
    Ok(VerifyOutcome::Verified(row))
}
