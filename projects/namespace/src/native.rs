use crate::manager::NamespaceManager;
use crate::{NamespaceDetail, NamespaceMutationResult, NamespaceSummary};
use anyhow::{Context, Result, anyhow};
use contract::config::{Config, LOCAL_USER};

fn user_id() -> String {
    LOCAL_USER.to_owned()
}

fn open(cfg: &Config) -> Result<(rusqlite::Connection, NamespaceManager)> {
    let conn = db::open(&cfg.db_path).context("open orca.db")?;
    let mgr = NamespaceManager::from_config(cfg);
    Ok((conn, mgr))
}

fn summary(p: &crate::manager::Namespace, active_id: Option<&str>) -> NamespaceSummary {
    NamespaceSummary {
        id: p.id.clone(),
        name: p.name.clone(),
        owner_user_id: p.owner_user_id.clone(),
        is_active: active_id == Some(p.id.as_str()),
    }
}

pub(crate) fn list(cfg: &Config) -> Result<Vec<NamespaceSummary>> {
    let (conn, mgr) = open(cfg)?;
    let me = user_id();
    let namespaces = mgr.list_for_user(&conn, &me)?;
    let active = crate::profiles::get_active(&conn, &me).ok().flatten();
    let mut summaries: Vec<NamespaceSummary> = namespaces
        .iter()
        .map(|p| summary(p, active.as_deref()))
        .collect();
    summaries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(summaries)
}

pub(crate) fn show(cfg: &Config, spec: Option<&str>) -> Result<NamespaceDetail> {
    let (conn, mgr) = open(cfg)?;
    let me = user_id();
    let p = match spec {
        Some(s) => mgr
            .resolve_spec(&conn, &me, s)?
            .ok_or_else(|| anyhow!("namespace not found: {s}"))?,
        None => mgr
            .resolve_active(&conn, &me)?
            .ok_or_else(|| anyhow!("no active namespace"))?,
    };
    let access = mgr.access(&conn, &p.id, &me)?;
    Ok(NamespaceDetail {
        id: p.id,
        name: p.name,
        owner_user_id: p.owner_user_id,
        description: p.description,
        root: p.root.display().to_string(),
        access: format!("{access:?}").to_lowercase(),
    })
}

pub(crate) fn create(
    cfg: &Config,
    name: &str,
    description: Option<&str>,
) -> Result<NamespaceDetail> {
    let (conn, mgr) = open(cfg)?;
    let me = user_id();
    let p = mgr.create(&conn, &me, name, description)?;
    Ok(NamespaceDetail {
        id: p.id,
        name: p.name,
        owner_user_id: p.owner_user_id,
        description: p.description,
        root: p.root.display().to_string(),
        access: "owner".into(),
    })
}

pub(crate) fn delete(cfg: &Config, spec: &str) -> Result<NamespaceMutationResult> {
    let (conn, mgr) = open(cfg)?;
    let me = user_id();
    let p = mgr
        .resolve_spec(&conn, &me, spec)?
        .ok_or_else(|| anyhow!("namespace not found: {spec}"))?;
    mgr.delete(&conn, &p.id, &me)?;
    Ok(NamespaceMutationResult {
        id: p.id,
        name: p.name,
        changed: true,
    })
}

