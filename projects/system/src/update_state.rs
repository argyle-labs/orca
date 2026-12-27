use anyhow::{Context, Result};
use std::path::Path;
use std::path::PathBuf;

#[must_use]
pub fn pin_path() -> Option<PathBuf> {
    pin_path_for(&utils::home::HomeEnv::from_process())
}

#[must_use]
pub fn pin_path_for(home: &utils::home::HomeEnv) -> Option<PathBuf> {
    Some(pin_path_in(&home.orca_home()?))
}

#[must_use]
pub fn pin_path_in(home: &Path) -> PathBuf {
    home.join("version-pin")
}

pub fn clear_version_pin() -> Result<()> {
    clear_version_pin_at(&pin_path().context("no ORCA_HOME or HOME set")?)
}

pub fn clear_version_pin_at(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
    }
    Ok(())
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "lowercase")]
pub enum Channel {
    #[orca(description = "Releases not flagged prerelease, with plain tags (e.g. `v0.0.4`).")]
    Stable,
    #[orca(
        description = "Every release, flagged prerelease or not. Legacy `-rc.N` / `-beta.N` tags still resolve here."
    )]
    Beta,
}

impl Channel {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "stable" | "dev" => Some(Self::Stable),
            "beta" | "rc" | "prerelease" => Some(Self::Beta),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_marker(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::Stable, Self::Beta]
    }

    #[must_use]
    pub fn from_version(v: &str) -> Self {
        let s = v.trim_start_matches('v');
        if s.contains("-rc") || s.contains("-beta") {
            Self::Beta
        } else {
            Self::Stable
        }
    }

    #[must_use]
    pub fn accepts(&self, tag: &str, prerelease: bool) -> bool {
        let plain = !tag.contains('-');
        match self {
            Self::Stable => plain && !prerelease,
            Self::Beta => plain || tag.contains("-rc.") || tag.contains("-beta."),
        }
    }
}

#[must_use]
pub fn channel_marker_path() -> Option<PathBuf> {
    channel_marker_path_for(&utils::home::HomeEnv::from_process())
}

#[must_use]
pub fn channel_marker_path_for(home: &utils::home::HomeEnv) -> Option<PathBuf> {
    Some(channel_marker_path_in(&home.orca_home()?))
}

#[must_use]
pub fn channel_marker_path_in(home: &Path) -> PathBuf {
    home.join("channel")
}

#[must_use]
pub fn read_channel_marker() -> Option<Channel> {
    read_channel_marker_at(&channel_marker_path()?)
}

#[must_use]
pub fn read_channel_marker_at(path: &Path) -> Option<Channel> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Channel::parse(trimmed)
}

pub fn write_channel_marker(ch: &Channel) -> Result<()> {
    write_channel_marker_at(
        &channel_marker_path().context("no ORCA_HOME or HOME set")?,
        ch,
    )
}

pub fn write_channel_marker_at(path: &Path, ch: &Channel) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all {}", parent.display()))?;
    }
    let content = format!("{}\n", ch.as_marker());
    if path.exists() && std::fs::read_to_string(path).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    std::fs::write(path, content).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn resolve_channel(explicit: &str) -> Result<Channel, String> {
    resolve_channel_at(channel_marker_path().as_deref(), explicit)
}

pub fn resolve_channel_at(marker: Option<&Path>, explicit: &str) -> Result<Channel, String> {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return Channel::parse(explicit)
            .ok_or_else(|| format!("unknown update channel `{explicit}` (want stable or beta)"));
    }
    Ok(marker
        .and_then(read_channel_marker_at)
        .unwrap_or(Channel::Stable))
}

#[must_use]
pub fn resolve_prerelease(flag: bool, channel: Channel) -> bool {
    flag || channel == Channel::Beta
}

#[must_use]
pub fn prerelease_for_this_host(flag: bool) -> bool {
    resolve_prerelease(flag, read_channel_marker().unwrap_or(Channel::Stable))
}

