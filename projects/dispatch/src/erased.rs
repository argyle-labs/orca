//! Object-safe wrapper around OrcaTool.
//!
//! OrcaTool has associated types + async fn, so `dyn OrcaTool` doesn't work.
//! ErasedTool erases those details so tools can live in a Vec<Box<dyn ErasedTool>>.
//! Output is normalized to `serde_json::Value`: text-returning tools end up as
//! `Value::String`; structured tools serialize directly. Callers that need text
//! (MCP, CLI) call `value_to_text()` to render.
//!
//! `serde_json::Value` is the tool dispatch protocol here — it is the normalized
//! wire representation across the type-erased boundary (ErasedTool). Every
//! concrete tool's strongly-typed Args/Output is serialized to/from Value
//! at the edge. This is the designated opaque layer in the tool surface stack.
#![allow(clippy::disallowed_types)]

use anyhow::Result;
use futures::future::BoxFuture;
use serde_json::Value;
use std::marker::PhantomData;

use contract::{OrcaTool, ToolCtx};

/// A tool's typed args from its JSON. A refusal is the caller's error (`Invalid`,
/// HTTP 400), not a server fault. Its message carries the offending field's path
/// where serde can track one, which it cannot through `#[serde(flatten)]`, and
/// any hint the ctx's [`contract::ArgRefusalHint`] adds.
fn parse_args<T: OrcaTool>(args: Value, ctx: &ToolCtx) -> Result<T::Args> {
    reject_unknown_keys(T::NAME, &args, &accepted_keys::<T>())
        .and_then(|()| parse_named_args(T::NAME, args))
        .map_err(|e| with_refusal_hint(e, ctx))
}

/// The top-level arg keys a tool accepts, from its Args schema: `None` when
/// the Args take open keys (a map, a flattened map, an untyped value).
type AcceptedKeys = Option<std::collections::HashSet<String>>;

/// [`AcceptedKeys`] per tool, derived once: a schema build per call is waste.
fn accepted_keys<T: OrcaTool>() -> std::sync::Arc<AcceptedKeys> {
    static CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<&'static str, std::sync::Arc<AcceptedKeys>>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache
        .entry(T::NAME)
        .or_insert_with(|| {
            let schema = schemars::schema_for!(T::Args).to_value();
            let mut keys = std::collections::HashSet::new();
            std::sync::Arc::new(collect_keys(&schema, &schema, &mut keys).then_some(keys))
        })
        .clone()
}

/// Gathers the property names `node` accepts into `keys`, following `$ref`s
/// and combinators. False when the node accepts keys it does not name.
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
    if obj
        .get("additionalProperties")
        .is_some_and(|a| a != &Value::Bool(false))
    {
        return false;
    }
    let mut constrained = obj.contains_key("$ref");
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        keys.extend(props.keys().map(|k| canonical_key(k)));
        constrained = true;
    }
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

