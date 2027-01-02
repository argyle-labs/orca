#![expect(
    clippy::disallowed_types,
    reason = "type-erased tool dispatch carries args and results as JSON across the registry boundary"
)]

use anyhow::Result;
use futures::future::BoxFuture;
use serde_json::Value;
use std::marker::PhantomData;
use utils::sync::LockExt;

use contract::{OrcaTool, ToolCtx};

fn parse_args<T: OrcaTool>(mut args: Value, ctx: &ToolCtx) -> Result<T::Args> {
    let accepted = accepted_keys::<T>();
    reject_unknown_keys(T::NAME, &args, &accepted)
        .and_then(|()| {
            strip_undeclared_switches(&mut args, &accepted);
            parse_named_args(T::NAME, args)
        })
        .map_err(|e| with_refusal_hint(e, ctx))
}

fn strip_undeclared_switches(args: &mut Value, accepted: &AcceptedKeys) {
    let (Some(accepted), Some(obj)) = (accepted, args.as_object_mut()) else {
        return;
    };
    if !accepted.contains(&canonical_key(contract::plan::DRY_RUN_FIELD)) {
        obj.remove(contract::plan::DRY_RUN_FIELD);
    }
}

type AcceptedKeys = Option<std::collections::HashSet<String>>;

fn accepted_keys<T: OrcaTool>() -> std::sync::Arc<AcceptedKeys> {
    static CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<&'static str, std::sync::Arc<AcceptedKeys>>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut cache = CACHE.locked();
    std::sync::Arc::clone(cache.entry(T::NAME).or_insert_with(|| {
        let schema = schemars::schema_for!(T::Args).to_value();
        let mut keys = std::collections::HashSet::new();
        std::sync::Arc::new(collect_keys(&schema, &schema, &mut keys).then_some(keys))
    }))
}

fn collect_keys(root: &Value, node: &Value, keys: &mut std::collections::HashSet<String>) -> bool {
    let Some(obj) = node.as_object() else {
        return node == &Value::Bool(false);
    };
    if let Some(target) = obj.get("$ref").and_then(Value::as_str) {
        let resolved = target.strip_prefix('#').and_then(|ptr| root.pointer(ptr));
        if !resolved.is_some_and(|r| collect_keys(root, r, keys)) {
            return false;
        }
    }
    let closed = match obj.get("additionalProperties") {
        None => false,
        Some(Value::Bool(false)) => true,
        Some(_) => return false,
    };
    let properties = obj.get("properties").and_then(Value::as_object);
    if let Some(props) = properties {
        keys.extend(props.keys().map(|k| canonical_key(k)));
    }
    let mut constrained = closed || obj.contains_key("$ref") || properties.is_some();
    for combinator in ["allOf", "anyOf", "oneOf"] {
        if let Some(variants) = obj.get(combinator).and_then(Value::as_array) {
            for variant in variants {
                if !collect_keys(root, variant, keys) {
                    return false;
                }
            }
            constrained = true;
        }
    }
    constrained || obj.get("type").is_some_and(|t| t != "object")
}

fn canonical_key(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

fn reject_unknown_keys(tool: &str, args: &Value, accepted: &AcceptedKeys) -> Result<()> {
    let (Some(accepted), Some(obj)) = (accepted, args.as_object()) else {
        return Ok(());
    };
    let mut unknown: Vec<&str> = obj
        .keys()
        .filter(|k| {
            let key = canonical_key(k);
            k.as_str() != contract::plan::DRY_RUN_FIELD && !accepted.contains(&key)
        })
        .map(String::as_str)
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let field = unknown.first().map(|k| (*k).to_owned()).unwrap_or_default();
    Err(contract::OrcaError::invalid(format!(
        "invalid args for {tool}: unknown field(s) {}",
        unknown
            .iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .with_code(contract::ErrorCode::ArgsInvalid)
    .with_field(field)
    .into())
}

#[must_use]
pub fn carries_secret(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => {
            map.get(contract::SECRET_EXTENSION) == Some(&Value::Bool(true))
                || map.values().any(carries_secret)
        }
        Value::Array(items) => items.iter().any(carries_secret),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn carries_secret_fields<T: OrcaTool>() -> bool {
    static CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<&'static str, bool>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut cache = CACHE.locked();
    *cache.entry(T::NAME).or_insert_with(|| {
        carries_secret(&schemars::schema_for!(T::Args).to_value())
            || carries_secret(&schemars::schema_for!(T::Output).to_value())
    })
}

fn with_refusal_hint(err: anyhow::Error, ctx: &ToolCtx) -> anyhow::Error {
    let Ok(hinter) = ctx.service::<std::sync::Arc<dyn contract::ArgRefusalHint>>() else {
        return err;
    };
    match err.downcast::<contract::OrcaError>() {
        Ok(mut oe) => {
            if let Some(hint) = hinter.hint(ctx, &oe.message) {
                oe.message = format!("{}; {hint}", oe.message);
            }
            oe.into()
        }
        Err(err) => err,
    }
}

pub fn parse_named_args<A: serde::de::DeserializeOwned>(tool: &str, args: Value) -> Result<A> {
    utils::field_path::clear_flattened();
    serde_path_to_error::deserialize(args).map_err(|e| {
        let field =
            utils::field_path::join(&e.path().to_string(), utils::field_path::take_flattened());
        let problem = e.inner().to_string();
        let field = match missing_field(&problem) {
            Some(missing) => {
                utils::field_path::join(field.as_deref().unwrap_or("."), Some(missing.to_owned()))
            }
            None => field,
        };
        let hint = camel_case_hint(&problem).unwrap_or_default();
        let err = contract::OrcaError::invalid(format!("invalid args for {tool}: {e}{hint}"))
            .with_code(contract::ErrorCode::ArgsInvalid);
        match field {
            Some(field) => err.with_field(field).into(),
            None => err.into(),
        }
    })
}

fn missing_field(problem: &str) -> Option<&str> {
    problem.strip_prefix("missing field `")?.split('`').next()
}

fn camel_case_hint(message: &str) -> Option<String> {
    let unknown = message.strip_prefix("unknown field `")?.split('`').next()?;
    let camel = camel_case(unknown);
    (camel != unknown && message.contains(&format!("`{camel}`")))
        .then(|| format!("; did you mean `{camel}`?"))
}

#[must_use]
pub fn camel_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn test_ctx() -> ToolCtx {
    use contract::config::Config;
    use std::path::PathBuf;
    let mut ctx = ToolCtx::new(std::sync::Arc::new(Config::under(&PathBuf::from("/tmp"))));
    ctx.set_caller(Some(contract::CallerIdentity {
        user_id: "u_test".into(),
        username: "test".into(),
        role: "super-admin".into(),
        can_mutate: true,
        tool_domain: None,
    }));
    ctx
}

#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn invalid_message(err: &anyhow::Error) -> Option<&str> {
    err.downcast_ref::<contract::OrcaError>()
        .filter(|oe| oe.kind == contract::ErrorKind::Invalid)
        .map(|oe| oe.message.as_str())
}

pub trait ErasedTool: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn remote_ok(&self) -> bool;
    fn required_role(&self) -> &'static str;
    fn data_mutation(&self) -> bool;
    fn requires_step_up(&self) -> bool;
    fn requires_second_factor(&self) -> bool;
    fn sensitive(&self) -> bool;
    fn core_planned(&self) -> bool;
    fn risk(&self) -> contract::Risk;
    fn dry_run_aware(&self) -> bool;
    fn preview(&self, dry_run: Value) -> Option<contract::plan::ExecutionPlan>;
    fn dry_run_neutralizes(&self) -> bool;
    fn reaches(&self) -> &'static [&'static str];
    fn tool_calls(&self) -> &'static [&'static str];
    fn was(&self) -> &'static [&'static str];
    fn owner_scope(&self) -> Option<&'static str>;
    fn authorize(&self, args: &Value, ctx: &ToolCtx) -> Result<()>;
    fn tool_callable(&self) -> bool;
    fn remote_admin(&self) -> bool;
    fn input_schema(&self) -> Value;
    fn output_schema(&self) -> Value;
    fn run_json<'a>(&'a self, args: Value, ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Value>>;
}

