use std::collections::BTreeMap;

use crate::common::{PluginConfig, ReleaseChannel, Repo, RouteAddress, SecretRefDecl, Slug};

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct App {
    pub name: Slug,
    pub plugin: Slug,
    pub repo: Repo,
    #[orca(optional)]
    pub channel: Option<ReleaseChannel>,
    pub environments: Vec<String>,
    #[orca(optional)]
    pub max_workloads: Option<u32>,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "`apps/<app>/app.toml`: an app that ships its own plugin, and the only environments it may have."
)]
#[orca(deny_unknown)]
pub struct AppFile {
    pub app: App,
}

#[orca_macros::object(
    partial_eq,
    rename_all = "snake_case",
    description = "Where an environment deploys: a deploy provider plugin and its own settings, typed by that provider's schema."
)]
pub struct EnvironmentTarget {
    pub provider: Slug,
    #[orca(flatten)]
    pub settings: PluginConfig,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct EnvironmentPolicy {
    #[orca(default)]
    pub never_on: Vec<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct DataMirror {
    pub from: String,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct DatabaseSource {
    pub workload: String,
    pub backup: String,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct MediaSource {
    pub dataset: String,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "The data an environment owns: its database and the backup that seeds copies, its media dataset, and the cron schedule environments mirroring it refresh on."
)]
#[orca(deny_unknown)]
pub struct OwnedData {
    #[orca(optional)]
    pub database: Option<DatabaseSource>,
    #[orca(optional)]
    pub media: Option<MediaSource>,
    #[orca(optional)]
    pub refresh: Option<String>,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "An environment's data: `{ from = \"<env>\" }` mirrors another environment's data, or a table declares the data it owns."
)]
#[orca(untagged)]
pub enum EnvironmentData {
    Mirror(DataMirror),
    Owned(OwnedData),
}

#[orca_macros::object(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Environment {
    pub name: Slug,
    pub target: EnvironmentTarget,
    #[orca(optional)]
    pub version: Option<String>,
    #[orca(optional)]
    pub auto_update: Option<bool>,
    #[orca(default)]
    pub route: Vec<RouteAddress>,
    #[orca(default)]
    pub secrets: BTreeMap<String, SecretRefDecl>,
    #[orca(optional)]
    pub policy: Option<EnvironmentPolicy>,
    #[orca(optional)]
    pub data: Option<EnvironmentData>,
}

#[orca_macros::object(
    partial_eq,
    rename_all = "snake_case",
    description = "`apps/<app>/environments/<name>.toml`: one environment of an app."
)]
#[orca(deny_unknown)]
pub struct EnvironmentFile {
    pub environment: Environment,
}