/// A key's spelling-insensitive form, so a camelCase field's snake_case
/// serde alias (`#[snake_aliases]`) matches it.
fn canonical_key(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Run-mode switches any tool may receive, whether or not its Args declare them.
const AMBIENT_SWITCHES: [&str; 2] = [contract::plan::EXECUTE_FIELD, contract::plan::DRY_RUN_FIELD];

/// Refuses arg keys the tool does not take. serde would drop them silently, so
/// a misspelled or misplaced field (e.g. a target system) would run the call
/// with that input missing instead of failing.
fn reject_unknown_keys(tool: &str, args: &Value, accepted: &AcceptedKeys) -> Result<()> {
    let (Some(accepted), Some(obj)) = (accepted, args.as_object()) else {
        return Ok(());
    };
    let mut unknown: Vec<&str> = obj
        .keys()
        // A generic client may send the execute / dry-run switch to an ungated
        // tool, where it is meaningless rather than a misdirected input.
        .filter(|k| {
            let key = canonical_key(k);
            !AMBIENT_SWITCHES.iter().any(|s| canonical_key(s) == key) && !accepted.contains(&key)
        })
        .map(String::as_str)
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(contract::OrcaError::invalid(format!(
        "invalid args for {tool}: unknown field(s) {}",
        unknown
            .iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .with_code("args.invalid")
    .into())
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

/// [`parse_args`] for a surface whose tools are not `OrcaTool`s.
pub(crate) fn parse_named_args<A: serde::de::DeserializeOwned>(
    tool: &str,
    args: Value,
) -> Result<A> {
    serde_path_to_error::deserialize(args).map_err(|e| {
        contract::OrcaError::invalid(format!("invalid args for {tool}: {e}"))
            .with_code("args.invalid")
            .into()
    })
}

/// Asserts `err` is an `Invalid` refusal whose message contains `needle`.
#[cfg(test)]
pub(crate) fn assert_invalid(err: &anyhow::Error, needle: &str) {
    let oe = err
        .downcast_ref::<contract::OrcaError>()
        .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
    assert_eq!(oe.kind, contract::ErrorKind::Invalid, "{oe}");
    assert!(oe.message.contains(needle), "{oe}");
}

/// Object-safe version of OrcaTool. Implemented automatically for any OrcaTool via ToolWrapper.
pub trait ErasedTool: Send + Sync {
    /// Mirrors `OrcaToolDef::ID`.
    fn id(&self) -> Option<&'static str>;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    /// Whether this tool may be invoked by a paired system via `mesh/exec`.
    fn remote_ok(&self) -> bool;
    /// Minimum role required to invoke this tool via authenticated surfaces
    /// (REST). Mirrors `OrcaToolDef::REQUIRED_ROLE`. CLI / loopback / MCP-stdio
    /// are not gated here — those run in-process as the daemon owner.
    fn required_role(&self) -> &'static str;
    /// Whether this tool is a data mutation (write against an external managed
    /// system). Mirrors `OrcaToolDef::DATA_MUTATION`. Lets a non-admin identity
    /// holding the `can_mutate` opt-in invoke it despite `required_role` being
    /// `"admin"`; control-plane admin tools leave this false.
    fn data_mutation(&self) -> bool;
    /// Mirrors `OrcaToolDef::REQUIRES_SECOND_FACTOR`.
    fn requires_second_factor(&self) -> bool;
    /// Whether this tool applies changes and can be previewed. Mirrors
    /// `OrcaToolDef::EXECUTE_GATED`: it executes by default, and with
    /// `dryRun: true` [`Self::run_json`] returns an `ExecutionPlan` without
    /// running the body.
    fn execute_gated(&self) -> bool;
    /// Mirrors `OrcaToolDef::RISK`.
    fn risk(&self) -> contract::Risk;
    /// Whether this ungated tool honours `dryRun` in its own body. Mirrors
    /// `OrcaToolDef::DRY_RUN_AWARE`.
    fn dry_run_aware(&self) -> bool;
    /// Whether this tool clears its apply opt-ins before a dry run is
    /// forwarded. Mirrors `OrcaToolDef::DRY_RUN_NEUTRALIZES`.
    fn dry_run_neutralizes(&self) -> bool;
    /// Mirrors `OrcaToolDef::REACHES`.
    fn reaches(&self) -> &'static [&'static str];
    fn tool_calls(&self) -> &'static [&'static str];
    fn tool_callable(&self) -> bool;
    fn remote_admin(&self) -> bool;
    /// JSON Schema for this tool's Args — used for MCP tools/list, CLI flag generation,
    /// OpenAPI request body, and TS `.d.ts` emission.
    fn input_schema(&self) -> Value;
    /// JSON Schema for this tool's Output — used for OpenAPI response body and
    /// TS `.d.ts` emission.
    fn output_schema(&self) -> Value;
    /// Deserialize args from JSON, run the tool, return output as JSON value.
    fn run_json<'a>(&'a self, args: Value, ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Value>>;
}

/// Zero-sized wrapper that implements ErasedTool for any T: OrcaTool.
pub struct ToolWrapper<T>(pub PhantomData<T>);

// PhantomData<T> is Send+Sync when T: Send+Sync, which OrcaTool requires.
unsafe impl<T: OrcaTool> Send for ToolWrapper<T> {}
unsafe impl<T: OrcaTool> Sync for ToolWrapper<T> {}

impl<T: OrcaTool> ErasedTool for ToolWrapper<T> {
    fn id(&self) -> Option<&'static str> {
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

    fn requires_second_factor(&self) -> bool {
        T::REQUIRES_SECOND_FACTOR
    }

    fn execute_gated(&self) -> bool {
        T::EXECUTE_GATED
    }

    fn risk(&self) -> contract::Risk {
        T::RISK
    }

    fn dry_run_aware(&self) -> bool {
        T::DRY_RUN_AWARE
    }

    fn reaches(&self) -> &'static [&'static str] {
        T::REACHES
    }

    fn tool_calls(&self) -> &'static [&'static str] {
        T::TOOL_CALLS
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
        let schema = schema_for::<T::Args>();
        // A gated tool's Args deliberately do not carry `dryRun` — the gate
        // reads it off the raw args. Advertise it here so OpenAPI, MCP
        // tools/list and CLI flag generation all show it instead of it being
        // an undocumented magic field.
        if T::EXECUTE_GATED || T::DRY_RUN_AWARE {
            return with_dry_run_opt_in(schema, T::EXECUTE_GATED);
        }
        schema
    }

    fn output_schema(&self) -> Value {
        schema_for::<T::Output>()
    }

    fn run_json<'a>(&'a self, args: Value, ctx: &'a ToolCtx) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            // Every caller-bearing call is authorized here, not only at the
            // surface: `run_json` is the one path REST, MCP, CLI and mesh/exec
            // all funnel through, so a surface that mis-keys its own gate (an
            // encoded path, a missed re-check) still cannot reach the body.
            // A token with no resolvable user has no role, so it reaches only
            // `any` tools; otherwise no caller is an in-process owner path.
            if ctx.has_no_role() && T::REQUIRED_ROLE != "any" {
                return Err(contract::OrcaError::forbidden(utils::refusal::deny(
                    T::NAME,
                    &format!(
                        "requires role '{}'; a token with no resolvable user has no role",
                        T::REQUIRED_ROLE
                    ),
                ))
                .into());
            }
            if let Some(caller) = ctx.relay_caller()
                && !crate::tool_roles::authorize(
                    &caller.role,
                    caller.can_mutate,
                    T::REQUIRED_ROLE,
                    T::DATA_MUTATION,
                )
            {
                return Err(contract::OrcaError::forbidden(utils::refusal::deny(
                    T::NAME,
                    &format!(
                        "requires role '{}'; caller '{}' has '{}'",
                        T::REQUIRED_ROLE,
                        caller.username,
                        caller.role
                    ),
                ))
                .into());
            }
            if !ctx.owner_cli()
                && !crate::tool_roles::second_factor_ok(
                    T::REQUIRES_SECOND_FACTOR,
                    ctx.second_factor(),
                )
            {
                return Err(contract::OrcaError::forbidden(utils::refusal::deny(
                    T::NAME,
                    "requires a verified second factor",
                ))
                .into());
            }
            // Gated verbs execute by default; `dryRun: true` describes and
            // returns without entering the body, so a plan cannot half-apply.
            // The role check above runs first: an admin verb's dry run is
            // admin-only too.
            // `dryRun` is stripped from every tool's args before typed
            // deserialization, so no verb can silently ignore it: gated verbs
            // plan, dry-run-aware verbs run with `ctx.dry_run()` set, and any
            // other verb refuses.
            let dry_run = dry_run_requested(&args)?;
            let mut args = without_dry_run_field(args);
            let mut dry_run_ctx;
            let mut ctx = ctx;
            if T::EXECUTE_GATED {
                if let Some(obj) = args.as_object_mut() {
                    obj.remove(contract::plan::EXECUTE_FIELD);
                }
                if dry_run {
                    // A plan for inputs the verb would refuse is a false
                    // promise, so they are rejected here exactly as an apply
                    // would reject them.
                    parse_args::<T>(args.clone(), ctx)?;
                    let plan = contract::plan::ExecutionPlan::generic(T::NAME, args.into());
                    return serde_json::to_value(&plan).map_err(|e| {
                        anyhow::anyhow!("failed to serialize plan for {}: {e}", T::NAME)
                    });
                }
            } else if dry_run {
                if !T::DRY_RUN_AWARE {
                    return Err(contract::OrcaError::invalid(format!(
                        "{} does not support dryRun",
                        T::NAME
                    ))
                    .with_code("args.invalid")
                    .into());
                }
                dry_run_ctx = ctx.clone();
                dry_run_ctx.set_dry_run(true);
                ctx = &dry_run_ctx;
            }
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

/// Absent or `false` executes, `true` dry-runs. Any other value is refused:
/// guessing either way would apply a change the caller meant to preview, or
/// silently skip one they meant to apply.
pub(crate) fn dry_run_requested(args: &Value) -> Result<bool> {
    match args.get(contract::plan::DRY_RUN_FIELD) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(other) => Err(contract::OrcaError::invalid(format!(
            "dryRun must be a boolean, got {other}"
        ))
        .with_code("args.invalid")
        .into()),
    }
}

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

