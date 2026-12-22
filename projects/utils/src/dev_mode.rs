use std::ffi::OsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DevMode {
    On,
    #[default]
    Off,
}

impl DevMode {
    #[must_use]
    pub const fn is_on(self) -> bool {
        matches!(self, Self::On)
    }

    #[must_use]
    pub fn resolve(signals: &DevSignals) -> Self {
        let on = crate::env_flag::is_truthy(signals.orca_dev.as_deref())
            || signals.version.contains("-dev")
            || signals.dev_session_active;
        if on { Self::On } else { Self::Off }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DevSignals {
    pub orca_dev: Option<OsString>,
    pub version: String,
    pub dev_session_active: bool,
}

#[cfg(feature = "state")]
impl DevSignals {
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            orca_dev: crate::env::var_os("ORCA_DEV"),
            version: crate::build_info::version().to_owned(),
            dev_session_active: crate::state::read()
                .ok()
                .flatten()
                .is_some_and(|s| s.mode == crate::state::DaemonMode::Dev),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals(orca_dev: Option<&str>, version: &str, dev_session_active: bool) -> DevSignals {
        DevSignals {
            orca_dev: orca_dev.map(OsString::from),
            version: version.to_owned(),
            dev_session_active,
        }
    }

    #[test]
    fn the_orca_dev_flag_turns_dev_mode_on() {
        let release = "1.2.3";
        for on in ["1", "true"] {
            assert_eq!(
                DevMode::resolve(&signals(Some(on), release, false)),
                DevMode::On
            );
        }
        for off in ["0", "false", "FALSE", ""] {
            assert_eq!(
                DevMode::resolve(&signals(Some(off), release, false)),
                DevMode::Off,
                "ORCA_DEV={off:?} must not force dev"
            );
        }
    }

    #[test]
    fn a_dev_build_or_an_active_dev_session_turns_dev_mode_on() {
        assert_eq!(
            DevMode::resolve(&signals(None, "1.2.3-dev+local", false)),
            DevMode::On
        );
        assert_eq!(DevMode::resolve(&signals(None, "1.2.3", true)), DevMode::On);
        assert_eq!(
            DevMode::resolve(&signals(None, "1.2.3", false)),
            DevMode::Off
        );
        assert_eq!(
            DevMode::resolve(&signals(None, "1.2.3-rc.4", false)),
            DevMode::Off
        );
    }
}
