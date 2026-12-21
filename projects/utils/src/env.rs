use std::ffi::OsString;

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "sole process-environment read seam"
)]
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

    #[derive(Debug)]
    pub struct Snapshot(Option<HashMap<String, Override>>);

    #[must_use]
    pub fn snapshot() -> Snapshot {
        Snapshot(
            OVERRIDES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }

    impl Drop for Snapshot {
        fn drop(&mut self) {
            *OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner) = self.0.take();
        }
    }

    pub fn apply_to(cmd: &mut std::process::Command) {
        let guard = OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner);
        for (key, value) in guard.iter().flatten() {
            match value {
                Override::Set(value) => cmd.env(key, value),
                Override::Unset => cmd.env_remove(key),
            };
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

    #[test]
    fn snapshot_drop_restores_prior_overrides() {
        testing::set("ORCA_ENV_SNAPSHOT_KEPT", "before");
        let snap = testing::snapshot();
        testing::set("ORCA_ENV_SNAPSHOT_KEPT", "after");
        testing::set("ORCA_ENV_SNAPSHOT_NEW", "x");
        drop(snap);
        assert_eq!(var("ORCA_ENV_SNAPSHOT_KEPT").as_deref(), Some("before"));
        assert_eq!(var("ORCA_ENV_SNAPSHOT_NEW"), None);
        testing::restore("ORCA_ENV_SNAPSHOT_KEPT");
    }

    #[test]
    fn overrides_reach_spawned_commands() {
        let snap = testing::snapshot();
        testing::set("ORCA_ENV_CHILD_TEST", "seen");
        let out = crate::command::new("sh")
            .args(["-c", "printf %s \"$ORCA_ENV_CHILD_TEST\""])
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"seen");
        drop(snap);
    }
}