fn without_dry_run_field(mut args: Value) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.remove(contract::plan::DRY_RUN_FIELD);
    }
    args
}

/// Advertise the `dryRun` opt-in on a gated or dry-run-aware tool's input
/// schema, plus the deprecated `execute` no-op on a gated one. Leaves an existing property of either name
/// alone — a verb that models its own keeps its documentation.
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
        if !gated {
            return schema;
        }
        map.entry(contract::plan::EXECUTE_FIELD)
            .or_insert_with(|| {
                serde_json::json!({
                    "type": "boolean",
                    "deprecated": true,
                    "description": "Deprecated no-op: the change is applied by default. Use dryRun to preview.",
                })
            });
    }
    schema
}

fn schema_for<T: schemars::JsonSchema>() -> Value {
    sanitize_schema(schemars::schema_for!(T).into())
}

/// Strip schemars bookkeeping keys and coerce typeless properties into a
/// shape MCP clients accept. Split from `schema_for` so the non-object-root
/// path is reachable in tests (schemars always emits an object root, so it
/// can't be hit through the generic helper).
fn sanitize_schema(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    normalize_schema(&mut v);
    v
}

/// Coerce untyped property schemas into a concrete shape.
///
/// `serde_json::Value` fields render as a typeless "any" schema (no `type`
/// key). MCP clients reject input-schema properties they can't resolve to a
/// JSON type, and one bad tool fails the entire `tools/list`. We treat any
/// property schema that lacks a `type` and any other type-discriminating
/// keyword as an open object.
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

