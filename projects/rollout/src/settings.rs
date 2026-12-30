use anyhow::Result;
use config_source::repo::{self, ConfigRepo, ConfigRepoUpsertArgs};
use contract::ToolCtx;
use contract::api::{Mutation, NoFilter, NoSortKey, Singleton, parse_json};
use contract::channel::Channel;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Resource, ResourceDecl};
use rusqlite::Connection;
use std::io::Read;
use std::path::PathBuf;
use system::release_source::{self, ReleaseSource};
use utils::BoxFuture;

const TIMEZONE: &str = "settings.timezone";
const CHANNEL: &str = "settings.channel";
const AUTO_UPDATE: &str = "settings.auto_update";
const CONFIG_REPO_ROLE: &str = "super-admin";
const SYSTEM_ZONEINFO: &str = "/usr/share/zoneinfo";
const TZIF_MAGIC: &[u8; 4] = b"TZif";

pub trait TimezoneCatalog {
    fn knows(&self, name: &str) -> bool;
}

#[derive(Debug, Clone)]
pub struct Zoneinfo {
    root: PathBuf,
}

impl Default for Zoneinfo {
    fn default() -> Self {
        Self {
            root: PathBuf::from(SYSTEM_ZONEINFO),
        }
    }
}

impl TimezoneCatalog for Zoneinfo {
    fn knows(&self, name: &str) -> bool {
        let well_formed = !name.is_empty()
            && name
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        let mut magic = [0_u8; 4];
        well_formed
            && std::fs::File::open(self.root.join(name))
                .and_then(|mut file| file.read_exact(&mut magic))
                .is_ok_and(|()| &magic == TZIF_MAGIC)
    }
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
    default,
    description = "The settings fields to set; every omitted field is left as it is."
)]
pub struct SettingsChanges {
    #[arg(long)]
    #[orca(optional, description = "IANA timezone, e.g. `America/Chicago`.")]
    pub timezone: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub channel: Option<Channel>,
    #[arg(long = "release-source", value_name = "SOURCE")]
    #[orca(
        optional,
        description = "The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list."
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
            validate(&changes, &Zoneinfo::default())?;
            let repo = changes
                .config_repo
                .clone()
                .map(|args| authorize_config_repo(ctx).and_then(|()| config_repo(args)))
                .transpose()?;
            if ctx.dry_run() {
                let current = db::pool::Db::process().read_async(load).await?;
                let next = current.clone().with(&changes, repo);
                let plan = ExecutionPlan::generic(
                    Self::TOOLS.patch.name,
                    serde_json::to_value(&changes)?.into(),
                )
                .detailed("settings would change as listed", current.diff(&next));
                return Ok(Mutation::Plan {
                    plan: Box::new(plan),
                });
            }
            let nudge = changes.config_repo.is_some();
            let next = apply(changes, repo, config_source::tools::actor(ctx)).await?;
            if nudge {
                config_source::watcher::nudge();
            }
            Ok(Mutation::Applied { value: next })
        })
    }
}

async fn apply(
    changes: SettingsChanges,
    repo: Option<ConfigRepo>,
    actor: String,
) -> Result<Settings> {
    db::pool::Db::process()
        .write_async(move |conn| {
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let next = load(&tx)?.with(&changes, repo.clone());
            save(&tx, &next, repo.as_ref(), &actor)?;
            tx.commit()?;
            Ok(next)
        })
        .await
}

fn validate(changes: &SettingsChanges, zones: &dyn TimezoneCatalog) -> Result<()> {
    if let Some(timezone) = changes.timezone.as_deref().filter(|tz| !zones.knows(tz)) {
        return Err(invalid_field(
            "timezone",
            format!("`{timezone}` is not an IANA timezone"),
        ));
    }
    let Some(sources) = &changes.release_sources else {
        return Ok(());
    };
    if sources.is_empty() {
        return Err(invalid_field(
            "releaseSources",
            "give at least one release source",
        ));
    }
    sources.iter().enumerate().try_for_each(|(index, source)| {
        source
            .validate()
            .map_err(|problem| invalid_field(format!("releaseSources[{index}]"), problem))
    })
}

