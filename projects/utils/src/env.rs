use std::ffi::OsString;

#[must_use]
pub fn var_os(key: &str) -> Option<OsString> {
    #[cfg(any(test, feature = "test-scope"))]
    if let Some(entry) = testing::overridden(key) {
        return entry.value();
    }
    std::env::var_os(key)
}

#[must_use]
pub fn var(key: &str) -> Option<String> {
    var_os(key).and_then(|v| v.into_string().ok())
}

#[cfg(any(test, feature = "test-scope"))]
pub mod testing {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::sync::{Mutex, PoisonError};

    #[derive(Debug, Clone)]
    pub(super) enum Override {
        Set(OsString),
        Unset,
    }

    impl Override {
        pub(super) fn value(self) -> Option<OsString> {
            match self {
                Self::Set(value) => Some(value),
                Self::Unset => None,
            }
        }
    }

    static OVERRIDES: Mutex<Option<HashMap<String, Override>>> = Mutex::new(None);

    pub(super) fn overridden(key: &str) -> Option<Override> {
        OVERRIDES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()?
            .get(key)
            .cloned()
    }

    fn put(key: &str, value: Override) {
        OVERRIDES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(key.to_owned(), value);
    }

    pub fn set(key: &str, value: impl Into<OsString>) {
        put(key, Override::Set(value.into()));
    }

    pub fn unset(key: &str) {
        put(key, Override::Unset);
    }

    pub fn restore(key: &str) {
        if let Some(map) = OVERRIDES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            map.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_shadow_the_process_environment() {
        testing::set("ORCA_ENV_SEAM_TEST", "on");
        assert_eq!(var("ORCA_ENV_SEAM_TEST").as_deref(), Some("on"));
        testing::unset("PATH");
        assert_eq!(var_os("PATH"), None);
        testing::restore("PATH");
        testing::restore("ORCA_ENV_SEAM_TEST");
        assert_eq!(var("ORCA_ENV_SEAM_TEST"), None);
    }
}
