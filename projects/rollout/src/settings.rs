use anyhow::Result;
use config_source::repo::{self, ConfigRepo, ConfigRepoUpsertArgs};
use contract::ToolCtx;
use contract::api::{Mutation, NoFilter, NoSortKey, Singleton, parse_json};
use contract::channel::Channel;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Resource, ResourceDecl};
use rusqlite::Connection;
use utils::BoxFuture;

const TIMEZONE: &str = "settings.timezone";
const CHANNEL: &str = "settings.channel";
const RELEASE_SOURCES: &str = "settings.release_sources";
const AUTO_UPDATE: &str = "settings.auto_update";
const CONFIG_REPO_ROLE: &str = "super-admin";

#[derive::orca_struct(copy, eq, description = "The forge a release source is served by.")]
pub enum ForgeKind {
    Gitea,
    Github,
    Gitlab,
}

#[derive::orca_struct(eq, description = "Where orca looks for releases, in the order tried.")]
pub struct ReleaseSource {
    pub kind: ForgeKind,
    #[orca(description = "Base URL of the forge's repository.")]
    pub url: String,
}

#[derive::orca_struct(
    description = "The global settings of this mesh, one document. A system or workload can override `timezone` or `channel` on its own record."
)]
pub struct Settings {
    #[orca(
        optional,
        description = "IANA timezone, e.g. `America/Chicago`; `null` is the system's local time."
    )]
    pub timezone: Option<String>,
    pub channel: Channel,
    #[orca(description = "Where releases come from, in the order tried.")]
    pub release_sources: Vec<ReleaseSource>,
    #[orca(description = "Apply updates automatically in each system's maintenance window.")]
    pub auto_update: bool,
    #[orca(
        optional,
        description = "The config repo orca reconciles to; `null` when none is set."
    )]
    pub config_repo: Option<ConfigRepo>,
}

#[derive::orca_struct(
    args,
    description = "The settings fields to set; every omitted field is left as it is."
)]
pub struct SettingsChanges {
    #[arg(long)]
    #[orca(optional, description = "IANA timezone, e.g. `America/Chicago`.")]
    pub timezone: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub channel: Option<Channel>,
    #[arg(long = "release-source", value_parser = parse_json::<ReleaseSource>)]
    #[orca(
        optional,
        description = "The full ordered list of release sources; replaces the current list."
    )]
    pub release_sources: Option<Vec<ReleaseSource>>,
    #[arg(long)]
    #[orca(optional)]
    pub auto_update: Option<bool>,
    #[arg(long, value_parser = parse_json::<ConfigRepoUpsertArgs>)]
    #[orca(
        optional,
        description = "The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system."
    )]
    pub config_repo: Option<ConfigRepoUpsertArgs>,
}

tool_registry::orca_resource!(singleton Settings = "settings", [get, patch]);

impl Resource for Settings {
    type Item = Self;
    type Filter = NoFilter;
    type SortKey = NoSortKey;
    type Key = Singleton;
    type Draft = Singleton;
    type Changes = SettingsChanges;

    fn get(_key: Singleton, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(db::pool::Db::process().read_async(load))
    }

    fn patch(
        _key: Singleton,
        changes: SettingsChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let repo = changes
                .config_repo
                .clone()
                .map(|args| authorize_config_repo(ctx).and_then(|()| config_repo(args)))
                .transpose()?;
            let current = db::pool::Db::process().read_async(load).await?;
            let next = current.clone().with(&changes, repo.clone());
            if ctx.dry_run() {
                let plan = ExecutionPlan::generic(
                    Self::TOOLS.patch.name,
                    serde_json::to_value(&changes)?.into(),
                )
                .detailed("settings would change as listed", current.diff(&next));
                return Ok(Mutation::Plan {
                    plan: Box::new(plan),
                });
            }
            let actor = config_source::tools::actor(ctx);
            let stored = next.clone();
            db::pool::Db::process()
                .write_async(move |conn| save(conn, &stored, repo.as_ref(), &actor))
                .await?;
            if changes.config_repo.is_some() {
                config_source::watcher::nudge();
            }
            Ok(Mutation::Applied { value: next })
        })
    }
}

