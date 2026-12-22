use std::fmt::Write as _;
use std::path::Path;
use utils::json::OpenApiDoc;

use anyhow::{Context, Result};

const SPEC_SUFFIXES: &[&str] = &[".openapi.json", ".openapi.yaml", ".openapi.yml"];
const METHODS: &[&str] = &["get", "post", "put", "delete", "patch"];

/// One emitted operation, pre-rendered to Rust-source-ready strings.
struct Descriptor {
    name: String,
    description: String,
    method: String,
    path_template: String,
    params: Vec<Param>,
    input_schema: String,
    output_schema: String,
    role: &'static str,
    data_mutation: bool,
}

struct Param {
    name: String,
    loc: &'static str, // "Path" | "Query" | "Body" | "Header"
    required: bool,
}

/// Generate `<out_dir>/<flavor>_descriptors.rs` from `<specs_dir>/<flavor>.openapi.*`.
pub fn generate(specs_dir: &Path, out_dir: &Path, flavor: &str) -> Result<()> {
    crate::cargo_out::rerun_if_changed(specs_dir)?;
    let spec_path = find_spec(specs_dir, flavor)
        .with_context(|| format!("no {flavor}.openapi.* under {}", specs_dir.display()))?;
    crate::cargo_out::rerun_if_changed(&spec_path)?;
    let raw = std::fs::read_to_string(&spec_path)
        .with_context(|| format!("read {}", spec_path.display()))?;
    let spec: OpenApiDoc = if raw.trim_start().starts_with('{') {
        serde_json::from_str(&raw).with_context(|| format!("parse {flavor} as JSON"))?
    } else {
        utils::yaml::from_str(&raw).with_context(|| format!("parse {flavor} as YAML"))?
    };

    let defs = spec
        .get("components")
        .and_then(|c| c.get("schemas"))
        .cloned()
        .unwrap_or_else(|| OpenApiDoc::Object(serde_json::Map::default()));

    let descriptors = collect(&spec, flavor);
    let src = emit(&descriptors, &defs, flavor)?;
    let out = out_dir.join(format!("{flavor}_descriptors.rs"));
    std::fs::write(&out, src).with_context(|| format!("write {}", out.display()))?;
    crate::cargo_out::warning(format_args!(
        "descriptor[{flavor}]: {} operation(s) emitted as data, {} shared schema(s)",
        descriptors.len(),
        defs.as_object().map_or(0, serde_json::Map::len),
    ))?;
    Ok(())
}

fn find_spec(specs_dir: &Path, flavor: &str) -> Option<std::path::PathBuf> {
    SPEC_SUFFIXES
        .iter()
        .map(|s| specs_dir.join(format!("{flavor}{s}")))
        .find(|p| p.exists())
}

/// Walk every path/method operation into a [`Descriptor`].
fn collect(spec: &OpenApiDoc, flavor: &str) -> Vec<Descriptor> {
    let mut out = Vec::new();
    let Some(paths) = spec.get("paths").and_then(OpenApiDoc::as_object) else {
        return out;
    };
    let mut used = std::collections::HashSet::new();
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        // Path-level params apply to every method on the path.
        let shared_params = item.get("parameters").cloned().unwrap_or(OpenApiDoc::Null);
        for &method in METHODS {
            let Some(op) = item.get(method) else { continue };
            let name = tool_name(flavor, method, path, op, &mut used);
            out.push(build(&name, method, path, op, &shared_params));
        }
    }
    out
}

fn build(
    name: &str,
    method: &str,
    path: &str,
    op: &OpenApiDoc,
    shared_params: &OpenApiDoc,
) -> Descriptor {
    let mut args = ArgsSchema::new();
    args.add_parameters(shared_params);
    args.add_parameters(op.get("parameters").unwrap_or(&OpenApiDoc::Null));
    if let Some(body_schema) = request_body_schema(op) {
        args.add_body(body_schema);
    }

    let output_schema = response_schema(op)
        .unwrap_or_else(|| serde_json::json!({}))
        .to_string();

    let mutation = method != "get";
    let (input_schema, params) = args.finish();
    Descriptor {
        name: name.to_owned(),
        description: summary_line(op),
        method: method.to_ascii_uppercase(),
        path_template: path.to_owned(),
        input_schema,
        params,
        output_schema,
        role: role_for(op, mutation),
        data_mutation: mutation,
    }
}

fn role_for(op: &OpenApiDoc, mutation: bool) -> &'static str {
    let user_callable = op
        .get("x-orca-user-callable")
        .and_then(OpenApiDoc::as_bool)
        .unwrap_or(false);
    if !mutation || user_callable {
        "read"
    } else {
        "admin"
    }
}

fn summary_line(op: &OpenApiDoc) -> String {
    op.get("summary")
        .or_else(|| op.get("description"))
        .and_then(OpenApiDoc::as_str)
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .to_owned()
}