#[derive(Debug)]
pub struct ToolWrapper<T>(pub PhantomData<fn() -> T>);

fn authorize_call<T: OrcaTool>(args: &Value, ctx: &ToolCtx) -> Result<()> {
    let owner =
        T::OWNER_SCOPE.map(|scope| move |caller: &_| owner_check::<T>(scope, caller, args, ctx));
    let needs = crate::CallNeeds {
        factors: crate::Needs::of::<T>(),
        owner: owner.as_ref().map(|check| {
            let check: crate::OwnerCheck<'_> = check;
            check
        }),
        ..crate::CallNeeds::role(
            contract::roles::RoleName::parse(T::REQUIRED_ROLE)?,
            T::DATA_MUTATION,
        )
    };
    crate::authorize_call(T::NAME, needs, &crate::CallerView::of(ctx))
}

fn owner_check<T: OrcaTool>(
    scope: &'static str,
    caller: &contract::CallerIdentity,
    args: &Value,
    ctx: &ToolCtx,
) -> Result<()> {
    let refused = || {
        tracing::warn!(target: "audit", tool = T::NAME, caller = %caller.username, "owner check refused");
        crate::ownership::not_owner(scope, T::NAME)
    };
    if !ctx.acting_in_person() {
        return Err(refused());
    }
    let parsed = parse_args::<T>(args.clone(), ctx)?;
    let Some(target) = T::owned_target(&parsed) else {
        return Err(refused());
    };
    match crate::ownership::owner_of(scope, &target)? {
        Some(owner) if owner == caller.user_id => Ok(()),
        Some(_) | None => Err(refused()),
    }
}

fn execution_plan<T: OrcaTool>(args: Value, ctx: &ToolCtx) -> Result<Value> {
    parse_args::<T>(args.clone(), ctx)?;
    let mut plan = contract::plan::ExecutionPlan::generic(T::NAME, args.into());
    crate::secret_args::redact(
        T::NAME,
        || schemars::schema_for!(T::Args).to_value(),
        &mut plan.inputs.0,
    );
    serde_json::to_value(&plan)
        .map_err(|e| anyhow::anyhow!("failed to serialize plan for {}: {e}", T::NAME))
}

fn dry_run_ctx_for<T: OrcaTool>(ctx: &ToolCtx) -> Result<ToolCtx> {
    if !T::DRY_RUN_AWARE {
        return Err(
            contract::OrcaError::invalid(format!("{} does not support dryRun", T::NAME))
                .with_code(contract::ErrorCode::ArgsInvalid)
                .into(),
        );
    }
    let mut dry_run_ctx = ctx.clone();
    dry_run_ctx.set_dry_run(true);
    Ok(dry_run_ctx)
}

impl<T: OrcaTool> ErasedTool for ToolWrapper<T> {
    fn id(&self) -> &'static str {
        T::ID
    }

    fn name(&self) -> &'static str {
        T::NAME
    }

    fn description(&self) -> &'static str {
        T::DESCRIPTION
    }

    fn remote_ok(&self) -> bool {
        T::REMOTE_OK
    }

    fn required_role(&self) -> &'static str {
        T::REQUIRED_ROLE
    }

    fn data_mutation(&self) -> bool {
        T::DATA_MUTATION
    }

    fn requires_step_up(&self) -> bool {
        T::REQUIRES_STEP_UP
    }

    fn requires_second_factor(&self) -> bool {
        T::REQUIRES_SECOND_FACTOR
    }

    fn sensitive(&self) -> bool {
        T::SENSITIVE || carries_secret_fields::<T>()
    }

    fn core_planned(&self) -> bool {
        T::CORE_PLANNED
    }

    fn risk(&self) -> contract::Risk {
        T::RISK
    }

    fn dry_run_aware(&self) -> bool {
        T::DRY_RUN_AWARE
    }

    fn preview(&self, dry_run: Value) -> Option<contract::plan::ExecutionPlan> {
        serde_json::from_value(without_dry_run_field(dry_run))
            .ok()
            .and_then(T::preview)
    }

    fn reaches(&self) -> &'static [&'static str] {
        T::REACHES
    }

    fn tool_calls(&self) -> &'static [&'static str] {
        T::TOOL_CALLS
    }

    fn was(&self) -> &'static [&'static str] {
        T::WAS
    }

    fn owner_scope(&self) -> Option<&'static str> {
        T::OWNER_SCOPE
    }

    fn authorize(&self, args: &Value, ctx: &ToolCtx) -> Result<()> {
        authorize_call::<T>(&without_dry_run_field(args.clone()), ctx)
    }

    fn tool_callable(&self) -> bool {
        T::TOOL_CALLABLE
    }

    fn remote_admin(&self) -> bool {
        T::REMOTE_ADMIN
    }

    fn dry_run_neutralizes(&self) -> bool {
        T::DRY_RUN_NEUTRALIZES
    }

    fn input_schema(&self) -> Value {
        let schema =
            without_execute_property(crate::secret_args::advertise(schema_for::<T::Args>()));
        if T::CORE_PLANNED || T::DRY_RUN_AWARE {
            return with_dry_run_opt_in(schema, T::CORE_PLANNED);
        }
        schema
    }

    fn output_schema(&self) -> Value {
        schema_for::<T::Output>()
    }

    fn run_json<'a>(&'a self, args: Value, ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let dry_run = dry_run_requested(&args)?;
            let mut args = without_dry_run_field(args);
            authorize_call::<T>(&args, ctx)?;
            crate::secret_args::resolve(
                T::NAME,
                || schemars::schema_for!(T::Args).to_value(),
                &mut args,
                dry_run || ctx.dry_run(),
                ctx,
            )
            .await?;
            let dry_run_ctx;
            let mut ctx = ctx;
            if T::CORE_PLANNED {
                if dry_run {
                    return execution_plan::<T>(args, ctx);
                }
            } else if dry_run {
                dry_run_ctx = dry_run_ctx_for::<T>(ctx)?;
                ctx = &dry_run_ctx;
            }
            apply_declared_execute::<T>(&mut args, !(dry_run || ctx.dry_run()));
            let parsed = parse_args::<T>(args, ctx)?;
            let out = T::run(parsed, ctx).await?;
            let mut value = serde_json::to_value(&out)
                .map_err(|e| anyhow::anyhow!("failed to serialize output of {}: {e}", T::NAME))?;
            if dry_run && let Some(obj) = value.as_object_mut() {
                obj.insert(contract::plan::DRY_RUN_FIELD.into(), Value::Bool(true));
            }
            Ok(value)
        })
    }
}

