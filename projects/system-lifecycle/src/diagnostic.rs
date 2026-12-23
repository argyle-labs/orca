use anyhow::Result;
use contract::config::Config;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct DoctorEntry {
    pub category: String,
    pub status: String, // "ok" | "warn" | "error"
    pub message: String,
}

fn entry(category: &str, status: &str, message: String) -> DoctorEntry {
    DoctorEntry {
        category: category.into(),
        status: status.into(),
        message,
    }
}

pub(crate) fn collect(cfg: &Config) -> Result<Vec<DoctorEntry>> {
    let mut entries = vec![vault_entry(cfg)];
    entries.extend(agent_entries(cfg));
    entries.push(logs_entry(cfg));
    entries.push(memory_entry(cfg)?);
    entries.push(auth_entry(cfg));
    entries.extend(service_entries());
    entries.extend(ci_runner_entries());
    Ok(entries)
}

fn vault_entry(cfg: &Config) -> DoctorEntry {
    if cfg.app_dir.exists() {
        entry("vault", "ok", format!("vault at {}", cfg.app_dir.display()))
    } else {
        entry(
            "vault",
            "error",
            format!("vault not found at {}", cfg.app_dir.display()),
        )
    }
}

fn agent_entries(cfg: &Config) -> Vec<DoctorEntry> {
    let composed = agents::compose_agents().len();
    let mut entries = vec![entry(
        "agents",
        "ok",
        format!("{composed} agents available via MCP (roster supplied by plugin)"),
    )];
    for profile_dir in agents::resolve::agent_search_dirs(cfg) {
        if !profile_dir.exists() {
            continue;
        }
        let count = std::fs::read_dir(&profile_dir).map_or(0, |rd| {
            rd.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                .count()
        });
        entries.push(entry(
            "agents",
            "ok",
            format!("{count} profile overrides at {}", profile_dir.display()),
        ));
    }
    entries
}

fn logs_entry(cfg: &Config) -> DoctorEntry {
    let logs_dir = cfg.logs_dir();
    if !logs_dir.exists() {
        return entry(
            "logs",
            "error",
            format!("logs dir missing: {}", logs_dir.display()),
        );
    }
    let test = logs_dir.join(".doctor_test");
    match std::fs::write(&test, "test") {
        Ok(()) => {
            drop(std::fs::remove_file(&test));
            entry("logs", "ok", "logs dir writable".into())
        }
        Err(e) => entry("logs", "error", format!("logs dir not writable: {e}")),
    }
}

fn memory_entry(cfg: &Config) -> Result<DoctorEntry> {
    if !cfg.memory_root.exists() {
        return Ok(entry(
            "memory",
            "error",
            format!("memory root missing: {}", cfg.memory_root.display()),
        ));
    }
    let n = std::fs::read_dir(&cfg.memory_root)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .count();
    Ok(entry("memory", "ok", format!("memory root: {n} projects")))
}

fn auth_entry(cfg: &Config) -> DoctorEntry {
    if cfg.anthropic_api_key.is_some() {
        entry("auth", "ok", "anthropic key configured".into())
    } else {
        entry(
            "auth",
            "warn",
            "anthropic key not set (escalation unavailable)".into(),
        )
    }
}

fn service_entries() -> Vec<DoctorEntry> {
    let init = system::supervisor::detect_init();
    match system::supervisor::broken_services(init, &["com.argyle.", "actions.runner."]) {
        Ok(broken) if broken.is_empty() => vec![entry(
            "services",
            "ok",
            "no crashed or failed services reported".to_owned(),
        )],
        Ok(broken) => broken
            .into_iter()
            .map(|svc| {
                entry(
                    "services",
                    "error",
                    format!("{} is {}", svc.name, svc.detail),
                )
            })
            .collect(),
        Err(e) => vec![entry(
            "services",
            "warn",
            format!("could not query the service manager: {e}"),
        )],
    }
}

fn ci_runner_entries() -> Vec<DoctorEntry> {
    let runner_home = system_storage::ci_runner::runner_home();
    let cfg_dir = std::path::Path::new(system_storage::ci_runner::DEFAULT_CONFIG_DIR);
    match system_storage::ci_runner::local_runner(cfg_dir, runner_home.as_deref()) {
        Ok(None) => Vec::new(),
        Ok(Some(h)) => {
            let labels = if h.registration.labels.is_empty() {
                "no labels".to_owned()
            } else {
                h.registration.labels.join(", ")
            };
            let (status, msg) =
                runner_cache_status(&h.cache, h.cache_dir.as_deref().unwrap_or_default());
            vec![
                entry(
                    "ci-runner",
                    "ok",
                    format!("{} serves [{labels}]", h.registration.name),
                ),
                entry("ci-runner", status, msg),
            ]
        }
        Err(e) => vec![entry(
            "ci-runner",
            "warn",
            format!("could not read the runner configuration: {e}"),
        )],
    }
}