struct ArgsSchema {
    props: serde_json::Map<String, OpenApiDoc>,
    required: Vec<OpenApiDoc>,
    params: Vec<Param>,
}

impl ArgsSchema {
    fn new() -> Self {
        let mut props = serde_json::Map::new();
        props.insert(
            "endpoint".into(),
            serde_json::json!({ "type": "string", "description": "Configured endpoint name." }),
        );
        Self {
            props,
            required: vec![OpenApiDoc::String("endpoint".into())],
            params: Vec::new(),
        }
    }

    fn push(&mut self, name: &str, loc: &'static str, schema: OpenApiDoc, required: bool) {
        self.props.insert(name.to_owned(), schema);
        if required {
            self.required.push(OpenApiDoc::String(name.to_owned()));
        }
        self.params.push(Param {
            name: name.to_owned(),
            loc,
            required,
        });
    }

    fn add_parameters(&mut self, list: &OpenApiDoc) {
        let Some(list) = list.as_array() else { return };
        for p in list {
            let (Some(pname), Some(loc)) = (
                p.get("name").and_then(OpenApiDoc::as_str),
                p.get("in").and_then(OpenApiDoc::as_str),
            ) else {
                continue;
            };
            let loc_tag = match loc {
                "path" => "Path",
                "query" => "Query",
                "header" => "Header",
                _ => continue,
            };
            let required = p
                .get("required")
                .and_then(OpenApiDoc::as_bool)
                .unwrap_or(loc == "path");
            let schema = p.get("schema").cloned().unwrap_or(serde_json::json!({}));
            self.push(
                pname,
                loc_tag,
                with_description(schema, p.get("description")),
                required,
            );
        }
    }

    fn add_body(&mut self, body_schema: &OpenApiDoc) {
        let Some(bprops) = body_schema
            .get("properties")
            .and_then(OpenApiDoc::as_object)
        else {
            self.push("body", "Body", body_schema.clone(), true);
            return;
        };
        let breq: std::collections::HashSet<&str> = body_schema
            .get("required")
            .and_then(OpenApiDoc::as_array)
            .map(|a| a.iter().filter_map(OpenApiDoc::as_str).collect())
            .unwrap_or_default();
        for (bname, bschema) in bprops {
            self.push(
                bname,
                "Body",
                bschema.clone(),
                breq.contains(bname.as_str()),
            );
        }
    }

    fn finish(self) -> (String, Vec<Param>) {
        let schema = serde_json::json!({
            "type": "object",
            "properties": OpenApiDoc::Object(self.props),
            "required": self.required,
        });
        (schema.to_string(), self.params)
    }
}

fn with_description(mut schema: OpenApiDoc, desc: Option<&OpenApiDoc>) -> OpenApiDoc {
    if let (OpenApiDoc::Object(m), Some(d)) = (&mut schema, desc)
        && !m.contains_key("description")
    {
        m.insert("description".into(), d.clone());
    }
    schema
}

/// The `application/json` schema of an operation's request body, if any.
fn request_body_schema(op: &OpenApiDoc) -> Option<&OpenApiDoc> {
    op.get("requestBody")?
        .get("content")?
        .get("application/json")?
        .get("schema")
}

/// The `application/json` schema of the first successful (2xx) or `default`
/// response, if any.
fn response_schema(op: &OpenApiDoc) -> Option<OpenApiDoc> {
    let responses = op.get("responses")?.as_object()?;
    let pick = responses
        .iter()
        .find(|(k, _)| k.starts_with('2'))
        .or_else(|| responses.iter().find(|(k, _)| *k == "default"))?;
    pick.1
        .get("content")
        .and_then(|c| c.get("application/json"))
        .and_then(|j| j.get("schema"))
        .cloned()
}

/// `{flavor}.{operation_id}` — deduped, sanitized to a valid tool-name tail.
fn tool_name(
    flavor: &str,
    method: &str,
    path: &str,
    op: &OpenApiDoc,
    used: &mut std::collections::HashSet<String>,
) -> String {
    let base = op
        .get("operationId")
        .and_then(OpenApiDoc::as_str)
        .map(sanitize)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| derive_name(method, path));
    let mut name = format!("{flavor}.{base}");
    let mut n = 2;
    while !used.insert(name.clone()) {
        name = format!("{flavor}.{base}_{n}");
        n += 1;
    }
    name
}

/// Derive a name from method + path when there is no operationId:
/// `GET /nodes/{node}/status` → `get_nodes_node_status`.
fn derive_name(method: &str, path: &str) -> String {
    let mut s = method.to_ascii_lowercase();
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        s.push('_');
        s.push_str(&sanitize(seg));
    }
    s
}

fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_us = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    out.trim_matches('_').to_owned()
}