pub fn dry_run_requested(args: &Value) -> Result<bool> {
    contract::plan::dry_run_requested(args).map_err(Into::into)
}

#[must_use]
pub fn dry_run_marked(result: &Value) -> bool {
    result.get(contract::plan::DRY_RUN_FIELD) == Some(&Value::Bool(true))
}

pub fn require_dry_run_marked(name: &str, result: Value) -> Result<Value> {
    if dry_run_marked(&result) {
        return Ok(result);
    }
    Err(contract::OrcaError::internal(format!(
        "{name}: dry run returned a result without `dryRun: true`; refusing it as possibly applied"
    ))
    .into())
}

const EXECUTE_FIELD: &str = "execute";

fn apply_declared_execute<T: OrcaTool>(args: &mut Value, applies: bool) {
    let declared = accepted_keys::<T>()
        .as_ref()
        .as_ref()
        .is_some_and(|keys| keys.contains(&canonical_key(EXECUTE_FIELD)));
    if declared && let Some(obj) = args.as_object_mut() {
        obj.insert(EXECUTE_FIELD.into(), Value::Bool(applies));
    }
}

fn without_execute_property(mut schema: Value) -> Value {
    if let Some(obj) = schema.as_object_mut() {
        if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
            props.remove(EXECUTE_FIELD);
        }
        if let Some(required) = obj.get_mut("required").and_then(Value::as_array_mut) {
            required.retain(|k| k != EXECUTE_FIELD);
        }
    }
    schema
}

fn without_dry_run_field(mut args: Value) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.remove(contract::plan::DRY_RUN_FIELD);
    }
    args
}

fn with_dry_run_opt_in(mut schema: Value, gated: bool) -> Value {
    let Some(obj) = schema.as_object_mut() else {
        return schema;
    };
    let props = obj
        .entry("properties")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let description = if gated {
        "Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change."
    } else {
        "Describe the change without applying it: the verb reports what it would do and changes nothing."
    };
    if let Some(map) = props.as_object_mut() {
        map.entry(contract::plan::DRY_RUN_FIELD).or_insert_with(|| {
            serde_json::json!({
                "type": "boolean",
                "default": false,
                "description": description,
            })
        });
    }
    schema
}

fn schema_for<T: schemars::JsonSchema>() -> Value {
    sanitize_schema(schemars::schema_for!(T).into())
}

fn sanitize_schema(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    normalize_schema(&mut v);
    v
}

fn normalize_schema(node: &mut Value) {
    let Some(obj) = node.as_object_mut() else {
        return;
    };

    if let Some(Value::Object(props)) = obj.get_mut("properties") {
        for prop in props.values_mut() {
            coerce_untyped(prop);
            normalize_schema(prop);
        }
    }

    for key in ["items", "additionalProperties"] {
        if let Some(child) = obj.get_mut(key) {
            normalize_schema(child);
        }
    }

    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(Value::Array(variants)) = obj.get_mut(key) {
            for variant in variants {
                normalize_schema(variant);
            }
        }
    }
}

fn coerce_untyped(prop: &mut Value) {
    let has_type = match prop {
        Value::Object(m) => ["type", "$ref", "oneOf", "anyOf", "allOf", "enum", "const"]
            .iter()
            .any(|k| m.contains_key(*k)),
        Value::Bool(_) => false,
        Value::Null | Value::Number(_) | Value::String(_) | Value::Array(_) => true,
    };
    if has_type {
        return;
    }

    let mut m = match prop.take() {
        Value::Object(m) => m,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            serde_json::Map::new()
        }
    };
    m.insert("type".into(), Value::String("object".into()));
    m.insert("additionalProperties".into(), Value::Bool(true));
    *prop = Value::Object(m);
}

#[must_use]
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::Array(_)
        | Value::Object(_)) => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

pub fn with_id(mut def: Value, id: Option<impl serde::Serialize>) -> Value {
    if let (Some(id), Some(obj)) = (id, def.as_object_mut()) {
        obj.insert("id".into(), serde_json::json!(id));
    }
    def
}

#[must_use]
fn tool_flags(t: &dyn ErasedTool) -> Vec<plugin_abi::ToolFlag> {
    use plugin_abi::ToolFlag;
    [
        (!t.core_planned(), ToolFlag::Ungated),
        (t.dry_run_aware(), ToolFlag::DryRunAware),
        (t.data_mutation(), ToolFlag::DataMutation),
        (t.remote_ok(), ToolFlag::RemoteDispatchable),
        (t.tool_callable(), ToolFlag::ToolCallable),
        (t.remote_admin(), ToolFlag::RemoteAdmin),
        (t.sensitive(), ToolFlag::Sensitive),
        (t.requires_step_up(), ToolFlag::StepUp),
        (t.requires_second_factor(), ToolFlag::SecondFactor),
    ]
    .into_iter()
    .filter_map(|(on, flag)| on.then_some(flag))
    .collect()
}

#[must_use]
pub fn manifest_json(tools: &[Box<dyn ErasedTool>]) -> String {
    let defs: Vec<Value> = tools
        .iter()
        .map(|t| {
            serde_json::json!({
                    "id": t.id(),
                    "name": t.name(),
                    "description": t.description(),
                    "input_schema": t.input_schema(),
                    "output_schema": t.output_schema(),
                    "role": t.required_role(),
                    "risk": t.risk(),
                    "flags": tool_flags(t.as_ref()),
                    "reaches": t.reaches(),
                    "tool_calls": t.tool_calls(),
            })
        })
        .collect();
    serde_json::to_string(&defs).unwrap_or_else(|_| "[]".to_owned())
}

pub type DispatchFn =
    for<'a> fn(&'a str, contract::JsonAny, &'a ToolCtx) -> BoxFuture<'a, Result<contract::JsonAny>>;

#[derive(Clone, Copy, Debug)]
pub struct ToolDispatcher {
    pub init: fn() -> Result<()>,
    pub dispatch: DispatchFn,
    pub post_local_daemon: DispatchFn,
    pub tool_manifest_json: fn() -> String,
}

#[derive(Debug, Clone, Copy)]
pub struct OpenApiToolRegistration {
    pub name: &'static str,
    pub title: Option<&'static str>,
    pub description: &'static str,
    pub domain: &'static str,
    pub args_schema: fn() -> Value,
    pub output_schema: fn() -> Value,
}

