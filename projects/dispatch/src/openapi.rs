//! OpenAPI registration for every `#[orca_tool]`.
//!
//! Counterpart to `ToolRegistration` (which drives MCP/REST dispatch and CLI):
//! every annotated tool *also* submits an `OpenApiToolRegistration` so the
//! generated OpenAPI 3.1 spec includes a `POST /api/v1/<name>` entry with
//! the Args request body schema and the Output 200-response schema — both
//! derived from schemars JSON Schema (Draft 2020-12, native to OpenAPI 3.1).

#![allow(clippy::disallowed_types)] // OpenAPI spec construction is dynamic JSON

use serde_json::{Map, Value, json};

/// One entry per `#[orca_tool]`. The macro fills `args_schema` / `output_schema`
/// with thunks that call `schemars::schema_for!(T)` lazily so we don't pay the
/// cost unless someone actually emits the spec.
pub struct OpenApiToolRegistration {
    pub name: &'static str,
    /// Short human-friendly title from `#[orca_tool(..., title = "...")]`.
    pub title: Option<&'static str>,
    pub description: &'static str,
    pub domain: &'static str,
    pub args_schema: fn() -> Value,
    pub output_schema: fn() -> Value,
}

inventory::collect!(OpenApiToolRegistration);

/// Walk every inventory entry and inject a `POST /api/v1/<name>` path into
/// the given spec value. Mutates `spec` in place.
pub fn inject_tool_paths(spec: &mut Value) {
    let Some(obj) = spec.as_object_mut() else {
        return;
    };

    // OpenAPI 3.1 + 2020-12 schema dialect. Schemars 1.x emits 2020-12 natively.
    obj.insert("openapi".to_string(), Value::String("3.1.0".to_string()));
    obj.insert(
        "jsonSchemaDialect".to_string(),
        Value::String("https://json-schema.org/draft/2020-12/schema".to_string()),
    );

    // Declare the cookie-based session as a security scheme so Scalar's
    // per-operation UI can show a lock icon and explain how to authenticate.
    // The Scalar wrapper page (`render_scalar` in server) renders an inline
    // sign-in widget that calls `/api/auth/web/signin` and lets the browser
    // cookie jar do the rest — every subsequent "try it" request is
    // same-origin so the cookie auto-attaches.
    let components = obj
        .entry("components".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(c) = components.as_object_mut() {
        let schemes = c
            .entry("securitySchemes".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(s) = schemes.as_object_mut() {
            s.insert(
                "cookieAuth".to_string(),
                json!({
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "orca_session",
                    "description": "Browser session cookie issued by `POST /api/auth/web/signin`. Sign in via the widget at the top of this page; the cookie auto-attaches to every same-origin Try-It request."
                }),
            );
        }
    }
    obj.insert(
        "security".to_string(),
        Value::Array(vec![json!({ "cookieAuth": [] })]),
    );

    let mut surface = Surface::default();
    for entry in inventory::iter::<OpenApiToolRegistration> {
        let dry_run = crate::registry::find(entry.name)
            .is_some_and(|t| t.execute_gated() || t.dry_run_aware());
        surface.add_tool(
            ToolOperation {
                name: entry.name,
                summary: entry.title.unwrap_or(entry.name),
                description: entry.description,
                tag: tag_for(entry.domain, entry.name),
                args_schema: (entry.args_schema)(),
                output_schema: (entry.output_schema)(),
                dry_run,
                cli_args: TOOL_CLI_ARGS,
                responses: TOOL_RESPONSES,
            },
            "",
        );
    }
    let tags = std::mem::take(&mut surface.tags);
    surface.merge_into(obj, "tool");
    merge_tool_tags(obj, &tags);
}

pub fn inject_plugin_tool_paths(spec: &mut Value, defs: &[Value]) -> Vec<String> {
    if defs.is_empty() {
        return Vec::new();
    }
    let Some(obj) = spec.as_object_mut() else {
        return Vec::new();
    };
    let mut conflicts = Vec::new();
    let mut surface = Surface::default();
    let mut path_collisions = std::collections::BTreeSet::new();
    for def in defs {
        let Some(name) = def.get("name").and_then(Value::as_str) else {
            conflicts.push(format!("plugin tool def without a name: {def}"));
            continue;
        };
        let path = tool_path(name);
        if surface.path_taken(obj, &path) {
            path_collisions.insert(path);
            continue;
        }
        let flag = |k: &str| def.get(k).and_then(Value::as_bool).unwrap_or(false);
        let domain = name.rsplit_once('.').map_or("", |(d, _)| d);
        surface.add_tool(
            ToolOperation {
                name,
                summary: name,
                description: def.get("description").and_then(Value::as_str).unwrap_or(""),
                tag: tag_for(domain, name),
                args_schema: def
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" })),
                output_schema: def.get("output_schema").cloned().unwrap_or(json!({})),
                dry_run: flag("execute_gated") || flag("dry_run_aware"),
                cli_args: TOOL_CLI_ARGS,
                responses: TOOL_RESPONSES,
            },
            tag_root(name),
        );
    }
    if !conflicts.is_empty() {
        tracing::warn!(?conflicts, "OpenAPI skipped plugin tool defs");
    }
    report_collisions("plugin tool path", &path_collisions);
    conflicts.extend(path_collisions.into_iter().map(|p| format!("path {p}")));
    let tags = std::mem::take(&mut surface.tags);
    let schema_collisions = surface.merge_into(obj, "plugin tool schema");
    conflicts.extend(schema_collisions.into_iter().map(|s| format!("schema {s}")));
    merge_tool_tags(obj, &tags);
    conflicts
}

fn tool_path(name: &str) -> String {
    format!("/api/v1/{name}")
}

struct ToolOperation<'a> {
    name: &'a str,
    summary: &'a str,
    description: &'a str,
    tag: String,
    args_schema: Value,
    output_schema: Value,
    dry_run: bool,
    cli_args: &'a str,
    responses: ResponseText,
}

struct ResponseText {
    ok: &'static str,
    not_found: &'static str,
    failed: &'static str,
}

const TOOL_CLI_ARGS: &str = "'<args-json>'";
const TOOL_RESPONSES: ResponseText = ResponseText {
    ok: "Tool result",
    not_found: "Unknown tool",
    failed: "Tool execution failed",
};
const UNIT_CLI_ARGS: &str = "--json '<args>'";
const UNIT_RESPONSES: ResponseText = ResponseText {
    ok: "Unit result",
    not_found: "Unknown unit op",
    failed: "Unit op failed",
};

#[derive(Default)]
struct Surface {
    paths: Map<String, Value>,
    defs: Map<String, Value>,
    collisions: std::collections::BTreeSet<String>,
    tags: std::collections::BTreeSet<String>,
}

impl Surface {
    fn path_taken(&self, obj: &Map<String, Value>, path: &str) -> bool {
        obj.get("paths").and_then(|p| p.get(path)).is_some() || self.paths.contains_key(path)
    }

    fn prepare_schemas(
        &mut self,
        mut args_schema: Value,
        mut output_schema: Value,
        defs_namespace: &str,
    ) -> (Value, Value) {
        for schema in [&mut args_schema, &mut output_schema] {
            hoist_defs(schema, defs_namespace, &mut self.defs, &mut self.collisions);
            normalize_schema(schema, defs_namespace);
        }
        (args_schema, output_schema)
    }

    fn add_tool(&mut self, op: ToolOperation<'_>, defs_namespace: &str) {
        let (args_schema, output_schema) =
            self.prepare_schemas(op.args_schema, op.output_schema, defs_namespace);
        let mut post = json!({
            "operationId": operation_id_for(op.name),
            "summary": op.summary,
        });
        let description = op
            .description
            .strip_prefix("[MUTATES STATE] ")
            .unwrap_or(op.description);
        if !description.is_empty()
            && description != op.summary
            && let Some(o) = post.as_object_mut()
        {
            o.insert("description".to_owned(), json!(description));
        }
        if let Some(o) = post.as_object_mut() {
            o.insert("tags".to_owned(), json!([op.tag]));
            o.insert(
                "x-codeSamples".to_owned(),
                code_samples(op.name, op.cli_args),
            );
            o.insert("requestBody".to_owned(), request_body(&args_schema));
            o.insert(
                "responses".to_owned(),
                json!({
                    "200": {
                        "description": op.responses.ok,
                        "content": {
                            "application/json": { "schema": output_schema }
                        }
                    },
                    "404": tool_error_response(op.responses.not_found),
                    "500": tool_error_response(op.responses.failed),
                }),
            );
            if op.dry_run {
                o.insert("parameters".to_owned(), json!([dry_run_query_parameter()]));
            }
        }
        self.tags.insert(op.tag);
        self.paths
            .insert(tool_path(op.name), json!({ "post": post }));
    }

    fn merge_into(
        mut self,
        obj: &mut Map<String, Value>,
        surface: &str,
    ) -> std::collections::BTreeSet<String> {
        if let Some(paths) = obj
            .entry("paths".to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
        {
            for (k, v) in self.paths {
                paths.entry(k).or_insert(v);
            }
        }
        if let Some(schemas) = obj
            .entry("components".to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .and_then(|c| {
                c.entry("schemas".to_owned())
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
            })
        {
            merge_schemas(schemas, self.defs, &mut self.collisions);
        }
        report_collisions(surface, &self.collisions);
        self.collisions
    }
}

fn code_samples(name: &str, cli_args: &str) -> Value {
    let cli_form = format!("orca {} {cli_args}", name.replace('.', " "));
    let mcp_sample = serde_json::to_string_pretty(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": mcp_name(name), "arguments": {} }
    }))
    .unwrap_or_default();
    json!([
        { "lang": "shell", "label": "CLI",  "source": cli_form },
        { "lang": "json",  "label": "MCP",  "source": mcp_sample },
    ])
}

fn request_body(schema: &Value) -> Value {
    json!({
        "required": true,
        "content": {
            "application/json": { "schema": schema }
        }
    })
}

fn merge_tool_tags(obj: &mut Map<String, Value>, tags_seen: &std::collections::BTreeSet<String>) {
    if tags_seen.is_empty() {
        return;
    }
    let mut grouped: std::collections::BTreeSet<String> = obj
        .get("x-tagGroups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|g| g.get("tags").and_then(Value::as_array))
        .flatten()
        .filter_map(|t| t.as_str().map(String::from))
        .collect();
    grouped.extend(tags_seen.iter().cloned());
    obj.insert(
        "x-tagGroups".to_owned(),
        Value::Array(build_tag_groups(&grouped)),
    );
    if let Some(arr) = obj
        .entry("tags".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
    {
        for tag in tags_seen {
            if !arr
                .iter()
                .any(|t| t.get("name").and_then(Value::as_str) == Some(tag.as_str()))
            {
                arr.push(json!({ "name": tag }));
            }
        }
    }
}

/// Inject the live, plugin-driven managed-unit surface into the spec: one
/// `POST /api/v1/<kind>.<verb|action>` per [`crate::unit_surface::UnitOp`], with
/// the op's typed input/output schemas. `unit` is internal — paths and tags key
/// on the kind (`vm`, `lxc`, `container`). Unlike [`inject_tool_paths`] (which
/// walks the static `inventory` slice), this reads the runtime provider catalog,
/// so the generated spec always reflects currently-loaded plugins. Call it after
/// `inject_tool_paths` so both sets of paths and hoisted defs coexist.
pub fn inject_unit_paths(spec: &mut Value) {
    let ops = crate::unit_surface::unit_ops();
    if ops.is_empty() {
        return;
    }
    let Some(obj) = spec.as_object_mut() else {
        return;
    };

    let mut surface = Surface::default();
    let mut path_collisions = std::collections::BTreeSet::new();

    for op in ops {
        let path = tool_path(&op.name);
        if surface.path_taken(obj, &path) {
            path_collisions.insert(path);
            continue;
        }
        surface.add_tool(
            ToolOperation {
                name: &op.name,
                summary: &op.name,
                description: &op.description,
                tag: op.kind.clone(),
                args_schema: op.input_schema,
                output_schema: op.output_schema,
                dry_run: false,
                cli_args: UNIT_CLI_ARGS,
                responses: UNIT_RESPONSES,
            },
            "",
        );
    }

    report_collisions("unit path", &path_collisions);
    let kinds = std::mem::take(&mut surface.tags);
    surface.merge_into(obj, "unit");

    if let Some(arr) = obj
        .entry("tags".to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
    {
        for kind in &kinds {
            let exists = arr
                .iter()
                .any(|t| t.get("name").and_then(|n| n.as_str()) == Some(kind.as_str()));
            if !exists {
                arr.push(json!({
                    "name": kind,
                    "description": format!("Managed {kind} units (live, plugin-driven)")
                }));
            }
        }
    }
    merge_tool_tags(obj, &kinds);
}

/// OpenAPI tag for one tool: the first TWO domain segments
/// (`auth.session.create` in domain `auth.session` → `auth.session`,
/// `system.info.claims` → `system.info`). Tags are flat and `x-tagGroups`
/// adds exactly one level above them, so two segments is the ceiling.
/// Empty-domain tools (bare top-level commands like `update`) tag by their
/// own NAME so they land in a sensibly-named nav group, not "".
fn tag_for(domain: &str, name: &str) -> String {
    if domain.is_empty() {
        return name.to_string();
    }
    let mut it = domain.split('.');
    match (it.next(), it.next()) {
        (Some(a), Some(b)) => format!("{a}.{b}"),
        _ => domain.to_string(),
    }
}

/// Root segment of a tag — the `x-tagGroups` bucket it belongs to.
fn tag_root(tag: &str) -> &str {
    tag.split('.').next().unwrap_or(tag)
}

/// Group label for a root segment, title-cased so it can never equal a tag
/// name (tags are lowercase dotted): `storage` → `Storage`,
/// `plugin-data` → `Plugin Data`. Derived mechanically — no category map.
fn tag_group_name(root: &str) -> String {
    root.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bucket flat tags into one `x-tagGroups` entry per ROOT segment. Input is a
/// `BTreeSet`, so both the group order and the tag order inside each group are
/// deterministic.
fn build_tag_groups(tags: &std::collections::BTreeSet<String>) -> Vec<Value> {
    let mut by_root: std::collections::BTreeMap<&str, Vec<&str>> =
        std::collections::BTreeMap::new();
    for tag in tags {
        by_root.entry(tag_root(tag)).or_default().push(tag);
    }
    by_root
        .into_iter()
        .map(|(root, tags)| json!({ "name": tag_group_name(root), "tags": tags }))
        .collect()
}

fn dry_run_query_parameter() -> Value {
    json!({
        "name": contract::plan::DRY_RUN_FIELD,
        "in": "query",
        "required": false,
        "schema": { "type": "boolean", "default": false },
        "description": "Describe the change without applying it. Omitted or false applies the change; only `true` and `false` are accepted. Equivalent to `dryRun` in the body; the two must agree when both are given."
    })
}

fn tool_error_response(desc: &str) -> Value {
    json!({
        "description": desc,
        "content": {
            "application/json": {
                "schema": {
                    "type": "object",
                    "properties": { "error": { "type": "string" } },
                    "required": ["error"]
                }
            }
        }
    })
}

/// Two distinct Rust types with the same ident land on one `$defs` key, and
/// the first body to arrive (which depends on `inventory` link order) would
/// describe both. A name already present with a different body is recorded in
/// `collisions` and the existing body kept; callers report them.
fn hoist_defs(
    schema: &mut Value,
    namespace: &str,
    out: &mut Map<String, Value>,
    collisions: &mut std::collections::BTreeSet<String>,
) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    if let Some(Value::Object(defs)) = obj.remove("$defs") {
        for (name, mut def) in defs {
            normalize_schema(&mut def, namespace);
            let name = component_name(namespace, &name);
            match out.get(&name) {
                Some(existing) if *existing != def => {
                    collisions.insert(name);
                }
                Some(_) => {}
                None => {
                    out.insert(name, def);
                }
            }
        }
    }
}

fn component_name(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}.{name}")
    }
}

fn normalize_schema(v: &mut Value, namespace: &str) {
    rewrite_refs(v, namespace);
    wrap_ref_siblings(v);
    strip_meta(v);
}

/// Merge hoisted defs into `components.schemas`. An existing entry (a
/// utoipa-registered schema, or one an earlier injector placed) is never
/// clobbered; a different body under the same name is recorded instead.
fn merge_schemas(
    schemas: &mut Map<String, Value>,
    defs: Map<String, Value>,
    collisions: &mut std::collections::BTreeSet<String>,
) {
    for (name, def) in defs {
        match schemas.get(&name) {
            Some(existing) if *existing != def => {
                collisions.insert(name);
            }
            Some(_) => {}
            None => {
                schemas.insert(name, def);
            }
        }
    }
}

/// Collisions are logged, not asserted: the unit surface comes from the
/// runtime plugin catalog, so a panic here would take down `/openapi.json`
/// over a plugin's type names. The static tool surface is held to zero by
/// `inventory-tests`' `no_duplicate_schema_names_in_the_spec`.
fn report_collisions(surface: &str, collisions: &std::collections::BTreeSet<String>) {
    if !collisions.is_empty() {
        tracing::warn!(
            surface,
            ?collisions,
            "OpenAPI names claimed twice with different definitions; the spec \
             keeps the first claimant"
        );
    }
}

/// Schema names that two **different** type bodies both claim across the whole
/// `#[orca_tool]` surface. Non-empty means the generated spec misdescribes at
/// least one type; the fix is to give one side a distinct name (a real rename
/// or `#[schemars(rename = "…")]`), never to pick a winner here.
///
/// Exposed so a test in a crate that actually links the tool buckets can assert
/// it is empty — `dispatch`'s own test binary links none, so the walk would be
/// vacuous here.
pub fn colliding_schema_names() -> Vec<String> {
    tool_surface_defs().1.into_iter().collect()
}

/// Tool-surface schema names whose body differs from the one already in
/// `components` — the `components.schemas` of a built spec, so a tool type
/// sharing a name with a utoipa-registered schema is caught. Defs are
/// post-processed as the built spec's are ([`inject_tool_paths`] then
/// [`replace_boolean_schemas`]).
pub fn colliding_schema_names_with(components: &Map<String, Value>) -> Vec<String> {
    let (mut defs, mut collisions) = tool_surface_defs();
    for v in defs.values_mut() {
        replace_boolean_schemas(v);
    }
    let mut existing = components.clone();
    merge_schemas(&mut existing, defs, &mut collisions);
    collisions.into_iter().collect()
}

fn tool_surface_defs() -> (Map<String, Value>, std::collections::BTreeSet<String>) {
    let mut defs: Map<String, Value> = Map::new();
    let mut collisions = std::collections::BTreeSet::new();
    for entry in inventory::iter::<OpenApiToolRegistration> {
        hoist_defs(&mut (entry.args_schema)(), "", &mut defs, &mut collisions);
        hoist_defs(&mut (entry.output_schema)(), "", &mut defs, &mut collisions);
    }
    (defs, collisions)
}

/// Rewrite all `$ref: "#/$defs/X"` → `$ref: "#/components/schemas/X"`,
/// recursively, in place.
fn rewrite_refs(v: &mut Value, namespace: &str) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get_mut("$ref")
                && let Some(rest) = s.strip_prefix("#/$defs/")
            {
                *s = format!("#/components/schemas/{}", component_name(namespace, rest));
            }
            for child in map.values_mut() {
                rewrite_refs(child, namespace);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                rewrite_refs(child, namespace);
            }
        }
        _ => {}
    }
}

