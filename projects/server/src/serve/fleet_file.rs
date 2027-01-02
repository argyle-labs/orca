use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use contract::config::OrcaEnv;
use fleet_config::doc::{DocName, parse_doc};
use fleet_config::fleet::{FleetFile, SecretsSource};
use secrets::sources::DeclaredSource;
use utils::sync::LockExt as _;

const FLEET_DOCUMENT: &str = "fleet.toml";

struct Parsed {
    commit: String,
    fleet: Option<FleetFile>,
}

static PARSED: Mutex<Option<Parsed>> = Mutex::new(None);

pub(super) fn applied(env: &OrcaEnv) -> Result<Option<FleetFile>> {
    let Some(repo) = config_source::repo::load()? else {
        return Ok(None);
    };
    let db = db::pool::Db::process();
    let Some(commit) = db.read(config_source::store::applied_commit)? else {
        return Ok(None);
    };
    if let Some(parsed) = PARSED.locked().as_ref().filter(|p| p.commit == commit) {
        return Ok(parsed.fleet.clone());
    }
    let git = config_source::sync::open_git(&repo, env)?;
    let document = db.read(|conn| {
        config_source::fleet_docs::find_applied_document(
            conn,
            &git,
            repo.require_signed,
            FLEET_DOCUMENT,
        )
    })?;
    let fleet = document
        .map(|document| parse_doc::<FleetFile>(DocName(FLEET_DOCUMENT), &document.text))
        .transpose()
        .map_err(|e| anyhow!("{FLEET_DOCUMENT}: {e}"))?;
    *PARSED.locked() = Some(Parsed {
        commit,
        fleet: fleet.clone(),
    });
    Ok(fleet)
}

fn declared(source: SecretsSource) -> DeclaredSource {
    DeclaredSource {
        name: source.name.to_string(),
        plugin: source.plugin.to_string(),
        default: source.default.unwrap_or_default(),
        fallback: source.fallback,
    }
}

pub(super) fn declare_secret_sources(env: &OrcaEnv) {
    let env = env.clone();
    secrets::sources::install_catalog(Arc::new(move || {
        Ok(applied(&env)?.map(|fleet| fleet.secrets.source.into_iter().map(declared).collect()))
    }));
}