fn invalid_field(field: impl Into<String>, problem: impl Into<String>) -> anyhow::Error {
    contract::OrcaError::invalid(problem)
        .with_code("args.invalid")
        .with_field(field)
        .into()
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
        invalid_field(
            "configRepo",
            format!("invalid config repo: {}", problems.join("; ")),
        )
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
        release_sources: release_source::load(conn)?,
        auto_update: stored(conn, AUTO_UPDATE)?.unwrap_or(false),
        config_repo: repo::load(conn)?,
    })
}

fn save(conn: &Connection, next: &Settings, repo: Option<&ConfigRepo>, actor: &str) -> Result<()> {
    db::settings::set(conn, TIMEZONE, &json(&next.timezone))?;
    db::settings::set(conn, CHANNEL, &json(&next.channel))?;
    release_source::store(conn, next.release_sources.clone())?;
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

    struct Known(&'static str);

    impl TimezoneCatalog for Known {
        fn knows(&self, name: &str) -> bool {
            name == self.0
        }
    }

    fn field_of(error: &anyhow::Error) -> Option<String> {
        error
            .downcast_ref::<contract::OrcaError>()
            .filter(|e| e.code.as_deref() == Some("args.invalid"))
            .and_then(|e| e.field.clone())
    }

    #[test]
    fn an_unknown_timezone_is_refused_at_its_field() {
        let changes = SettingsChanges {
            timezone: Some("Mars/Olympus".to_owned()),
            ..SettingsChanges::default()
        };
        let error = validate(&changes, &Known("America/Chicago")).unwrap_err();
        assert_eq!(field_of(&error).as_deref(), Some("timezone"));
        let known = SettingsChanges {
            timezone: Some("America/Chicago".to_owned()),
            ..SettingsChanges::default()
        };
        assert!(validate(&known, &Known("America/Chicago")).is_ok());
    }

    #[test]
    fn a_non_http_release_source_is_refused_at_its_index() {
        let changes = SettingsChanges {
            release_sources: Some(vec![
                ReleaseSource::Github("https://api.github.com/repos/o/r".to_owned()),
                ReleaseSource::Gitea("ftp://g.test/api/v1/repos/o/r".to_owned()),
            ]),
            ..SettingsChanges::default()
        };
        let error = validate(&changes, &Known("UTC")).unwrap_err();
        assert_eq!(field_of(&error).as_deref(), Some("releaseSources[1]"));
    }

    #[test]
    fn zoneinfo_knows_only_tzif_files_under_its_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(tmp.path().join("Europe")).expect("dir");
        std::fs::write(tmp.path().join("Europe/Oslo"), b"TZif2rest").expect("zone");
        std::fs::write(tmp.path().join("zone.tab"), b"# table").expect("tab");
        let zones = Zoneinfo {
            root: tmp.path().to_path_buf(),
        };
        assert!(zones.knows("Europe/Oslo"));
        assert!(!zones.knows("zone.tab"));
        assert!(!zones.knows("Europe/../Europe/Oslo"));
        assert!(!zones.knows("Europe"));
        assert!(!zones.knows(""));
    }

    #[tokio::test]
    async fn concurrent_patches_to_different_fields_both_survive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            let channel = SettingsChanges {
                channel: Some(Channel::Beta),
                ..SettingsChanges::default()
            };
            let auto_update = SettingsChanges {
                auto_update: Some(true),
                ..SettingsChanges::default()
            };
            let (first, second) = tokio::join!(
                apply(channel, None, "a".to_owned()),
                apply(auto_update, None, "b".to_owned()),
            );
            first.expect("channel patch");
            second.expect("auto-update patch");
            let settings = db::pool::Db::process().read_async(load).await.unwrap();
            assert!(matches!(settings.channel, Channel::Beta));
            assert!(settings.auto_update);
        })
        .await;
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
