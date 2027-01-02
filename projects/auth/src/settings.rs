use anyhow::Result;

pub(crate) fn get(key: &str) -> Result<Option<String>> {
    ::settings::get(key)
}

pub(crate) fn flag(key: &str, on: &str) -> bool {
    get(key).ok().flatten().is_some_and(|v| v == on)
}

pub(crate) fn secret(name: &str) -> Result<Option<String>> {
    ::settings::secret::get(name)
}

pub(crate) fn set_secret(name: &str, value: &str) -> Result<()> {
    ::settings::secret::set(name, value)
}

pub(crate) fn delete_secret(name: &str) -> Result<()> {
    ::settings::secret::delete(name).map(drop)
}
