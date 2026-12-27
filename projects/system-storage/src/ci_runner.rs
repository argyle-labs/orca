use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

pub const DEFAULT_CONFIG_DIR: &str = "/etc/act_runner";

pub const MACOS_CONFIG_DIR: &str = "ci-runner-macos";

pub const MACOS_SLOT_SUBPATH: &str = "Library/Caches/orca-ci/target";

pub const DEFAULT_CACHE_SUBPATH: &str = ".cache/actcache";

#[derive::orca_struct(
    eq,
    verbatim,
    description = "What a runner says about itself. Deliberately a subset of `.runner`: `token` and `uuid` are omitted because a health report is read by more eyes than a credential should be."
)]
pub struct Registration {
    pub id: i64,
    pub name: String,
    #[orca(description = "Bare labels, as `runs-on` matches them.")]
    pub labels: Vec<String>,
    pub address: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct RunnerFile {
    id: i64,
    name: String,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    address: String,
}

pub fn parse_registration(raw: &str) -> Result<Registration> {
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

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
struct CacheSection {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    dir: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
struct WorkdirSection {
    #[serde(default)]
    workdir_parent: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
struct RunnerSection {
    #[serde(default)]
    envs: HashMap<String, String>,
    #[serde(default)]
    env_file: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone, no_debug)]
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

pub fn cache_dir(config_yaml: &str, runner_home: Option<&Path>) -> Result<Option<PathBuf>> {
    let cfg: ConfigFile = if config_yaml.trim().is_empty() {
        ConfigFile::default()
    } else {
        wire::yaml::from_str(config_yaml)?
    };
    if !cfg.cache.enabled.unwrap_or(true) {
        return Ok(None);
    }
    Ok(match cfg.cache.dir.as_deref() {
        Some(d) if !d.trim().is_empty() => Some(PathBuf::from(d.trim())),
        _ => runner_home.map(|h| h.join(DEFAULT_CACHE_SUBPATH)),
    })
}

#[must_use]
pub fn owned_dirs(config_yaml: &str, runner_home: Option<&Path>) -> Vec<PathBuf> {
    let cfg: ConfigFile = if config_yaml.trim().is_empty() {
        ConfigFile::default()
    } else {
        match wire::yaml::from_str(config_yaml) {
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

pub fn envs(config_yaml: &str) -> Result<HashMap<String, String>> {
    if config_yaml.trim().is_empty() {
        return Ok(HashMap::new());
    }
    Ok(wire::yaml::from_str::<ConfigFile>(config_yaml)?.runner.envs)
}

pub fn job_env(config_yaml: &str, config_dir: &Path) -> HashMap<String, String> {
    let Ok(cfg) = wire::yaml::from_str::<ConfigFile>(config_yaml) else {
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

#[must_use]
pub fn sccache_dir<S: std::hash::BuildHasher>(
    env: &HashMap<String, String, S>,
    runner_home: Option<&Path>,
) -> Option<PathBuf> {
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

#[must_use]
pub fn slot_root(runner_home: Option<&Path>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        runner_home.map(|h| h.join(MACOS_SLOT_SUBPATH))
    } else {
        None
    }
}

#[must_use]
pub fn config_dirs(orca_home: Option<&Path>) -> Vec<PathBuf> {
    std::iter::once(PathBuf::from(DEFAULT_CONFIG_DIR))
        .chain(orca_home.map(|h| h.join(MACOS_CONFIG_DIR)))
        .collect()
}

#[derive::orca_struct(
    eq,
    description = "State of the cache directory — the signal that was missing."
)]
#[orca(rename_all = "snake_case")]
pub enum CacheHealth {
    #[orca(description = "Caching is switched off; there is nothing to break.")]
    Disabled,
    #[orca(description = "Present and writable.")]
    Ok,
    #[orca(
        description = "Configured but absent — act_runner will 500 on every cache request and cancel builds that use it, while reporting itself healthy."
    )]
    Missing,
    #[orca(description = "Present but this process cannot write it.")]
    NotWritable,
    #[orca(
        description = "Could not be examined — typically the runner runs as another user whose home orca cannot traverse. Distinct from [`CacheHealth::Missing`] on purpose: \"I cannot look\" and \"it is not there\" are different claims, and reporting the second for the first is a false alarm on a healthy runner."
    )]
    Unknown(String),
}

#[must_use]
pub fn probe_cache(dir: Option<&Path>) -> CacheHealth {
    let Some(dir) = dir else {
        return CacheHealth::Disabled;
    };
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return CacheHealth::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return CacheHealth::Missing,
        Err(e) => return CacheHealth::Unknown(e.to_string()),
    }
    let probe = dir.join(".orca-cache-probe");
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            drop(std::fs::remove_file(&probe));
            CacheHealth::Ok
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => CacheHealth::NotWritable,
        Err(e) => CacheHealth::Unknown(e.to_string()),
    }
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn runner_home() -> Option<PathBuf> {
    let runner = utils::procs::list(&utils::procs::Filter::default())
        .ok()?
        .into_iter()
        .find(|p| p.args.first().is_some_and(|a| a.ends_with("act_runner")))?;
    system::user::home_for_uid(runner.uid).ok()
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub const fn runner_home() -> Option<PathBuf> {
    None
}

inventory::submit! {
    system::policy_scope::MemberClassProbe(|orca_home| {
        is_installed(orca_home).then_some(crate::storage_quota::CI_RUNNER_CLASS)
    })
}

#[must_use]
pub fn is_installed(orca_home: Option<&Path>) -> bool {
    config_dirs(orca_home)
        .iter()
        .any(|d| d.join(".runner").is_file())
}

#[derive::orca_struct(
    verbatim,
    description = "Everything orca can say about this host's runner."
)]
pub struct RunnerHealth {
    pub registration: Registration,
    pub cache: CacheHealth,
    #[orca(
        optional,
        description = "Resolved cache directory, when caching is on."
    )]
    pub cache_dir: Option<String>,
}

