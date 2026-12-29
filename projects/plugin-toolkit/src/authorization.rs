use anyhow::{Result, bail};
use utils::secret::Secret;
use zeroize::Zeroizing;

const AUTHORIZATION: &str = "authorization";
const BEARER: &str = "Bearer ";
const BASIC: &str = "Basic ";

pub(crate) trait SensitiveHeaders {
    fn insert_sensitive(&mut self, name: &str, value: &str) -> Result<()>;
}

#[derive(Debug, Default)]
pub(crate) struct Authorization(Option<(String, Secret<String>)>);

impl Authorization {
    pub(crate) fn set_bearer(&mut self, token: &Secret<String>) {
        self.set(AUTHORIZATION, bearer_value(token));
    }

    pub(crate) fn set_basic(&mut self, user: &Secret<String>, pass: &Secret<String>) -> Result<()> {
        self.set(AUTHORIZATION, basic_value(user, pass)?);
        Ok(())
    }

    pub(crate) fn set_template(
        &mut self,
        name: &str,
        template: &'static str,
        token: &Secret<String>,
    ) -> Result<()> {
        self.set(name, template_value(template, token)?);
        Ok(())
    }

    fn set(&mut self, name: &str, value: Secret<String>) {
        self.0 = Some((name.to_ascii_lowercase(), value));
    }

    pub(crate) fn apply(self, headers: &mut impl SensitiveHeaders) -> Result<()> {
        let Some((name, value)) = self.0 else {
            return Ok(());
        };
        let value = value.expose_secret();
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            bail!("invalid HTTP header value for {name}");
        }
        headers.insert_sensitive(&name, value)
    }
}

pub(crate) fn reject_authorization_header(name: &str) -> Result<()> {
    if name.eq_ignore_ascii_case(AUTHORIZATION) {
        bail!("set authorization with bearer, basic_auth or custom_authorization, not header");
    }
    Ok(())
}

fn joined(prefix: &str, body: &str, suffix: &str) -> Secret<String> {
    let mut value = Zeroizing::new(String::with_capacity(
        prefix.len() + body.len() + suffix.len(),
    ));
    value.push_str(prefix);
    value.push_str(body);
    value.push_str(suffix);
    Secret::new(std::mem::take(&mut *value))
}

fn bearer_value(token: &Secret<String>) -> Secret<String> {
    joined(BEARER, token.expose_secret(), "")
}

fn template_value(template: &'static str, token: &Secret<String>) -> Result<Secret<String>> {
    match template.split_once("{}") {
        Some((prefix, suffix)) if !suffix.contains("{}") => {
            Ok(joined(prefix, token.expose_secret(), suffix))
        }
        _ => bail!("authorization template must contain exactly one {{}}"),
    }
}

fn basic_value(user: &Secret<String>, password: &Secret<String>) -> Result<Secret<String>> {
    if user.expose_secret().contains(':') {
        bail!("basic auth user-id must not contain ':'");
    }
    let (user, password) = (user.expose_secret(), password.expose_secret());
    let mut creds = Zeroizing::new(String::with_capacity(user.len() + 1 + password.len()));
    creds.push_str(user);
    creds.push(':');
    creds.push_str(password);
    let mut value = Zeroizing::new(String::with_capacity(
        BASIC.len() + creds.len().div_ceil(3) * 4,
    ));
    value.push_str(BASIC);
    utils::encoding::base64_encode_into(creds.as_bytes(), &mut value);
    Ok(Secret::new(std::mem::take(&mut *value)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn secret(s: &str) -> Secret<String> {
        Secret::new(s.to_owned())
    }

    #[test]
    fn basic_encodes_user_colon_password() {
        let value = basic_value(&secret("alice"), &secret("s3cret")).unwrap();
        assert_eq!(value.expose_secret(), "Basic YWxpY2U6czNjcmV0");
    }

    #[test]
    fn basic_rejects_colon_in_user() {
        assert!(
            Authorization::default()
                .set_basic(&secret("al:ice"), &secret("p"))
                .is_err()
        );
    }

    #[test]
    fn bearer_prefixes_token() {
        assert_eq!(bearer_value(&secret("tok")).expose_secret(), "Bearer tok");
    }

    #[test]
    fn template_substitutes_token_once() {
        let value = template_value(r#"MediaBrowser Token="{}""#, &secret("tok")).unwrap();
        assert_eq!(value.expose_secret(), r#"MediaBrowser Token="tok""#);
    }

    #[test]
    fn template_requires_exactly_one_placeholder() {
        assert!(template_value("none", &secret("t")).is_err());
        assert!(template_value("{} {}", &secret("t")).is_err());
    }
}