/// Strip JSON-Schema-only meta keys that some OpenAPI tooling rejects
/// (notably `$schema` at the root of a schema object).
fn strip_meta(v: &mut Value) {
    if let Value::Object(map) = v {
        map.remove("$schema");
    }
}

/// Rewrite `{ $ref, ...other-keys }` siblings into `{ allOf: [{$ref}, {...other-keys}] }`.
///
/// Schemars 1.x emits this sibling shape for internally-tagged enum variants
/// (e.g. `MeshMember` via `#[serde(tag = "state")]`): the variant gets a `$ref`
/// to the inner struct PLUS inline `properties` / `required` constraining the
/// discriminator. JSON Schema 2020-12 permits sibling keys with `$ref`, but
/// OpenAPI 3.1 tooling like hey-api drops them — collapsing the discriminator
/// and breaking type-narrowing on the consumer (the `state` field disappears
/// from `MeshMember` on the TS side, forcing local casts at every callsite).
///
/// The `allOf` rewrite is semantically equivalent and survives every consumer
/// we've seen.
fn wrap_ref_siblings(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if map.contains_key("$ref") && map.len() > 1 {
                let mut ref_only = Map::new();
                let mut rest = Map::new();
                for (k, val) in std::mem::take(map) {
                    if k == "$ref" {
                        ref_only.insert(k, val);
                    } else {
                        rest.insert(k, val);
                    }
                }
                let mut all_of = vec![Value::Object(ref_only)];
                if !rest.is_empty() {
                    all_of.push(Value::Object(rest));
                }
                map.insert("allOf".to_string(), Value::Array(all_of));
            }
            for child in map.values_mut() {
                wrap_ref_siblings(child);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                wrap_ref_siblings(child);
            }
        }
        _ => {}
    }
}

