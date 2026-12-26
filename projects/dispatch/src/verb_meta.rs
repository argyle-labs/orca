#![expect(
    clippy::disallowed_types,
    reason = "plugin tool schemas are arbitrary JSON Schema documents declared by the plugin"
)]

use contract::Risk;
use plugin_abi::{ToolFlag, ToolRole};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tool_registry::ErasedTool;

use crate::tool_roles::PluginToolPolicy;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    description = "How a verb is gated and what it does, as core enforces it. Every operation in the spec carries these as `x-orca-*` extensions and every catalog entry carries them as fields."
)]
pub struct VerbMeta {
    #[schemars(description = "The least role a caller needs. Higher roles satisfy lower ones.")]
    pub role: ToolRole,
    pub risk: Risk,
    #[schemars(description = "The caller must hold a verified second factor.")]
    pub second_factor: bool,
    #[schemars(
        description = "The verb reads or writes secret material, so its inputs and output must never be echoed or logged."
    )]
    pub sensitive: bool,
    pub effect: VerbEffect,
    pub scope: TargetScope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum VerbEffect {
    #[schemars(description = "The verb only reads.")]
    Reads,
    #[schemars(
        description = "The verb changes state. A mutating verb answers `dryRun: true` with what it would do."
    )]
    Mutates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TargetScope {
    #[schemars(
        description = "The verb runs on any system: name it with `systemId` or `X-Orca-Peer`, or omit both to run it here."
    )]
    AnySystem,
    #[schemars(description = "The verb runs only on the system that receives the call.")]
    LocalOnly,
}

impl VerbEffect {
    const fn of(mutates: bool) -> Self {
        if mutates { Self::Mutates } else { Self::Reads }
    }
}

impl TargetScope {
    const fn of(local_only: bool) -> Self {
        if local_only {
            Self::LocalOnly
        } else {
            Self::AnySystem
        }
    }
}

pub const ROLE_EXTENSION: &str = "x-orca-role";
pub const RISK_EXTENSION: &str = "x-orca-risk";
pub const SECOND_FACTOR_EXTENSION: &str = "x-orca-second-factor";
pub const SENSITIVE_EXTENSION: &str = "x-orca-sensitive";
pub const MUTATES_EXTENSION: &str = "x-orca-mutates";
pub const LOCAL_ONLY_EXTENSION: &str = "x-orca-local-only";

impl VerbMeta {
    #[must_use]
    pub fn of_tool(tool: &dyn ErasedTool) -> Self {
        Self {
            role: role_of(tool.required_role()),
            risk: tool.risk(),
            second_factor: tool.requires_second_factor(),
            sensitive: tool.sensitive(),
            effect: VerbEffect::of(
                tool.execute_gated()
                    || tool.dry_run_aware()
                    || tool.data_mutation()
                    || !verb_shape::is_read_shaped(tool.name()),
            ),
            scope: TargetScope::of(!tool.remote_ok()),
        }
    }

    #[must_use]
    pub fn lookup(name: &str) -> Option<Self> {
        if let Some(tool) = crate::registry::find(name) {
            return Some(Self::of_tool(tool));
        }
        crate::registry::dynamic_tool_defs()
            .iter()
            .filter(|d| d.get("name").and_then(Value::as_str) == Some(name))
            .find_map(|d| PluginVerbDecl::parse(d).ok())
            .map(|decl| decl.meta())
            .or_else(|| {
                crate::unit_surface::unit_policy(name)
                    .map(|(_, mutates)| Self::of_surface(name, mutates))
            })
    }

