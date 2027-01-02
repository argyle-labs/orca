use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Mutation, NoFilter, NoSortKey, Singleton};
use contract::resource::{NoStore, Resource, ResourceDecl};
use utils::BoxFuture;

#[orca::object(
    description = "The isolated dev overlay on this system: a daemon built from a working checkout on its own home and port, beside the untouched prod daemon.",
    resource = "dev",
    view(nav = false),
    singleton,
    verbs(get, patch)
)]
pub struct DevInstance {
    pub running: bool,
    #[orca(optional)]
    pub checkout: Option<String>,
    #[orca(optional, description = "The `ORCA_HOME` that drives the overlay.")]
    pub dev_home: Option<String>,
    #[orca(
        optional,
        description = "The `ORCA_HTTP_PORT` that drives the overlay."
    )]
    pub http_port: Option<u16>,
    #[orca(optional)]
    pub pid: Option<u32>,
    #[orca(optional)]
    pub git_rev: Option<String>,
    #[orca(optional)]
    pub dirty: Option<bool>,
}

#[orca::object(
    args,
    default,
    description = "The dev overlay changes to make; every omitted field is left as it is."
)]
pub struct DevChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "`true` brings the overlay up from `path`; `false` stops it."
    )]
    pub enabled: Option<bool>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The working-checkout repo root; the git toplevel of the daemon's cwd when omitted."
    )]
    pub path: Option<std::path::PathBuf>,
    #[arg(long)]
    #[orca(
        default,
        description = "With `enabled: false`, also remove the dev home."
    )]
    pub purge: bool,
    #[arg(long)]
    #[orca(default, description = "`git pull --ff-only` the cloned dev repo.")]
    pub sync: bool,
}

fn env() -> contract::config::OrcaEnv {
    db::startup::shared_config()
        .map(|config| config.env.clone())
        .unwrap_or_default()
}

async fn status() -> Result<DevInstance> {
    let s = tokio::task::spawn_blocking(|| dev::mode::cmd_dev_overlay_status(&env())).await??;
    Ok(DevInstance {
        running: s.running,
        checkout: s.checkout,
        dev_home: s.dev_home,
        http_port: s.http_port,
        pid: s.pid,
        git_rev: s.git_rev,
        dirty: s.dirty,
    })
}

fn apply(changes: &DevChanges) -> Result<()> {
    let env = env();
    match changes.enabled {
        Some(true) => drop(dev::mode::cmd_dev_overlay_enable(
            &env,
            changes.path.as_deref(),
        )?),
        Some(false) => drop(dev::mode::cmd_dev_overlay_disable(&env, changes.purge)?),
        None => {}
    }
    if changes.sync {
        let synced = dev::mode::cmd_dev_sync(&env)?;
        tracing::info!(commits = synced.commits_pulled, "dev repo synced");
    }
    Ok(())
}

impl Resource for DevInstance {
    type Item = Self;
    type Filter = NoFilter;
    type SortKey = NoSortKey;
    type Store = NoStore;
    type Key = Singleton;
    type Draft = Singleton;
    type Changes = DevChanges;
    const READ_ROLE: &'static str = "super-admin";
    const WRITE_ROLE: &'static str = "super-admin";

    fn get(_key: Singleton, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(status())
    }

    fn patch(
        _key: Singleton,
        changes: DevChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    "local",
                    format!("the dev overlay would change: {changes:?}"),
                    "patch",
                ));
            }
            tokio::task::spawn_blocking(move || apply(&changes)).await??;
            Ok(Mutation::Applied {
                value: status().await?,
            })
        })
    }
}