impl OpenApiToolRegistration {
    #[must_use]
    pub const fn of<T: contract::OrcaToolDef>(
        title: Option<&'static str>,
        domain: &'static str,
    ) -> Self {
        Self {
            name: T::NAME,
            title,
            description: T::DESCRIPTION,
            domain,
            args_schema: advertised_args_schema::<T::Args>,
            output_schema: raw_schema::<T::Output>,
        }
    }
}

fn advertised_args_schema<T: schemars::JsonSchema>() -> Value {
    crate::secret_args::advertise(raw_schema::<T>())
}

fn raw_schema<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T))
        .unwrap_or_else(|_| Value::Object(serde_json::Map::new()))
}

inventory::collect!(OpenApiToolRegistration);

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use contract::{OrcaTool, OrcaToolDef, ToolCtx};
    use serde::Serialize;
    use std::sync::Arc;

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    struct Args {
        n: i64,
    }

    #[test]
    fn untyped_value_property_is_coerced_to_open_object() {
        #[orca_macros::object(deserialize_only, verbatim, no_clone, no_debug)]
        struct OpaqueArgs {
            variables: Option<Value>,
            name: String,
        }

        let schema = schema_for::<OpaqueArgs>();
        let variables = &schema["properties"]["variables"];
        assert_eq!(variables["type"], Value::String("object".into()));
        assert_eq!(variables["additionalProperties"], Value::Bool(true));

        assert_eq!(schema["properties"]["name"]["type"], "string");

        let parsed: OpaqueArgs =
            serde_json::from_value(serde_json::json!({"name": "n", "variables": {"k": 1}}))
                .unwrap();
        assert_eq!(parsed.name, "n");
        assert_eq!(parsed.variables, Some(serde_json::json!({"k": 1})));
    }

    #[test]
    fn coerce_untyped_open_object_preserves_existing_keys() {
        let mut prop = serde_json::json!({ "description": "freeform" });
        coerce_untyped(&mut prop);
        assert_eq!(prop["type"], "object");
        assert_eq!(prop["additionalProperties"], Value::Bool(true));
        assert_eq!(prop["description"], "freeform");
    }

    #[test]
    fn coerce_untyped_handles_bool_any_schema() {
        let mut prop = Value::Bool(true);
        coerce_untyped(&mut prop);
        assert_eq!(prop["type"], "object");
        assert_eq!(prop["additionalProperties"], Value::Bool(true));
    }

    #[test]
    fn coerce_untyped_leaves_typed_and_non_schema_values_alone() {
        let mut typed = serde_json::json!({ "type": "string" });
        coerce_untyped(&mut typed);
        assert_eq!(typed, serde_json::json!({ "type": "string" }));

        for key in ["$ref", "oneOf", "anyOf", "allOf", "enum", "const"] {
            let mut prop = serde_json::json!({ key: "x" });
            coerce_untyped(&mut prop);
            assert!(
                prop.get("additionalProperties").is_none(),
                "{key} was coerced"
            );
        }

        let mut scalar = Value::String("not-a-schema".into());
        coerce_untyped(&mut scalar);
        assert_eq!(scalar, Value::String("not-a-schema".into()));
    }

    #[test]
    fn normalize_schema_recurses_into_combinators_and_nested_containers() {
        let mut schema = serde_json::json!({
            "type": "object",
            "properties": {
                "list": {
                    "type": "array",
                    "items": { "type": "object", "properties": { "deep": true } }
                },
                "map": {
                    "type": "object",
                    "additionalProperties": { "type": "object", "properties": { "v": true } }
                }
            },
            "oneOf": [ { "type": "object", "properties": { "a": true } } ],
            "anyOf": [ { "type": "object", "properties": { "b": true } } ],
            "allOf": [ { "type": "object", "properties": { "c": true } } ]
        });
        normalize_schema(&mut schema);

        assert_eq!(
            schema["properties"]["list"]["items"]["properties"]["deep"]["type"],
            "object"
        );
        assert_eq!(
            schema["properties"]["map"]["additionalProperties"]["properties"]["v"]["type"],
            "object"
        );
        assert_eq!(schema["oneOf"][0]["properties"]["a"]["type"], "object");
        assert_eq!(schema["anyOf"][0]["properties"]["b"]["type"], "object");
        assert_eq!(schema["allOf"][0]["properties"]["c"]["type"], "object");
    }

    #[test]
    fn normalize_schema_ignores_non_object_nodes() {
        let mut node = Value::String("scalar".into());
        normalize_schema(&mut node);
        assert_eq!(node, Value::String("scalar".into()));
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    struct Out {
        doubled: i64,
    }

    struct DoubleTool;

    impl OrcaToolDef for DoubleTool {
        const ID: &'static str = "516455e2-7cde-724c-91d2-89feb5c03d39";
        const NAME: &'static str = "double";
        const DESCRIPTION: &'static str = "doubles n";
        const REMOTE_OK: bool = true;
        const REQUIRED_ROLE: &'static str = "admin";
        type Args = Args;
        type Output = Out;
    }

    #[async_trait]
    impl OrcaTool for DoubleTool {
        async fn run(args: Args, _ctx: &ToolCtx) -> Result<Out> {
            Ok(Out {
                doubled: args.n * 2,
            })
        }
    }

    #[orca_macros::object(deserialize_only, verbatim, no_clone, no_debug)]
    #[schemars(
        description = "Output whose serializer always errors — exercises the serialize- failure branch in `run_json`. We hand-roll Serialize to fail and derive everything else from a unit struct wrapper."
    )]
    struct BrokenOut;

    impl Serialize for BrokenOut {
        fn serialize<S: serde::Serializer>(&self, _s: S) -> std::result::Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("intentional"))
        }
    }

    struct ErrTool;

    impl OrcaToolDef for ErrTool {
        const ID: &'static str = "856488a7-e623-7a68-add3-a382c52c8753";
        const NAME: &'static str = "err";
        const DESCRIPTION: &'static str = "always errs";
        type Args = Args;
        type Output = Out;
    }

    #[async_trait]
    impl OrcaTool for ErrTool {
        async fn run(_args: Args, _ctx: &ToolCtx) -> Result<Out> {
            anyhow::bail!("boom")
        }
    }

    struct BrokenSerializeTool;

    impl OrcaToolDef for BrokenSerializeTool {
        const ID: &'static str = "58c6d990-b731-77a4-b657-79166ae1b031";
        const NAME: &'static str = "broken";
        const DESCRIPTION: &'static str = "always fails to serialize";
        type Args = Args;
        type Output = BrokenOut;
    }

    #[async_trait]
    impl OrcaTool for BrokenSerializeTool {
        async fn run(_args: Args, _ctx: &ToolCtx) -> Result<BrokenOut> {
            Ok(BrokenOut)
        }
    }

    use super::test_ctx as ctx;

    #[test]
    fn name_description_remote_ok_required_role_are_forwarded() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        assert_eq!(e.name(), "double");
        assert_eq!(e.description(), "doubles n");
        assert!(e.remote_ok());
        assert_eq!(e.required_role(), "admin");
    }

    #[test]
    fn input_and_output_schemas_drop_schema_and_title_keys() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let inp = e.input_schema();
        let out = e.output_schema();
        for v in [&inp, &out] {
            let obj = v.as_object().expect("schema is an object");
            assert!(!obj.contains_key("$schema"));
            assert!(!obj.contains_key("title"));
        }
        assert!(out.to_string().contains("doubled"));
    }

    #[tokio::test]
    async fn run_json_happy_path_returns_serialized_output() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let v = e
            .run_json(serde_json::json!({"n": 21}), &ctx())
            .await
            .expect("ok");
        assert_eq!(v, serde_json::json!({"doubled": 42}));
    }

    #[tokio::test]
    async fn run_json_refuses_unbound_ctx_role_gated_tools_only() {
        let gated = ToolWrapper::<DoubleTool>(PhantomData);
        let open = ToolWrapper::<ErrTool>(PhantomData);
        let mut unbound = ctx();
        unbound.set_caller(None);
        unbound.set_unbound(true);
        let err = gated
            .run_json(serde_json::json!({"n": 1}), &unbound)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("permission denied (ref "),
            "got: {err}"
        );
        let err = open
            .run_json(serde_json::json!({"n": 1}), &unbound)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "boom");

        let mut owner = ctx();
        owner.set_caller(None);
        assert!(
            gated
                .run_json(serde_json::json!({"n": 1}), &owner)
                .await
                .is_err(),
            "no verified caller fails closed"
        );
        owner.set_owner_cli(true);
        let v = gated
            .run_json(serde_json::json!({"n": 1}), &owner)
            .await
            .expect("in-process owner passes");
        assert_eq!(v, serde_json::json!({"doubled": 2}));
    }

    #[tokio::test]
    async fn run_json_invalid_args_returns_named_error() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let err = e.run_json(serde_json::json!({}), &ctx()).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("invalid args for double"), "got: {msg}");
    }

    #[tokio::test]
    async fn run_json_refuses_an_unknown_key_by_name() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let err = e
            .run_json(serde_json::json!({"n": 1, "system": "x"}), &ctx())
            .await
            .unwrap_err();
        assert!(
            invalid_message(&err).is_some_and(|m| m.contains("unknown field(s) `system`")),
            "{err}"
        );
    }

    fn keys_of(schema: &Value) -> AcceptedKeys {
        let mut keys = std::collections::HashSet::new();
        collect_keys(schema, schema, &mut keys).then_some(keys)
    }

    #[test]
    fn accepted_keys_follow_flatten_refs_and_options() {
        #[orca_macros::object(deserialize_only, no_clone, no_debug, rename_all = "camelCase")]
        struct Inner {
            host_id: String,
        }
        #[orca_macros::object(deserialize_only, verbatim, no_clone, no_debug)]
        struct Outer {
            #[orca(flatten)]
            inner: Inner,
            nested: Option<Inner>,
        }
        let keys = keys_of(&schemars::schema_for!(Outer).to_value()).expect("closed");
        assert!(keys.contains(&canonical_key("hostId")));
        assert!(keys.contains(&canonical_key("host_id")), "snake alias");
        assert!(keys.contains("nested"));
        assert!(
            reject_unknown_keys(
                "t",
                &serde_json::json!({"host_id": "a"}),
                &Some(keys.clone())
            )
            .is_ok()
        );
        assert!(
            reject_unknown_keys("t", &serde_json::json!({"system": "a"}), &Some(keys)).is_err()
        );

        let parsed: Outer =
            serde_json::from_value(serde_json::json!({"hostId": "a", "nested": {"hostId": "b"}}))
                .unwrap();
        assert_eq!(parsed.inner.host_id, "a");
        assert_eq!(parsed.nested.map(|n| n.host_id).as_deref(), Some("b"));
    }

    #[test]
    fn open_args_accept_any_key() {
        #[orca_macros::object(deserialize_only, verbatim, no_clone, no_debug)]
        struct WithMap {
            n: i64,
            #[orca(flatten)]
            rest: std::collections::HashMap<String, Value>,
        }
        assert!(keys_of(&schemars::schema_for!(WithMap).to_value()).is_none());
        assert!(keys_of(&schemars::schema_for!(Value).to_value()).is_none());

        let parsed: WithMap =
            serde_json::from_value(serde_json::json!({"n": 1, "extra": true})).unwrap();
        assert_eq!(parsed.n, 1);
        assert_eq!(parsed.rest.get("extra"), Some(&Value::Bool(true)));
    }

    #[orca_macros::object(deserialize_only, args, no_clone, no_debug, no_default)]
    struct StrictArgs {
        #[arg(long)]
        #[orca(description = "Mirrors.")]
        registry_mirrors: Vec<String>,
    }

    #[test]
    fn args_types_name_the_unknown_field_and_suggest_camel_case() {
        let err = match parse_named_args::<StrictArgs>(
            "t",
            serde_json::json!({"registry_mirrors": ["m"]}),
        ) {
            Ok(_) => panic!("snake_case field must be refused"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("unknown field `registry_mirrors`"), "{err}");
        assert!(err.contains("did you mean `registryMirrors`?"), "{err}");
    }

    #[orca_macros::object(deserialize_only, args, no_clone, no_debug, no_default)]
    struct CountKey {
        #[arg(long)]
        count: u32,
    }

    #[orca_macros::object(deserialize_only, args, no_clone, no_debug, no_default)]
    struct FlattenedArgs {
        #[command(flatten)]
        #[orca(flatten)]
        key: CountKey,
        #[arg(long)]
        label: Option<String>,
    }

    #[test]
    fn a_refused_flattened_arg_names_its_field() {
        let err = parse_named_args::<FlattenedArgs>("t", serde_json::json!({"count": "many"}))
            .err()
            .expect("a string count must be refused");
        let refusal = err
            .downcast_ref::<contract::OrcaError>()
            .expect("an OrcaError");
        assert_eq!(refusal.field.as_deref(), Some("count"));
    }

    #[test]
    fn undeclared_switches_are_stripped_before_strict_args_decode() {
        let keys = keys_of(&schemars::schema_for!(StrictArgs).to_value());
        let mut args = serde_json::json!({"registryMirrors": ["m"], "dryRun": false});
        assert!(reject_unknown_keys("t", &args, &keys).is_ok());
        strip_undeclared_switches(&mut args, &keys);
        let parsed: StrictArgs = parse_named_args("t", args).unwrap();
        assert_eq!(parsed.registry_mirrors, vec!["m".to_owned()]);
    }

    #[test]
    fn switches_are_stripped_before_a_no_args_decode() {
        let keys = keys_of(&schemars::schema_for!(crate::NoArgs).to_value());
        assert_eq!(keys, Some(std::collections::HashSet::new()));
        let mut args = serde_json::json!({"dryRun": true});
        assert!(reject_unknown_keys("t", &args, &keys).is_ok());
        strip_undeclared_switches(&mut args, &keys);
        assert!(parse_named_args::<crate::NoArgs>("t", args).is_ok());
        let stray = serde_json::json!({"limit": 1});
        assert!(reject_unknown_keys("t", &stray, &keys).is_err());
    }

    #[test]
    fn dry_run_is_tolerated_on_an_ungated_tool() {
        let keys = keys_of(&schemars::schema_for!(Args).to_value());
        assert!(
            reject_unknown_keys("t", &serde_json::json!({"n": 1, "dryRun": true}), &keys).is_ok()
        );
    }

    #[test]
    fn every_erased_method_is_exercised_on_all_tool_instantiations() {
        let err = ToolWrapper::<ErrTool>(PhantomData);
        let broken = ToolWrapper::<BrokenSerializeTool>(PhantomData);
        let wrappers: [&dyn ErasedTool; 2] = [&err, &broken];
        for e in wrappers {
            assert!(!e.name().is_empty());
            assert!(!e.description().is_empty());
            let _ = e.remote_ok();
            assert!(!e.required_role().is_empty());
            assert!(e.input_schema().is_object());
            assert!(e.output_schema().is_object());
        }
    }

    #[tokio::test]
    async fn run_json_propagates_run_errors() {
        let w = ToolWrapper::<ErrTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let err = e
            .run_json(serde_json::json!({"n": 1}), &ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("boom"));
    }

    #[tokio::test]
    async fn run_json_serialize_failure_returns_named_error() {
        let w = ToolWrapper::<BrokenSerializeTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let err = e
            .run_json(serde_json::json!({"n": 1}), &ctx())
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("failed to serialize output of broken"),
            "got: {msg}"
        );
    }

    #[test]
    fn value_to_text_passes_strings_through_and_pretty_prints_others() {
        assert_eq!(value_to_text(&Value::String("hi".into())), "hi");
        let pretty = value_to_text(&serde_json::json!({"a": 1}));
        assert!(pretty.contains('\n'), "got: {pretty}");
        assert!(pretty.contains("\"a\""));
    }

    #[test]
    fn schema_for_handles_non_object_root_without_panicking() {
        let s = schema_for::<bool>();
        drop(s);
    }

    #[test]
    fn sanitize_schema_strips_bookkeeping_keys_from_object_root() {
        let v = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Args",
            "type": "object",
            "properties": { "free": true }
        });
        let out = sanitize_schema(v);
        assert!(out.get("$schema").is_none());
        assert!(out.get("title").is_none());
        assert_eq!(out["type"], "object");
        assert_eq!(out["properties"]["free"]["type"], "object");
    }

    #[test]
    fn sanitize_schema_passes_non_object_root_through() {
        assert_eq!(sanitize_schema(Value::Bool(true)), Value::Bool(true));
        assert_eq!(sanitize_schema(Value::Null), Value::Null);
    }

    static RAN_TARGETS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn ran(target: &str) -> bool {
        RAN_TARGETS.lock().unwrap().iter().any(|t| t == target)
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    #[orca(deny_unknown)]
    struct GatedArgs {
        target: String,
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    struct GatedOut {
        applied: String,
    }

    struct GatedTool;

    impl OrcaToolDef for GatedTool {
        const ID: &'static str = "b85e4d99-ffa5-7922-a012-bbe2a8d56753";
        const NAME: &'static str = "test.gated";
        const DESCRIPTION: &'static str = "applies a change";
        const CORE_PLANNED: bool = true;
        type Args = GatedArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for GatedTool {
        async fn run(args: GatedArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            RAN_TARGETS.lock().unwrap().push(args.target.clone());
            Ok(GatedOut {
                applied: args.target,
            })
        }
    }

    fn gated() -> ToolWrapper<GatedTool> {
        ToolWrapper(PhantomData)
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    #[orca(deny_unknown)]
    struct ExecuteArgs {
        target: String,
        #[orca(default)]
        execute: bool,
    }

    struct ExecuteTool;

    impl OrcaToolDef for ExecuteTool {
        const ID: &'static str = "019b7c1e-3a52-7e0d-8b4f-6c2d9e1a7f30";
        const NAME: &'static str = "test.execute_gated";
        const DESCRIPTION: &'static str = "applies a change only when execute is set";
        const CORE_PLANNED: bool = true;
        type Args = ExecuteArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for ExecuteTool {
        async fn run(args: ExecuteArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            if args.execute {
                RAN_TARGETS.lock().unwrap().push(args.target.clone());
            }
            Ok(GatedOut {
                applied: args.target,
            })
        }
    }

    #[tokio::test]
    async fn a_tool_declaring_execute_applies_unless_dry_run() {
        let w = ToolWrapper::<ExecuteTool>(PhantomData);
        for (target, args) in [
            (
                "exec-omitted",
                serde_json::json!({ "target": "exec-omitted" }),
            ),
            (
                "exec-false",
                serde_json::json!({ "target": "exec-false", "dryRun": false }),
            ),
        ] {
            w.run_json(args, &ctx()).await.unwrap();
            assert!(ran(target), "{target} must apply");
        }
        w.run_json(
            serde_json::json!({ "target": "exec-dry", "dryRun": true }),
            &ctx(),
        )
        .await
        .unwrap();
        assert!(!ran("exec-dry"));
        let err = w
            .run_json(
                serde_json::json!({ "target": "exec-sent", "execute": true }),
                &ctx(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("`execute` was removed"), "{err}");
        assert!(w.input_schema()["properties"].get("execute").is_none());
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    struct FlattenArgs {
        target: String,
        #[orca(flatten)]
        rest: std::collections::HashMap<String, Value>,
    }

    struct FlattenGatedTool;

    impl OrcaToolDef for FlattenGatedTool {
        const ID: &'static str = "019b6a2e-7c41-7d3a-9f5e-2a6b8c1d4e70";
        const NAME: &'static str = "test.flatten_gated";
        const DESCRIPTION: &'static str = "applies a change with open args";
        const CORE_PLANNED: bool = true;
        type Args = FlattenArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for FlattenGatedTool {
        async fn run(args: FlattenArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            RAN_TARGETS.lock().unwrap().push(args.target.clone());
            Ok(GatedOut {
                applied: args.target,
            })
        }
    }

    const MISSPELLED_SWITCHES: [&str; 10] = [
        "dry_run",
        "DRY_RUN",
        "dry-run",
        "DryRun",
        "dryrun",
        "execute",
        "Execute",
        "EXECUTE",
        "execute_",
        "applyConfirmed",
    ];

    async fn assert_misspelled_switches_refused(tool: &dyn ErasedTool) {
        for key in MISSPELLED_SWITCHES {
            let target = format!("{}-{key}", tool.name());
            let args = if tool.name() == NoArgsGatedTool::NAME {
                serde_json::json!({ key: true })
            } else {
                serde_json::json!({ "target": target, key: true })
            };
            let err = tool.run_json(args, &ctx()).await.unwrap_err();
            let oe = err
                .downcast_ref::<contract::OrcaError>()
                .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
            assert_eq!(
                oe.code.as_deref(),
                Some("args.switch_spelling"),
                "{key}: {oe}"
            );
            assert_eq!(oe.field.as_deref(), Some(key));
            assert!(!ran(&target), "{key} ran the body");
        }
    }

    #[tokio::test]
    async fn misspelled_switches_are_refused_on_a_strict_args_type() {
        assert_misspelled_switches_refused(&gated()).await;
        assert_misspelled_switches_refused(&ToolWrapper::<UngatedStrictTool>(PhantomData)).await;
    }

    struct NoArgsGatedTool;

    impl OrcaToolDef for NoArgsGatedTool {
        const ID: &'static str = "019b6a2e-7c41-7d3a-9f5e-2a6b8c1d4e71";
        const NAME: &'static str = "test.no_args_gated";
        const DESCRIPTION: &'static str = "applies a change without args";
        const CORE_PLANNED: bool = true;
        type Args = crate::NoArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for NoArgsGatedTool {
        async fn run(_args: crate::NoArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            let applied = Self::NAME.to_owned();
            RAN_TARGETS.lock().unwrap().push(applied.clone());
            Ok(GatedOut { applied })
        }
    }

    #[tokio::test]
    async fn misspelled_switches_are_refused_on_a_no_args_type() {
        assert_misspelled_switches_refused(&ToolWrapper::<NoArgsGatedTool>(PhantomData)).await;
        assert!(!ran(NoArgsGatedTool::NAME));
    }

    #[tokio::test]
    async fn misspelled_switches_are_refused_on_a_flatten_args_type() {
        assert_misspelled_switches_refused(&ToolWrapper::<FlattenGatedTool>(PhantomData)).await;
    }

    #[tokio::test]
    async fn a_canonical_dry_run_on_a_flatten_args_type_never_executes() {
        let flatten = ToolWrapper::<FlattenGatedTool>(PhantomData);
        let target = "flatten-dry-run";
        let out = flatten
            .run_json(
                serde_json::json!({ "target": target, "dryRun": true }),
                &ctx(),
            )
            .await
            .unwrap();
        assert_eq!(out["dryRun"], serde_json::json!(true));
        assert!(!ran(target));
        let target = "flatten-applies";
        flatten
            .run_json(serde_json::json!({ "target": target }), &ctx())
            .await
            .unwrap();
        assert!(ran(target));
    }

    struct AdminGatedTool;

    impl OrcaToolDef for AdminGatedTool {
        const ID: &'static str = "c356af8a-b89b-7276-bb96-ab72a474c35b";
        const NAME: &'static str = "test.admin_gated";
        const DESCRIPTION: &'static str = "applies an admin-only change";
        const CORE_PLANNED: bool = true;
        const REQUIRED_ROLE: &'static str = "admin";
        const DATA_MUTATION: bool = true;
        type Args = GatedArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for AdminGatedTool {
        async fn run(args: GatedArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            RAN_TARGETS.lock().unwrap().push(args.target.clone());
            Ok(GatedOut {
                applied: args.target,
            })
        }
    }

    fn admin_gated() -> ToolWrapper<AdminGatedTool> {
        ToolWrapper(PhantomData)
    }

    fn ctx_as(role: &str, can_mutate: bool) -> ToolCtx {
        let mut c = ctx();
        c.set_caller(Some(contract::CallerIdentity {
            user_id: "u-test".into(),
            username: "tester".into(),
            role: role.into(),
            can_mutate,
            tool_domain: None,
        }));
        c
    }

    #[tokio::test]
    async fn an_unauthorized_caller_is_refused_not_quietly_planned() {
        let target = "unauthorized-execute-target";
        let err = admin_gated()
            .run_json(
                serde_json::json!({ "target": target }),
                &ctx_as("member", false),
            )
            .await
            .expect_err("an unauthorized execute must be an error");

        let msg = err.to_string();
        assert!(msg.contains("permission denied (ref "), "got: {msg}");
        assert!(!msg.contains("tester"), "must not name the caller: {msg}");
        assert!(!ran(target), "the body must not have run");
    }

    #[tokio::test]
    async fn an_authorized_caller_applies() {
        let target = "authorized-execute-target";
        let out = admin_gated()
            .run_json(
                serde_json::json!({ "target": target }),
                &ctx_as("admin", false),
            )
            .await
            .expect("an admin may execute");
        assert_eq!(out["applied"], serde_json::json!(target));
        assert!(ran(target));
    }

    #[tokio::test]
    async fn the_can_mutate_capability_authorizes_a_non_admin_data_mutation() {
        let target = "can-mutate-execute-target";
        admin_gated()
            .run_json(
                serde_json::json!({ "target": target }),
                &ctx_as("member", true),
            )
            .await
            .expect("can_mutate authorizes a data mutation");
        assert!(ran(target));
    }

    #[tokio::test]
    async fn a_caller_below_the_required_role_is_refused_on_an_ungated_tool() {
        let w = ToolWrapper::<DoubleTool>(PhantomData);
        let err = w
            .run_json(serde_json::json!({ "n": 1 }), &ctx_as("read", true))
            .await
            .expect_err("a read caller must not run an admin tool");
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden, "{oe}");
        assert!(oe.message.contains("permission denied (ref "), "{oe}");

        let out = w
            .run_json(serde_json::json!({ "n": 1 }), &ctx_as("admin", false))
            .await
            .expect("an admin runs it");
        assert_eq!(out["doubled"], serde_json::json!(2));
    }

    #[tokio::test]
    async fn a_caller_below_the_required_role_cannot_plan_an_admin_verb() {
        let target = "unauthorized-admin-plan-target";
        admin_gated()
            .run_json(
                serde_json::json!({ "target": target, "dryRun": true }),
                &ctx_as("member", false),
            )
            .await
            .expect_err("role is checked before the dry-run branch");
        assert!(!ran(target));
    }

    #[tokio::test]
    async fn a_caller_with_the_required_role_can_ask_what_would_happen() {
        let target = "member-plan-target";
        let out = gated()
            .run_json(
                serde_json::json!({ "target": target, "dryRun": true }),
                &ctx_as("member", false),
            )
            .await
            .expect("a plan needs no execute permission");
        assert_eq!(out["dryRun"], serde_json::json!(true));
        assert!(!ran(target));
    }

    #[tokio::test]
    async fn a_dry_run_with_invalid_args_is_refused_not_planned() {
        let err = gated()
            .run_json(serde_json::json!({ "target": 7, "dryRun": true }), &ctx())
            .await
            .expect_err("a plan for args the verb would refuse must be an error");
        assert!(
            invalid_message(&err).is_some_and(|m| m.contains("invalid args for test.gated")),
            "{err}"
        );
    }

    struct EchoHint;

    impl contract::ArgRefusalHint for EchoHint {
        fn hint(&self, _ctx: &ToolCtx, message: &str) -> Option<String> {
            message.contains("target").then(|| "hinted".to_owned())
        }
    }

    #[tokio::test]
    async fn a_registered_hint_extends_an_args_refusal() {
        let mut ctx = ctx();
        ctx.register_service::<Arc<dyn contract::ArgRefusalHint>>(Arc::new(EchoHint));
        let err = gated()
            .run_json(serde_json::json!({ "target": 7 }), &ctx)
            .await
            .expect_err("invalid args");
        assert!(
            invalid_message(&err)
                .is_some_and(|m| m.contains("invalid args for test.gated: target: ")),
            "{err}"
        );
        assert!(
            invalid_message(&err).is_some_and(|m| m.contains("; hinted")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn gated_tool_with_dry_run_does_not_run_and_returns_a_plan() {
        let target = "dry-run-target";
        let ctx = ctx();
        let out = gated()
            .run_json(
                serde_json::json!({ "target": target, "dryRun": true }),
                &ctx,
            )
            .await
            .expect("planning must succeed, not error");

        assert!(!ran(target), "the tool body ran despite dryRun");
        assert_eq!(out["dryRun"], serde_json::json!(true));
        assert_eq!(out["tool"], serde_json::json!("test.gated"));
        assert_eq!(out["inputs"]["target"], serde_json::json!(target));
        assert!(out["inputs"].get("dryRun").is_none(), "{out}");
        assert_eq!(out["detailed"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn gated_tool_without_dry_run_actually_runs() {
        let target = "default-execute-target";
        let ctx = ctx();
        let out = gated()
            .run_json(serde_json::json!({ "target": target }), &ctx)
            .await
            .expect("the default must run the body");

        assert!(ran(target), "no dryRun was given but the body never ran");
        assert_eq!(out["applied"], serde_json::json!(target));
        assert!(
            out.get("dryRun").is_none(),
            "applied run must not look like a plan"
        );
    }

    #[tokio::test]
    async fn gate_fields_are_stripped_before_typed_deserialization() {
        let ctx = ctx();
        let args = serde_json::json!({ "target": "strip-target", "dryRun": false });
        let out = gated()
            .run_json(args.clone(), &ctx)
            .await
            .unwrap_or_else(|e| panic!("{args} reached the verb's typed Args: {e}"));
        assert_eq!(out["applied"], serde_json::json!("strip-target"), "{args}");
    }

    #[tokio::test]
    async fn a_non_boolean_dry_run_is_refused() {
        let ctx = ctx();
        for (i, value) in [
            serde_json::json!("true"),
            serde_json::json!(1),
            serde_json::json!(null),
        ]
        .into_iter()
        .enumerate()
        {
            let target = format!("bad-dry-run-{i}");
            let args = serde_json::json!({ "target": target, "dryRun": value });
            let err = gated().run_json(args.clone(), &ctx).await.unwrap_err();
            let oe = err
                .downcast_ref::<contract::OrcaError>()
                .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
            assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{args}: {oe}");
            assert!(!ran(&target), "{args} ran the body");
        }
        let target = "dry-run-false";
        let out = gated()
            .run_json(
                serde_json::json!({ "target": target, "dryRun": false }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.get("dryRun").is_none());
        assert!(ran(target));
    }

    struct UngatedStrictTool;

    impl OrcaToolDef for UngatedStrictTool {
        const ID: &'static str = "da046441-93b0-7969-bb52-5934015d79fe";
        const NAME: &'static str = "test.ungated_strict";
        const DESCRIPTION: &'static str = "applies without a dry run";
        type Args = GatedArgs;
        type Output = GatedOut;
    }

    #[async_trait]
    impl OrcaTool for UngatedStrictTool {
        async fn run(args: GatedArgs, _ctx: &ToolCtx) -> Result<GatedOut> {
            RAN_TARGETS.lock().unwrap().push(args.target.clone());
            Ok(GatedOut {
                applied: args.target,
            })
        }
    }

    #[orca_macros::object(verbatim, no_clone, no_debug)]
    struct AwareOut {
        saw_dry_run: bool,
    }

    struct AwareTool;

    impl OrcaToolDef for AwareTool {
        const ID: &'static str = "4a13327a-3906-7e69-a307-8f20b62a50ac";
        const NAME: &'static str = "test.aware";
        const DESCRIPTION: &'static str = "plans itself";
        const DRY_RUN_AWARE: bool = true;
        type Args = GatedArgs;
        type Output = AwareOut;
    }

    #[async_trait]
    impl OrcaTool for AwareTool {
        async fn run(_args: GatedArgs, ctx: &ToolCtx) -> Result<AwareOut> {
            Ok(AwareOut {
                saw_dry_run: ctx.dry_run(),
            })
        }
    }

    #[tokio::test]
    async fn an_unaware_ungated_tool_refuses_dry_run_by_name() {
        let target = "ungated-dry-run-target";
        let err = ToolWrapper::<UngatedStrictTool>(PhantomData)
            .run_json(
                serde_json::json!({ "target": target, "dryRun": true }),
                &ctx(),
            )
            .await
            .expect_err("dryRun must never be silently ignored");
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
        assert_eq!(oe.kind, contract::ErrorKind::Invalid, "{oe}");
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
        assert_eq!(oe.message, "test.ungated_strict does not support dryRun");
        assert!(!ran(target));
    }

    #[tokio::test]
    async fn an_aware_ungated_tool_runs_with_dry_run_set() {
        let w = ToolWrapper::<AwareTool>(PhantomData);
        let out = w
            .run_json(serde_json::json!({ "target": "a", "dryRun": true }), &ctx())
            .await
            .unwrap();
        assert_eq!(out["saw_dry_run"], serde_json::json!(true));
        let out = w
            .run_json(serde_json::json!({ "target": "a" }), &ctx())
            .await
            .unwrap();
        assert_eq!(out["saw_dry_run"], serde_json::json!(false));
        assert!(w.input_schema()["properties"]["dryRun"].is_object());
        assert!(w.input_schema()["properties"].get("execute").is_none());
    }

    #[test]
    fn gated_tool_advertises_dry_run_and_ungated_does_not() {
        let gated_schema = gated().input_schema();
        assert_eq!(
            gated_schema["properties"]["dryRun"]["type"],
            serde_json::json!("boolean"),
            "gated tool must document dryRun: {gated_schema}"
        );
        assert!(gated_schema["properties"].get("execute").is_none());
        assert!(gated_schema["properties"]["target"].is_object());

        let plain = ToolWrapper::<DoubleTool>(PhantomData).input_schema();
        assert!(
            plain["properties"].get("dryRun").is_none()
                && plain["properties"].get("execute").is_none(),
            "ungated tool must not advertise a gate it does not honour"
        );
    }

    #[test]
    fn core_planned_is_forwarded_and_defaults_off() {
        assert!(gated().core_planned());
        assert!(
            !ToolWrapper::<DoubleTool>(PhantomData).core_planned(),
            "CORE_PLANNED must default off so existing tools are unaffected"
        );
    }

    #[test]
    fn risk_is_forwarded() {
        assert_eq!(
            ToolWrapper::<DoubleTool>(PhantomData).risk(),
            contract::Risk::Medium
        );
    }
}
