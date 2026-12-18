//! Health of the Gitea Actions runner this host runs, if it runs one.
//!
//! The half of #631 that [`crate::supervisor`] does not cover. A runner can be
//! *up and still broken*: the original incident was a missing
//! `$HOME/.cache/actcache` directory, which made act_runner's cache server 500
//! on every request and cancelled every image publish, while the daemon itself
//! reported perfectly healthy. Liveness alone would have said "fine".
//!
//! Everything here reads files the runner already maintains. Nothing is
//! inferred from process state, and **the registration token is never read into
//! a report** — `.runner` holds a live credential next to the fields worth
//! surfacing, so the parse takes only what it needs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where act_runner keeps its registration and config.
pub const DEFAULT_CONFIG_DIR: &str = "/etc/act_runner";

/// Where the macOS host runner keeps its registration, under orca's home
/// (`$ORCA_HOME`). Nothing in this repo creates it; the operator registers it there.
pub const MACOS_CONFIG_DIR: &str = "ci-runner-macos";

/// Slot root of the shared `mint-cargo-slot` action (`root=` in its `slot.sh`),
/// under the runner user's home; slots sit at `<root>/<scope>/<target>/s<k>`.
/// Only macOS hosts run that action.
pub const MACOS_SLOT_SUBPATH: &str = "Library/Caches/orca-ci/target";

/// act_runner's built-in cache directory when `cache.dir` is unset — the exact
/// path whose absence caused the outage.
pub const DEFAULT_CACHE_SUBPATH: &str = ".cache/actcache";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(
    description = "What a runner says about itself. Deliberately a subset of `.runner`: `token` and `uuid` are omitted because a health report is read by more eyes than a credential should be."
)]
pub struct Registration {
    pub id: i64,
    pub name: String,
    #[schemars(description = "Bare labels, as `runs-on` matches them.")]
    pub labels: Vec<String>,
    pub address: String,
}

/// Registration as it sits on disk. Private so the token cannot escape: the
/// field is not even declared, so nothing can read it off this struct.
#[derive(Deserialize)]
struct RunnerFile {
    id: i64,
    name: String,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    address: String,
}

/// Parse `.runner`.
///
/// Labels are stored as `<label>:<runner-image>` (e.g.
/// `ubuntu-latest:docker://gitea/runner-images:ubuntu-latest`) but a workflow's
/// `runs-on` matches only the part before the FIRST colon. Reporting the raw
/// string would mean an operator comparing a blocked job's `runs-on` against
/// this list sees no match and concludes the runner cannot serve it.
pub fn parse_registration(raw: &str) -> Result<Registration> {
    #[allow(clippy::disallowed_types)]
    let f: RunnerFile = serde_json::from_str(raw)?;
    Ok(Registration {
        id: f.id,
        name: f.name,
        labels: f
            .labels
            .iter()
            .map(|l| l.split(':').next().unwrap_or(l).to_owned())
            .collect(),
        address: f.address,
    })
}

#[derive(Deserialize, Default)]
struct CacheSection {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    dir: Option<String>,
}

#[derive(Deserialize, Default)]
struct WorkdirSection {
    #[serde(default)]
    workdir_parent: Option<String>,
}

#[derive(Deserialize, Default)]
struct RunnerSection {
    #[serde(default)]
    envs: HashMap<String, String>,
    #[serde(default)]
    env_file: Option<String>,
}

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    runner: RunnerSection,
    #[serde(default)]
    cache: CacheSection,
    #[serde(default)]
    container: WorkdirSection,
    #[serde(default)]
    host: WorkdirSection,
}

