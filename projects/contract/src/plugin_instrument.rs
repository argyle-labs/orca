use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::{LazyLock, PoisonError, RwLock};

pub const INSTRUMENT_ENV: &str = "ORCA_PLUGIN_INSTRUMENT";

pub const MALLOC_CONF_ENV: &str = "_RJEM_MALLOC_CONF";

const LG_PROF_SAMPLE: u32 = 19;

static ENABLED: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

pub fn set_enabled(plugin: &str, on: bool) -> bool {
    let mut g = ENABLED.write().unwrap_or_else(PoisonError::into_inner);
    let was = g.contains(plugin);
    if on {
        g.insert(plugin.to_owned());
    } else {
        g.remove(plugin);
    }
    was
}

pub fn is_enabled(plugin: &str) -> bool {
    ENABLED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(plugin)
}

pub fn enabled_plugins() -> Vec<String> {
    let mut v: Vec<String> = ENABLED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .collect();
    v.sort();
    v
}

pub fn prof_dir(plugin: &str) -> Option<std::path::PathBuf> {
    let dir = crate::config::state_dir()
        .ok()?
        .join(crate::config::APP_LOGS_SUBDIR)
        .join("jeprof")
        .join(plugin);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::debug!(?dir, error = %e, "could not create plugin prof dir");
    }
    Some(dir)
}

#[must_use]
pub fn env_for(plugin: &str) -> Vec<(String, String)> {
    if !is_enabled(plugin) {
        return Vec::new();
    }
    let mut out = vec![(INSTRUMENT_ENV.to_owned(), "1".to_owned())];
    let mut malloc_conf = format!("prof:true,prof_active:true,lg_prof_sample:{LG_PROF_SAMPLE}");
    if let Some(dir) = prof_dir(plugin) {
        _ = write!(malloc_conf, ",prof_prefix:{}/jeprof", dir.display());
    }
    out.push((MALLOC_CONF_ENV.to_owned(), malloc_conf));
    out
}

#[must_use]
pub fn jeprof_recipe(plugin: &str, exe: &str) -> String {
    let dir = prof_dir(plugin).map_or_else(
        || format!("<state_dir>/logs/jeprof/{plugin}"),
        |p| p.display().to_string(),
    );
    format!(
        "Heap dumps for '{plugin}' land in {dir}/ as jeprof.*.heap.\n\
         Inspect the latest:   jeprof --text {exe} {dir}/jeprof.<pid>.<seq>.heap\n\
         Diff two dumps:       jeprof --base {dir}/jeprof.<early>.heap {exe} {dir}/jeprof.<late>.heap\n\
         (a growing delta between two dumps localizes the leak by call site.)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_plugin_gets_empty_env() {
        set_enabled("t-disabled", false);
        assert!(env_for("t-disabled").is_empty());
        assert!(!is_enabled("t-disabled"));
    }

    #[test]
    fn enabled_plugin_gets_instrument_and_malloc_conf() {
        set_enabled("t-enabled", true);
        assert!(is_enabled("t-enabled"));
        let env = env_for("t-enabled");
        let marker = env.iter().find(|(k, _)| k == INSTRUMENT_ENV);
        assert_eq!(marker.map(|(_, v)| v.as_str()), Some("1"));
        let mc = env
            .iter()
            .find(|(k, _)| k == MALLOC_CONF_ENV)
            .expect("jemalloc config present");
        assert_eq!(mc.0, "_RJEM_MALLOC_CONF");
        assert!(mc.1.contains("prof:true"), "{}", mc.1);
        assert!(mc.1.contains("lg_prof_sample:19"), "{}", mc.1);
        set_enabled("t-enabled", false);
    }

    #[test]
    fn set_enabled_reports_previous_and_toggles() {
        set_enabled("t-toggle", false);
        assert!(!set_enabled("t-toggle", true), "was disabled");
        assert!(set_enabled("t-toggle", false), "was enabled");
        assert!(!is_enabled("t-toggle"));
    }

    #[test]
    fn jeprof_recipe_names_binary_and_dir() {
        let r = jeprof_recipe("demo", "/opt/plugins/demo");
        assert!(r.contains("/opt/plugins/demo"));
        assert!(r.contains("--base"));
    }
}