/// Give an open "any" property schema a concrete object type so MCP clients
/// accept it. Leaves any schema that already resolves to a type untouched.
fn coerce_untyped(prop: &mut Value) {
    let has_type = match prop {
        Value::Object(m) => ["type", "$ref", "oneOf", "anyOf", "allOf", "enum", "const"]
            .iter()
            .any(|k| m.contains_key(*k)),
        // `true`/`{}` are valid "any" schemas with no type information.
        Value::Bool(_) => false,
        _ => true,
    };
    if has_type {
        return;
    }

    let mut m = match prop.take() {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    m.insert("type".into(), Value::String("object".into()));
    m.insert("additionalProperties".into(), Value::Bool(true));
    *prop = Value::Object(m);
}

/// Render a JSON value as the plain-text form that MCP/CLI consumers expect.
/// String values pass through; anything else is pretty-printed JSON.
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use contract::{OrcaTool, OrcaToolDef, ToolCtx};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Args {
        n: i64,
    }

    #[test]
    fn untyped_value_property_is_coerced_to_open_object() {
        #[derive(JsonSchema)]
        #[allow(dead_code)]
        struct OpaqueArgs {
            variables: Option<Value>,
            name: String,
        }

        let schema = schema_for::<OpaqueArgs>();
        let variables = &schema["properties"]["variables"];
        assert_eq!(variables["type"], Value::String("object".into()));
        assert_eq!(variables["additionalProperties"], Value::Bool(true));

        // A concretely-typed property must be left untouched.
        assert_eq!(schema["properties"]["name"]["type"], "string");
    }

    #[test]
    fn coerce_untyped_open_object_preserves_existing_keys() {
        // Object with no type-discriminating keyword → coerced, but its
        // existing keys (e.g. description) are preserved. Covers the
        // `take() => Object` arm.
        let mut prop = serde_json::json!({ "description": "freeform" });
        coerce_untyped(&mut prop);
        assert_eq!(prop["type"], "object");
        assert_eq!(prop["additionalProperties"], Value::Bool(true));
        assert_eq!(prop["description"], "freeform");
    }

    #[test]
    fn coerce_untyped_handles_bool_any_schema() {
        // A bare `true`/`{}` "any" schema (what an untyped `Value` emits) is
        // coerced into an open object. Covers the `Bool` + `take() => _` arm.
        let mut prop = Value::Bool(true);
        coerce_untyped(&mut prop);
        assert_eq!(prop["type"], "object");
        assert_eq!(prop["additionalProperties"], Value::Bool(true));
    }

    #[test]
    fn coerce_untyped_leaves_typed_and_non_schema_values_alone() {
        // Already-typed object: untouched.
        let mut typed = serde_json::json!({ "type": "string" });
        coerce_untyped(&mut typed);
        assert_eq!(typed, serde_json::json!({ "type": "string" }));

        // Each type-discriminating keyword short-circuits.
        for key in ["$ref", "oneOf", "anyOf", "allOf", "enum", "const"] {
            let mut prop = serde_json::json!({ key: "x" });
            coerce_untyped(&mut prop);
            assert!(
                prop.get("additionalProperties").is_none(),
                "{key} was coerced"
            );
        }

        // A non-object, non-bool value is not a schema we rewrite. Covers
        // the `_ => true` arm.
        let mut scalar = Value::String("not-a-schema".into());
        coerce_untyped(&mut scalar);
        assert_eq!(scalar, Value::String("not-a-schema".into()));
    }

    #[test]
    fn normalize_schema_recurses_into_combinators_and_nested_containers() {
        // Untyped `Value` properties nested inside oneOf/anyOf/allOf, items,
        // and additionalProperties must all be coerced. Covers the
        // combinator-array recursion arm.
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
        // Early-return path: a non-object node is left untouched.
        let mut node = Value::String("scalar".into());
        normalize_schema(&mut node);
        assert_eq!(node, Value::String("scalar".into()));
    }

    #[derive(Serialize, Deserialize, JsonSchema)]
    struct Out {
        doubled: i64,
    }

    struct DoubleTool;

    impl OrcaToolDef for DoubleTool {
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

    #[derive(Deserialize, JsonSchema)]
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

    fn ctx() -> ToolCtx {
        use contract::config::{Config, Model};
        ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/test.db"),
            ports: Default::default(),
        }))
    }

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
        // Output schema must mention the field name to prove we routed through
        // the actual Output associated type, not the Args one.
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
        assert_invalid(&err, "unknown field(s) `system`");
    }

    fn keys_of(schema: Value) -> AcceptedKeys {
        let mut keys = std::collections::HashSet::new();
        collect_keys(&schema, &schema, &mut keys).then_some(keys)
    }

    #[test]
    fn accepted_keys_follow_flatten_refs_and_options() {
        #[derive(JsonSchema)]
        #[allow(dead_code)]
        #[serde(rename_all = "camelCase")]
        struct Inner {
            host_id: String,
        }
        #[derive(JsonSchema)]
        #[allow(dead_code)]
        struct Outer {
            #[serde(flatten)]
            inner: Inner,
            nested: Option<Inner>,
        }
        let keys = keys_of(schemars::schema_for!(Outer).to_value()).expect("closed");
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
    }

    #[test]
    fn open_args_accept_any_key() {
        #[derive(JsonSchema)]
        #[allow(dead_code)]
        struct WithMap {
            n: i64,
            #[serde(flatten)]
            rest: std::collections::HashMap<String, Value>,
        }
        assert!(keys_of(schemars::schema_for!(WithMap).to_value()).is_none());
        assert!(keys_of(schemars::schema_for!(Value).to_value()).is_none());
    }

    #[test]
    fn execute_is_tolerated_on_an_ungated_tool() {
        let keys = keys_of(schemars::schema_for!(Args).to_value());
        assert!(
            reject_unknown_keys("t", &serde_json::json!({"n": 1, "execute": true}), &keys).is_ok()
        );
    }

    #[test]
    fn dry_run_is_tolerated_on_an_ungated_tool() {
        let keys = keys_of(schemars::schema_for!(Args).to_value());
        for args in [
            serde_json::json!({"n": 1, "dryRun": true}),
            serde_json::json!({"n": 1, "dry_run": true}),
        ] {
            assert!(reject_unknown_keys("t", &args, &keys).is_ok(), "{args}");
        }
    }

    #[test]
    fn every_erased_method_is_exercised_on_all_tool_instantiations() {
        // Each `ToolWrapper<T>` monomorphization gets its own copy of every
        // method's regions. The other tests only call `run_json` on ErrTool /
        // BrokenSerializeTool, leaving their metadata + schema regions (and
        // `schema_for::<BrokenOut>`) uncovered. Exercise every method on every
        // wrapper so no instantiation has dead regions.
        let err = ToolWrapper::<ErrTool>(PhantomData);
        let broken = ToolWrapper::<BrokenSerializeTool>(PhantomData);
        let wrappers: [&dyn ErasedTool; 2] = [&err, &broken];
        for e in wrappers {
            assert!(!e.name().is_empty());
            assert!(!e.description().is_empty());
            // Default REMOTE_OK / REQUIRED_ROLE on these test tools.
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
        // Pretty-printed JSON has a newline; raw `.to_string()` would not.
        assert!(pretty.contains('\n'), "got: {pretty}");
        assert!(pretty.contains("\"a\""));
    }

    #[test]
    fn schema_for_handles_non_object_root_without_panicking() {
        // Real generic path: schemars always emits an object root.
        let s = schema_for::<bool>();
        let _ = s;
    }

    #[test]
    fn sanitize_schema_strips_bookkeeping_keys_from_object_root() {
        // Object root: `$schema`/`title` are removed, real keys kept, and
        // typeless properties are coerced.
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
        // Non-object root exercises the `as_object_mut()` None branch — only
        // reachable here, not via the generic `schema_for`.
        assert_eq!(sanitize_schema(Value::Bool(true)), Value::Bool(true));
        assert_eq!(sanitize_schema(Value::Null), Value::Null);
    }

    // ── execute gate (execute by default, dryRun opt-in) ─────────────────────
    //
    // The invariant these lock down: `dryRun: true` does NOTHING but plan, and
    // anything else applies. Each assertion checks *behaviour* (did the body
    // run), not just the returned shape.

    /// Targets whose body actually ran. A shared bool would be contaminated by
    /// tests running in parallel, so each test uses a UNIQUE target and asserts
    /// on that key alone — the gate must be provable without serializing tests.
    static RAN_TARGETS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn ran(target: &str) -> bool {
        RAN_TARGETS.lock().unwrap().iter().any(|t| t == target)
    }

    #[derive(Serialize, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct GatedArgs {
        target: String,
    }

    #[derive(Serialize, Deserialize, JsonSchema)]
    struct GatedOut {
        applied: String,
    }

    struct GatedTool;

    impl OrcaToolDef for GatedTool {
        const NAME: &'static str = "test.gated";
        const DESCRIPTION: &'static str = "applies a change";
        const EXECUTE_GATED: bool = true;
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

    // ── authorization (applies to execute and dry run alike) ─────────────────

    /// An admin-only data mutation — the shape nearly every gated verb has.
    struct AdminGatedTool;

    impl OrcaToolDef for AdminGatedTool {
        const NAME: &'static str = "test.admin_gated";
        const DESCRIPTION: &'static str = "applies an admin-only change";
        const EXECUTE_GATED: bool = true;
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

        // The distinction the whole check exists for: refusing is not the same
        // as returning a plan. A plan here would report a successful dry run
        // for a call that asked to apply and was denied.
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
        // Same escape hatch the REST middleware already honoured; moving the
        // check to dispatch must not narrow it, or every capability-scoped
        // token in the fleet stops working.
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
        // The surface gate is not the only gate: an ungated admin tool reached
        // through a surface that mis-keyed its own check must still refuse.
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
        // `test.gated` requires only the default role, so a member may plan it
        // without mutate permission.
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
        assert_invalid(&err, "invalid args for test.gated");
    }

    struct EchoHint;

    impl contract::ArgRefusalHint for EchoHint {
        fn hint(&self, _ctx: &ToolCtx, message: &str) -> Option<String> {
            message.contains("target").then(|| "hinted".to_string())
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
        assert_invalid(&err, "invalid args for test.gated: target: ");
        assert_invalid(&err, "; hinted");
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
        // Inputs are echoed without the gate's own field.
        assert_eq!(out["inputs"]["target"], serde_json::json!(target));
        assert!(out["inputs"].get("dryRun").is_none(), "{out}");
        // Generic plans must not claim detail they do not have.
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
        // GatedArgs is `deny_unknown_fields`: a leaked gate field would fail
        // to deserialize, so the strip is a hard requirement.
        let ctx = ctx();
        for (i, extra) in [
            serde_json::json!({ "dryRun": false }),
            serde_json::json!({ "execute": true }),
            serde_json::json!({ "execute": false }),
        ]
        .into_iter()
        .enumerate()
        {
            let target = format!("strip-target-{i}");
            let mut args = serde_json::json!({ "target": target });
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let out = gated()
                .run_json(args.clone(), &ctx)
                .await
                .unwrap_or_else(|e| panic!("{args} reached the verb's typed Args: {e}"));
            assert_eq!(out["applied"], serde_json::json!(target), "{args}");
        }
    }

    #[tokio::test]
    async fn legacy_execute_is_a_no_op() {
        let ctx = ctx();
        // `execute: false` executes like any call without dryRun.
        let target = "legacy-execute-false";
        gated()
            .run_json(
                serde_json::json!({ "target": target, "execute": false }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(ran(target));
        // `execute: true` alongside dryRun does not override the dry run.
        let target = "legacy-execute-with-dry-run";
        let out = gated()
            .run_json(
                serde_json::json!({ "target": target, "execute": true, "dryRun": true }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(out["dryRun"], serde_json::json!(true));
        assert!(!ran(target));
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

    #[derive(Serialize, Deserialize, JsonSchema)]
    struct AwareOut {
        saw_dry_run: bool,
    }

    struct AwareTool;

    impl OrcaToolDef for AwareTool {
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
        assert_eq!(
            gated_schema["properties"]["execute"]["deprecated"],
            serde_json::json!(true),
            "legacy execute stays documented as deprecated: {gated_schema}"
        );
        // The verb's own field survives the injection.
        assert!(gated_schema["properties"]["target"].is_object());

        let plain = ToolWrapper::<DoubleTool>(PhantomData).input_schema();
        assert!(
            plain["properties"].get("dryRun").is_none()
                && plain["properties"].get("execute").is_none(),
            "ungated tool must not advertise a gate it does not honour"
        );
    }

    #[test]
    fn execute_gated_is_forwarded_and_defaults_off() {
        assert!(gated().execute_gated());
        assert!(
            !ToolWrapper::<DoubleTool>(PhantomData).execute_gated(),
            "EXECUTE_GATED must default off so existing tools are unaffected"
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