/// Where this runner's cache lives, or `None` when caching is off.
///
/// `cache.enabled` defaults to TRUE when the key is absent — matching
/// act_runner — so an empty config still yields a directory to check. Assuming
/// the opposite would silently skip the check on exactly the default config the
/// broken host had.
pub fn cache_dir(config_yaml: &str, runner_home: Option<&Path>) -> Result<Option<PathBuf>> {
    let cfg: ConfigFile = if config_yaml.trim().is_empty() {
        ConfigFile::default()
    } else {
        utils::yaml::from_str(config_yaml)?
    };
    if !cfg.cache.enabled.unwrap_or(true) {
        return Ok(None);
    }
    Ok(match cfg.cache.dir.as_deref() {
        Some(d) if !d.trim().is_empty() => Some(PathBuf::from(d.trim())),
        // The default is relative to the RUNNER user's home. Unknown home =>
        // unknown path; guessing one would invent a finding.
        _ => runner_home.map(|h| h.join(DEFAULT_CACHE_SUBPATH)),
    })
}

/// Directories this runner owns per its config: the cache dir and the
/// `container`/`host` workdir parents. Only absolute paths are returned.
pub fn owned_dirs(config_yaml: &str, runner_home: Option<&Path>) -> Vec<PathBuf> {
    let cfg: ConfigFile = if config_yaml.trim().is_empty() {
        ConfigFile::default()
    } else {
        match utils::yaml::from_str(config_yaml) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        }
    };
    let workdirs = [cfg.container.workdir_parent, cfg.host.workdir_parent]
        .into_iter()
        .flatten()
        .map(|d| PathBuf::from(d.trim()));
    cache_dir(config_yaml, runner_home)
        .ok()
        .flatten()
        .into_iter()
        .chain(workdirs)
        .filter(|d| d.is_absolute())
        .collect()
}

/// Environment act_runner hands its jobs: `runner.env_file` (relative to
/// `config_dir`), overridden by `runner.envs`.
pub fn job_env(config_yaml: &str, config_dir: &Path) -> HashMap<String, String> {
    let Ok(cfg) = utils::yaml::from_str::<ConfigFile>(config_yaml) else {
        return HashMap::new();
    };
    let mut env = HashMap::new();
    if let Some(f) = cfg
        .runner
        .env_file
        .as_deref()
        .filter(|f| !f.trim().is_empty())
        && let Ok(raw) = std::fs::read_to_string(config_dir.join(f.trim()))
    {
        for line in raw.lines().map(str::trim) {
            if line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                env.insert(k.trim().to_owned(), v.trim().trim_matches('"').to_owned());
            }
        }
    }
    env.extend(cfg.runner.envs);
    env
}

/// Local sccache dir the CI actions use: `SCCACHE_LOCAL_DIR` (what
/// `rust-setup` and `mint-cargo-slot` export as `SCCACHE_DIR`), else
/// `SCCACHE_DIR`, else sccache's platform default under the runner's home.
pub fn sccache_dir(env: &HashMap<String, String>, runner_home: Option<&Path>) -> Option<PathBuf> {
    ["SCCACHE_LOCAL_DIR", "SCCACHE_DIR"]
        .iter()
        .filter_map(|k| env.get(*k))
        .map(|v| PathBuf::from(v.trim()))
        .find(|p| p.is_absolute())
        .or_else(|| {
            let sub = if cfg!(target_os = "macos") {
                "Library/Caches/Mozilla.sccache"
            } else {
                ".cache/sccache"
            };
            runner_home.map(|h| h.join(sub))
        })
}

/// `mint-cargo-slot`'s slot root for a runner whose home is `runner_home`.
pub fn slot_root(runner_home: Option<&Path>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        runner_home.map(|h| h.join(MACOS_SLOT_SUBPATH))
    } else {
        None
    }
}