/// Keywords whose value is one schema.
pub const SCHEMA_KEYS: &[&str] = &[
    "items",
    "additionalItems",
    "not",
    "contains",
    "propertyNames",
    "if",
    "then",
    "else",
    "schema",
    "unevaluatedItems",
    "unevaluatedProperties",
];
/// Keywords whose value is a list of schemas.
pub const SCHEMA_LIST_KEYS: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems"];
/// Keywords whose value maps names to schemas (`dependencies` values may also
/// be property-name lists, which hold no schema).
pub const SCHEMA_MAP_KEYS: &[&str] = &[
    "properties",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
    "$defs",
    "definitions",
    "schemas",
];
/// Keywords whose value is instance data, never a schema. `x-*` extensions
/// are data too.
pub const DATA_KEYS: &[&str] = &["example", "examples", "default", "const", "enum"];

/// True when `key` holds instance data rather than schema.
pub fn is_data_key(key: &str) -> bool {
    DATA_KEYS.contains(&key) || key.starts_with("x-")
}

/// Rewrite every boolean JSON Schema (`true` / `false`) in a schema position
/// to its object form (`{}` / `{"not": {}}`). Some OpenAPI generators (Apple's
/// swift-openapi-generator) can't parse boolean schemas. `additionalProperties`
/// is left alone: OpenAPI defines a boolean there.
pub fn replace_boolean_schemas(v: &mut Value) {
    fn object_form(v: &mut Value) {
        if let Value::Bool(b) = v {
            *v = if *b {
                serde_json::json!({})
            } else {
                serde_json::json!({ "not": {} })
            };
        }
        replace_boolean_schemas(v);
    }
    match v {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let key = key.as_str();
                if is_data_key(key) {
                    continue;
                }
                if SCHEMA_KEYS.contains(&key) {
                    object_form(child);
                } else if SCHEMA_LIST_KEYS.contains(&key)
                    && let Value::Array(list) = child
                {
                    list.iter_mut().for_each(object_form);
                } else if SCHEMA_MAP_KEYS.contains(&key)
                    && let Value::Object(schemas) = child
                {
                    // Map keys are names, not keywords: a property named
                    // `default` is still a schema.
                    schemas.values_mut().for_each(object_form);
                } else if key == "responses"
                    && let Value::Object(responses) = child
                {
                    // The `default` response is an object, not data.
                    responses.values_mut().for_each(replace_boolean_schemas);
                } else {
                    replace_boolean_schemas(child);
                }
            }
        }
        Value::Array(arr) => arr.iter_mut().for_each(replace_boolean_schemas),
        _ => {}
    }
}