#[must_use]
pub fn is_newer_full(a: &str, b: &str) -> bool {
    fn split_pre(s: &str) -> (&str, &str) {
        s.split_once('-').unwrap_or((s, ""))
    }

    let a = a.trim_start_matches('v');
    let b = b.trim_start_matches('v');

    let (a_core, a_pre) = split_pre(a);
    let (b_core, b_pre) = split_pre(b);

    let parse_core = |s: &str| -> (u64, u64, u64) {
        let mut p = s.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
        (
            p.next().unwrap_or(0),
            p.next().unwrap_or(0),
            p.next().unwrap_or(0),
        )
    };

    let (ac, bc) = (parse_core(a_core), parse_core(b_core));
    if ac != bc {
        return ac > bc;
    }

    let pre_kind = |s: &str| -> u64 {
        if s.is_empty() {
            2
        } else {
            u64::from(s.starts_with("rc"))
        }
    };
    let pre_num = |s: &str| -> u64 {
        s.split('.')
            .next_back()
            .and_then(|p| p.parse().ok())
            .unwrap_or(0)
    };

    let (ak, an) = (pre_kind(a_pre), pre_num(a_pre));
    let (bk, bn) = (pre_kind(b_pre), pre_num(b_pre));
    (ak, an) > (bk, bn)
}

#[must_use]
pub fn is_dev_build(version: &str) -> bool {
    version
        .trim()
        .trim_start_matches('v')
        .starts_with("0.0.0-dev")
}

fn without_dev_suffix(v: &str) -> &str {
    let v = v.strip_suffix(".dirty").unwrap_or(v);
    v.split_once("-dev+").map_or(v, |(base, _)| base)
}

