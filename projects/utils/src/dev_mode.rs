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
    pub fn from_orca_dev(raw: Option<&std::ffi::OsStr>) -> Self {
        if crate::env_flag::is_truthy(raw) {
            Self::On
        } else {
            Self::Off
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn only_a_truthy_orca_dev_turns_dev_mode_on() {
        for on in ["1", "true", "yes"] {
            assert_eq!(DevMode::from_orca_dev(Some(OsStr::new(on))), DevMode::On);
        }
        for off in ["0", "false", ""] {
            assert_eq!(DevMode::from_orca_dev(Some(OsStr::new(off))), DevMode::Off);
        }
        assert_eq!(DevMode::from_orca_dev(None), DevMode::Off);
    }

    #[cfg(feature = "state")]
    #[test]
    fn a_dev_session_in_the_state_file_does_not_latch_dev_mode() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state.json");
        crate::state::write_to(
            &state,
            &crate::state::DaemonState {
                daemon_pid: 1,
                active_pid: 1,
                port: 1,
                mode: crate::state::DaemonMode::Dev,
                binary: String::new(),
                version: "1.2.3-dev+gabcdef0".to_owned(),
                started_at: crate::time::now(),
            },
        )?;
        assert_eq!(DevMode::from_orca_dev(None), DevMode::Off);
        Ok(())
    }
}