/// Canonical MCP tool-name mangling: dots become underscores
/// (`system.mesh.peer.list` → `system_mesh_peer_list`). This is **non-injective** — a name
/// segment that itself contains an underscore (`containers.reconcile_dry`)
/// mangles to the same string as a dotted sibling (`containers.reconcile.dry`),
/// silently clobbering one in the generated MCP surface / hey-api SDK. The
/// build-time uniqueness assertion in `inventory-tests` guards against that;
/// the naming rule (no underscores in dotted-name segments) is what keeps the
/// map injective in practice.
pub fn mcp_name(name: &str) -> String {
    name.replace('.', "_")
}

/// `engine.list` → `engineList`. camelCase the dotted tool name so hey-api
/// generates an idiomatic JS method name per tool. Also collapses `_`/`-`, so
/// it shares `mcp_name`'s non-injectivity — see the uniqueness assertion.
pub fn operation_id_for(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        match c {
            '.' | '_' | '-' => upper = true,
            _ => {
                if upper {
                    out.extend(c.to_uppercase());
                    upper = false;
                } else {
                    out.push(c);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_id_camelcases_dotted_names() {
        assert_eq!(operation_id_for("engine.list"), "engineList");
        assert_eq!(operation_id_for("system.cert_status"), "systemCertStatus");
        assert_eq!(operation_id_for("host.info"), "hostInfo");
    }

    #[test]
    fn tag_for_truncates_to_two_segments() {
        assert_eq!(
            tag_for("auth.session", "auth.session.create"),
            "auth.session"
        );
        assert_eq!(
            tag_for("storage.mount", "storage.mount.create"),
            "storage.mount"
        );
        assert_eq!(tag_for("auth", "auth.whoami"), "auth");
        assert_eq!(
            tag_for("system.info.claims", "system.info.claims.get"),
            "system.info"
        );
        assert_eq!(tag_for("", "update"), "update");
    }

    #[test]
    fn tag_root_is_first_segment() {
        assert_eq!(tag_root("storage.mount"), "storage");
        assert_eq!(tag_root("auth"), "auth");
    }

    #[test]
    fn tag_group_name_title_cases_root() {
        assert_eq!(tag_group_name("storage"), "Storage");
        assert_eq!(tag_group_name("plugin-data"), "Plugin Data");
        assert_eq!(tag_group_name("system_info"), "System Info");
        // Must never equal the tag it groups, or Scalar renders it twice.
        assert_ne!(tag_group_name("storage"), "storage");
    }

    #[test]
    fn build_tag_groups_nests_by_root_deterministically() {
        let tags: std::collections::BTreeSet<String> = [
            "storage.share",
            "storage",
            "auth.session",
            "storage.mount",
            "update",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let groups = build_tag_groups(&tags);
        assert_eq!(
            groups,
            vec![
                json!({ "name": "Auth", "tags": ["auth.session"] }),
                json!({ "name": "Storage", "tags": ["storage", "storage.mount", "storage.share"] }),
                json!({ "name": "Update", "tags": ["update"] }),
            ]
        );
        // No group name may equal a tag name, or Scalar renders it twice.
        for g in &groups {
            let name = g["name"].as_str().unwrap();
            assert!(!tags.contains(name), "group {name} collides with a tag");
        }
    }

    #[test]
    fn inject_sets_3_1_and_dialect() {
        let mut spec = json!({ "openapi": "3.0.3", "paths": {} });
        inject_tool_paths(&mut spec);
        assert_eq!(spec["openapi"], "3.1.0");
        assert!(spec["jsonSchemaDialect"].is_string());
    }

    #[test]
    fn rewrite_refs_handles_nested() {
        let mut v = json!({
            "properties": {
                "child": { "$ref": "#/$defs/Foo" },
                "list": [{ "$ref": "#/$defs/Bar" }]
            }
        });
        rewrite_refs(&mut v, "");
        assert_eq!(v["properties"]["child"]["$ref"], "#/components/schemas/Foo");
        assert_eq!(
            v["properties"]["list"][0]["$ref"],
            "#/components/schemas/Bar"
        );
    }

    #[test]
    fn wrap_ref_siblings_lifts_discriminator_into_all_of() {
        // Schemars emits this shape for `#[serde(tag = "state")]` variants —
        // `$ref` to the inner struct + sibling `properties`/`required` for
        // the tag. hey-api drops the siblings; the allOf form survives.
        let mut v = json!({
            "oneOf": [
                {
                    "$ref": "#/components/schemas/MeshPeerDto",
                    "properties": { "state": { "type": "string", "const": "joined" } },
                    "required": ["state"]
                }
            ]
        });
        wrap_ref_siblings(&mut v);
        let variant = &v["oneOf"][0];
        assert!(variant.get("$ref").is_none());
        assert!(variant.get("properties").is_none());
        let all_of = variant["allOf"].as_array().expect("allOf");
        assert_eq!(all_of.len(), 2);
        assert_eq!(all_of[0]["$ref"], "#/components/schemas/MeshPeerDto");
        assert_eq!(all_of[1]["properties"]["state"]["const"], "joined");
        assert_eq!(all_of[1]["required"][0], "state");
    }

    #[test]
    fn boolean_schemas_become_objects_but_additional_properties_stays() {
        let mut v = json!({
            "properties": { "body": true, "never": false },
            "items": true,
            "anyOf": [true, { "type": "string" }],
            "additionalProperties": false,
        });
        replace_boolean_schemas(&mut v);
        assert_eq!(
            v,
            json!({
                "properties": { "body": {}, "never": { "not": {} } },
                "items": {},
                "anyOf": [{}, { "type": "string" }],
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn data_keys_are_left_alone_but_same_named_properties_are_schemas() {
        let mut v = json!({
            "default": true,
            "const": false,
            "enum": [true, false],
            "examples": [{ "items": true }],
            "x-flag": { "items": true },
            "additionalItems": false,
            "definitions": { "Any": true },
            "dependencies": { "a": true, "b": ["c"] },
            "properties": { "default": true },
            "responses": { "default": { "schema": true } },
        });
        replace_boolean_schemas(&mut v);
        assert_eq!(
            v,
            json!({
                "default": true,
                "const": false,
                "enum": [true, false],
                "examples": [{ "items": true }],
                "x-flag": { "items": true },
                "additionalItems": { "not": {} },
                "definitions": { "Any": {} },
                "dependencies": { "a": {}, "b": ["c"] },
                "properties": { "default": {} },
                "responses": { "default": { "schema": {} } },
            })
        );
    }

    #[test]
    fn wrap_ref_siblings_leaves_lone_refs_alone() {
        let mut v = json!({ "$ref": "#/components/schemas/Foo" });
        wrap_ref_siblings(&mut v);
        assert_eq!(v["$ref"], "#/components/schemas/Foo");
        assert!(v.get("allOf").is_none());
    }

    #[test]
    fn hoist_defs_moves_and_clears() {
        let mut schema = json!({ "type": "object", "$defs": { "Foo": { "type": "string" } } });
        let mut out = Map::new();
        let mut collisions = std::collections::BTreeSet::new();
        hoist_defs(&mut schema, "", &mut out, &mut collisions);
        assert!(schema.get("$defs").is_none());
        assert_eq!(out.get("Foo").unwrap(), &json!({ "type": "string" }));
    }

    #[test]
    fn hoist_defs_reports_a_name_claimed_by_two_different_bodies() {
        // The bug this guards: `or_insert` kept the first body and dropped the
        // second without a word, so one of the two types shipped the other's
        // schema — and which one won moved with `inventory` link order.
        let mut a = json!({ "$defs": { "Dup": { "type": "string" }, "Same": { "type": "null" } } });
        let mut b =
            json!({ "$defs": { "Dup": { "type": "integer" }, "Same": { "type": "null" } } });
        let mut out = Map::new();
        let mut collisions = std::collections::BTreeSet::new();
        hoist_defs(&mut a, "", &mut out, &mut collisions);
        hoist_defs(&mut b, "", &mut out, &mut collisions);
        assert_eq!(collisions.iter().cloned().collect::<Vec<_>>(), ["Dup"]);
        // An identical repeat of the same type is not a collision.
        assert_eq!(out.get("Same").unwrap(), &json!({ "type": "null" }));
    }

    #[test]
    fn merge_schemas_keeps_the_existing_body_and_records_a_clash() {
        let mut schemas = Map::new();
        schemas.insert("Dup".into(), json!({ "type": "string" }));
        schemas.insert("Same".into(), json!({ "type": "null" }));
        let mut defs = Map::new();
        defs.insert("Dup".into(), json!({ "type": "integer" }));
        defs.insert("Same".into(), json!({ "type": "null" }));
        defs.insert("New".into(), json!({ "type": "boolean" }));
        let mut collisions = std::collections::BTreeSet::new();
        merge_schemas(&mut schemas, defs, &mut collisions);
        assert_eq!(collisions.iter().cloned().collect::<Vec<_>>(), ["Dup"]);
        assert_eq!(schemas["Dup"], json!({ "type": "string" }));
        assert_eq!(schemas["New"], json!({ "type": "boolean" }));
    }

    fn gizmo_def() -> Value {
        json!({
            "name": "gizmo.widget.get",
            "description": "[MUTATES STATE] Fetch a widget",
            "input_schema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "$defs": { "WidgetKind": { "type": "string" } }
            },
            "output_schema": {
                "type": "object",
                "properties": { "kind": { "$ref": "#/$defs/WidgetKind" } }
            },
            "execute_gated": true,
        })
    }

    #[test]
    fn inject_plugin_tool_paths_publishes_input_and_output_schemas() {
        let mut spec = json!({ "openapi": "3.1.0", "paths": {} });
        let conflicts = inject_plugin_tool_paths(&mut spec, &[gizmo_def()]);

        assert!(conflicts.is_empty(), "{conflicts:?}");
        let op = &spec["paths"]["/api/v1/gizmo.widget.get"]["post"];
        assert_eq!(op["tags"][0], "gizmo.widget");
        assert_eq!(op["description"], "Fetch a widget");
        let body = &op["requestBody"]["content"]["application/json"]["schema"];
        assert!(body["properties"]["id"].is_object());
        let out = &op["responses"]["200"]["content"]["application/json"]["schema"];
        assert_eq!(
            out["properties"]["kind"]["$ref"],
            "#/components/schemas/gizmo.WidgetKind"
        );
        assert!(spec["components"]["schemas"]["gizmo.WidgetKind"].is_object());
        assert_eq!(op["parameters"][0]["in"], "query");
        assert_eq!(spec["tags"][0]["name"], "gizmo.widget");
        assert_eq!(spec["x-tagGroups"][0]["name"], "Gizmo");
    }

    #[test]
    fn plugin_and_core_tools_build_the_same_operation() {
        let mut core = Surface::default();
        core.add_tool(
            ToolOperation {
                name: "gizmo.widget.get",
                summary: "gizmo.widget.get",
                description: "[MUTATES STATE] Fetch a widget",
                tag: "gizmo.widget".to_owned(),
                args_schema: gizmo_def()["input_schema"].clone(),
                output_schema: gizmo_def()["output_schema"].clone(),
                dry_run: true,
                cli_args: TOOL_CLI_ARGS,
                responses: TOOL_RESPONSES,
            },
            "gizmo",
        );
        let mut spec = json!({ "paths": {} });
        inject_plugin_tool_paths(&mut spec, &[gizmo_def()]);
        assert_eq!(
            spec["paths"]["/api/v1/gizmo.widget.get"],
            core.paths["/api/v1/gizmo.widget.get"]
        );
    }

    #[test]
    fn a_description_equal_to_the_summary_or_empty_is_omitted() {
        let mut spec = json!({ "paths": {} });
        inject_plugin_tool_paths(
            &mut spec,
            &[
                json!({ "name": "gizmo.a", "description": "gizmo.a" }),
                json!({ "name": "gizmo.b", "description": "" }),
            ],
        );
        for path in ["/api/v1/gizmo.a", "/api/v1/gizmo.b"] {
            let post = spec["paths"][path]["post"].as_object().expect("post");
            assert!(!post.contains_key("description"), "{path}");
        }
    }

    #[test]
    fn a_plugin_tool_shadowing_a_published_path_is_reported_and_skipped() {
        let mut spec = json!({
            "paths": { "/api/v1/core.tool": { "post": { "summary": "core" } } }
        });
        let conflicts = inject_plugin_tool_paths(
            &mut spec,
            &[json!({ "name": "core.tool", "description": "shadow" })],
        );
        assert_eq!(conflicts, ["path /api/v1/core.tool"]);
        assert_eq!(
            spec["paths"]["/api/v1/core.tool"]["post"]["summary"],
            "core"
        );
    }

    #[test]
    fn two_plugin_defs_with_one_name_keep_the_first_and_report() {
        let mut spec = json!({ "paths": {} });
        let conflicts = inject_plugin_tool_paths(
            &mut spec,
            &[
                json!({ "name": "gizmo.get", "description": "first" }),
                json!({ "name": "gizmo.get", "description": "second" }),
            ],
        );
        assert_eq!(conflicts, ["path /api/v1/gizmo.get"]);
        assert_eq!(
            spec["paths"]["/api/v1/gizmo.get"]["post"]["description"],
            "first"
        );
    }

    #[test]
    fn plugin_defs_are_namespaced_away_from_core_and_other_plugins() {
        let def = |name: &str, ty: &str| {
            json!({
                "name": name,
                "output_schema": {
                    "$ref": "#/$defs/Error",
                    "$defs": { "Error": { "type": ty } }
                }
            })
        };
        let mut spec = json!({
            "paths": {},
            "components": { "schemas": { "Error": { "type": "object" } } }
        });
        let conflicts = inject_plugin_tool_paths(
            &mut spec,
            &[def("alpha.get", "string"), def("beta.get", "integer")],
        );
        assert!(conflicts.is_empty(), "{conflicts:?}");
        let schemas = &spec["components"]["schemas"];
        assert_eq!(schemas["Error"]["type"], "object");
        assert_eq!(schemas["alpha.Error"]["type"], "string");
        assert_eq!(schemas["beta.Error"]["type"], "integer");
        let out = |p: &str| {
            spec["paths"][p]["post"]["responses"]["200"]["content"]["application/json"]["schema"]
                ["$ref"]
                .clone()
        };
        assert_eq!(out("/api/v1/alpha.get"), "#/components/schemas/alpha.Error");
        assert_eq!(out("/api/v1/beta.get"), "#/components/schemas/beta.Error");
    }

    #[test]
    fn a_clash_left_inside_one_namespace_is_reported() {
        let def = |name: &str, ty: &str| json!({ "name": name, "input_schema": { "$defs": { "Kind": { "type": ty } } } });
        let mut spec = json!({ "paths": {} });
        let conflicts = inject_plugin_tool_paths(
            &mut spec,
            &[def("gizmo.a", "string"), def("gizmo.b", "integer")],
        );
        assert_eq!(conflicts, ["schema gizmo.Kind"]);
    }

    #[test]
    fn a_plugin_def_without_a_name_is_reported_and_one_without_schemas_defaults() {
        let mut spec = json!({ "paths": {} });
        let conflicts = inject_plugin_tool_paths(
            &mut spec,
            &[
                json!({ "description": "nameless" }),
                json!({ "name": "gizmo.bare" }),
            ],
        );
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].contains("without a name"), "{conflicts:?}");
        let post = &spec["paths"]["/api/v1/gizmo.bare"]["post"];
        assert_eq!(
            post["requestBody"]["content"]["application/json"]["schema"],
            json!({ "type": "object" })
        );
        assert_eq!(
            post["responses"]["200"]["content"]["application/json"]["schema"],
            json!({})
        );
        assert_eq!(spec["paths"].as_object().map(Map::len), Some(1));
    }

    #[test]
    fn no_plugin_defs_leave_the_spec_untouched() {
        let mut spec = json!({ "paths": { "/api/v1/a": {} }, "tags": [] });
        let before = spec.clone();
        assert!(inject_plugin_tool_paths(&mut spec, &[]).is_empty());
        assert_eq!(spec, before);
    }

    #[test]
    fn inject_unit_paths_emits_typed_paths_for_live_providers() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        use contract::BoxFuture;
        use contract::unit::{
            self, ActionDecl, KindDeclaration, UnitDescriptor, UnitProvider, VerbArgs, VerbDecl,
            VerbOutcome,
        };
        use std::sync::Arc;

        struct P;
        impl UnitProvider for P {
            fn name(&self) -> &str {
                "openapi-unit-test"
            }
            fn declarations(&self) -> Vec<KindDeclaration> {
                vec![KindDeclaration {
                    kind: "gizmo_oa".into(),
                    backup_spec: None,
                    verbs: vec![
                        VerbDecl::list(),
                        VerbDecl {
                            verb: contract::unit::Verb::Update,
                            query_schema: None,
                            actions: vec![ActionDecl {
                                action: "tune".into(),
                                payload_schema: None,
                                response_schema: None,
                            }],
                        },
                    ],
                }]
            }
            fn units(&self) -> BoxFuture<'_, anyhow::Result<Vec<UnitDescriptor>>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn invoke(&self, _args: VerbArgs) -> BoxFuture<'_, anyhow::Result<VerbOutcome>> {
                Box::pin(async { Ok(VerbOutcome::Action(Default::default())) })
            }
        }

        unit::register_provider(Arc::new(P));

        let mut spec = json!({ "openapi": "3.1.0", "paths": {} });
        inject_unit_paths(&mut spec);

        let paths = spec["paths"].as_object().unwrap();
        assert!(paths.contains_key("/api/v1/gizmo_oa.list"));
        let tune = &paths["/api/v1/gizmo_oa.tune"]["post"];
        assert_eq!(tune["tags"][0], "gizmo_oa");
        // update op's request body requires an id (a UnitId)
        let schema = &tune["requestBody"]["content"]["application/json"]["schema"];
        assert!(schema["properties"]["id"].is_object());

        assert!(unit::deregister_provider("openapi-unit-test"));
    }
}