fn authorize_config_repo(ctx: &ToolCtx) -> Result<()> {
    let allowed = ctx
        .relay_caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, CONFIG_REPO_ROLE));
    if !allowed || !ctx.local_transport() || ctx.relayed() || ctx.peer().is_some() {
        return Err(contract::OrcaError::forbidden(contract::refusal::deny(
            Settings::TOOLS.patch.name,
            "setting the config repo needs `super-admin` on this system",
        ))
        .into());
    }
    Ok(())
}

fn config_repo(args: ConfigRepoUpsertArgs) -> Result<ConfigRepo> {
    ConfigRepo::try_from(args).map_err(|problems| {
        contract::OrcaError::invalid(format!("invalid config repo: {}", problems.join("; ")))
            .with_code("args.invalid")
            .into()
    })
}

impl Settings {
    fn with(mut self, changes: &SettingsChanges, repo: Option<ConfigRepo>) -> Self {
        if let Some(timezone) = &changes.timezone {
            self.timezone = Some(timezone.clone());
        }
        if let Some(channel) = changes.channel {
            self.channel = channel;
        }
        if let Some(sources) = &changes.release_sources {
            self.release_sources.clone_from(sources);
        }
        if let Some(auto_update) = changes.auto_update {
            self.auto_update = auto_update;
        }
        if repo.is_some() {
            self.config_repo = repo;
        }
        self
    }

    fn diff(&self, next: &Self) -> Vec<PlannedChange> {
        let fields = [
            ("timezone", json(&self.timezone), json(&next.timezone)),
            ("channel", json(&self.channel), json(&next.channel)),
            (
                "releaseSources",
                json(&self.release_sources),
                json(&next.release_sources),
            ),
            (
                "autoUpdate",
                json(&self.auto_update),
                json(&next.auto_update),
            ),
            (
                "configRepo",
                json(&self.config_repo),
                json(&next.config_repo),
            ),
        ];
        fields
            .into_iter()
            .filter(|(_, old, new)| old != new)
            .map(|(field, old, new)| {
                PlannedChange::new(format!("settings.{field}"), "set")
                    .with_detail(format!("{old} -> {new}"))
            })
            .collect()
    }
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn stored<T: serde::de::DeserializeOwned>(conn: &Connection, key: &str) -> Result<Option<T>> {
    db::settings::get(conn, key)?
        .map(|raw| {
            serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("the stored setting `{key}` is invalid: {e}"))
        })
        .transpose()
}

fn load(conn: &Connection) -> Result<Settings> {
    Ok(Settings {
        timezone: stored(conn, TIMEZONE)?,
        channel: stored(conn, CHANNEL)?.unwrap_or(Channel::Stable),
        release_sources: stored(conn, RELEASE_SOURCES)?.unwrap_or_default(),
        auto_update: stored(conn, AUTO_UPDATE)?.unwrap_or(false),
        config_repo: repo::load(conn)?,
    })
}

fn save(conn: &Connection, next: &Settings, repo: Option<&ConfigRepo>, actor: &str) -> Result<()> {
    db::settings::set(conn, TIMEZONE, &json(&next.timezone))?;
    db::settings::set(conn, CHANNEL, &json(&next.channel))?;
    db::settings::set(conn, RELEASE_SOURCES, &json(&next.release_sources))?;
    db::settings::set(conn, AUTO_UPDATE, &json(&next.auto_update))?;
    repo.map_or(Ok(()), |repo| repo::replace(conn, repo, actor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(role: Option<&str>, local: bool) -> ToolCtx {
        let config = contract::config::Config::under(std::path::Path::new("/tmp"));
        let mut ctx = ToolCtx::new(std::sync::Arc::new(config));
        ctx.set_verified_caller(role.map(|role| contract::CallerIdentity {
            user_id: "u1".to_owned(),
            username: "u1".to_owned(),
            role: role.to_owned(),
            can_mutate: true,
        }));
        ctx.set_local_transport(local);
        ctx
    }

    #[test]
    fn a_local_super_admin_may_set_the_config_repo() {
        assert!(authorize_config_repo(&ctx(Some("super-admin"), true)).is_ok());
    }

    #[test]
    fn a_remote_super_admin_may_not_set_the_config_repo() {
        assert!(authorize_config_repo(&ctx(Some("super-admin"), false)).is_err());
    }

    #[test]
    fn a_caller_without_a_role_may_not_set_the_config_repo() {
        assert!(authorize_config_repo(&ctx(None, true)).is_err());
    }
}