fn runner_cache_status(
    cache: &system_storage::ci_runner::CacheHealth,
    cache_dir: &str,
) -> (&'static str, String) {
    use system_storage::ci_runner::CacheHealth;
    match cache {
        CacheHealth::Ok => ("ok", "cache directory is present and writable".to_owned()),
        CacheHealth::Disabled => ("ok", "cache is disabled".to_owned()),
        CacheHealth::Missing => (
            "error",
            format!(
                "cache directory {cache_dir} is MISSING — every cache request will fail \
                 and cancel the build, while the runner reports healthy"
            ),
        ),
        CacheHealth::NotWritable => (
            "error",
            format!("cache directory {cache_dir} is not writable"),
        ),
        CacheHealth::Unknown(why) => ("warn", format!("cache state unknown: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{DevMode, Model, Ports};
    use std::path::PathBuf;

    fn find<'a>(entries: &'a [DoctorEntry], category: &str) -> Vec<&'a DoctorEntry> {
        entries.iter().filter(|e| e.category == category).collect()
    }

    /// Build a Config rooted at `app_dir` / `memory_root`, with no API key.
    fn cfg(app_dir: PathBuf, memory_root: PathBuf, api_key: Option<String>) -> Config {
        Config {
            anthropic_api_key: api_key,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            db_path: app_dir.join("orca.db"),
            app_dir,
            memory_root,
            ports: Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: DevMode::Off,
        }
    }

    #[test]
    fn doctor_entry_serde_roundtrips() {
        let e = DoctorEntry {
            category: "vault".into(),
            status: "ok".into(),
            message: "hi".into(),
        };
        let json = serde_json::to_string(&e).unwrap();
        let back: DoctorEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.category, "vault");
        assert_eq!(back.status, "ok");
        assert_eq!(back.message, "hi");
    }

    #[test]
    fn missing_vault_and_memory_and_logs_are_errors() {
        let tmp = tempfile::tempdir().unwrap();
        // app_dir does NOT exist (subdir under tmp that we never create), and
        // memory_root missing too.
        let app = tmp.path().join("no-vault");
        let mem = tmp.path().join("no-memory");
        let entries = collect(&cfg(app, mem, None)).unwrap();

        let vault = find(&entries, "vault");
        assert_eq!(vault.len(), 1);
        assert_eq!(vault[0].status, "error");
        assert!(vault[0].message.contains("vault not found"));

        // logs_dir is app_dir/logs/sessions — absent because app_dir is absent.
        let logs = find(&entries, "logs");
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status, "error");
        assert!(logs[0].message.contains("logs dir missing"));

        let memory = find(&entries, "memory");
        assert_eq!(memory.len(), 1);
        assert_eq!(memory[0].status, "error");
        assert!(memory[0].message.contains("memory root missing"));
    }

    #[test]
    fn present_vault_logs_memory_are_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(app.join("logs/sessions")).unwrap();
        let mem = tmp.path().join("memory");
        std::fs::create_dir_all(mem.join("proj-a")).unwrap();
        std::fs::create_dir_all(mem.join("proj-b")).unwrap();

        let entries = collect(&cfg(app, mem, None)).unwrap();

        let vault = find(&entries, "vault");
        assert_eq!(vault[0].status, "ok");
        assert!(vault[0].message.contains("vault at"));

        let logs = find(&entries, "logs");
        assert_eq!(logs[0].status, "ok");
        assert_eq!(logs[0].message, "logs dir writable");

        let memory = find(&entries, "memory");
        assert_eq!(memory[0].status, "ok");
        assert!(memory[0].message.contains("2 projects"));
    }

    #[test]
    fn agents_entry_present_and_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(&app).unwrap();
        let entries = collect(&cfg(app, tmp.path().join("m"), None)).unwrap();

        // Core embeds no roster; the entry reports the composed count and notes
        // the roster is supplied by the external plugin.
        let agents_entry = find(&entries, "agents")
            .into_iter()
            .find(|e| e.message.contains("agents available via MCP"));
        assert!(agents_entry.is_some());
        assert_eq!(agents_entry.unwrap().status, "ok");
    }

    #[test]
    fn auth_warn_when_key_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(&app).unwrap();
        let entries = collect(&cfg(app, tmp.path().join("m"), None)).unwrap();
        let auth = find(&entries, "auth");
        assert_eq!(auth.len(), 1);
        assert_eq!(auth[0].status, "warn");
        assert!(auth[0].message.contains("not set"));
    }

    #[test]
    fn auth_ok_when_key_present() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(&app).unwrap();
        let entries = collect(&cfg(app, tmp.path().join("m"), Some("sk-x".into()))).unwrap();
        let auth = find(&entries, "auth");
        assert_eq!(auth[0].status, "ok");
        assert_eq!(auth[0].message, "anthropic key configured");
    }

    #[test]
    fn the_service_check_always_reports_something() {
        // The point of the category is that silence is never the answer: on any
        // host it says ok, names what is broken, or says it could not look.
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(&app).unwrap();
        let entries = collect(&cfg(app, tmp.path().join("m"), None)).unwrap();
        let services = find(&entries, "services");
        assert!(!services.is_empty(), "no services entry emitted");
        for e in &services {
            assert!(
                matches!(e.status.as_str(), "ok" | "warn" | "error"),
                "unexpected status: {}",
                e.status
            );
            assert!(!e.message.is_empty());
        }
    }

    #[test]
    fn memory_root_counts_only_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("vault");
        std::fs::create_dir_all(&app).unwrap();
        let mem = tmp.path().join("memory");
        std::fs::create_dir_all(mem.join("only-dir")).unwrap();
        std::fs::write(mem.join("loose-file.md"), "x").unwrap();

        let entries = collect(&cfg(app, mem, None)).unwrap();
        let memory = find(&entries, "memory");
        assert!(memory[0].message.contains("1 projects"));
    }
}