/// Render the descriptor table to Rust source. Schemas are embedded as
/// Rust-escaped string literals (via `{:?}`) so any JSON — quotes, backslashes,
/// unicode — round-trips without a raw-string-fence collision.
fn emit(descriptors: &[Descriptor], defs: &OpenApiDoc, flavor: &str) -> Result<String> {
    let module = flavor.to_ascii_uppercase();
    let mut s = String::new();
    _ = write!(
        s,
        "// @generated by plugin_toolkit_build::descriptor — do not edit.\n\
         pub static {module}_DESCRIPTORS: &[::plugin_toolkit::descriptor::EndpointDescriptor] = &[\n"
    );
    for d in descriptors {
        writeln!(
            s,
            "    ::plugin_toolkit::descriptor::EndpointDescriptor {{\n\
             \x20       name: {name:?},\n\
             \x20       description: {desc:?},\n\
             \x20       method: {method:?},\n\
             \x20       path_template: {path:?},\n\
             \x20       params: &[{params}],\n\
             \x20       input_schema: {input:?},\n\
             \x20       output_schema: {output:?},\n\
             \x20       remote_ok: false,\n\
             \x20       required_role: {role:?},\n\
             \x20       data_mutation: {mutation},\n\
             \x20   }},",
            name = d.name,
            desc = d.description,
            method = d.method,
            path = d.path_template,
            params = render_params(&d.params),
            input = d.input_schema,
            output = d.output_schema,
            role = d.role,
            mutation = d.data_mutation,
        )?;
    }
    s.push_str("];\n\n");

    // Shared component-schema pool, compact JSON in one string literal.
    let defs_json = serde_json::to_string(defs)?;
    writeln!(s, "pub static {module}_DEFS: &str = {defs_json:?};\n")?;
    writeln!(
        s,
        "pub static {module}_TABLE: ::plugin_toolkit::descriptor::DescriptorTable =\n    \
         ::plugin_toolkit::descriptor::DescriptorTable::new({module}_DESCRIPTORS, {module}_DEFS);"
    )?;
    Ok(s)
}

fn render_params(params: &[Param]) -> String {
    params
        .iter()
        .map(|p| {
            format!(
                "::plugin_toolkit::descriptor::ParamSpec {{ name: {:?}, loc: ::plugin_toolkit::descriptor::ParamLoc::{}, required: {} }}",
                p.name, p.loc, p.required
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tiny_spec() -> OpenApiDoc {
        json!({
            "openapi": "3.0.0",
            "paths": {
                "/nodes/{node}/status": {
                    "parameters": [
                        { "name": "node", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "get": {
                        "operationId": "get_node_status",
                        "summary": "Node status",
                        "responses": {
                            "200": { "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Status" } } } }
                        }
                    }
                },
                "/vms": {
                    "post": {
                        "operationId": "create_vm",
                        "requestBody": { "content": { "application/json": { "schema": {
                            "type": "object", "required": ["vmid"],
                            "properties": { "vmid": { "type": "integer" }, "name": { "type": "string" } }
                        } } } },
                        "responses": { "200": {} }
                    }
                }
            },
            "components": { "schemas": { "Status": { "type": "object" } } }
        })
    }

    #[test]
    fn collects_get_with_path_param_and_response_ref() {
        let ds = collect(&tiny_spec(), "proxmox");
        let get = ds
            .iter()
            .find(|d| d.name == "proxmox.get_node_status")
            .unwrap();
        assert_eq!(get.method, "GET");
        assert_eq!(get.role, "read");
        assert!(!get.data_mutation);
        assert!(
            get.params
                .iter()
                .any(|p| p.name == "node" && p.loc == "Path" && p.required)
        );
        assert!(get.output_schema.contains("$ref"));
        // Input schema always carries `endpoint`.
        assert!(get.input_schema.contains("endpoint"));
    }

    #[test]
    fn collects_post_body_props_as_body_params() {
        let ds = collect(&tiny_spec(), "proxmox");
        let post = ds.iter().find(|d| d.name == "proxmox.create_vm").unwrap();
        assert_eq!(post.method, "POST");
        assert_eq!(post.role, "admin");
        assert!(post.data_mutation);
        assert!(
            post.params
                .iter()
                .any(|p| p.name == "vmid" && p.loc == "Body" && p.required)
        );
        assert!(
            post.params
                .iter()
                .any(|p| p.name == "name" && p.loc == "Body" && !p.required)
        );
    }

    #[test]
    fn emitted_source_is_parseable_rust() {
        let ds = collect(&tiny_spec(), "proxmox");
        let defs = tiny_spec()
            .get("components")
            .unwrap()
            .get("schemas")
            .unwrap()
            .clone();
        let src = emit(&ds, &defs, "proxmox").unwrap();
        syn2::parse_file(&src).expect("emitted descriptor table must be valid Rust");
        assert!(src.contains("PROXMOX_TABLE"));
        assert!(src.contains("PROXMOX_DEFS"));
    }
}
