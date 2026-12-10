//! Update channel state + version pin: path helpers, readers, writers,
//! and the `is_newer_full` semver comparator used to decide pin vetoes
//! and GitHub release ordering.
//!
//! Moved from `server::commands::update` (slices A1 + B2a).

use anyhow::{Context, Result};
use std::path::Path;
use std::path::PathBuf;

// ── Version pin ───────────────────────────────────────────────────────────────

/// Path to the version pin file (`$ORCA_HOME/version-pin`, default `~/.orca/version-pin`).
/// Returns None only if both `ORCA_HOME` and `HOME` are unset (CI sandboxes).
pub fn pin_path() -> Option<PathBuf> {
    Some(files::ops::orca_home()?.join("version-pin"))
}

/// Remove any stale version pin. No-op if not set. The version-pin feature was
/// removed (hosts always track channel-latest); this is retained only so the
/// daemon can clear a leftover pin file from an older build at startup.
pub fn clear_version_pin() -> Result<()> {
    let path = pin_path().context("no ORCA_HOME or HOME set")?;
    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    }
    Ok(())
}

// ── Channel ───────────────────────────────────────────────────────────────────

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Released tags with no pre-release suffix (e.g. `v0.0.4`).
    Stable,
    /// Stable + prerelease tags. The prerelease tag scheme stays `-rc.N`
    /// (cosmetic: the *channel* is named "beta", the *tags* are unchanged),
    /// so this accepts both `-rc.` and `-beta.` suffixes.
    Beta,
}

impl Channel {
    pub fn parse(s: &str) -> Self {
        match s {
            // "beta" is the current name. "rc" / "prerelease" are legacy
            // markers (the channel was called "rc" through 2026-07, and
            // "prerelease" in the original install.sh) — keep accepting them
            // so existing installs don't silently downgrade to stable. A
            // legacy "dev" marker maps to stable now that the dev *channel*
            // is gone (local dev builds are guarded by version string, not a
            // channel — see the update command).
            "beta" | "rc" | "prerelease" => Self::Beta,
            _ => Self::Stable,
        }
    }

