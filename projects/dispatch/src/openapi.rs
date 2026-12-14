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

    let mut new_paths: Map<String, Value> = Map::new();
    let mut hoisted_defs: Map<String, Value> = Map::new();
    let mut def_collisions: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut tags_seen = std::collections::BTreeSet::<String>::new();

    for entry in inventory::iter::<OpenApiToolRegistration> {
        let path = format!("/api/v1/{}", entry.name);
        let mut args_schema = (entry.args_schema)();
        let mut output_schema = (entry.output_schema)();
        let domain = tag_for(entry.domain, entry.name);
        tags_seen.insert(domain.clone());

        hoist_defs(&mut args_schema, &mut hoisted_defs, &mut def_collisions);
        hoist_defs(&mut output_schema, &mut hoisted_defs, &mut def_collisions);
        rewrite_refs(&mut args_schema);
        rewrite_refs(&mut output_schema);
        wrap_ref_siblings(&mut args_schema);
        wrap_ref_siblings(&mut output_schema);
        strip_meta(&mut args_schema);
        strip_meta(&mut output_schema);

        let summary = entry.title.unwrap_or(entry.name);
        let clean_desc_owned: String = entry
            .description
            .strip_prefix("[MUTATES STATE] ")
            .unwrap_or(entry.description)
            .to_string();
        let description_field: Value = if clean_desc_owned.is_empty() || clean_desc_owned == summary
        {
            Value::Null
        } else {
            Value::String(clean_desc_owned)
        };
        // CLI + MCP invocation forms rendered as Scalar code-sample tabs on
        // the same operation page. Surfaces the 1:1 parity guarantee: every
        // `#[orca_tool]` is callable identically over REST, CLI, and MCP.
        let cli_form = format!("orca {}", entry.name.replace('.', " "));
        let mcp_form = mcp_name(entry.name);
        let mcp_sample = serde_json::to_string_pretty(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": mcp_form, "arguments": {} }
        }))
        .unwrap_or_default();
        // The `?dryRun=` opt-in only exists where the tool honours it; any
        // other tool refuses it, so it is not advertised there.
        let parameters: Vec<Value> = crate::registry::find(entry.name)
            .filter(|t| t.execute_gated() || t.dry_run_aware())
            .map(|_| vec![dry_run_query_parameter()])
            .unwrap_or_default();
        let mut path_item = json!({
            "post": {
                "operationId": operation_id_for(entry.name),
                "summary": summary,
                "description": description_field,
                "tags": [domain],
                "x-codeSamples": [
                    { "lang": "shell", "label": "CLI",  "source": format!("{cli_form} '<args-json>'") },
                    { "lang": "json",  "label": "MCP",  "source": mcp_sample },
                ],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": { "schema": args_schema }
                    }
                },
                "responses": {
                    "200": {
                        "description": "Tool result",
                        "content": {
                            "application/json": { "schema": output_schema }
                        }
                    },
                    "404": tool_error_response("Unknown tool"),
                    "500": tool_error_response("Tool execution failed"),
                }
            }
        });

        if !parameters.is_empty()
            && let Some(post) = path_item.get_mut("post").and_then(Value::as_object_mut)
        {
            post.insert("parameters".to_owned(), Value::Array(parameters));
        }
        new_paths.insert(path, path_item);
    }

    // Rewrite refs inside hoisted defs themselves (they can reference each other).
    for v in hoisted_defs.values_mut() {
        rewrite_refs(v);
        wrap_ref_siblings(v);
        strip_meta(v);
    }

    // Merge new paths into the spec's paths object.
    let paths = obj
        .entry("paths".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(paths_obj) = paths.as_object_mut() {
        for (k, v) in new_paths {
            paths_obj.insert(k, v);
        }
    }

    // Merge hoisted defs into components.schemas.
    let components = obj
        .entry("components".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(components_obj) = components.as_object_mut() {
        let schemas = components_obj
            .entry("schemas".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(schemas_obj) = schemas.as_object_mut() {
            merge_schemas(schemas_obj, hoisted_defs, &mut def_collisions);
        }
    }
    report_collisions("tool", &def_collisions);

    // `x-tagGroups` buys exactly one nav level above tags, so root domain →
    // group, two-segment domain → tag. Group names are title-cased (`storage`
    // → `Storage`) to stay out of the tag namespace: a group named `storage`
    // would collide with the `storage` tag and render twice in Scalar.
    if !tags_seen.is_empty() {
        obj.insert(
            "x-tagGroups".to_string(),
            Value::Array(build_tag_groups(&tags_seen)),
        );
    }

    // Append any new domain tags so generated SDKs group methods correctly.
    if !tags_seen.is_empty() {
        let tags = obj
            .entry("tags".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = tags.as_array_mut() {
            let existing: std::collections::BTreeSet<String> = arr
                .iter()
                .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect();
            for d in &tags_seen {
                if !existing.contains(d) {
                    arr.push(json!({ "name": d }));
                }
            }
        }
    }
}

pub fn inject_plugin_tool_paths(spec: &mut Value, defs: &[Value]) {
    if defs.is_empty() {
        return;
    }
    let Some(obj) = spec.as_object_mut() else {
        return;
    };

    let mut new_paths: Map<String, Value> = Map::new();
    let mut hoisted_defs: Map<String, Value> = Map::new();
    let mut def_collisions: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut tags_seen = std::collections::BTreeSet::<String>::new();

    for def in defs {
        let Some(name) = def.get("name").and_then(Value::as_str) else {
            continue;
        };
        let path = format!("/api/v1/{name}");
        if obj.get("paths").and_then(|p| p.get(&path)).is_some() {
            continue;
        }
        let mut args_schema = def
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object" }));
        let mut output_schema = def.get("output_schema").cloned().unwrap_or(json!({}));
        let domain = name.rsplit_once('.').map_or("", |(d, _)| d);
        let tag = tag_for(domain, name);
        tags_seen.insert(tag.clone());

        hoist_defs(&mut args_schema, &mut hoisted_defs, &mut def_collisions);
        hoist_defs(&mut output_schema, &mut hoisted_defs, &mut def_collisions);
        rewrite_refs(&mut args_schema);
        rewrite_refs(&mut output_schema);
        wrap_ref_siblings(&mut args_schema);
        wrap_ref_siblings(&mut output_schema);
        strip_meta(&mut args_schema);
        strip_meta(&mut output_schema);

        let path_item = plugin_tool_operation(name, &tag, def, &args_schema, &output_schema);
        new_paths.insert(path, path_item);
    }

    for v in hoisted_defs.values_mut() {
        rewrite_refs(v);
        wrap_ref_siblings(v);
        strip_meta(v);
    }

    let paths = obj
        .entry("paths".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(paths_obj) = paths.as_object_mut() {
        for (k, v) in new_paths {
            paths_obj.insert(k, v);
        }
    }

    let components = obj
        .entry("components".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(components_obj) = components.as_object_mut() {
        let schemas = components_obj
            .entry("schemas".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(schemas_obj) = schemas.as_object_mut() {
            merge_schemas(schemas_obj, hoisted_defs, &mut def_collisions);
        }
    }
    report_collisions("plugin tool", &def_collisions);

    merge_plugin_tags(obj, tags_seen);
}

fn merge_plugin_tags(obj: &mut Map<String, Value>, tags_seen: std::collections::BTreeSet<String>) {
    let tags = obj
        .entry("tags".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(arr) = tags.as_array_mut() {
        for tag in &tags_seen {
            if !arr
                .iter()
                .any(|t| t.get("name").and_then(Value::as_str) == Some(tag.as_str()))
            {
                arr.push(json!({ "name": tag }));
            }
        }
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
    grouped.extend(tags_seen);
    obj.insert(
        "x-tagGroups".to_owned(),
        Value::Array(build_tag_groups(&grouped)),
    );
}

fn plugin_tool_operation(
    name: &str,
    tag: &str,
    def: &Value,
    args_schema: &Value,
    output_schema: &Value,
) -> Value {
    let description = def
        .get("description")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty() && *d != name)
        .map_or(Value::Null, |d| Value::String(d.to_owned()));
    let cli_form = format!("orca {}", name.replace('.', " "));
    let mcp_sample = serde_json::to_string_pretty(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": mcp_name(name), "arguments": {} }
    }))
    .unwrap_or_default();
    let mut post = json!({
            "operationId": operation_id_for(name),
            "summary": name,
            "description": description,
            "tags": [tag],
            "x-codeSamples": [
                { "lang": "shell", "label": "CLI",  "source": format!("{cli_form} '<args-json>'") },
                { "lang": "json",  "label": "MCP",  "source": mcp_sample },
            ],
            "requestBody": {
                "required": true,
                "content": {
                    "application/json": { "schema": args_schema }
                }
            },
            "responses": {
                "200": {
                    "description": "Tool result",
                    "content": {
                        "application/json": { "schema": output_schema }
                    }
                },
                "404": tool_error_response("Unknown tool"),
                "500": tool_error_response("Tool execution failed"),
            }
    });
    let flag = |k: &str| def.get(k).and_then(Value::as_bool).unwrap_or(false);
    if (flag("execute_gated") || flag("dry_run_aware"))
        && let Some(o) = post.as_object_mut()
    {
        o.insert("parameters".to_owned(), json!([dry_run_query_parameter()]));
    }
    json!({ "post": post })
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

    let mut new_paths: Map<String, Value> = Map::new();
    let mut hoisted_defs: Map<String, Value> = Map::new();
    let mut def_collisions: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut kinds_seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for op in ops {
        let path = format!("/api/v1/{}", op.name);
        let kind = op.kind.clone();
        let mut args_schema = op.input_schema;
        let mut output_schema = op.output_schema;
        kinds_seen.insert(kind.clone());

        hoist_defs(&mut args_schema, &mut hoisted_defs, &mut def_collisions);
        hoist_defs(&mut output_schema, &mut hoisted_defs, &mut def_collisions);
        rewrite_refs(&mut args_schema);
        rewrite_refs(&mut output_schema);
        wrap_ref_siblings(&mut args_schema);
        wrap_ref_siblings(&mut output_schema);
        strip_meta(&mut args_schema);
        strip_meta(&mut output_schema);

        let cli_form = format!("orca {}", op.name.replace('.', " "));
        let mcp_form = mcp_name(&op.name);
        let mcp_sample = serde_json::to_string_pretty(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": mcp_form, "arguments": {} }
        }))
        .unwrap_or_default();
        let path_item = json!({
            "post": {
                "operationId": operation_id_for(&op.name),
                "summary": op.name,
                "description": op.description,
                "tags": [kind.clone()],
                "x-codeSamples": [
                    { "lang": "shell", "label": "CLI",  "source": format!("{cli_form} --json '<args>'") },
                    { "lang": "json",  "label": "MCP",  "source": mcp_sample },
                ],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": { "schema": args_schema }
                    }
                },
                "responses": {
                    "200": {
                        "description": "Unit result",
                        "content": {
                            "application/json": { "schema": output_schema }
                        }
                    },
                    "404": tool_error_response("Unknown unit op"),
                    "500": tool_error_response("Unit op failed"),
                }
            }
        });
        new_paths.insert(path, path_item);
    }

    for v in hoisted_defs.values_mut() {
        rewrite_refs(v);
        wrap_ref_siblings(v);
        strip_meta(v);
    }

    let paths = obj
        .entry("paths".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(paths_obj) = paths.as_object_mut() {
        for (k, v) in new_paths {
            paths_obj.insert(k, v);
        }
    }

    let components = obj
        .entry("components".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(components_obj) = components.as_object_mut() {
        let schemas = components_obj
            .entry("schemas".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(schemas_obj) = schemas.as_object_mut() {
            merge_schemas(schemas_obj, hoisted_defs, &mut def_collisions);
        }
    }
    report_collisions("unit", &def_collisions);

    if !kinds_seen.is_empty() {
        let tags = obj
            .entry("tags".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = tags.as_array_mut() {
            for kind in &kinds_seen {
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
    }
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

/// Pull `$defs` out of `schema` into the shared `out` map. Keeps schemars'
/// definition names (they're already PascalCase and stable).
///
/// Two distinct Rust types with the same ident land on one `$defs` key, and
/// the first body to arrive (which depends on `inventory` link order) would
/// describe both. A name already present with a different body is recorded in
/// `collisions` and the existing body kept; callers report them.
fn hoist_defs(
    schema: &mut Value,
    out: &mut Map<String, Value>,
    collisions: &mut std::collections::BTreeSet<String>,
) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    if let Some(Value::Object(defs)) = obj.remove("$defs") {
        for (name, def) in defs {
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
            "OpenAPI schema names claimed by two different types; the spec \
             describes one of each pair with the other's schema"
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
    let mut defs: Map<String, Value> = Map::new();
    let mut collisions = std::collections::BTreeSet::new();
    for entry in inventory::iter::<OpenApiToolRegistration> {
        hoist_defs(&mut (entry.args_schema)(), &mut defs, &mut collisions);
        hoist_defs(&mut (entry.output_schema)(), &mut defs, &mut collisions);
    }
    collisions.into_iter().collect()
}

/// Tool-surface schema names whose body differs from the one already in
/// `components` — the `components.schemas` of a built spec, so a tool type
/// sharing a name with a utoipa-registered schema is caught. Defs are
/// post-processed as the built spec's are ([`inject_tool_paths`] then
/// [`replace_boolean_schemas`]).
pub fn colliding_schema_names_with(components: &Map<String, Value>) -> Vec<String> {
    let mut defs: Map<String, Value> = Map::new();
    let mut collisions = std::collections::BTreeSet::new();
    for entry in inventory::iter::<OpenApiToolRegistration> {
        hoist_defs(&mut (entry.args_schema)(), &mut defs, &mut collisions);
        hoist_defs(&mut (entry.output_schema)(), &mut defs, &mut collisions);
    }
    for v in defs.values_mut() {
        rewrite_refs(v);
        wrap_ref_siblings(v);
        strip_meta(v);
        replace_boolean_schemas(v);
    }
    let mut existing = components.clone();
    merge_schemas(&mut existing, defs, &mut collisions);
    collisions.into_iter().collect()
}

/// Rewrite all `$ref: "#/$defs/X"` → `$ref: "#/components/schemas/X"`,
/// recursively, in place.
fn rewrite_refs(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get_mut("$ref")
                && let Some(rest) = s.strip_prefix("#/$defs/")
            {
                *s = format!("#/components/schemas/{rest}");
            }
            for child in map.values_mut() {
                rewrite_refs(child);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                rewrite_refs(child);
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
        rewrite_refs(&mut v);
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
        hoist_defs(&mut schema, &mut out, &mut collisions);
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
        hoist_defs(&mut a, &mut out, &mut collisions);
        hoist_defs(&mut b, &mut out, &mut collisions);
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

    #[test]
    fn inject_plugin_tool_paths_publishes_input_and_output_schemas() {
        let gizmo = json!({
            "name": "gizmo.widget.get",
            "description": "Fetch a widget",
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
        });
        let mut spec = json!({
            "openapi": "3.1.0",
            "paths": { "/api/v1/core.tool": { "post": { "summary": "core" } } }
        });
        inject_plugin_tool_paths(
            &mut spec,
            &[
                gizmo,
                json!({ "name": "core.tool", "description": "shadow" }),
            ],
        );

        let op = &spec["paths"]["/api/v1/gizmo.widget.get"]["post"];
        assert_eq!(op["tags"][0], "gizmo.widget");
        let body = &op["requestBody"]["content"]["application/json"]["schema"];
        assert!(body["properties"]["id"].is_object());
        let out = &op["responses"]["200"]["content"]["application/json"]["schema"];
        assert_eq!(
            out["properties"]["kind"]["$ref"],
            "#/components/schemas/WidgetKind"
        );
        assert!(spec["components"]["schemas"]["WidgetKind"].is_object());
        assert_eq!(op["parameters"][0]["in"], "query");
        assert_eq!(
            spec["paths"]["/api/v1/core.tool"]["post"]["summary"],
            "core"
        );
        assert_eq!(spec["x-tagGroups"][0]["name"], "Gizmo");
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
