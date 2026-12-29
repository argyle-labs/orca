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

macro_rules! authorization_setters {
    ($header_name:ty, $header_value:ty) => {
        #[must_use]
        pub fn bearer(mut self, token: &::utils::secret::Secret<String>) -> Self {
            self.authorization = Some($crate::basic_auth::bearer_value(token));
            self
        }

        pub fn basic_auth(
            mut self,
            user: &::utils::secret::Secret<String>,
            pass: &::utils::secret::Secret<String>,
        ) -> ::anyhow::Result<Self> {
            self.authorization = Some($crate::basic_auth::header_value(user, pass)?);
            Ok(self)
        }

        fn apply_authorization(&mut self) -> ::anyhow::Result<()> {
            if let Some(authorization) = self.authorization.take() {
                let mut value = ::anyhow::Context::context(
                    <$header_value as ::std::str::FromStr>::from_str(authorization.expose_secret()),
                    "invalid HTTP header value for authorization",
                )?;
                value.set_sensitive(true);
                self.headers
                    .insert(<$header_name>::from_static("authorization"), value);
            }
            Ok(())
        }
    };
}
pub(crate) use authorization_setters;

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