#[must_use]
pub fn is_update_available(current: &str, latest: &str) -> bool {
    if is_dev_build(current) {
        return false;
    }
    let cur = without_dev_suffix(current.trim().trim_start_matches('v'));
    let lat = latest.trim().trim_start_matches('v');
    if cur.is_empty() || lat.is_empty() {
        return false;
    }
    is_newer_full(lat, cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prerelease_flag_and_channel() {
        assert!(resolve_prerelease(true, Channel::Stable));
        assert!(resolve_prerelease(true, Channel::Beta));
        assert!(resolve_prerelease(false, Channel::Beta));
        assert!(!resolve_prerelease(false, Channel::Stable));
    }

    fn isolated_orca_home() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn marker_in(dir: &tempfile::TempDir) -> PathBuf {
        channel_marker_path_in(dir.path())
    }

    #[test]
    fn channel_from_str_known() {
        assert_eq!(Channel::parse("stable"), Some(Channel::Stable));
        assert_eq!(Channel::parse("beta"), Some(Channel::Beta));
    }

    #[test]
    fn an_unknown_channel_is_refused_not_defaulted() {
        assert_eq!(Channel::parse(""), None);
        assert_eq!(Channel::parse("nightly"), None);
        assert_eq!(Channel::parse("STABLE"), None);
    }

    #[test]
    fn channel_parses_legacy_markers_as_beta() {
        assert_eq!(Channel::parse("prerelease"), Some(Channel::Beta));
        assert_eq!(Channel::parse("rc"), Some(Channel::Beta));
        assert_eq!(Channel::parse("dev"), Some(Channel::Stable));
    }

    #[test]
    fn channel_as_marker_round_trips() {
        for ch in [Channel::Stable, Channel::Beta] {
            assert_eq!(Channel::parse(ch.as_marker()), Some(ch));
        }
    }

    #[test]
    fn channel_all_lists_stable_then_beta() {
        let all = Channel::all();
        assert_eq!(all, [Channel::Stable, Channel::Beta]);
        let markers: Vec<&str> = all.iter().map(Channel::as_marker).collect();
        assert_eq!(markers, ["stable", "beta"]);
    }

    #[test]
    fn stable_accepts_only_unflagged_plain_tags() {
        assert!(Channel::Stable.accepts("v1.0.0", false));
        assert!(!Channel::Stable.accepts("v1.0.0", true));
        assert!(!Channel::Stable.accepts("v1.0.0-rc.1", false));
        assert!(!Channel::Stable.accepts("v1.0.0-rc.1", true));
    }

    #[test]
    fn beta_accepts_stable_prerelease_and_legacy_rc() {
        assert!(Channel::Beta.accepts("v1.0.0", false));
        assert!(Channel::Beta.accepts("v1.0.0", true));
        assert!(Channel::Beta.accepts("v1.0.0-rc.1", true));
        assert!(Channel::Beta.accepts("v1.0.0-rc.99", true));
        assert!(Channel::Beta.accepts("v1.0.0-beta.1", true));
        assert!(!Channel::Beta.accepts("v1.0.0-alpha.1", true));
    }

    #[test]
    fn read_channel_marker_returns_none_when_missing() {
        let dir = isolated_orca_home();
        assert!(read_channel_marker_at(&marker_in(&dir)).is_none());
    }

    #[test]
    fn read_channel_marker_accepts_legacy_prerelease() {
        let dir = isolated_orca_home();
        std::fs::write(dir.path().join("channel"), "prerelease\n").unwrap();
        assert_eq!(
            read_channel_marker_at(&marker_in(&dir)),
            Some(Channel::Beta)
        );
    }

    #[test]
    fn read_channel_marker_empty_file_returns_none() {
        let dir = isolated_orca_home();
        std::fs::write(dir.path().join("channel"), "\n").unwrap();
        assert!(read_channel_marker_at(&marker_in(&dir)).is_none());
    }

    #[test]
    fn read_channel_marker_reads_written_value() {
        let dir = isolated_orca_home();
        std::fs::write(dir.path().join("channel"), "rc\n").unwrap();
        assert_eq!(
            read_channel_marker_at(&marker_in(&dir)),
            Some(Channel::Beta)
        );
    }

    #[test]
    fn pin_path_uses_orca_home() {
        let dir = isolated_orca_home();
        let home = utils::home::HomeEnv {
            orca_home: Some(dir.path().to_path_buf()),
            home: None,
            cargo_test: true,
        };
        assert_eq!(pin_path_for(&home), Some(dir.path().join("version-pin")));
        assert_eq!(pin_path_for(&utils::home::HomeEnv::default()), None);
    }

    #[test]
    fn channel_marker_path_uses_orca_home() {
        let dir = isolated_orca_home();
        let home = utils::home::HomeEnv {
            orca_home: Some(dir.path().to_path_buf()),
            home: None,
            cargo_test: true,
        };
        assert_eq!(
            channel_marker_path_for(&home),
            Some(dir.path().join("channel"))
        );
        assert_eq!(
            channel_marker_path_for(&utils::home::HomeEnv::default()),
            None
        );
    }

    #[test]
    fn is_newer_full_stable_vs_stable() {
        assert!(is_newer_full("1.0.1", "1.0.0"));
        assert!(!is_newer_full("1.0.0", "1.0.0"));
        assert!(!is_newer_full("1.0.0", "1.0.1"));
    }

    #[test]
    fn is_newer_full_stable_beats_rc() {
        assert!(is_newer_full("0.0.4", "0.0.4-rc.3"));
        assert!(!is_newer_full("0.0.4-rc.3", "0.0.4"));
    }

    #[test]
    fn is_newer_full_rc_ordering() {
        assert!(is_newer_full("0.0.4-rc.3", "0.0.4-rc.1"));
        assert!(is_newer_full("0.0.4-rc.2", "0.0.4-rc.1"));
        assert!(!is_newer_full("0.0.4-rc.1", "0.0.4-rc.1"));
    }

    #[test]
    fn is_update_available_equal_versions() {
        assert!(!is_update_available("0.0.14", "0.0.14"));
        assert!(!is_update_available("0.0.14", "v0.0.14"));
    }

    #[test]
    fn is_update_available_dirty_current_matches_clean_latest() {
        assert!(!is_update_available("0.0.14-dev+g9409864.dirty", "v0.0.14"));
        assert!(!is_update_available("0.0.14-dev+local", "v0.0.14"));
        assert!(!is_update_available("0.0.14-dev+g9409864", "0.0.14"));
    }

    #[test]
    fn a_dev_build_is_never_behind_a_release() {
        assert!(is_dev_build("0.0.0-dev+gci"));
        assert!(is_dev_build("v0.0.0-dev"));
        assert!(!is_dev_build("0.0.14-dev+local"));
        assert!(!is_update_available("0.0.0-dev+local", "v0.2.12"));
        assert!(!is_update_available("0.0.0-dev", "0.0.1"));
    }

    #[test]
    fn is_update_available_latest_higher() {
        assert!(is_update_available("0.0.13", "v0.0.14"));
        assert!(is_update_available("0.0.13-dev+gabcdef1.dirty", "v0.0.14"));
    }

    #[test]
    fn is_update_available_latest_lower() {
        assert!(!is_update_available("0.0.14", "v0.0.13"));
    }

    #[test]
    fn is_update_available_rc_progression() {
        assert!(is_update_available("0.0.1-rc.13", "v0.0.1-rc.14"));
        assert!(!is_update_available("0.0.1-rc.14", "v0.0.1-rc.13"));
    }

    #[test]
    fn is_update_available_empty_inputs() {
        assert!(!is_update_available("", "v0.0.14"));
        assert!(!is_update_available("0.0.14", ""));
    }

    #[test]
    fn is_newer_full_v_prefix_stripped() {
        assert!(is_newer_full("v0.0.4-rc.3", "v0.0.4-rc.1"));
        assert!(!is_newer_full("v0.0.4-rc.1", "v0.0.4-rc.1"));
    }

    mod native_tests {
        use super::*;

        #[test]
        fn write_then_read_channel_marker_round_trips() {
            let dir = isolated_orca_home();
            write_channel_marker_at(&marker_in(&dir), &Channel::Beta).unwrap();
            assert_eq!(
                read_channel_marker_at(&marker_in(&dir)),
                Some(Channel::Beta)
            );
            write_channel_marker_at(&marker_in(&dir), &Channel::Stable).unwrap();
            assert_eq!(
                read_channel_marker_at(&marker_in(&dir)),
                Some(Channel::Stable)
            );
        }

        #[test]
        fn resolve_channel_explicit_wins_over_marker() {
            let dir = isolated_orca_home();
            write_channel_marker_at(&marker_in(&dir), &Channel::Stable).unwrap();
            assert_eq!(
                resolve_channel_at(Some(&marker_in(&dir)), "rc"),
                Ok(Channel::Beta)
            );
        }

        #[test]
        fn resolve_channel_empty_reads_marker() {
            let dir = isolated_orca_home();
            write_channel_marker_at(&marker_in(&dir), &Channel::Beta).unwrap();
            assert_eq!(
                resolve_channel_at(Some(&marker_in(&dir)), ""),
                Ok(Channel::Beta)
            );
            assert_eq!(
                resolve_channel_at(Some(&marker_in(&dir)), "  "),
                Ok(Channel::Beta)
            );
        }

        #[test]
        fn resolve_channel_empty_falls_back_to_stable() {
            let dir = isolated_orca_home();
            assert_eq!(
                resolve_channel_at(Some(&marker_in(&dir)), ""),
                Ok(Channel::Stable)
            );
        }

        #[test]
        fn write_channel_marker_noop_when_same() {
            let dir = isolated_orca_home();
            write_channel_marker_at(&marker_in(&dir), &Channel::Beta).unwrap();
            write_channel_marker_at(&marker_in(&dir), &Channel::Beta).unwrap();
            assert_eq!(
                read_channel_marker_at(&marker_in(&dir)),
                Some(Channel::Beta)
            );
        }

        #[test]
        fn clear_version_pin_removes_stale_file() {
            let dir = isolated_orca_home();
            let pin = dir.path().join("version-pin");
            std::fs::write(&pin, "v0.0.4-rc.1\n").unwrap();
            clear_version_pin_at(&pin).unwrap();
            assert!(!pin.exists());
            clear_version_pin_at(&pin).unwrap();
        }
    }
}