/// Config dirs a registered runner on this host may live in.
pub fn config_dirs(orca_home: Option<&Path>) -> Vec<PathBuf> {
    std::iter::once(PathBuf::from(DEFAULT_CONFIG_DIR))
        .chain(orca_home.map(|h| h.join(MACOS_CONFIG_DIR)))
        .collect()
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "State of the cache directory — the signal that was missing.")]
pub enum CacheHealth {
    #[schemars(description = "Caching is switched off; there is nothing to break.")]
    Disabled,
    #[schemars(description = "Present and writable.")]
    Ok,
    #[schemars(
        description = "Configured but absent — act_runner will 500 on every cache request and cancel builds that use it, while reporting itself healthy."
    )]
    Missing,
    #[schemars(description = "Present but this process cannot write it.")]
    NotWritable,
    #[schemars(
        description = "Could not be examined — typically the runner runs as another user whose home orca cannot traverse. Distinct from [`CacheHealth::Missing`] on purpose: \"I cannot look\" and \"it is not there\" are different claims, and reporting the second for the first is a false alarm on a healthy runner."
    )]
    Unknown(String),
}

/// Probe the cache directory by WRITING to it.
///
/// Existence is not the property that matters — act_runner has to open
/// `bolt.db` there. A stat says the path is present; only a write says the
/// runner can actually use it.
pub fn probe_cache(dir: Option<&Path>) -> CacheHealth {
    let Some(dir) = dir else {
        return CacheHealth::Disabled;
    };
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return CacheHealth::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return CacheHealth::Missing,
        // Anything else — permission, most often — is not knowledge of absence.
        Err(e) => return CacheHealth::Unknown(e.to_string()),
    }
    let probe = dir.join(".orca-cache-probe");
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            _ = std::fs::remove_file(&probe);
            CacheHealth::Ok
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => CacheHealth::NotWritable,
        Err(e) => CacheHealth::Unknown(e.to_string()),
    }
}

/// Home directory of the user actually running act_runner on this host.
///
/// Not the orca daemon's `$HOME`, which is a different user: on the fleet the
/// runner is root (`/root`) while orca runs as `orca` (`/var/lib/orca`). Using
/// orca's home would resolve the default cache path to a directory that was
/// never supposed to exist and report a healthy runner as broken.
///
/// `/proc/<pid>/status` and the user database are both world-readable, so this
/// works unprivileged even though the cache directory itself may not be.
#[cfg(target_os = "linux")]
pub fn runner_home() -> Option<PathBuf> {
    let runner = utils::procs::list(&utils::procs::Filter::default())
        .ok()?
        .into_iter()
        .find(|p| p.args.first().is_some_and(|a| a.ends_with("act_runner")))?;
    utils::user::home_for_uid(runner.uid).ok()
}

/// No `/proc` to read: report unknown rather than guessing a home.
#[cfg(not(target_os = "linux"))]
pub fn runner_home() -> Option<PathBuf> {
    None
}

inventory::submit! {
    system::policy_scope::MemberClassProbe(|orca_home| {
        is_installed(orca_home).then_some(crate::storage_quota::CI_RUNNER_CLASS)
    })
}

