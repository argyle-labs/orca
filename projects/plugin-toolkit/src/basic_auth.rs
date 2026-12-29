use utils::secret::Secret;
use zeroize::Zeroizing;

const BEARER: &str = "Bearer ";
const BASIC: &str = "Basic ";

pub(crate) fn bearer_value(token: &Secret<String>) -> Secret<String> {
    let token = token.expose_secret();
    let mut value = Zeroizing::new(String::with_capacity(BEARER.len() + token.len()));
    value.push_str(BEARER);
    value.push_str(token);
    Secret::new(std::mem::take(&mut *value))
}

pub(crate) fn header_value(
    user: &Secret<String>,
    password: &Secret<String>,
) -> anyhow::Result<Secret<String>> {
    if user.expose_secret().contains(':') {
        anyhow::bail!("basic auth user-id must not contain ':'");
    }
    let (user, password) = (user.expose_secret(), password.expose_secret());
    let mut creds = Zeroizing::new(String::with_capacity(user.len() + 1 + password.len()));
    creds.push_str(user);
    creds.push(':');
    creds.push_str(password);
    let encoded = Zeroizing::new(utils::encoding::base64_encode(creds.as_bytes()));
    let mut value = Zeroizing::new(String::with_capacity(BASIC.len() + encoded.len()));
    value.push_str(BASIC);
    value.push_str(&encoded);
    Ok(Secret::new(std::mem::take(&mut *value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_encodes_user_colon_password() {
        let value = header_value(
            &Secret::new("alice".to_owned()),
            &Secret::new("s3cret".to_owned()),
        )
        .unwrap();
        assert_eq!(value.expose_secret(), "Basic YWxpY2U6czNjcmV0");
    }

    #[test]
    fn bearer_prefixes_token() {
        let value = bearer_value(&Secret::new("tok".to_owned()));
        assert_eq!(value.expose_secret(), "Bearer tok");
    }
}
