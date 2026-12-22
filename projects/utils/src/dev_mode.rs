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

    fn release() -> DevSignals {
        DevSignals {
            version: "1.2.3".to_owned(),
            ..DevSignals::default()
        }
    }

    #[test]
    fn any_signal_turns_dev_mode_on() {
        let flagged = DevSignals {
            orca_dev: true,
            ..release()
        };
        let dev_build = DevSignals {
            version: "1.2.3-dev+local".to_owned(),
            ..release()
        };
        let session = DevSignals {
            dev_session_active: true,
            ..release()
        };
        for signals in [flagged, dev_build, session] {
            assert_eq!(DevMode::resolve(&signals), DevMode::On, "{signals:?}");
        }
    }

    #[test]
    fn a_release_build_without_signals_is_off() {
        assert_eq!(DevMode::resolve(&release()), DevMode::Off);
        let rc = DevSignals {
            version: "1.2.3-rc.4".to_owned(),
            ..release()
        };
        assert_eq!(DevMode::resolve(&rc), DevMode::Off);
    }
}
