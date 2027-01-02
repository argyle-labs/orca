use anyhow::Result;
use db::store::{Store, StoreFilter};

pub mod secret;

#[orca::object(store = persistent, table = "settings")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    #[orca(key)]
    pub key: String,
    pub value: String,
    pub updated_at: String,
}

pub fn get(key: &str) -> Result<Option<String>> {
    Ok(Store::<Setting>::get(key)?.map(|setting| setting.value))
}

pub fn set(key: &str, value: &str) -> Result<()> {
    Ok(Store::<Setting>::put(&Setting {
        key: key.to_owned(),
        value: value.to_owned(),
        updated_at: utils::time::now_rfc3339(),
    })?)
}

pub fn delete(key: &str) -> Result<bool> {
    Ok(Store::<Setting>::delete(key)?)
}

pub fn list_prefix(prefix: &str) -> Result<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> =
        Store::<Setting>::find(&StoreFilter::all().starts_with(SettingColumn::Key, prefix))?
            .into_iter()
            .map(|setting| (setting.key, setting.value))
            .collect();
    found.sort();
    Ok(found)
}

pub fn list_all() -> Result<Vec<(String, String)>> {
    list_prefix("")
}

#[must_use]
pub fn mask_key(key: &str) -> String {
    let count = key.chars().count();
    if count > 12 {
        let prefix: String = key.chars().take(8).collect();
        let suffix: String = key.chars().skip(count - 4).collect();
        format!("{prefix}…{suffix}")
    } else {
        "****".to_owned()
    }
}

#[must_use]
pub fn looks_like_anthropic_key(key: &str) -> bool {
    key.starts_with("sk-ant-")
}

#[cfg(test)]
mod tests;