    #[must_use]
    pub fn secret_args_of(name: &str) -> Vec<String> {
        let schema = crate::registry::find(name).map_or_else(
            || {
                crate::registry::dynamic_tool_defs()
                    .iter()
                    .filter(|d| d.get("name").and_then(Value::as_str) == Some(name))
                    .find_map(|d| PluginVerbDecl::parse(d).ok())
                    .map(|decl| decl.input_schema)
            },
            |tool| Some(tool.input_schema()),
        );
        schema
            .as_ref()
            .and_then(|s| s.get("properties"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(_, p)| p.get(contract::SECRET_EXTENSION) == Some(&Value::Bool(true)))
            .map(|(k, _)| k.clone())
            .collect()
    }

    #[must_use]
    pub fn of_plugin(decl: &PluginVerbDecl) -> Self {
        let policy = PluginToolPolicy::from_flags(decl.role, &decl.flags);
        let mutates = policy.is_execute_gated()
            || policy.is_dry_run_aware()
            || policy.is_data_mutation()
            || !verb_shape::is_read_shaped(&decl.name);
        Self {
            role: role_of(policy.role),
            risk: decl
                .risk
                .unwrap_or(Risk::Low)
                .max(plugin_risk_floor(&decl.name, mutates)),
            second_factor: false,
            sensitive: policy.is_sensitive()
                || tool_registry::carries_secret(&decl.input_schema)
                || decl
                    .output_schema
                    .as_ref()
                    .is_some_and(tool_registry::carries_secret),
            effect: VerbEffect::of(mutates),
            scope: TargetScope::of(policy.is_local_only()),
        }
    }

    #[must_use]
    pub fn of_surface(name: &str, mutates: bool) -> Self {
        Self {
            role: role_of(crate::tool_roles::required_role(name)),
            risk: Risk::derived(!mutates),
            second_factor: crate::tool_roles::requires_fresh_second_factor(name),
            sensitive: false,
            effect: VerbEffect::of(mutates),
            scope: TargetScope::AnySystem,
        }
    }

    #[must_use]
    pub fn openapi_extensions(self) -> Map<String, Value> {
        [
            (ROLE_EXTENSION, Value::from(self.role.as_str())),
            (RISK_EXTENSION, Value::from(self.risk.as_str())),
            (SECOND_FACTOR_EXTENSION, Value::from(self.second_factor)),
            (SENSITIVE_EXTENSION, Value::from(self.sensitive)),
            (MUTATES_EXTENSION, Value::from(self.mutates())),
            (LOCAL_ONLY_EXTENSION, Value::from(self.local_only())),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
    }

    #[must_use]
    pub fn mcp_annotations(self) -> Value {
        serde_json::json!({ "readOnlyHint": !self.mutates() && !self.sensitive })
    }

    #[must_use]
    pub const fn mutates(self) -> bool {
        matches!(self.effect, VerbEffect::Mutates)
    }

    #[must_use]
    pub const fn local_only(self) -> bool {
        matches!(self.scope, TargetScope::LocalOnly)
    }
}

const DESTRUCTIVE_VERBS: &[&str] = &["delete", "destroy", "format", "purge", "wipe", "reset"];

fn plugin_risk_floor(name: &str, mutates: bool) -> Risk {
    let verb = name.rsplit('.').next().unwrap_or(name);
    if DESTRUCTIVE_VERBS.contains(&verb) {
        Risk::High
    } else {
        Risk::derived(!mutates)
    }
}

fn role_of(role: &str) -> ToolRole {
    ToolRole::parse(role).unwrap_or(ToolRole::Admin)
}

#[derive(Clone, Debug, Deserialize)]
pub struct PluginVerbDecl {
    pub name: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "object_schema")]
    pub input_schema: Value,
    #[serde(default)]
    pub output_schema: Option<Value>,
    #[serde(default = "admin_role")]
    pub role: ToolRole,
    #[serde(default)]
    pub risk: Option<Risk>,
    #[serde(default)]
    pub flags: Vec<ToolFlag>,
}

impl PluginVerbDecl {
    pub fn parse(def: &Value) -> Result<Self, String> {
        if def.get("name").and_then(Value::as_str).is_none() {
            return Err(format!("plugin tool def without a name: {def}"));
        }
        Self::deserialize(def).map_err(|e| format!("invalid plugin tool def {def}: {e}"))
    }

    #[must_use]
    pub fn meta(&self) -> VerbMeta {
        VerbMeta::of_plugin(self)
    }

    #[must_use]
    pub fn has(&self, flag: ToolFlag) -> bool {
        self.flags.contains(&flag)
    }
}

fn object_schema() -> Value {
    serde_json::json!({ "type": "object" })
}

const fn admin_role() -> ToolRole {
    ToolRole::Admin
}

pub(crate) fn schema_value<T: JsonSchema>() -> Value {
    strip_meta(schemars::schema_for!(T).into())
}

pub(crate) fn strip_meta(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    v
}

