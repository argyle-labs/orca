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
        let on = signals.orca_dev || signals.version.contains("-dev") || signals.dev_session_active;
        if on { Self::On } else { Self::Off }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DevSignals {
    pub orca_dev: bool,
    pub version: String,
    pub dev_session_active: bool,
}

#[cfg(feature = "state")]
impl DevSignals {
    #[must_use]
    pub fn observe(orca_dev: bool) -> Self {
        Self {
            orca_dev,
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

    fn signals(orca_dev: bool, version: &str, dev_session_active: bool) -> DevSignals {
        DevSignals {
            orca_dev,
            version: version.to_owned(),
            dev_session_active,
        }
    }

    #[test]
    fn any_signal_turns_dev_mode_on() {
        assert_eq!(
            DevMode::resolve(&signals(true, "1.2.3", false)),
            DevMode::On
        );
        assert_eq!(
            DevMode::resolve(&signals(false, "1.2.3-dev+local", false)),
            DevMode::On
        );
        assert_eq!(
            DevMode::resolve(&signals(false, "1.2.3", true)),
            DevMode::On
        );
    }

    #[test]
    fn a_release_build_without_signals_is_off() {
        assert_eq!(
            DevMode::resolve(&signals(false, "1.2.3", false)),
            DevMode::Off
        );
        assert_eq!(
            DevMode::resolve(&signals(false, "1.2.3-rc.4", false)),
            DevMode::Off
        );
    }
}
