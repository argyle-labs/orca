use utils::secret::Secret;

pub(crate) fn header_value(
    user: &str,
    password: &Secret<String>,
) -> anyhow::Result<Secret<String>> {
    if user.contains(':') {
        anyhow::bail!("basic auth user-id must not contain ':'");
    }
    let creds = Secret::new(format!("{user}:{}", password.expose_secret()));
    Ok(Secret::new(format!(
        "Basic {}",
        utils::encoding::base64_encode(creds.expose_secret().as_bytes())
    )))
}