/// Whether a registered runner lives on this host, in the system config dir or
/// the macOS one under `orca_home`.
pub fn is_installed(orca_home: Option<&Path>) -> bool {
    config_dirs(orca_home)
        .iter()
        .any(|d| d.join(".runner").is_file())
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Everything orca can say about this host's runner.")]
pub struct RunnerHealth {
    pub registration: Registration,
    pub cache: CacheHealth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Resolved cache directory, when caching is on.")]
    pub cache_dir: Option<String>,
}

/// Read this host's runner health, or `None` when no runner is installed.
///
/// A host with no `.runner` is not a defect — most of the fleet runs no runner
/// — so absence returns `None` rather than an error a caller must special-case.
pub fn local_runner(config_dir: &Path, runner_home: Option<&Path>) -> Result<Option<RunnerHealth>> {
    let reg_path = config_dir.join(".runner");
    if !reg_path.is_file() {
        return Ok(None);
    }
    let registration = parse_registration(&std::fs::read_to_string(&reg_path)?)?;
    let raw = std::fs::read_to_string(config_dir.join("config.yaml")).unwrap_or_default();
    let dir = cache_dir(&raw, runner_home)?;
    // An unresolvable home is only a problem when the path depends on it: an
    // explicit `cache.dir` is absolute and needs no home at all.
    let cache = match (&dir, runner_home) {
        (Some(_), _) => probe_cache(dir.as_deref()),
        (None, _) if is_cache_disabled(&raw) => CacheHealth::Disabled,
        (None, _) => CacheHealth::Unknown(
            "cannot determine which user runs act_runner, so its default cache path is unknown"
                .to_owned(),
        ),
    };
    Ok(Some(RunnerHealth {
        cache,
        cache_dir: dir.map(|d| d.display().to_string()),
        registration,
    }))
}

/// Whether the config explicitly switches caching off.
fn is_cache_disabled(config_yaml: &str) -> bool {
    utils::yaml::from_str::<ConfigFile>(config_yaml)
        .map(|c| c.cache.enabled == Some(false))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shape taken from a real `.runner`, with the credential and the real
    // address replaced — a fixture must not carry either.
    const RUNNER_JSON: &str = r#"{
      "WARNING": "generated; do not edit",
      "id": 7,
      "uuid": "cb9c5fd2-0000-0000-0000-000000000000",
      "name": "example-runner",
      "token": "SHOULD-NEVER-BE-REPORTED",
      "address": "http://10.0.0.20:3000",
      "labels": [
        "ubuntu-latest:docker://gitea/runner-images:ubuntu-latest",
        "ubuntu-22.04:docker://gitea/runner-images:ubuntu-22.04"
      ],
      "ephemeral": false
    }"#;

    #[test]
    fn labels_are_reported_the_way_runs_on_matches_them() {
        let r = parse_registration(RUNNER_JSON).unwrap();
        // NOT the raw `ubuntu-latest:docker://...` — an operator comparing a
        // blocked job's `runs-on` against that would see no match.
        assert_eq!(r.labels, vec!["ubuntu-latest", "ubuntu-22.04"]);
        assert_eq!(r.id, 7);
        assert_eq!(r.name, "example-runner");
    }

    #[test]
    fn the_registration_token_never_reaches_the_report() {
        let r = parse_registration(RUNNER_JSON).unwrap();
        #[allow(clippy::disallowed_types)]
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            !json.contains("SHOULD-NEVER-BE-REPORTED"),
            "a live credential leaked into the health report: {json}"
        );
        assert!(!json.contains("uuid"), "got: {json}");
    }

    #[test]
    fn caching_is_on_unless_it_says_otherwise() {
        // The broken host's config: `cache: enabled: true` and no `dir`. Treating
        // an absent `enabled` as off would skip the check on the default config.
        let home = Path::new("/home/x");
        let got = cache_dir("cache:\n  enabled: true\n", Some(home)).unwrap();
        assert_eq!(got, Some(home.join(".cache/actcache")));
        let absent = cache_dir("log:\n  level: info\n", Some(home)).unwrap();
        assert_eq!(absent, Some(home.join(".cache/actcache")));
    }

    #[test]
    fn an_explicit_dir_wins_and_disabled_means_nothing_to_check() {
        let home = Path::new("/home/x");
        assert_eq!(
            cache_dir(
                "cache:\n  enabled: true\n  dir: /var/cache/act\n",
                Some(home)
            )
            .unwrap(),
            Some(PathBuf::from("/var/cache/act"))
        );
        assert_eq!(
            cache_dir("cache:\n  enabled: false\n", Some(home)).unwrap(),
            None
        );
        // An absolute dir needs no home at all.
        assert_eq!(
            cache_dir("cache:\n  dir: /var/cache/act\n", None).unwrap(),
            Some(PathBuf::from("/var/cache/act"))
        );
    }

    #[test]
    fn a_missing_cache_dir_is_the_incident_and_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let absent = tmp.path().join("not-created");
        assert_eq!(probe_cache(Some(&absent)), CacheHealth::Missing);
        // Control: the same probe on a real directory passes, so Missing is a
        // reading and not a constant.
        assert_eq!(probe_cache(Some(tmp.path())), CacheHealth::Ok);
        assert_eq!(probe_cache(None), CacheHealth::Disabled);
    }

    #[test]
    fn the_probe_writes_rather_than_stats() {
        // act_runner must open bolt.db in there; presence alone is not the
        // property that matters. Proven by leaving no probe file behind.
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(probe_cache(Some(tmp.path())), CacheHealth::Ok);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty(), "probe left a file behind");
    }

    #[test]
    fn an_unknown_runner_user_yields_unknown_not_a_false_alarm() {
        // The bug this guards: orca runs as `orca` (/var/lib/orca) while
        // act_runner runs as root (/root). Resolving the default cache path
        // against the WRONG home names a directory that never existed, and
        // reporting that as Missing calls a healthy runner broken.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".runner"), RUNNER_JSON).unwrap();
        std::fs::write(tmp.path().join("config.yaml"), "cache:\n  enabled: true\n").unwrap();

        let health = local_runner(tmp.path(), None).unwrap().unwrap();
        assert!(
            matches!(health.cache, CacheHealth::Unknown(_)),
            "got: {:?}",
            health.cache
        );
        assert!(health.cache_dir.is_none());
    }

    #[test]
    fn disabled_caching_is_known_good_even_without_a_home() {
        // Nothing to look for, so an unresolvable home does not make it unknown.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".runner"), RUNNER_JSON).unwrap();
        std::fs::write(tmp.path().join("config.yaml"), "cache:\n  enabled: false\n").unwrap();
        let health = local_runner(tmp.path(), None).unwrap().unwrap();
        assert_eq!(health.cache, CacheHealth::Disabled);
    }

    #[test]
    fn a_host_with_no_runner_is_not_a_defect() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            local_runner(tmp.path(), Some(tmp.path()))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_runner_with_no_config_still_gets_its_cache_checked() {
        // Missing config.yaml means act_runner's defaults, and those include
        // caching — skipping the check here would miss the default install.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".runner"), RUNNER_JSON).unwrap();
        let health = local_runner(tmp.path(), Some(tmp.path())).unwrap().unwrap();
        assert_eq!(health.cache, CacheHealth::Missing);
        assert!(health.cache_dir.unwrap().ends_with(".cache/actcache"));
    }

    #[test]
    fn is_installed_finds_the_macos_registration_under_orca_home() {
        let orca_home = tempfile::tempdir().unwrap();
        assert!(
            !is_installed(Some(orca_home.path()))
                || Path::new(DEFAULT_CONFIG_DIR).join(".runner").is_file()
        );
        let dir = orca_home.path().join(MACOS_CONFIG_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".runner"), "{}").unwrap();
        assert!(is_installed(Some(orca_home.path())));
        assert!(config_dirs(Some(orca_home.path())).contains(&dir));
    }

    #[test]
    fn sccache_dir_follows_the_runner_env_then_the_platform_default() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".env"),
            "# c\nSCCACHE_DIR=/from/file\nOTHER=x\n",
        )
        .unwrap();
        let cfg = "runner:\n  env_file: .env\n  envs:\n    SCCACHE_LOCAL_DIR: /srv/sccache\n";
        let env = job_env(cfg, tmp.path());
        assert_eq!(
            env.get("SCCACHE_DIR").map(String::as_str),
            Some("/from/file")
        );
        let home = Path::new("/home/r");
        assert_eq!(
            sccache_dir(&env, Some(home)),
            Some(PathBuf::from("/srv/sccache"))
        );

        let env = job_env("runner:\n  env_file: .env\n", tmp.path());
        assert_eq!(
            sccache_dir(&env, Some(home)),
            Some(PathBuf::from("/from/file"))
        );

        let rel = HashMap::from([("SCCACHE_LOCAL_DIR".to_owned(), "rel".to_owned())]);
        let want = if cfg!(target_os = "macos") {
            home.join("Library/Caches/Mozilla.sccache")
        } else {
            home.join(".cache/sccache")
        };
        assert_eq!(sccache_dir(&rel, Some(home)), Some(want));
        assert_eq!(sccache_dir(&HashMap::new(), None), None);
    }
}