pub(crate) fn use_namespace(cfg: &Config, spec: &str) -> Result<NamespaceMutationResult> {
    let (conn, mgr) = open(cfg)?;
    let me = user_id();
    let p = mgr
        .resolve_spec(&conn, &me, spec)?
        .ok_or_else(|| anyhow!("namespace not found: {spec}"))?;
    mgr.set_active(&conn, &me, &p.id)?;
    Ok(NamespaceMutationResult {
        id: p.id,
        name: p.name,
        changed: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{DevMode, Ports};
    use std::path::PathBuf;

    fn err_str<T>(r: Result<T>) -> String {
        match r {
            Ok(_) => panic!("expected an error, got Ok"),
            Err(e) => e.to_string(),
        }
    }

    fn test_cfg() -> (Config, tempfile::TempDir) {
        use contract::config::Model;
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: tmp.path().to_path_buf(),
            memory_root: tmp.path().to_path_buf(),
            db_path: tmp.path().join("orca.db"),
            ports: Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: DevMode::Off,
        };
        (cfg, tmp)
    }

    #[test]
    fn create_then_show_and_list_roundtrip() {
        let (cfg, _tmp) = test_cfg();
        let detail = create(&cfg, "homelab", Some("home stuff")).unwrap();
        assert_eq!(detail.name, "homelab");
        assert_eq!(detail.owner_user_id, LOCAL_USER);
        assert_eq!(detail.access, "owner");
        assert_eq!(detail.description.as_deref(), Some("home stuff"));

        let shown = show(&cfg, Some("homelab")).unwrap();
        assert_eq!(shown.id, detail.id);
        assert_eq!(shown.access, "owner");

        let listed = list(&cfg).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, detail.id);
        assert_eq!(listed[0].owner_user_id, LOCAL_USER);
        assert!(!listed[0].is_active);
    }

    #[test]
    fn list_is_empty_on_fresh_store() {
        let (cfg, _tmp) = test_cfg();
        let listed = list(&cfg).unwrap();
        assert!(listed.is_empty());
    }

    #[test]
    fn list_sorts_by_id() {
        let (cfg, _tmp) = test_cfg();
        create(&cfg, "alpha", None).unwrap();
        create(&cfg, "bravo", None).unwrap();
        create(&cfg, "charlie", None).unwrap();
        let listed = list(&cfg).unwrap();
        assert_eq!(listed.len(), 3);
        let mut ids: Vec<String> = listed.iter().map(|s| s.id.clone()).collect();
        let sorted = {
            let mut c = ids.clone();
            c.sort();
            c
        };
        assert_eq!(ids, sorted);
        ids.dedup();
        assert_eq!(ids.len(), 3, "ids must be unique");
    }

    #[test]
    fn show_without_active_errors() {
        let (cfg, _tmp) = test_cfg();
        let err = err_str(show(&cfg, None));
        assert!(err.contains("no active namespace"), "{err}");
    }

    #[test]
    fn show_none_falls_back_to_first_accessible() {
        let (cfg, _tmp) = test_cfg();
        let d = create(&cfg, "homelab", None).unwrap();
        let shown = show(&cfg, None).unwrap();
        assert_eq!(shown.id, d.id);
    }

    #[test]
    fn show_unknown_spec_errors() {
        let (cfg, _tmp) = test_cfg();
        let err = err_str(show(&cfg, Some("ghost")));
        assert!(err.contains("namespace not found: ghost"), "{err}");
    }

    #[test]
    fn use_namespace_sets_active_and_show_none_resolves_it() {
        let (cfg, _tmp) = test_cfg();
        let d = create(&cfg, "homelab", None).unwrap();
        let res = use_namespace(&cfg, "homelab").unwrap();
        assert!(res.changed);
        assert_eq!(res.id, d.id);

        let listed = list(&cfg).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_active);

        let shown = show(&cfg, None).unwrap();
        assert_eq!(shown.id, d.id);
    }

    #[test]
    fn use_unknown_spec_errors() {
        let (cfg, _tmp) = test_cfg();
        let err = err_str(use_namespace(&cfg, "ghost"));
        assert!(err.contains("namespace not found: ghost"), "{err}");
    }

    #[test]
    fn delete_removes_row_and_content() {
        let (cfg, _tmp) = test_cfg();
        let d = create(&cfg, "homelab", None).unwrap();
        let root = PathBuf::from(&d.root);
        assert!(root.exists());

        let res = delete(&cfg, "homelab").unwrap();
        assert!(res.changed);
        assert_eq!(res.id, d.id);
        assert_eq!(res.name, "homelab");
        assert!(!root.exists());

        assert!(list(&cfg).unwrap().is_empty());
        let err = err_str(show(&cfg, Some("homelab")));
        assert!(err.contains("namespace not found"), "{err}");
    }

    #[test]
    fn delete_unknown_spec_errors() {
        let (cfg, _tmp) = test_cfg();
        let err = err_str(delete(&cfg, "ghost"));
        assert!(err.contains("namespace not found: ghost"), "{err}");
    }
}