    pub fn as_marker(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    /// Every selectable update channel, stable first. Backs the
    /// `system.update` response's `channels` list so callers can render a
    /// channel picker without hard-coding the set.
    pub fn all() -> [Channel; 2] {
        [Self::Stable, Self::Beta]
    }

    /// Infer the channel implied by a version string. `0.0.6-rc.9` → Beta,
    /// `0.0.6` → Stable. Used to choose the effective channel when the stored
    /// pref disagrees with the running binary — e.g. a host installed via an
    /// rc.9 release artifact with no channel marker would otherwise report
    /// itself as stable and trigger a phantom "downgrade available" badge.
    pub fn from_version(v: &str) -> Self {
        let s = v.trim_start_matches('v');
        if s.contains("-rc") || s.contains("-beta") {
            Self::Beta
        } else {
            Self::Stable
        }
    }

    pub fn accepts(&self, tag: &str) -> bool {
        match self {
            // stable: only tags with no pre-release suffix
            Self::Stable => !tag.contains('-'),
            // beta: stable + prerelease tags (tag scheme is still `-rc.N`)
            Self::Beta => !tag.contains('-') || tag.contains("-rc.") || tag.contains("-beta."),
        }
    }
}

/// Path to the channel marker file (`$ORCA_HOME/channel`, default `~/.orca/channel`).
/// Returns None only if both `ORCA_HOME` and `HOME` are unset (CI sandboxes).
pub fn channel_marker_path() -> Option<PathBuf> {
    Some(files::ops::orca_home()?.join("channel"))
}

/// Read the channel marker written by `install.sh` (or a prior `orca update`).
/// Returns None if the file doesn't exist or can't be read; callers fall back to Stable.
pub fn read_channel_marker() -> Option<Channel> {
    let path = channel_marker_path()?;
    let raw = std::fs::read_to_string(&path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(Channel::parse(trimmed))
}

/// Write the channel marker. Best-effort: errors are returned but callers
/// typically log-and-continue (marker drift is recoverable on next install).
pub fn write_channel_marker(ch: &Channel) -> Result<()> {
    let path = channel_marker_path().context("no ORCA_HOME or HOME set")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all {}", parent.display()))?;
    }
    let content = format!("{}\n", ch.as_marker());
    if Path::new(&path).exists()
        && std::fs::read_to_string(&path).ok().as_deref() == Some(content.as_str())
    {
        return Ok(()); // already up to date — no-op
    }
    std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Resolve the channel to use for an `orca update` invocation:
/// 1. Non-empty explicit input → parse that.
/// 2. Empty input → read the channel marker.
/// 3. No marker → Stable.
pub fn resolve_channel(explicit: &str) -> Channel {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return Channel::parse(explicit);
    }
    read_channel_marker().unwrap_or(Channel::Stable)
}

/// The explicit `--prerelease` flag OR a Beta channel: a beta host resolves
/// prereleases without the flag; a stable host stays stable unless asked (#450).
pub fn resolve_prerelease(flag: bool, channel: Channel) -> bool {
    flag || channel == Channel::Beta
}

/// [`resolve_prerelease`] against this host's channel marker.
pub fn prerelease_for_this_host(flag: bool) -> bool {
    resolve_prerelease(flag, read_channel_marker().unwrap_or(Channel::Stable))
}

// ── Semver comparator ─────────────────────────────────────────────────────────

/// Full semver comparison that handles pre-release suffixes (rc).
/// Returns true if `a` is strictly newer than `b`.
/// Pre-release ordering within same core: any unknown < rc < stable.
pub fn is_newer_full(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches('v');
    let b = b.trim_start_matches('v');

    fn split_pre(s: &str) -> (&str, &str) {
        match s.find('-') {
            Some(idx) => (&s[..idx], &s[idx + 1..]),
            None => (s, ""),
        }
    }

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

    // Only two pre-release kinds exist in this project: stable (empty suffix)
    // and rc. No alpha/beta — anything unrecognized is treated as older than
    // rc so it can never out-rank a real release.
    let pre_kind = |s: &str| -> u64 {
        if s.is_empty() {
            2
        } else if s.starts_with("rc") {
            1
        } else {
            0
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

/// "Is `latest` strictly newer than `current` for update-available purposes?"
///
/// Wraps [`is_newer_full`] with one extra step: a dev-build suffix on
/// `current` (`-dev+g<sha>`, plus the trailing `.dirty` older peers still
/// report) is stripped so a dev build of `rc.14` is not reported as "older than" the released `rc.14`. Without this,
/// list-view (`system.list` row) and detail-view (`system.update`) drift —
/// one would show no update and the other would falsely show an update on
/// the same peer.
pub fn is_update_available(current: &str, latest: &str) -> bool {
    fn strip_dev(v: &str) -> &str {
        let v = v.strip_suffix(".dirty").unwrap_or(v);
        match v.find("-dev+g") {
            Some(idx) => &v[..idx],
            None => v,
        }
    }
    let cur = strip_dev(current.trim().trim_start_matches('v'));
    let lat = latest.trim().trim_start_matches('v');
    if cur.is_empty() || lat.is_empty() {
        return false;
    }
    is_newer_full(lat, cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    #[test]
    fn resolve_prerelease_flag_and_channel() {
        assert!(resolve_prerelease(true, Channel::Stable));
        assert!(resolve_prerelease(true, Channel::Beta));
        assert!(resolve_prerelease(false, Channel::Beta));
        assert!(!resolve_prerelease(false, Channel::Stable));
    }

    fn isolated_orca_home(scenario: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        // SAFETY: sound under nextest's process-per-test; under threaded cargo test, env readers outside serial(env) can still race.
        unsafe {
            std::env::set_var("ORCA_HOME", dir.path());
            std::env::set_var("ORCA_TEST_SCENARIO", scenario);
        }
        dir
    }

    // ── Channel::parse ────────────────────────────────────────────────────────

    #[test]
    fn channel_from_str_known() {
        assert_eq!(Channel::parse("stable"), Channel::Stable);
        assert_eq!(Channel::parse("beta"), Channel::Beta);
    }

    #[test]
    fn channel_from_str_unknown_defaults_to_stable() {
        assert_eq!(Channel::parse(""), Channel::Stable);
        assert_eq!(Channel::parse("nightly"), Channel::Stable);
        assert_eq!(Channel::parse("STABLE"), Channel::Stable);
    }

    #[test]
    fn channel_parses_legacy_markers_as_beta() {
        // Legacy "rc" / "prerelease" markers map to the renamed beta channel;
        // a legacy "dev" marker degrades to stable (dev channel removed).
        assert_eq!(Channel::parse("prerelease"), Channel::Beta);
        assert_eq!(Channel::parse("rc"), Channel::Beta);
        assert_eq!(Channel::parse("dev"), Channel::Stable);
    }

    #[test]
    fn channel_as_marker_round_trips() {
        for ch in [Channel::Stable, Channel::Beta] {
            assert_eq!(Channel::parse(ch.as_marker()), ch);
        }
    }

    #[test]
    fn channel_all_lists_stable_then_beta() {
        let all = Channel::all();
        assert_eq!(all, [Channel::Stable, Channel::Beta]);
        let markers: Vec<&str> = all.iter().map(|c| c.as_marker()).collect();
        assert_eq!(markers, ["stable", "beta"]);
    }

    // ── Channel::accepts ──────────────────────────────────────────────────────

    #[test]
    fn stable_accepts_only_clean_tags() {
        assert!(Channel::Stable.accepts("v1.0.0"));
        assert!(!Channel::Stable.accepts("v1.0.0-rc.1"));
    }

    #[test]
    fn beta_accepts_stable_and_prerelease() {
        // Tag scheme stays `-rc.N`; beta also tolerates a future `-beta.N`.
        assert!(Channel::Beta.accepts("v1.0.0"));
        assert!(Channel::Beta.accepts("v1.0.0-rc.1"));
        assert!(Channel::Beta.accepts("v1.0.0-rc.99"));
        assert!(Channel::Beta.accepts("v1.0.0-beta.1"));
    }

    // ── channel marker readers ────────────────────────────────────────────────

    #[test]
    #[serial(env)]
    fn read_channel_marker_returns_none_when_missing() {
        let _env = crate::test_env::snapshot();
        let _dir = isolated_orca_home("missing");
        assert!(read_channel_marker().is_none());
    }

    #[test]
    #[serial(env)]
    fn read_channel_marker_accepts_legacy_prerelease() {
        let _env = crate::test_env::snapshot();
        let dir = isolated_orca_home("legacy");
        std::fs::write(dir.path().join("channel"), "prerelease\n").unwrap();
        assert_eq!(read_channel_marker(), Some(Channel::Beta));
    }

    #[test]
    #[serial(env)]
    fn read_channel_marker_empty_file_returns_none() {
        let _env = crate::test_env::snapshot();
        let dir = isolated_orca_home("marker_empty");
        std::fs::write(dir.path().join("channel"), "\n").unwrap();
        assert!(read_channel_marker().is_none());
    }

    #[test]
    #[serial(env)]
    fn read_channel_marker_reads_written_value() {
        let _env = crate::test_env::snapshot();
        let dir = isolated_orca_home("marker_read");
        std::fs::write(dir.path().join("channel"), "rc\n").unwrap();
        assert_eq!(read_channel_marker(), Some(Channel::Beta));
    }

    // ── path helpers ──────────────────────────────────────────────────────────

    #[test]
    #[serial(env)]
    fn pin_path_uses_orca_home() {
        let _env = crate::test_env::snapshot();
        let dir = isolated_orca_home("pin_path");
        let p = pin_path().expect("pin_path");
        assert_eq!(p, dir.path().join("version-pin"));
    }

    #[test]
    #[serial(env)]
    fn channel_marker_path_uses_orca_home() {
        let _env = crate::test_env::snapshot();
        let dir = isolated_orca_home("ch_path");
        let p = channel_marker_path().expect("channel_marker_path");
        assert_eq!(p, dir.path().join("channel"));
    }

    // ── is_newer_full ─────────────────────────────────────────────────────────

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
        // <pkg>-dev+g<sha>, plus `.dirty` from older peers — same release as v0.0.14
        assert!(!is_update_available("0.0.14-dev+g9409864.dirty", "v0.0.14"));
        assert!(!is_update_available("0.0.14-dev+g9409864", "0.0.14"));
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

    // ── writers + veto (native feature only — they use anyhow) ────────────────

    mod native_tests {
        use super::*;
        use serial_test::serial;

        #[test]
        #[serial(env)]
        fn write_then_read_channel_marker_round_trips() {
            let _env = crate::test_env::snapshot();
            let _dir = isolated_orca_home("write");
            write_channel_marker(&Channel::Beta).unwrap();
            assert_eq!(read_channel_marker(), Some(Channel::Beta));
            write_channel_marker(&Channel::Stable).unwrap();
            assert_eq!(read_channel_marker(), Some(Channel::Stable));
        }

        #[test]
        #[serial(env)]
        fn resolve_channel_explicit_wins_over_marker() {
            let _env = crate::test_env::snapshot();
            let _dir = isolated_orca_home("explicit");
            write_channel_marker(&Channel::Stable).unwrap();
            assert_eq!(resolve_channel("rc"), Channel::Beta);
        }

        #[test]
        #[serial(env)]
        fn resolve_channel_empty_reads_marker() {
            let _env = crate::test_env::snapshot();
            let _dir = isolated_orca_home("empty");
            write_channel_marker(&Channel::Beta).unwrap();
            assert_eq!(resolve_channel(""), Channel::Beta);
            assert_eq!(resolve_channel("  "), Channel::Beta);
        }

        #[test]
        #[serial(env)]
        fn resolve_channel_empty_falls_back_to_stable() {
            let _env = crate::test_env::snapshot();
            let _dir = isolated_orca_home("fallback");
            assert_eq!(resolve_channel(""), Channel::Stable);
        }

        #[test]
        #[serial(env)]
        fn write_channel_marker_noop_when_same() {
            let _env = crate::test_env::snapshot();
            let _dir = isolated_orca_home("marker_noop");
            write_channel_marker(&Channel::Beta).unwrap();
            write_channel_marker(&Channel::Beta).unwrap();
            assert_eq!(read_channel_marker(), Some(Channel::Beta));
        }

        #[test]
        #[serial(env)]
        fn clear_version_pin_removes_stale_file() {
            let _env = crate::test_env::snapshot();
            // Migration path: a leftover pin file from an older build is
            // cleared at startup so the host resumes latest-tracking.
            let dir = isolated_orca_home("pin_clear");
            let pin = dir.path().join("version-pin");
            std::fs::write(&pin, "v0.0.4-rc.1\n").unwrap();
            clear_version_pin().unwrap();
            assert!(!pin.exists());
            // Idempotent: clearing again when absent is a no-op.
            clear_version_pin().unwrap();
        }
    }
}