pub fn local_runner(config_dir: &Path, runner_home: Option<&Path>) -> Result<Option<RunnerHealth>> {
    let reg_path = config_dir.join(".runner");
    if !reg_path.is_file() {
        return Ok(None);
    }
    let registration = parse_registration(&std::fs::read_to_string(&reg_path)?)?;
    let raw = std::fs::read_to_string(config_dir.join("config.yaml")).unwrap_or_default();
    let dir = cache_dir(&raw, runner_home)?;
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

fn is_cache_disabled(config_yaml: &str) -> bool {
    wire::yaml::from_str::<ConfigFile>(config_yaml).is_ok_and(|c| c.cache.enabled == Some(false))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(r.labels, vec!["ubuntu-latest", "ubuntu-22.04"]);
        assert_eq!(r.id, 7);
        assert_eq!(r.name, "example-runner");
    }

    #[test]
    fn the_registration_token_never_reaches_the_report() {
        let r = parse_registration(RUNNER_JSON).unwrap();
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            !json.contains("SHOULD-NEVER-BE-REPORTED"),
            "a live credential leaked into the health report: {json}"
        );
        assert!(!json.contains("uuid"), "got: {json}");
    }

    #[test]
    fn caching_is_on_unless_it_says_otherwise() {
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
        assert_eq!(probe_cache(Some(tmp.path())), CacheHealth::Ok);
        assert_eq!(probe_cache(None), CacheHealth::Disabled);
    }

    #[test]
    fn the_probe_writes_rather_than_stats() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(probe_cache(Some(tmp.path())), CacheHealth::Ok);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .collect();
        assert!(leftovers.is_empty(), "probe left a file behind");
    }

    #[test]
    fn an_unknown_runner_user_yields_unknown_not_a_false_alarm() {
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