pub(crate) fn mutation_schema<T: JsonSchema>(dry_run_description: &str) -> Value {
    let mut v = schema_value::<T>();
    if let Some(props) = v.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            contract::plan::DRY_RUN_FIELD.into(),
            serde_json::json!({
                "type": "boolean",
                "default": false,
                "description": dry_run_description,
            }),
        );
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decl(def: &Value) -> PluginVerbDecl {
        PluginVerbDecl::parse(def).expect("decl")
    }

    #[test]
    fn a_plugin_read_is_low_risk_and_does_not_mutate() {
        let meta = decl(&json!({
            "name": "gizmo.widget.list",
            "role": "read",
            "flags": ["ungated", "remote_dispatchable"],
        }))
        .meta();
        assert_eq!(
            meta,
            VerbMeta {
                role: ToolRole::Read,
                risk: Risk::Low,
                second_factor: false,
                sensitive: false,
                effect: VerbEffect::Reads,
                scope: TargetScope::AnySystem,
            }
        );
    }

    #[test]
    fn a_plugin_def_without_flags_is_a_gated_local_admin_mutation() {
        let meta = decl(&json!({ "name": "gizmo.widget.delete" })).meta();
        assert_eq!(meta.role, ToolRole::Admin);
        assert!(meta.mutates());
        assert!(meta.local_only());
        assert_eq!(meta.risk, Risk::High);
    }

    #[test]
    fn a_dry_run_aware_plugin_read_role_is_raised_to_admin_as_enforced() {
        let meta = decl(&json!({
            "name": "gizmo.widget.tune",
            "role": "read",
            "flags": ["ungated", "dry_run_aware"],
        }))
        .meta();
        assert_eq!(meta.role, ToolRole::Admin);
        assert!(meta.mutates());
    }

    #[test]
    fn a_declared_risk_and_sensitivity_are_kept() {
        let meta = decl(&json!({
            "name": "gizmo.key.reveal",
            "role": "super-admin",
            "risk": "high",
            "flags": ["ungated", "sensitive"],
        }))
        .meta();
        assert_eq!(meta.risk, Risk::High);
        assert!(meta.sensitive);
        assert_eq!(meta.role, ToolRole::SuperAdmin);
    }

    #[test]
    fn a_plugin_cannot_declare_a_mutation_below_medium() {
        let meta = decl(&json!({ "name": "gizmo.widget.tune", "risk": "low" })).meta();
        assert_eq!(meta.risk, Risk::Medium);
        let read = decl(&json!({ "name": "gizmo.widget.list", "role": "read", "risk": "low", "flags": ["ungated"] })).meta();
        assert_eq!(read.risk, Risk::Low);
    }

    #[test]
    fn a_secret_field_makes_a_plugin_verb_sensitive_and_never_read_only() {
        let meta = decl(&json!({
            "name": "gizmo.key.get",
            "role": "admin",
            "flags": ["ungated"],
            "output_schema": { "properties": { "key": { "type": "string", "x-orca-secret": true } } },
        }))
        .meta();
        assert!(meta.sensitive);
        assert!(!meta.mutates());
        assert_eq!(meta.mcp_annotations()["readOnlyHint"], false);
    }

    #[test]
    fn an_invalid_def_is_refused_with_the_reason() {
        assert!(
            PluginVerbDecl::parse(&json!({ "description": "x" }))
                .unwrap_err()
                .contains("without a name")
        );
        assert!(
            PluginVerbDecl::parse(&json!({ "name": "gizmo.a", "risk": "extreme" }))
                .unwrap_err()
                .contains("invalid plugin tool def")
        );
    }

    #[test]
    fn extensions_carry_every_field() {
        let ext = decl(&json!({ "name": "gizmo.a", "role": "admin", "risk": "high" }))
            .meta()
            .openapi_extensions();
        assert_eq!(ext[ROLE_EXTENSION], "admin");
        assert_eq!(ext[RISK_EXTENSION], "high");
        assert_eq!(ext[MUTATES_EXTENSION], true);
        assert_eq!(ext[LOCAL_ONLY_EXTENSION], true);
        assert_eq!(ext[SECOND_FACTOR_EXTENSION], false);
        assert_eq!(ext[SENSITIVE_EXTENSION], false);
    }
}
