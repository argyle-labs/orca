use std::collections::BTreeMap;

use crate::common::RuntimeId;
use crate::kind::Document;
use crate::problem::{LintProblem, ProblemKind};
use crate::system::{Resources, Runs, WorkloadBody};

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "What a plugin's manifest fills in when a placement says nothing: its port, appdata path, mount-slot paths and resources."
)]
#[orca(deny_unknown)]
pub struct PluginDefaults {
    #[orca(optional)]
    pub port: Option<u16>,
    #[orca(optional)]
    pub appdata: Option<String>,
    #[orca(default)]
    pub mounts: BTreeMap<String, String>,
    #[orca(optional)]
    pub resources: Option<Resources>,
}

#[derive::orca_struct(no_schema, partial_eq, verbatim)]
#[orca(transparent)]
pub struct SettingValue(pub toml::Value);

impl utils::schemars::JsonSchema for SettingValue {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SettingValue".into()
    }

    fn json_schema(_g: &mut utils::schemars::SchemaGenerator) -> utils::schemars::Schema {
        utils::schemars::json_schema!({
            "description": "A setting's value, typed by the plugin's schema.",
        })
    }
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "One `[plugin.config]` setting: required before the plugin can run, or an optional override of `default`."
)]
#[orca(deny_unknown)]
pub struct SettingSpec {
    pub name: String,
    #[orca(default)]
    pub required: bool,
    #[orca(optional)]
    pub default: Option<SettingValue>,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "A secret slot's flags: `required` before the plugin can run, `generate` when orca may create it."
)]
#[orca(deny_unknown)]
pub struct SlotFlags {
    #[orca(default)]
    pub required: bool,
    #[orca(default)]
    pub generate: bool,
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "A plugin release's settings schema: its defaults, its settings, the runtimes it supports and its secret slots, each slot keyed by the name a placement's `[secrets]` binds."
)]
#[orca(deny_unknown)]
pub struct PluginSettingsSchema {
    #[orca(optional)]
    pub defaults: Option<PluginDefaults>,
    #[orca(default)]
    pub settings: Vec<SettingSpec>,
    #[orca(default)]
    pub secrets: BTreeMap<String, SlotFlags>,
    #[orca(default)]
    pub runtimes: Vec<RuntimeId>,
}

pub trait RuntimeProviders {
    fn provided_by(&self, plugin: &str) -> Vec<RuntimeId>;
}

pub trait SchemaProvider {
    fn schema(&self, plugin: &str) -> Option<PluginSettingsSchema>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoSchemas;

impl SchemaProvider for NoSchemas {
    fn schema(&self, _plugin: &str) -> Option<PluginSettingsSchema> {
        None
    }
}

pub(crate) const fn placement(document: &Document) -> Option<(&Runs, &WorkloadBody)> {
    if let Document::System(f) = document {
        Some((&f.system.runs, &f.body))
    } else if let Document::Workload(f) = document {
        Some((&f.workload.runs, &f.body))
    } else {
        None
    }
}

pub(crate) fn check(
    file: &str,
    document: &Document,
    schemas: &dyn SchemaProvider,
) -> Vec<LintProblem> {
    let Some((runs, body)) = placement(document) else {
        return Vec::new();
    };
    let Some(schema) = runs
        .plugin
        .as_ref()
        .and_then(|p| schemas.schema(p.as_str()))
    else {
        return Vec::new();
    };
    let problem = |(kind, message)| LintProblem::whole_file(file, kind, message);
    setting_problems(&schema, body)
        .into_iter()
        .chain(secret_problems(&schema, body))
        .chain(restated_defaults(&schema, body))
        .map(problem)
        .collect()
}

type SettingProblem = (ProblemKind, String);

pub(crate) fn unsupported_runtime(schema: &PluginSettingsSchema, kind: &RuntimeId) -> bool {
    !schema.runtimes.is_empty() && !schema.runtimes.contains(kind)
}

fn setting_problems(schema: &PluginSettingsSchema, body: &WorkloadBody) -> Vec<SettingProblem> {
    let config = body
        .plugin
        .as_ref()
        .map(|p| p.config.table().clone())
        .unwrap_or_default();
    let mut found = Vec::new();
    for spec in &schema.settings {
        match config.get(&spec.name) {
            None if spec.required => found.push((
                ProblemKind::Settings,
                format!("required setting `{}` is missing", spec.name),
            )),
            Some(value) if spec.default.as_ref().is_some_and(|d| &d.0 == value) => found.push((
                ProblemKind::RedundantDefault,
                format!("setting `{}` restates the plugin's default", spec.name),
            )),
            None | Some(_) => {}
        }
    }
    found.extend(
        config
            .keys()
            .filter(|key| !schema.settings.iter().any(|s| &s.name == *key))
            .map(|key| {
                (
                    ProblemKind::Settings,
                    format!("setting `{key}` is not in the plugin's schema"),
                )
            }),
    );
    found
}

fn secret_problems(schema: &PluginSettingsSchema, body: &WorkloadBody) -> Vec<SettingProblem> {
    let unbound = schema
        .secrets
        .iter()
        .filter(|(slot, flags)| {
            flags.required && !flags.generate && !body.secrets.contains_key(*slot)
        })
        .map(|(slot, _)| {
            (
                ProblemKind::Settings,
                format!("required secret slot `{slot}` is not bound and cannot be generated"),
            )
        });
    let unknown = body
        .secrets
        .keys()
        .filter(|slot| !schema.secrets.contains_key(*slot))
        .map(|slot| {
            (
                ProblemKind::Settings,
                format!("secret slot `{slot}` is not in the plugin's schema"),
            )
        });
    unbound.chain(unknown).collect()
}

fn restated_defaults(schema: &PluginSettingsSchema, body: &WorkloadBody) -> Vec<SettingProblem> {
    let Some(defaults) = &schema.defaults else {
        return Vec::new();
    };
    let appdata = body.appdata.as_ref().and_then(|a| a.at.as_ref());
    let port = body.manifest_override.as_ref().and_then(|o| o.port);
    [
        ("override.port", port.is_some() && port == defaults.port),
        (
            "appdata.at",
            appdata.is_some() && appdata == defaults.appdata.as_ref(),
        ),
        (
            "resources",
            body.resources.is_some() && body.resources == defaults.resources,
        ),
    ]
    .into_iter()
    .filter(|(_, same)| *same)
    .map(|(key, _)| {
        (
            ProblemKind::RedundantDefault,
            format!("`{key}` restates the plugin's default"),
        )
    })
    .collect()
}
